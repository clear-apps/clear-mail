//! Local mail archives (the Outlook "archive .pst" equivalent): named stores on this computer,
//! encrypted with the rest of the local data, that hold folders moved out of server mailboxes.
//! Also: copying / moving messages between any two accounts (IMAP, POP3, archives), which is how
//! mail reaches Outlook / Microsoft 365 too: copy it into that account and Outlook sees it.
use crate::error::{MailError, Result};
use crate::model::{Account, AccountConfig, Folder, Security, ServerConfig};
use crate::{imap, MailEngine};

/// Folders every new archive starts with: (path, name, role).
const ARCHIVE_FOLDERS: [(&str, &str, &str); 3] = [("Inbox", "Inbox", ""), ("Sent", "Sent", ""), ("Trash", "Deleted", "trash")];

impl MailEngine {
    /// Messages of this account live on this computer (POP3 or a local archive).
    pub fn is_local_store(&self, account_id: &str) -> bool {
        self.db(|s| s.account(account_id)).ok().flatten().map(|a| a.protocol == "pop3" || a.protocol == "local").unwrap_or(false)
    }

    pub fn is_archive(&self, account_id: &str) -> bool {
        self.db(|s| s.account(account_id)).ok().flatten().map(|a| a.protocol == "local").unwrap_or(false)
    }

    /// Create a local archive ("Archive 2025", "Client X"). Shown in the folder pane like an account.
    pub fn create_archive(&self, name: &str) -> Result<Account> {
        let name = name.trim();
        if name.is_empty() {
            return Err(MailError::Other("give the archive a name".into()));
        }
        if self.accounts()?.iter().any(|a| a.protocol == "local" && a.email.eq_ignore_ascii_case(name)) {
            return Err(MailError::Other("an archive with this name already exists".into()));
        }
        let none = ServerConfig { host: String::new(), port: 0, security: Security::None };
        let cfg = AccountConfig {
            // The name doubles as the label everywhere accounts are listed.
            email: name.into(),
            display_name: name.into(),
            provider: "local".into(),
            username: String::new(),
            imap: none.clone(),
            smtp: none,
            dav_url: String::new(),
            protocol: "local".into(),
        };
        let id = uuid::Uuid::new_v4().to_string();
        self.db(|s| s.insert_account(&id, &cfg))?;
        for (path, label, role) in ARCHIVE_FOLDERS {
            self.db(|s| s.upsert_folder(&id, path, label, role, 0))?;
        }
        self.db(|s| s.set_account_status(&id, "synced", None))?;
        (self.notify)("accounts", &id);
        (self.notify)("folders", &id);
        self.db(|s| s.account(&id))?.ok_or_else(|| MailError::Other("archive not saved".into()))
    }

    /// A folder (and its parents) in a local store; returns its id.
    pub fn local_folder(&self, account_id: &str, path: &str) -> Result<i64> {
        let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
        let mut id = 0;
        for i in 0..parts.len() {
            let p = parts[..=i].join("/");
            id = self.db(|s| s.upsert_folder(account_id, &p, parts[i], "", i as u32))?;
        }
        (self.notify)("folders", account_id);
        Ok(id)
    }

    /// New folder in an archive / POP3 account ("Clients/Acme").
    pub fn create_local_folder(&self, account_id: &str, path: &str) -> Result<Folder> {
        if !self.is_local_store(account_id) {
            return Err(MailError::Other("folders of this account are created on its server".into()));
        }
        let id = self.local_folder(account_id, path)?;
        self.db(|s| s.folder(id))?.ok_or_else(|| MailError::Other("folder not saved".into()))
    }

    /// Copy (or move) messages into a folder of another account.
    pub async fn copy_messages(&self, ids: &[i64], dest_folder: i64, remove: bool) -> Result<usize> {
        let dest = self.db(|s| s.folder(dest_folder))?.ok_or_else(|| MailError::Other("folder not found".into()))?;
        let local_dest = self.is_local_store(&dest.account_id);
        let jmap_dest = if self.is_jmap(&dest.account_id) { Some(self.jmap(&dest.account_id).await?) } else { None };
        let mut session = if local_dest || jmap_dest.is_some() { None } else { Some(self.session(&dest.account_id).await?) };
        let mut done = vec![];
        for &id in ids {
            let Some(m) = self.db(|s| s.summary(id))? else { continue };
            let raw = self.raw(id).await?;
            if let Some(j) = &jmap_dest {
                let mut kw = vec![];
                if m.seen {
                    kw.push("$seen");
                }
                if m.flagged {
                    kw.push("$flagged");
                }
                j.import(&dest.path, &raw, &kw, Some(m.date)).await?;
            } else if local_dest {
                let nid = self.ingest_local(&dest.account_id, dest.id, &raw, m.seen)?;
                if m.flagged {
                    self.db(|s| s.set_local_flags(nid, None, Some(true), None))?;
                }
            } else if let Some(sess) = session.as_mut() {
                let flags = match (m.seen, m.flagged) {
                    (true, true) => "(\\Seen \\Flagged)",
                    (true, false) => "(\\Seen)",
                    (false, true) => "(\\Flagged)",
                    _ => "()",
                };
                sess.append(&dest.path, Some(flags), crate::transfer::internal_date(m.date).as_deref(), &raw).await?;
            }
            done.push(id);
        }
        if let Some(mut s) = session {
            let _ = s.logout().await;
            tokio::spawn(self.sync_account_boxed(dest.account_id.clone()));
        }
        if jmap_dest.is_some() {
            tokio::spawn(self.sync_account_boxed(dest.account_id.clone()));
        }
        if remove {
            self.delete_permanently(&done).await?;
        }
        (self.notify)("messages", &dest.account_id);
        Ok(done.len())
    }

    /// Delete for good (after a copy elsewhere): local rows, and the server copy for IMAP.
    pub(crate) async fn delete_permanently(&self, ids: &[i64]) -> Result<()> {
        self.check_delete(ids)?;
        for (account, path, _, uids) in self.group(ids)? {
            if self.is_jmap(&account) {
                self.jmap_move(&account, &uids, &path, None).await?;
                continue;
            }
            if !self.is_local_store(&account) {
                let mut session = self.session(&account).await?;
                session.select(&path).await?;
                let set = imap::uid_set(&uids);
                let caps = session.capabilities().await?;
                imap::store(&mut session, &set, "+FLAGS.SILENT (\\Deleted)").await?;
                imap::expunge(&mut session, &set, caps.has_str("UIDPLUS")).await?;
                let _ = session.logout().await;
            }
        }
        for &id in ids {
            self.db(|s| s.delete_message(id))?;
        }
        (self.notify)("messages", "");
        Ok(())
    }

    /// Message count per archive (for Settings › Offline & storage).
    pub fn archive_sizes(&self) -> Result<Vec<(String, String, i64)>> {
        let archives: Vec<Account> = self.accounts()?.into_iter().filter(|a| a.protocol == "local").collect();
        let mut out = vec![];
        for a in archives {
            let n: i64 = self.db(|s| Ok(s.conn.query_row("SELECT COUNT(*) FROM messages WHERE account_id=?1", rusqlite::params![a.id], |r| r.get(0))?))?;
            out.push((a.id, a.email, n));
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    /// Outlook file → Clear Mail archive → Outlook file:
    /// CLEAR_OST=<.ost/.pst> CLEAR_PST_OUT=<out.pst> cargo test --release --lib ost_to_pst -- --ignored --nocapture
    #[tokio::test]
    #[ignore]
    async fn ost_to_pst_roundtrip() {
        let src = std::env::var("CLEAR_OST").expect("set CLEAR_OST");
        let out = std::env::var("CLEAR_PST_OUT").expect("set CLEAR_PST_OUT");
        let dir = tempfile::tempdir().unwrap();
        let e = MailEngine::open(dir.path(), Arc::new(|_: &str, _: &str| {}), Arc::new(|_: &crate::NewMailAlert| {})).unwrap();
        let a = e.create_archive("Import").unwrap();
        let mut per: std::collections::BTreeMap<String, usize> = Default::default();
        let mut folders: std::collections::HashMap<String, i64> = Default::default();
        crate::pff::convert(std::path::Path::new(&src), &mut |folder, eml| {
            let fid = *folders.entry(folder.clone()).or_insert_with(|| e.local_folder(&a.id, &format!("OST/{folder}")).unwrap());
            e.ingest_local(&a.id, fid, &eml, true).unwrap();
            *per.entry(folder).or_default() += 1;
            true
        })
        .unwrap();
        let total: usize = per.values().sum();
        eprintln!("imported {total} messages into {} folders", per.len());
        let _ = std::fs::remove_file(&out);
        let n = e.export_pst(Some(&a.id), None, std::path::Path::new(&out)).await.unwrap();
        eprintln!("exported {n} messages to {out}");
        assert_eq!(n, total);
        let mut back = 0;
        crate::pstconv::convert(std::path::Path::new(&out), &mut |_| {
            back += 1;
            true
        })
        .unwrap();
        eprintln!("outlook-pst reads back {back}");
        assert_eq!(back, total);
    }

    #[tokio::test]
    async fn archives_hold_folders_and_messages() {
        let dir = tempfile::tempdir().unwrap();
        let e = MailEngine::open(dir.path(), Arc::new(|_: &str, _: &str| {}), Arc::new(|_: &crate::NewMailAlert| {})).unwrap();
        let a = e.create_archive("Arhivă 2025").unwrap();
        assert_eq!(a.protocol, "local");
        assert!(e.create_archive("arhivă 2025").is_err(), "names are unique");
        let inbox = e.folders(Some(&a.id)).unwrap().into_iter().find(|f| f.path == "Inbox").unwrap();
        let raw = b"From: Ana <ana@firma.ro>\r\nTo: b@firma.ro\r\nSubject: Factura veche\r\nMessage-ID: <x1@firma.ro>\r\nDate: Mon, 6 Jan 2025 10:00:00 +0200\r\n\r\nText\r\n";
        let id = e.ingest_local(&a.id, inbox.id, raw, true).unwrap();
        // Move into a new sub-folder of the archive, then to another archive.
        let clients = e.create_local_folder(&a.id, "Clienți/Acme").unwrap();
        e.move_messages(&[id], None, Some(clients.id)).await.unwrap();
        let msgs = e.messages(clients.id, None, "", 0, 10).unwrap();
        assert_eq!(msgs.len(), 1);
        let b = e.create_archive("Backup").unwrap();
        let b_inbox = e.folders(Some(&b.id)).unwrap().into_iter().find(|f| f.path == "Inbox").unwrap();
        assert_eq!(e.copy_messages(&[msgs[0].id], b_inbox.id, true).await.unwrap(), 1);
        assert!(e.messages(clients.id, None, "", 0, 10).unwrap().is_empty(), "moved out");
        let moved = e.messages(b_inbox.id, None, "", 0, 10).unwrap();
        assert_eq!(moved[0].subject, "Factura veche");
        assert!(e.message(moved[0].id).await.unwrap().text.unwrap().contains("Text"));
        assert_eq!(e.archive_sizes().unwrap().iter().map(|x| x.2).sum::<i64>(), 1);
        // Syncing an archive is a no-op (nothing to connect to).
        e.sync_account(&b.id).await.unwrap();
    }
}
