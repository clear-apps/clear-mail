//! Message templates (Outlook "My Templates" / .oft, REQUIREMENTS M4). Kept in the encrypted
//! local store; attachments are sealed files under `templates/<id>/`. Outlook .oft files can be
//! imported, and any template exported as .oft for Outlook users.
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{MailError, Result};
use crate::model::Address;
use crate::{atrest, msg, parse, MailEngine};

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Template {
    pub id: String,
    pub name: String,
    pub subject: String,
    pub html: String,
    #[serde(default)]
    pub to: Vec<Address>,
    #[serde(default)]
    pub cc: Vec<Address>,
    /// Sealed attachment files (paths the outbox can send directly).
    #[serde(default)]
    pub attachments: Vec<String>,
}

fn file_name(p: &str) -> String {
    Path::new(p).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "attachment".into())
}

impl MailEngine {
    fn templates_dir(&self, id: &str) -> Result<PathBuf> {
        let d = self.db(|s| Ok(s.dir.join("templates").join(id)))?;
        std::fs::create_dir_all(&d)?;
        Ok(d)
    }

    pub fn templates(&self) -> Result<Vec<Template>> {
        Ok(self.db(|s| s.setting("templates"))?.and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default())
    }

    fn put_templates(&self, list: &[Template]) -> Result<()> {
        let j = serde_json::to_string(list).map_err(|e| MailError::Other(e.to_string()))?;
        self.db(|s| s.set_setting("templates", &j))?;
        (self.notify)("templates", "");
        Ok(())
    }

    /// Save (create or replace). Attachments outside the template folder are copied in, sealed.
    pub fn save_template(&self, mut t: Template) -> Result<Template> {
        if t.name.trim().is_empty() {
            return Err(MailError::Other("a template needs a name".into()));
        }
        if t.id.is_empty() {
            t.id = uuid::Uuid::new_v4().to_string();
        }
        t.html = parse::sanitize(&t.html, &Default::default());
        let dir = self.templates_dir(&t.id)?;
        let key = self.db(|s| Ok(s.key))?;
        let mut kept = vec![];
        for a in &t.attachments {
            let p = Path::new(a);
            if p.starts_with(&dir) {
                kept.push(a.clone());
                continue;
            }
            let data = atrest::read_attachment(Path::new(a))?;
            let dest = dir.join(file_name(a));
            atrest::write_sealed(&key, &dest, &data)?;
            kept.push(dest.to_string_lossy().to_string());
        }
        // Remove files no longer used by this template.
        if let Ok(rd) = std::fs::read_dir(&dir) {
            for f in rd.flatten() {
                let s = f.path().to_string_lossy().to_string();
                if !kept.contains(&s) {
                    let _ = std::fs::remove_file(f.path());
                }
            }
        }
        t.attachments = kept;
        let mut list = self.templates()?;
        match list.iter_mut().find(|x| x.id == t.id) {
            Some(x) => *x = t.clone(),
            None => list.push(t.clone()),
        }
        self.put_templates(&list)?;
        Ok(t)
    }

    pub fn delete_template(&self, id: &str) -> Result<()> {
        let mut list = self.templates()?;
        list.retain(|t| t.id != id);
        self.put_templates(&list)?;
        let _ = std::fs::remove_dir_all(self.db(|s| Ok(s.dir.join("templates").join(id)))?);
        Ok(())
    }

    /// Import an Outlook .oft (or .msg) as a template named after the file.
    pub fn import_template(&self, path: &Path) -> Result<Template> {
        let eml = msg::to_eml(&std::fs::read(path)?)?;
        let p = parse::parse(&eml).ok_or_else(|| MailError::Other("can't read this template".into()))?;
        let b = parse::body(&eml).ok_or_else(|| MailError::Other("can't read this template".into()))?;
        let id = uuid::Uuid::new_v4().to_string();
        let dir = self.templates_dir(&id)?;
        let key = self.db(|s| Ok(s.key))?;
        let mut attachments = vec![];
        for a in &b.attachments {
            if let Some((name, data)) = parse::attachment(&eml, a.index) {
                let dest = dir.join(crate::safe_name(&name));
                atrest::write_sealed(&key, &dest, &data)?;
                attachments.push(dest.to_string_lossy().to_string());
            }
        }
        let html = b.html.unwrap_or_else(|| b.text.map(|t| crate::calendar::html_escape(&t).replace('\n', "<br>")).unwrap_or_default());
        let name = path.file_stem().map(|s| s.to_string_lossy().to_string()).filter(|s| !s.is_empty()).unwrap_or_else(|| p.subject.clone());
        let t = Template { id, name, subject: p.subject, html, to: p.to, cc: p.cc, attachments };
        let mut list = self.templates()?;
        list.push(t.clone());
        self.put_templates(&list)?;
        Ok(t)
    }

    /// Write a template as an Outlook .oft file.
    pub fn export_template(&self, id: &str, dest: &Path) -> Result<()> {
        let t = self.templates()?.into_iter().find(|t| t.id == id).ok_or_else(|| MailError::Other("template not found".into()))?;
        let mut attachments = vec![];
        for a in &t.attachments {
            let name = file_name(a);
            attachments.push((name.clone(), crate::smtp::mime_for(&name).to_string(), atrest::read_attachment(Path::new(a))?));
        }
        let recipients = t
            .to
            .iter()
            .map(|a| (a.name.clone(), a.email.clone(), 1))
            .chain(t.cc.iter().map(|a| (a.name.clone(), a.email.clone(), 2)))
            .collect();
        let item = msg::Item { subject: t.subject.clone(), text: parse::html_to_text(&t.html), html: t.html.clone(), recipients, attachments };
        std::fs::write(dest, msg::write(&item)?)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn save_export_import_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let e = MailEngine::open(dir.path(), Arc::new(|_: &str, _: &str| {}), Arc::new(|_: &crate::NewMailAlert| {})).unwrap();
        let src = dir.path().join("Condiții.txt");
        std::fs::write(&src, "Termeni și condiții").unwrap();
        let t = e
            .save_template(Template {
                name: "Ofertă".into(),
                subject: "Oferta Clear Mail pentru {{firma}}".into(),
                html: "<p>Bună ziua,</p><script>alert(1)</script><p>Vă trimitem oferta.</p>".into(),
                to: vec![Address { name: "Ioana".into(), email: "ioana@firma.ro".into() }],
                attachments: vec![src.to_string_lossy().to_string()],
                ..Default::default()
            })
            .unwrap();
        assert!(!t.html.contains("script"), "sanitised");
        // The copy inside the store is encrypted at rest, but sends as the original bytes.
        let stored = std::fs::read(&t.attachments[0]).unwrap();
        assert!(atrest::is_sealed(&stored));
        assert_eq!(atrest::read_attachment(Path::new(&t.attachments[0])).unwrap(), "Termeni și condiții".as_bytes());

        let oft = dir.path().join("Ofertă.oft");
        e.export_template(&t.id, &oft).unwrap();
        let back = e.import_template(&oft).unwrap();
        assert_eq!(back.name, "Ofertă");
        assert_eq!(back.subject, "Oferta Clear Mail pentru {{firma}}");
        assert!(back.html.contains("Vă trimitem oferta."));
        assert_eq!(back.to[0].email, "ioana@firma.ro");
        assert_eq!(atrest::read_attachment(Path::new(&back.attachments[0])).unwrap(), "Termeni și condiții".as_bytes());
        assert_eq!(e.templates().unwrap().len(), 2);
        e.delete_template(&t.id).unwrap();
        assert_eq!(e.templates().unwrap().len(), 1);
    }
}
