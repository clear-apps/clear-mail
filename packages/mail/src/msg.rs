//! Outlook item files (MS-OXMSG): `.msg` messages and `.oft` templates. Both are a compound file
//! (OLE2) holding MAPI properties. Reading turns them into the same property bags as the PST
//! reader, so `pff::to_eml` builds the MIME message; writing produces a Unicode .msg/.oft that
//! Outlook opens (a new, unsent item: subject, recipients, HTML + text body, attachments).
use std::collections::HashMap;
use std::io::{Cursor, Read, Write};

use crate::error::{MailError, Result};
use crate::pff::{self, Message, Val};

fn err(e: impl std::fmt::Display) -> MailError {
    MailError::Other(format!("Outlook item file: {e}"))
}

const PROPS: &str = "__properties_version1.0";

fn utf16(b: &[u8]) -> String {
    let u: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    String::from_utf16_lossy(&u).trim_end_matches('\0').to_string()
}

/// FILETIME (100 ns since 1601) → unix seconds.
fn filetime(v: i64) -> i64 {
    v / 10_000_000 - 11_644_473_600
}

type Cfb<'a> = cfb::CompoundFile<Cursor<&'a [u8]>>;

fn read_stream(cf: &mut Cfb, path: &str) -> Option<Vec<u8>> {
    let mut s = cf.open_stream(path).ok()?;
    let mut v = vec![];
    s.read_to_end(&mut v).ok()?;
    Some(v)
}

/// The property bag of one storage: fixed-size values from the properties stream, variable-size
/// ones (strings, binary) from their own `__substg1.0_TTTTYYYY` streams. `header` is the size of
/// the properties stream header: 32 for the top-level message, 24 for embedded, 8 otherwise.
fn props_of(cf: &mut Cfb, dir: &str, header: usize) -> HashMap<u16, Val> {
    let mut out = HashMap::new();
    let table = read_stream(cf, &format!("{dir}/{PROPS}")).unwrap_or_default();
    for e in table.get(header..).unwrap_or_default().chunks_exact(16) {
        let tag = u32::from_le_bytes([e[0], e[1], e[2], e[3]]);
        let (id, ty) = ((tag >> 16) as u16, (tag & 0xFFFF) as u16);
        let v = &e[8..16];
        let val = match ty {
            0x0002 => Val::Int(i16::from_le_bytes([v[0], v[1]]) as i64),
            0x0003 => Val::Int(i32::from_le_bytes([v[0], v[1], v[2], v[3]]) as i64),
            0x000B => Val::Bool(v[0] != 0),
            0x0014 => Val::Int(i64::from_le_bytes(v.try_into().unwrap())),
            0x0040 => Val::Time(filetime(i64::from_le_bytes(v.try_into().unwrap()))),
            0x001F | 0x001E | 0x0102 => {
                let Some(data) = read_stream(cf, &format!("{dir}/__substg1.0_{id:04X}{ty:04X}")) else { continue };
                match ty {
                    0x001F => Val::Str(utf16(&data)),
                    0x001E => Val::Str(String::from_utf8_lossy(&data).trim_end_matches('\0').to_string()),
                    _ => Val::Bin(data),
                }
            }
            _ => Val::Other,
        };
        out.insert(id, val);
    }
    out
}

fn children(cf: &Cfb, dir: &str, prefix: &str) -> Vec<String> {
    let mut v: Vec<String> = cf
        .read_storage(if dir.is_empty() { "/" } else { dir })
        .map(|it| it.filter(|e| e.is_storage() && e.name().starts_with(prefix)).map(|e| format!("{dir}/{}", e.name())).collect())
        .unwrap_or_default();
    v.sort();
    v
}

fn read_message(cf: &mut Cfb, dir: &str, header: usize) -> Message {
    let props = props_of(cf, dir, header);
    let recipients = children(cf, dir, "__recip_version1.0_").iter().map(|r| props_of(cf, r, 8)).collect();
    let mut attachments = vec![];
    for a in children(cf, dir, "__attach_version1.0_") {
        let p = props_of(cf, &a, 8);
        let mut data = match p.get(&0x3701) {
            Some(Val::Bin(b)) => Some(b.clone()),
            _ => None,
        };
        // An attached Outlook item (PR_ATTACH_DATA_OBJ): carry it as a .eml attachment.
        if data.is_none() && cf.is_storage(format!("{a}/__substg1.0_3701000D")) {
            let inner = read_message(cf, &format!("{a}/__substg1.0_3701000D"), 24);
            data = Some(pff::to_eml(&inner));
        }
        attachments.push((p, data));
    }
    Message { folder: String::new(), props, recipients, attachments }
}

/// Read a .msg / .oft file.
pub fn read(data: &[u8]) -> Result<Message> {
    let mut cf = cfb::CompoundFile::open(Cursor::new(data)).map_err(|_| err("not an Outlook .msg/.oft file"))?;
    if !cf.is_stream(format!("/{PROPS}")) {
        return Err(err("not an Outlook .msg/.oft file"));
    }
    Ok(read_message(&mut cf, "", 32))
}

/// A .msg / .oft file as an RFC 5322 message.
pub fn to_eml(data: &[u8]) -> Result<Vec<u8>> {
    Ok(pff::to_eml(&read(data)?))
}

// ── writing ─────────────────────────────────────────────────────────────────

/// What a written item contains.
#[derive(Debug, Clone, Default)]
pub struct Item {
    pub subject: String,
    pub html: String,
    pub text: String,
    /// (display name, address, 1 = To · 2 = Cc · 3 = Bcc)
    pub recipients: Vec<(String, String, i32)>,
    /// (file name, MIME type, bytes)
    pub attachments: Vec<(String, String, Vec<u8>)>,
}

enum W {
    I32(i32),
    Bool(bool),
    Str(String),
    Bin(Vec<u8>),
}

fn write_props(cf: &mut cfb::CompoundFile<Cursor<Vec<u8>>>, dir: &str, header: Vec<u8>, props: &[(u16, W)]) -> Result<()> {
    let mut table = header;
    for (id, v) in props {
        let (ty, inline): (u16, [u8; 8]) = match v {
            W::I32(x) => (0x0003, { let mut b = [0u8; 8]; b[..4].copy_from_slice(&x.to_le_bytes()); b }),
            W::Bool(x) => (0x000B, { let mut b = [0u8; 8]; b[0] = *x as u8; b }),
            W::Str(s) => {
                let data: Vec<u8> = s.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
                let mut st = cf.create_stream(format!("{dir}/__substg1.0_{id:04X}001F")).map_err(err)?;
                st.write_all(&data).map_err(err)?;
                // Unicode sizes count the terminating NUL (MS-OXMSG 2.4.2.2).
                (0x001F, { let mut b = [0u8; 8]; b[..4].copy_from_slice(&((data.len() + 2) as u32).to_le_bytes()); b })
            }
            W::Bin(d) => {
                let mut st = cf.create_stream(format!("{dir}/__substg1.0_{id:04X}0102")).map_err(err)?;
                st.write_all(d).map_err(err)?;
                (0x0102, { let mut b = [0u8; 8]; b[..4].copy_from_slice(&(d.len() as u32).to_le_bytes()); b })
            }
        };
        let tag = ((*id as u32) << 16) | ty as u32;
        table.extend_from_slice(&tag.to_le_bytes());
        table.extend_from_slice(&6u32.to_le_bytes()); // PROPATTR_READABLE | PROPATTR_WRITABLE
        table.extend_from_slice(&inline);
    }
    let mut st = cf.create_stream(format!("{dir}/{PROPS}")).map_err(err)?;
    st.write_all(&table).map_err(err)?;
    Ok(())
}

/// A new, unsent Outlook item (.oft template or .msg draft).
pub fn write(item: &Item) -> Result<Vec<u8>> {
    let mut cf = cfb::CompoundFile::create(Cursor::new(Vec::new())).map_err(err)?;
    // Named-property mapping (empty: no named properties are used, but Outlook expects the streams).
    cf.create_storage("/__nameid_version1.0").map_err(err)?;
    for s in ["00020102", "00030102", "00040102"] {
        cf.create_stream(format!("/__nameid_version1.0/__substg1.0_{s}")).map_err(err)?;
    }
    for (i, (name, email, kind)) in item.recipients.iter().enumerate() {
        let dir = format!("/__recip_version1.0_#{i:08X}");
        cf.create_storage(&dir).map_err(err)?;
        let shown = if name.is_empty() { email.clone() } else { name.clone() };
        write_props(&mut cf, &dir, vec![0; 8], &[
            (0x3000, W::I32(i as i32)),            // PR_ROWID
            (0x0C15, W::I32(*kind)),               // PR_RECIPIENT_TYPE
            (0x0FFE, W::I32(6)),                   // PR_OBJECT_TYPE: mail user
            (0x3900, W::I32(0)),                   // PR_DISPLAY_TYPE: mail user
            (0x3001, W::Str(shown.clone())),       // PR_DISPLAY_NAME
            (0x3002, W::Str("SMTP".into())),       // PR_ADDRTYPE
            (0x3003, W::Str(email.clone())),       // PR_EMAIL_ADDRESS
            (0x39FE, W::Str(email.clone())),       // PR_SMTP_ADDRESS
            (0x5FF6, W::Str(shown)),               // PR_RECIPIENT_DISPLAY_NAME
        ])?;
    }
    for (i, (name, mime, data)) in item.attachments.iter().enumerate() {
        let dir = format!("/__attach_version1.0_#{i:08X}");
        cf.create_storage(&dir).map_err(err)?;
        write_props(&mut cf, &dir, vec![0; 8], &[
            (0x0E21, W::I32(i as i32)),            // PR_ATTACH_NUM
            (0x3705, W::I32(1)),                   // PR_ATTACH_METHOD: by value
            (0x0FFE, W::I32(7)),                   // PR_OBJECT_TYPE: attachment
            (0x3704, W::Str(name.clone())),        // PR_ATTACH_FILENAME
            (0x3707, W::Str(name.clone())),        // PR_ATTACH_LONG_FILENAME
            (0x3001, W::Str(name.clone())),        // PR_DISPLAY_NAME
            (0x370E, W::Str(mime.clone())),        // PR_ATTACH_MIME_TAG
            (0x3701, W::Bin(data.clone())),        // PR_ATTACH_DATA_BIN
        ])?;
    }
    let n_r = item.recipients.len() as u32;
    let n_a = item.attachments.len() as u32;
    let mut header = vec![0u8; 8];
    for v in [n_r, n_a, n_r, n_a] {
        header.extend_from_slice(&v.to_le_bytes()); // next recipient id, next attachment id, counts
    }
    header.extend_from_slice(&[0u8; 8]);
    let mut props = vec![
        (0x001A, W::Str("IPM.Note".into())),        // PR_MESSAGE_CLASS
        (0x0037, W::Str(item.subject.clone())),     // PR_SUBJECT
        (0x0E1D, W::Str(item.subject.clone())),     // PR_NORMALIZED_SUBJECT
        (0x0070, W::Str(item.subject.clone())),     // PR_CONVERSATION_TOPIC
        (0x0E07, W::I32(0x08 | if n_a > 0 { 0x10 } else { 0 })), // PR_MESSAGE_FLAGS: unsent (+ has attachments)
        (0x340D, W::I32(0x0004_0000)),              // PR_STORE_SUPPORT_MASK: Unicode
        (0x3FDE, W::I32(65001)),                    // PR_INTERNET_CPID: UTF-8
        (0x3FF1, W::I32(1033)),                     // PR_MESSAGE_LOCALE_ID
        (0x0E1B, W::Bool(n_a > 0)),                 // PR_HASATTACH
        (0x1000, W::Str(item.text.clone())),        // PR_BODY
    ];
    if !item.html.is_empty() {
        // Outlook reads the formatted body from PR_RTF_COMPRESSED with the HTML embedded in it.
        props.push((0x1009, W::Bin(rtf_uncompressed(&html_in_rtf(&item.html))))); // PR_RTF_COMPRESSED
        props.push((0x1013, W::Bin(item.html.as_bytes().to_vec()))); // PR_HTML
        props.push((0x1016, W::I32(3)));                               // PR_NATIVE_BODY_INFO: HTML
        props.push((0x0E1F, W::Bool(true)));                           // PR_RTF_IN_SYNC
    }
    let to: Vec<&str> = item.recipients.iter().filter(|r| r.2 == 1).map(|r| r.1.as_str()).collect();
    let cc: Vec<&str> = item.recipients.iter().filter(|r| r.2 == 2).map(|r| r.1.as_str()).collect();
    props.push((0x0E04, W::Str(to.join("; ")))); // PR_DISPLAY_TO
    props.push((0x0E03, W::Str(cc.join("; ")))); // PR_DISPLAY_CC
    write_props(&mut cf, "", header, &props)?;
    cf.flush().map_err(err)?;
    Ok(cf.into_inner().into_inner())
}

/// HTML encapsulated in RTF (MS-OXRTFEX, `\fromhtml1`). Non-ASCII becomes HTML character
/// references, so the RTF is plain ASCII and no code page is involved.
fn html_in_rtf(html: &str) -> String {
    let mut body = String::new();
    for c in html.chars() {
        match c {
            '\\' | '{' | '}' => {
                body.push('\\');
                body.push(c);
            }
            '\r' => {}
            '\n' => body.push_str("\\par\r\n"),
            c if c.is_ascii() => body.push(c),
            c => body.push_str(&format!("&#{};", c as u32)),
        }
    }
    format!("{{\\rtf1\\ansi\\ansicpg1252\\fromhtml1 \\deff0{{\\fonttbl{{\\f0\\fswiss Arial;}}}}\r\n{{\\*\\htmltag64 {body}}}}}")
}

/// PR_RTF_COMPRESSED in its uncompressed form (MS-OXRTFCP 2.1.3.1: COMPTYPE "MELA", CRC 0).
fn rtf_uncompressed(rtf: &str) -> Vec<u8> {
    let raw = rtf.as_bytes();
    let mut out = Vec::with_capacity(raw.len() + 16);
    out.extend_from_slice(&((raw.len() + 12) as u32).to_le_bytes());
    out.extend_from_slice(&(raw.len() as u32).to_le_bytes());
    out.extend_from_slice(&0x414C_454Du32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(raw);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_then_read_round_trip() {
        let item = Item {
            subject: "Ofertă Clear Mail – șablon".into(),
            html: "<p>Bună ziua, <b>{{nume}}</b>!</p>".into(),
            text: "Bună ziua, {{nume}}!".into(),
            recipients: vec![("Ioana Marin".into(), "ioana@firma.ro".into(), 1), (String::new(), "radu@firma.ro".into(), 2)],
            attachments: vec![("Condiții.pdf".into(), "application/pdf".into(), b"%PDF-1.4 test".to_vec())],
        };
        let bytes = write(&item).unwrap();
        let m = read(&bytes).unwrap();
        assert_eq!(m.props.get(&0x0037).and_then(Val::str).unwrap(), "Ofertă Clear Mail – șablon");
        assert_eq!(m.recipients.len(), 2);
        assert_eq!(m.attachments.len(), 1);
        assert_eq!(m.attachments[0].1.as_deref(), Some(&b"%PDF-1.4 test"[..]));
        let eml = to_eml(&bytes).unwrap();
        let p = crate::parse::parse(&eml).unwrap();
        assert_eq!(p.subject, "Ofertă Clear Mail – șablon");
        assert_eq!(p.to[0].email, "ioana@firma.ro");
        assert_eq!(p.cc[0].email, "radu@firma.ro");
        let b = crate::parse::body(&eml).unwrap();
        assert!(b.html.unwrap().contains("nume"));
        // The RTF copy de-encapsulates back to the same HTML.
        let rtf = compressed_rtf::decompress_rtf(&rtf_uncompressed(&html_in_rtf(&item.html))).unwrap();
        let (h, _) = pff::rtf_body(rtf.as_bytes());
        assert!(h.unwrap().contains("<b>{{nume}}</b>"));
        assert_eq!(b.attachments[0].name, "Condiții.pdf");
    }

    #[test]
    fn rejects_other_files() {
        assert!(read(b"not a compound file").is_err());
    }
}

#[cfg(test)]
mod outlook_tests {
    /// Interop with real Outlook files: CLEAR_MSG_INTEROP=<dir> cargo test msg_interop -- --ignored
    /// Reads ol.msg / ol.oft written by Outlook; writes rk.oft for Outlook to open.
    #[test]
    #[ignore]
    fn msg_interop() {
        let dir = std::path::PathBuf::from(std::env::var("CLEAR_MSG_INTEROP").unwrap());
        for f in ["ol.msg", "ol.oft"] {
            let eml = super::to_eml(&std::fs::read(dir.join(f)).unwrap()).unwrap();
            let p = crate::parse::parse(&eml).unwrap();
            let b = crate::parse::body(&eml).unwrap();
            eprintln!("{f}: subject={:?} to={:?} atts={:?}", p.subject, p.to, b.attachments.iter().map(|a| &a.name).collect::<Vec<_>>());
            assert_eq!(p.subject, "Clear Mail interop șablon");
            assert!(p.to.iter().any(|a| a.email == "ioana@firma.ro"), "{:?}", p.to);
            assert!(b.html.as_deref().unwrap_or("").contains("Bună ziua") || b.text.as_deref().unwrap_or("").contains("Bună ziua"));
            assert!(b.attachments.iter().any(|a| a.name == "nota.txt"));
        }
        let item = super::Item {
            subject: "Clear Mail → Outlook șablon".into(),
            html: "<html><body><p>Salut din <b>Clear Mail</b>, ă î ș ț</p></body></html>".into(),
            text: "Salut din Clear Mail, ă î ș ț".into(),
            recipients: vec![("Ioana Marin".into(), "ioana@firma.ro".into(), 1), ("".into(), "radu@firma.ro".into(), 2)],
            attachments: vec![("oferta.txt".into(), "text/plain".into(), b"Oferta Clear Mail".to_vec())],
        };
        std::fs::write(dir.join("rk.oft"), super::write(&item).unwrap()).unwrap();
    }
}
