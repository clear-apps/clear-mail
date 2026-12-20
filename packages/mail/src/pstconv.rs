//! Outlook .pst/.ost → RFC 5322 (.eml) conversion, read-only, fully offline
//! (outlook-pst, MIT, implements the public MS-PST specification).
use std::path::Path;
use std::rc::Rc;

use outlook_pst::ltp::prop_context::PropertyValue;
use outlook_pst::messaging::attachment::{AnsiAttachment, Attachment, AttachmentData, UnicodeAttachment};
use outlook_pst::messaging::folder::Folder;
use outlook_pst::messaging::message::{AnsiMessage, Message, UnicodeMessage};
use outlook_pst::messaging::store::{AnsiStore, Store, UnicodeStore};
use outlook_pst::ndb::node_id::NodeId;
use outlook_pst::{AnsiPstFile, UnicodePstFile};

/// One converted message: folder path inside the PST ("Inbox/Clients") and the .eml bytes.
pub struct PstItem {
    pub folder: String,
    pub eml: Vec<u8>,
}

fn s(v: Option<&PropertyValue>) -> Option<String> {
    match v? {
        PropertyValue::String8(x) => Some(x.to_string()),
        PropertyValue::Unicode(x) => Some(x.to_string()),
        _ => None,
    }
    .map(|x| x.trim_end_matches('\0').to_string())
    .filter(|x| !x.is_empty())
}

fn time(v: Option<&PropertyValue>) -> Option<i64> {
    match v? {
        // FILETIME: 100 ns ticks since 1601-01-01.
        PropertyValue::Time(t) => Some(t / 10_000_000 - 11_644_473_600),
        _ => None,
    }
}

fn bin(v: Option<&PropertyValue>) -> Option<Vec<u8>> {
    match v? {
        PropertyValue::Binary(b) => Some(b.buffer().to_vec()),
        _ => None,
    }
}

fn b64_lines(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len() * 4 / 3 + data.len() / 57 * 2 + 4);
    for line in data.chunks(57) {
        for c in line.chunks(3) {
            let b = [c[0], *c.get(1).unwrap_or(&0), *c.get(2).unwrap_or(&0)];
            let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
            out.push(T[(n >> 18) as usize & 63] as char);
            out.push(T[(n >> 12) as usize & 63] as char);
            out.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
            out.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
        }
        out.push_str("\r\n");
    }
    out
}

/// RFC 2047 encoded-word for non-ASCII header values.
fn hdr(v: &str) -> String {
    if v.is_ascii() {
        v.replace(['\r', '\n'], " ")
    } else {
        format!("=?UTF-8?B?{}?=", b64_lines(v.as_bytes()).replace("\r\n", ""))
    }
}

struct Att {
    name: String,
    mime: String,
    data: Vec<u8>,
}

/// Build a MIME message from MAPI properties. Original Internet headers are reused when Outlook kept them.
fn build_eml(props: &dyn Fn(u16) -> Option<PropertyValue>, atts: Vec<Att>) -> Vec<u8> {
    let p = |id: u16| props(id);
    let mut out = String::new();
    let transport = s(p(0x007D).as_ref());
    let mut have = std::collections::HashSet::new();
    if let Some(t) = &transport {
        // Keep the original headers (From, To, Date, Message-ID, Received…) but not the MIME structure.
        let mut skip = false;
        for line in t.replace("\r\n", "\n").lines() {
            if line.is_empty() {
                break;
            }
            if line.starts_with(' ') || line.starts_with('\t') {
                if !skip {
                    out.push_str(line);
                    out.push_str("\r\n");
                }
                continue;
            }
            let name = line.split(':').next().unwrap_or("").to_ascii_lowercase();
            skip = matches!(name.as_str(), "content-type" | "content-transfer-encoding" | "mime-version" | "content-disposition");
            if !skip {
                have.insert(name);
                out.push_str(line);
                out.push_str("\r\n");
            }
        }
    }
    if !have.contains("from") {
        let name = s(p(0x0C1A).as_ref()).unwrap_or_default();
        let email = s(p(0x5D01).as_ref()).or_else(|| s(p(0x0C1F).as_ref()).filter(|e| e.contains('@'))).unwrap_or_else(|| "unknown@localhost".into());
        out.push_str(&format!("From: {} <{}>\r\n", hdr(&name), email));
    }
    if !have.contains("to") {
        if let Some(to) = s(p(0x0E04).as_ref()) {
            out.push_str(&format!("To: {}\r\n", hdr(&to)));
        }
    }
    if !have.contains("cc") {
        if let Some(cc) = s(p(0x0E03).as_ref()) {
            out.push_str(&format!("Cc: {}\r\n", hdr(&cc)));
        }
    }
    if !have.contains("subject") {
        out.push_str(&format!("Subject: {}\r\n", hdr(&s(p(0x0037).as_ref()).unwrap_or_default())));
    }
    if !have.contains("date") {
        let t = time(p(0x0039).as_ref()).or_else(|| time(p(0x0E06).as_ref())).unwrap_or(0);
        if let Some(d) = chrono::DateTime::from_timestamp(t, 0) {
            out.push_str(&format!("Date: {}\r\n", d.to_rfc2822()));
        }
    }
    if !have.contains("message-id") {
        if let Some(id) = s(p(0x1035).as_ref()) {
            out.push_str(&format!("Message-ID: {id}\r\n"));
        }
    }
    let text = s(p(0x1000).as_ref());
    let html = match p(0x1013) {
        Some(PropertyValue::Binary(b)) => {
            let bytes = b.buffer();
            Some(String::from_utf8(bytes.to_vec()).unwrap_or_else(|_| bytes.iter().map(|&c| c as char).collect()))
        }
        other => s(other.as_ref()),
    };
    out.push_str("MIME-Version: 1.0\r\n");
    let boundary = format!("clear-{}", uuid::Uuid::new_v4().simple());
    let alt = format!("{boundary}-alt");
    let part = |ct: &str, body: &str| format!("Content-Type: {ct}; charset=utf-8\r\nContent-Transfer-Encoding: base64\r\n\r\n{}", b64_lines(body.as_bytes()));
    let body = match (&text, &html) {
        (Some(t), Some(h)) => format!("Content-Type: multipart/alternative; boundary=\"{alt}\"\r\n\r\n--{alt}\r\n{}--{alt}\r\n{}--{alt}--\r\n", part("text/plain", t), part("text/html", h)),
        (None, Some(h)) => part("text/html", h),
        (Some(t), None) => part("text/plain", t),
        (None, None) => part("text/plain", ""),
    };
    if atts.is_empty() {
        out.push_str(&body);
    } else {
        out.push_str(&format!("Content-Type: multipart/mixed; boundary=\"{boundary}\"\r\n\r\n--{boundary}\r\n{body}"));
        for a in atts {
            out.push_str(&format!(
                "--{boundary}\r\nContent-Type: {}; name=\"{}\"\r\nContent-Disposition: attachment; filename=\"{}\"\r\nContent-Transfer-Encoding: base64\r\n\r\n{}",
                a.mime,
                hdr(&a.name).replace('"', "'"),
                hdr(&a.name).replace('"', "'"),
                b64_lines(&a.data)
            ));
        }
        out.push_str(&format!("--{boundary}--\r\n"));
    }
    out.into_bytes()
}

macro_rules! walk_impl {
    ($fn:ident, $file:ty, $store:ty, $msg:ty, $att:ty) => {
        fn $fn(path: &Path, sink: &mut dyn FnMut(PstItem) -> bool) -> std::io::Result<usize> {
            let store: Rc<$store> = <$store>::read(Rc::new(<$file>::open(path)?))?;
            let root_id = store.properties().ipm_sub_tree_entry_id()?;
            let root = store.open_folder(&root_id)?;
            let mut count = 0;
            let mut stack: Vec<(Rc<dyn Folder>, String)> = vec![(root, String::new())];
            while let Some((folder, prefix)) = stack.pop() {
                if let Some(h) = folder.hierarchy_table() {
                    for row in h.rows_matrix() {
                        let node = NodeId::from(u32::from(row.id()));
                        let Ok(eid) = store.properties().make_entry_id(node) else { continue };
                        let Ok(sub) = store.open_folder(&eid) else { continue };
                        let name = sub.properties().display_name().unwrap_or_else(|_| "Folder".into());
                        let p = if prefix.is_empty() { name } else { format!("{prefix}/{name}") };
                        stack.push((sub, p));
                    }
                }
                let Some(contents) = folder.contents_table() else { continue };
                for row in contents.rows_matrix() {
                    let node = NodeId::from(u32::from(row.id()));
                    let Ok(eid) = store.properties().make_entry_id(node) else { continue };
                    let Ok(msg) = <$msg>::read(store.clone(), &eid, None) else { continue };
                    // Mail only (IPM.Note…); calendar/contacts items in PSTs are skipped here.
                    let class = s(msg.properties().get(0x001A)).unwrap_or_else(|| "IPM.Note".into());
                    if !class.to_ascii_uppercase().starts_with("IPM.NOTE") && !class.to_ascii_uppercase().starts_with("REPORT") {
                        continue;
                    }
                    let mut atts = vec![];
                    if let Some(at) = msg.attachment_table() {
                        for arow in at.rows_matrix() {
                            let sub = NodeId::from(u32::from(arow.id()));
                            let Ok(a) = <$att>::read(msg.clone(), sub, None) else { continue };
                            let ap = a.properties();
                            let name = s(ap.get(0x3707)).or_else(|| s(ap.get(0x3704))).unwrap_or_else(|| "attachment".into());
                            let mime = s(ap.get(0x370E)).unwrap_or_else(|| crate::smtp::mime_for(&name).to_string());
                            let data = match a.data() {
                                Some(AttachmentData::Binary(b)) => b.buffer().to_vec(),
                                _ => bin(ap.get(0x3701)).unwrap_or_default(),
                            };
                            if !data.is_empty() {
                                atts.push(Att { name, mime, data });
                            }
                        }
                    }
                    let props = msg.properties();
                    let eml = build_eml(&|id| props.get(id).cloned(), atts);
                    count += 1;
                    if !sink(PstItem { folder: prefix.clone(), eml }) {
                        return Ok(count);
                    }
                }
            }
            Ok(count)
        }
    };
}

walk_impl!(walk_unicode, UnicodePstFile, UnicodeStore, UnicodeMessage, UnicodeAttachment);
walk_impl!(walk_ansi, AnsiPstFile, AnsiStore, AnsiMessage, AnsiAttachment);

/// Convert every mail item; `sink` returns false to stop early. Returns how many were converted.
pub fn convert(path: &Path, sink: &mut dyn FnMut(PstItem) -> bool) -> std::io::Result<usize> {
    match walk_unicode(path, sink) {
        Ok(n) => Ok(n),
        Err(_) => walk_ansi(path, sink),
    }
}

#[cfg(test)]
mod tests {
    /// CLEAR_PST=<file> cargo test --release --lib diagnose -- --ignored --nocapture
    #[test]
    #[ignore]
    fn diagnose() {
        use super::*;
        let path = std::env::var("CLEAR_PST").unwrap();
        let store = UnicodeStore::read(Rc::new(UnicodePstFile::open(std::path::Path::new(&path)).unwrap())).unwrap();
        let root_id = store.properties().ipm_sub_tree_entry_id().unwrap();
        let root = store.open_folder(&root_id).unwrap();
        let mut stack = vec![(root, String::new())];
        while let Some((f, path)) = stack.pop() {
            let n = f.contents_table().map(|c| c.rows_matrix().count());
            eprintln!("{path}: contents {n:?}");
            if let Some(c) = f.contents_table() {
                if let Some(row) = c.rows_matrix().next() {
                    let node = NodeId::from(u32::from(row.id()));
                    let eid = store.properties().make_entry_id(node).unwrap();
                    match UnicodeMessage::read(store.clone(), &eid, None) { Ok(_) => eprintln!("   first message opens"), Err(e) => eprintln!("   first message: {e:?}") }
                }
            }
            let Some(h) = f.hierarchy_table() else { eprintln!("   no hierarchy table"); continue };
            for row in h.rows_matrix() {
                let node = NodeId::from(u32::from(row.id()));
                let eid = store.properties().make_entry_id(node).unwrap();
                match store.open_folder(&eid) {
                    Ok(sub) => { let name = sub.properties().display_name().unwrap_or_default(); stack.push((sub, format!("{path}/{name}"))); }
                    Err(e) => eprintln!("   sub-folder {node:?}: {e:?}"),
                }
            }
        }
    }

    #[test]
    fn opens_a_real_pst() {
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/Empty.pst");
        let n = super::convert(&p, &mut |_| true).expect("Empty.pst opens");
        assert_eq!(n, 0);
    }

    #[test]
    fn mime_from_props() {
        use outlook_pst::ltp::prop_context::PropertyValue;
        let eml = super::build_eml(&|id| match id {
            0x0037 | 0x0C1A | 0x5D01 => None,
            0x0E06 => Some(PropertyValue::Time((1_794_938_400 + 11_644_473_600) * 10_000_000)),
            _ => None,
        }, vec![super::Att { name: "oferta.pdf".into(), mime: "application/pdf".into(), data: b"Hello".to_vec() }]);
        let p = crate::parse::parse(&eml).unwrap();
        assert_eq!(p.date, 1_794_938_400);
        assert!(p.has_attachments);
        let b = crate::parse::body(&eml).unwrap();
        assert_eq!(b.attachments[0].name, "oferta.pdf");
    }
}
