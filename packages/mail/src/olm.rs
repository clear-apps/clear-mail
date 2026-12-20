//! Outlook for Mac archives (.olm). An .olm is a ZIP: each message is an XML file under
//! `Accounts/<account>/com.microsoft.__Messages/<Folder…>/message_*.xml`, attachments are separate
//! entries the XML points to (`OPFAttachmentURL`). Each message is mapped onto the same MAPI-style
//! property bag as the PST reader, so `pff::to_eml` builds the MIME message.
use std::collections::HashMap;
use std::io::{Read, Seek};
use std::path::Path;

use quick_xml::events::Event;

use crate::pff::{self, Message, Val};

/// Fields of one `<email>` element.
#[derive(Debug, Default)]
struct OlmMail {
    subject: String,
    message_id: String,
    sent: String,
    received: String,
    from: Vec<(String, String)>,
    to: Vec<(String, String)>,
    cc: Vec<(String, String)>,
    bcc: Vec<(String, String)>,
    text: String,
    html: String,
    /// (name, content type, zip path)
    attachments: Vec<(String, String, String)>,
}

fn attr(e: &quick_xml::events::BytesStart, name: &str) -> Option<String> {
    e.attributes().flatten().find(|a| a.key.as_ref() == name.as_bytes()).and_then(|a| a.unescape_value().ok()).map(|v| v.to_string())
}

/// Parse a message XML file (one or more `<email>` elements).
fn parse_xml(xml: &str) -> Vec<OlmMail> {
    let mut out = vec![];
    let mut r = quick_xml::Reader::from_str(xml);
    let mut cur: Option<OlmMail> = None;
    let mut field = String::new();
    let mut text = String::new();
    // Which address list an <emailAddress> belongs to.
    let mut list = String::new();
    loop {
        match r.read_event() {
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) => {
                let name = String::from_utf8_lossy(e.local_name().as_ref()).to_string();
                match name.as_str() {
                    "email" => cur = Some(OlmMail::default()),
                    "OPFMessageCopyFromAddresses" | "OPFMessageCopySenderAddress" | "OPFMessageCopyToAddresses" | "OPFMessageCopyCCAddresses"
                    | "OPFMessageCopyBCCAddresses" => list = name.clone(),
                    "emailAddress" => {
                        if let Some(m) = cur.as_mut() {
                            let a = (attr(&e, "OPFContactEmailAddressName").unwrap_or_default(), attr(&e, "OPFContactEmailAddressAddress").unwrap_or_default());
                            match list.as_str() {
                                "OPFMessageCopyFromAddresses" | "OPFMessageCopySenderAddress" if m.from.is_empty() => m.from.push(a),
                                "OPFMessageCopyToAddresses" => m.to.push(a),
                                "OPFMessageCopyCCAddresses" => m.cc.push(a),
                                "OPFMessageCopyBCCAddresses" => m.bcc.push(a),
                                _ => {}
                            }
                        }
                    }
                    "messageAttachment" => {
                        if let Some(m) = cur.as_mut() {
                            let url = attr(&e, "OPFAttachmentURL").unwrap_or_default();
                            if !url.is_empty() {
                                m.attachments.push((
                                    attr(&e, "OPFAttachmentName").unwrap_or_else(|| "attachment".into()),
                                    attr(&e, "OPFAttachmentContentType").unwrap_or_default(),
                                    url,
                                ));
                            }
                        }
                    }
                    _ => {}
                }
                field = name;
                text.clear();
            }
            Ok(Event::Text(t)) => text.push_str(&crate::caldav::xml_text(&t)),
            Ok(Event::GeneralRef(r)) => text.push_str(&crate::caldav::xml_ref(&r)),
            Ok(Event::CData(t)) => text.push_str(&String::from_utf8_lossy(&t)),
            Ok(Event::End(e)) => {
                let name = String::from_utf8_lossy(e.local_name().as_ref()).to_string();
                if let Some(m) = cur.as_mut() {
                    let v = std::mem::take(&mut text);
                    match name.as_str() {
                        "OPFMessageCopySubject" => m.subject = v,
                        "OPFMessageCopyMessageID" => m.message_id = v,
                        "OPFMessageCopySentTime" => m.sent = v,
                        "OPFMessageCopyReceivedTime" => m.received = v,
                        "OPFMessageCopyBody" => m.text = v,
                        "OPFMessageCopyHTMLBody" => m.html = v,
                        _ => {}
                    }
                }
                if name == "email" {
                    if let Some(m) = cur.take() {
                        out.push(m);
                    }
                }
                if name.ends_with("Addresses") || name == "OPFMessageCopySenderAddress" {
                    list.clear();
                }
                field.clear();
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    out
}

/// OLM times look like `2024-03-05T09:41:00` (UTC) or with a zone / fraction.
fn time(s: &str) -> Option<i64> {
    let s = s.trim();
    chrono::DateTime::parse_from_rfc3339(s)
        .map(|d| d.timestamp())
        .ok()
        .or_else(|| chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S").ok().map(|d| d.and_utc().timestamp()))
        .or_else(|| chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S%.f").ok().map(|d| d.and_utc().timestamp()))
}

fn to_message(m: &OlmMail, folder: &str, attachment: &mut dyn FnMut(&str) -> Option<Vec<u8>>) -> Message {
    let mut props: HashMap<u16, Val> = HashMap::new();
    props.insert(0x0037, Val::Str(m.subject.clone()));
    if let Some((name, email)) = m.from.first() {
        props.insert(0x0C1A, Val::Str(name.clone()));
        props.insert(0x5D01, Val::Str(email.clone()));
    }
    if !m.text.is_empty() {
        props.insert(0x1000, Val::Str(m.text.clone()));
    }
    if !m.html.is_empty() {
        props.insert(0x1013, Val::Bin(m.html.clone().into_bytes()));
    }
    if let Some(t) = time(&m.sent).or_else(|| time(&m.received)) {
        props.insert(0x0039, Val::Time(t));
    }
    if !m.message_id.is_empty() {
        let id = m.message_id.trim();
        props.insert(0x1035, Val::Str(if id.starts_with('<') { id.to_string() } else { format!("<{id}>") }));
    }
    let mut recipients = vec![];
    for (kind, list) in [(1i64, &m.to), (2, &m.cc), (3, &m.bcc)] {
        for (name, email) in list {
            let mut r = HashMap::new();
            r.insert(0x0C15, Val::Int(kind));
            r.insert(0x3001, Val::Str(name.clone()));
            r.insert(0x39FE, Val::Str(email.clone()));
            recipients.push(r);
        }
    }
    let attachments = m
        .attachments
        .iter()
        .map(|(name, ct, url)| {
            let mut p = HashMap::new();
            p.insert(0x3707, Val::Str(name.clone()));
            if !ct.is_empty() {
                p.insert(0x370E, Val::Str(ct.clone()));
            }
            (p, attachment(url))
        })
        .collect();
    Message { folder: folder.into(), props, recipients, attachments }
}

/// Folder path of a message entry: the directories between `com.microsoft.__Messages/` and the file.
fn folder_of(entry: &str) -> Option<String> {
    let (_, rest) = entry.split_once("com.microsoft.__Messages/")?;
    let (dir, _) = rest.rsplit_once('/')?;
    Some(dir.to_string())
}

/// Every message in an .olm archive as (folder, .eml). Returns how many were converted.
pub fn convert_reader<R: Read + Seek>(r: R, sink: &mut dyn FnMut(String, Vec<u8>) -> bool) -> std::io::Result<usize> {
    let mut zip = zip::ZipArchive::new(r).map_err(|e| std::io::Error::other(format!("not an .olm archive: {e}")))?;
    let names: Vec<String> = zip.file_names().filter_map(|n| n.ok().map(|n| n.to_string())).collect();
    let mut n = 0;
    for name in names.iter().filter(|n| n.contains("com.microsoft.__Messages/") && n.ends_with(".xml")) {
        let Some(folder) = folder_of(name) else { continue };
        let mut xml = String::new();
        if zip.by_name(name).and_then(|mut f| f.read_to_string(&mut xml).map_err(Into::into)).is_err() {
            continue;
        }
        let account_root = name.split("com.microsoft.__Messages/").next().unwrap_or("").to_string();
        for m in parse_xml(&xml) {
            let mut get = |url: &str| -> Option<Vec<u8>> {
                // URLs are relative to the archive root or to the account folder.
                let candidates = [url.to_string(), format!("{account_root}{url}"), url.trim_start_matches('/').to_string()];
                for c in candidates {
                    if let Ok(mut f) = zip.by_name(&c) {
                        let mut v = vec![];
                        if f.read_to_end(&mut v).is_ok() {
                            return Some(v);
                        }
                    }
                }
                None
            };
            let eml = pff::to_eml(&to_message(&m, &folder, &mut get));
            n += 1;
            if !sink(folder.clone(), eml) {
                return Ok(n);
            }
        }
    }
    Ok(n)
}

pub fn convert(path: &Path, sink: &mut dyn FnMut(String, Vec<u8>) -> bool) -> std::io::Result<usize> {
    convert_reader(std::fs::File::open(path)?, sink)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    const XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<emails><email>
  <OPFMessageCopySubject>Bugetul Q4 &amp; oferta</OPFMessageCopySubject>
  <OPFMessageCopyMessageID>abc123@firma.ro</OPFMessageCopyMessageID>
  <OPFMessageCopySentTime>2026-03-05T09:41:00</OPFMessageCopySentTime>
  <OPFMessageCopyFromAddresses><emailAddress OPFContactEmailAddressAddress="ioana@firma.ro" OPFContactEmailAddressName="Ioana Marin"/></OPFMessageCopyFromAddresses>
  <OPFMessageCopyToAddresses><emailAddress OPFContactEmailAddressAddress="andrei@firma.ro" OPFContactEmailAddressName="Andrei"/></OPFMessageCopyToAddresses>
  <OPFMessageCopyCCAddresses><emailAddress OPFContactEmailAddressAddress="radu@firma.ro" OPFContactEmailAddressName=""/></OPFMessageCopyCCAddresses>
  <OPFMessageCopyBody>Bună ziua, vezi atașamentul.</OPFMessageCopyBody>
  <OPFMessageCopyHTMLBody>&lt;p&gt;Bună ziua, &lt;b&gt;vezi&lt;/b&gt; atașamentul.&lt;/p&gt;</OPFMessageCopyHTMLBody>
  <OPFMessageCopyAttachmentList><messageAttachment OPFAttachmentName="buget.csv" OPFAttachmentContentType="text/csv" OPFAttachmentURL="com.microsoft.__Attachments/buget.csv"/></OPFMessageCopyAttachmentList>
</email></emails>"#;

    fn archive() -> Vec<u8> {
        let mut buf = std::io::Cursor::new(Vec::new());
        {
            let mut z = zip::ZipWriter::new(&mut buf);
            let o = zip::write::SimpleFileOptions::default();
            z.start_file("Accounts/andrei@firma.ro/com.microsoft.__Messages/Inbox/Clienți/message_00001.xml", o).unwrap();
            z.write_all(XML.as_bytes()).unwrap();
            z.start_file("Accounts/andrei@firma.ro/com.microsoft.__Attachments/buget.csv", o).unwrap();
            z.write_all(b"luna;suma\nianuarie;100\n").unwrap();
            z.finish().unwrap();
        }
        buf.into_inner()
    }

    #[test]
    fn converts_olm_messages() {
        let mut got = vec![];
        let n = convert_reader(std::io::Cursor::new(archive()), &mut |f, eml| {
            got.push((f, eml));
            true
        })
        .unwrap();
        assert_eq!(n, 1);
        let (folder, eml) = &got[0];
        assert_eq!(folder, "Inbox/Clienți");
        let p = crate::parse::parse(eml).unwrap();
        assert_eq!(p.subject, "Bugetul Q4 & oferta");
        assert_eq!(p.from.email, "ioana@firma.ro");
        assert_eq!(p.to[0].email, "andrei@firma.ro");
        assert_eq!(p.cc[0].email, "radu@firma.ro");
        assert_eq!(p.message_id.trim_matches(['<', '>']), "abc123@firma.ro");
        assert_eq!(p.date, chrono::NaiveDate::from_ymd_opt(2026, 3, 5).unwrap().and_hms_opt(9, 41, 0).unwrap().and_utc().timestamp());
        let b = crate::parse::body(eml).unwrap();
        assert!(b.html.unwrap().contains("<b>vezi</b>"));
        assert_eq!(b.attachments[0].name, "buget.csv");
        let (_, data) = crate::parse::attachment(eml, b.attachments[0].index).unwrap();
        assert_eq!(data, b"luna;suma\nianuarie;100\n");
    }
}
