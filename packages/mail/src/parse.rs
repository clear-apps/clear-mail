//! MIME parsing (mail-parser) and HTML sanitising (ammonia).
use std::collections::HashSet;

use mail_parser::{AddressList, MessageParser, PartKind};

use crate::model::{Address, AttachmentInfo};

pub struct Parsed {
    pub message_id: String,
    pub thread_id: String,
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
    pub subject: String,
    pub from: Address,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub reply_to: Vec<Address>,
    pub date: i64,
    pub preview: String,
    pub body_text: String,
    pub is_bulk: bool,
    pub has_attachments: bool,
    /// Contains an iCalendar invitation/reply/cancellation (text/calendar part or .ics attachment).
    pub has_invite: bool,
}

fn addrs(list: Option<AddressList>) -> Vec<Address> {
    list.map(|l| {
        l.mailboxes()
            .map(|m| Address {
                name: m.name().unwrap_or_default().trim().to_string(),
                email: m.address().unwrap_or_default().trim().to_string(),
            })
            .filter(|a| !a.email.is_empty())
            .collect()
    })
    .unwrap_or_default()
}

fn angle(id: &str) -> String {
    let id = id.trim();
    if id.starts_with('<') {
        id.to_string()
    } else {
        format!("<{id}>")
    }
}

/// Parse headers (and body when present) into the fields stored in the index.
pub fn parse(raw: &[u8]) -> Option<Parsed> {
    let msg = MessageParser::default().parse(raw)?;
    let message_id = msg.message_id().map(angle).unwrap_or_default();
    let references: Vec<String> = msg.references().map(|l| l.iter().map(angle).collect()).unwrap_or_default();
    let in_reply_to = msg.in_reply_to().and_then(|l| l.iter().next().map(angle));
    // Conversation key: the root of the References chain, else the parent, else ourselves.
    let thread_id = references.first().cloned().or_else(|| in_reply_to.clone()).unwrap_or_else(|| message_id.clone());

    let headers = msg.root().headers();
    let has = |name: &str| headers.get(name).is_some();
    let precedence = headers
        .get("Precedence")
        .map(|h| String::from_utf8_lossy(h.raw_value()).trim().to_ascii_lowercase())
        .unwrap_or_default();
    let from = addrs(msg.from()).into_iter().next().unwrap_or(Address { name: String::new(), email: String::new() });
    let noreply = from.email.to_ascii_lowercase();
    let is_bulk = has("List-Unsubscribe")
        || has("List-Id")
        || precedence == "bulk"
        || precedence == "list"
        || noreply.starts_with("noreply")
        || noreply.starts_with("no-reply")
        || noreply.starts_with("newsletter");

    let body_text = text_body(&msg);
    let preview = body_text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(180).collect();
    let has_attachments = msg.attachments().any(|p| !p.is_inline() && p.attachment_name().is_some());

    Some(Parsed {
        message_id,
        thread_id,
        in_reply_to,
        references,
        subject: msg.subject().unwrap_or_default().to_string(),
        from,
        to: addrs(msg.to()),
        cc: addrs(msg.cc()),
        reply_to: addrs(msg.reply_to()),
        date: msg.date().map(|d| d.to_timestamp()).unwrap_or(0),
        preview,
        body_text,
        is_bulk,
        has_attachments,
        has_invite: calendar_text(&msg).is_some(),
    })
}

fn is_calendar(p: &mail_parser::MessagePart) -> bool {
    p.is_content_type("text", "calendar")
        || p.is_content_type("application", "ics")
        || p.attachment_name().is_some_and(|n| n.to_ascii_lowercase().ends_with(".ics"))
}

fn calendar_text(msg: &mail_parser::Message) -> Option<String> {
    msg.parts().find(is_calendar).and_then(|p| p.text().map(|t| t.into_owned()).or_else(|| String::from_utf8(p.decoded().into_owned()).ok()))
}

/// The iCalendar payload of an invitation email, if any.
pub fn calendar_part(raw: &[u8]) -> Option<String> {
    let msg = MessageParser::default().parse(raw)?;
    calendar_text(&msg)
}

fn text_body(msg: &mail_parser::Message) -> String {
    // Skip text/calendar parts (invitations): they are shown as an RSVP card, not as body text.
    if let Some(t) = msg.text_body().filter(|p| !is_calendar(p) && !p.is_content_type("text", "html")).find_map(|p| p.text()) {
        if !t.trim().is_empty() {
            return t.into_owned();
        }
    }
    msg.body_html(0).map(|h| html_to_text(&h)).unwrap_or_default()
}

/// Rough HTML → text for previews and the search index.
pub fn html_to_text(html: &str) -> String {
    let cleaned = ammonia::Builder::empty().clean(html).to_string();
    let mut out = String::with_capacity(cleaned.len());
    let mut chars = cleaned.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '&' {
            let mut ent = String::new();
            while let Some(&n) = chars.peek() {
                chars.next();
                if n == ';' || ent.len() > 8 {
                    break;
                }
                ent.push(n);
            }
            out.push_str(match ent.as_str() {
                "amp" => "&",
                "lt" => "<",
                "gt" => ">",
                "quot" => "\"",
                "nbsp" | "#160" => " ",
                "#39" | "apos" => "'",
                _ => " ",
            });
        } else {
            out.push(c);
        }
    }
    out
}

/// Results of the receiving server's sender checks (RFC 8601 Authentication-Results).
#[derive(Debug, Clone, Default, serde::Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AuthResults {
    pub spf: String,
    pub dkim: String,
    pub dmarc: String,
}

impl AuthResults {
    /// Warn when DMARC failed, or when neither SPF nor DKIM passed while one of them failed.
    pub fn suspicious(&self) -> bool {
        self.dmarc == "fail" || ((self.spf == "fail" || self.spf == "softfail") && self.dkim != "pass") || (self.dkim == "fail" && self.spf != "pass")
    }
}

/// The first (topmost = our own server's) Authentication-Results header.
pub fn auth_results(raw: &[u8]) -> Option<AuthResults> {
    let msg = MessageParser::default().parse_headers(raw)?;
    let h = msg.root().headers().get("Authentication-Results")?;
    let v = String::from_utf8_lossy(h.raw_value()).to_ascii_lowercase().replace(['\r', '\n'], " ");
    let get = |k: &str| {
        v.split(';')
            .map(str::trim)
            .find_map(|part| part.strip_prefix(&format!("{k}=")))
            .map(|r| r.split_whitespace().next().unwrap_or("").to_string())
            .unwrap_or_else(|| "none".into())
    };
    Some(AuthResults { spf: get("spf"), dkim: get("dkim"), dmarc: get("dmarc") })
}

pub struct Body {
    pub html: Option<String>,
    pub text: Option<String>,
    pub has_remote_images: bool,
    pub attachments: Vec<AttachmentInfo>,
    /// Protected with Microsoft Purview / IRM (message.rpmsg): only Microsoft's service can open it.
    pub rights_protected: bool,
}

/// Microsoft IRM / Purview-protected mail: the real content is an encrypted `message.rpmsg`
/// attachment that only Microsoft's rights service can open (REQUIREMENTS M19, NEEDS-MS).
pub fn is_rights_protected(raw: &[u8], attachments: &[AttachmentInfo]) -> bool {
    let head_end = raw.windows(4).position(|w| w == b"



").unwrap_or(raw.len().min(16 * 1024));
    let head = String::from_utf8_lossy(&raw[..head_end]).to_ascii_lowercase();
    head.contains("content-class: rpmsg.message")
        || attachments.iter().any(|a| {
            let n = a.name.to_ascii_lowercase();
            let m = a.mime.to_ascii_lowercase();
            n.ends_with(".rpmsg") || m.contains("rpmsg")
        })
}

/// Full body for the reading pane: sanitised HTML with cid: images inlined, plus attachment list.
pub fn body(raw: &[u8]) -> Option<Body> {
    let msg = MessageParser::default().parse(raw)?;
    let mut cid_map = std::collections::HashMap::new();
    let mut attachments = vec![];
    for (index, part) in msg.attachments().enumerate() {
        let mime = part
            .content_type()
            .map(|ct| format!("{}/{}", ct.ctype(), ct.subtype().unwrap_or("octet-stream")))
            .unwrap_or_else(|| "application/octet-stream".into());
        if let (Some(cid), true) = (part.content_id(), mime.starts_with("image/")) {
            let data = base64(&part.decoded());
            cid_map.insert(cid.trim_matches(|c| c == '<' || c == '>').to_string(), format!("data:{mime};base64,{data}"));
            if part.is_inline() && part.attachment_name().is_none() {
                continue;
            }
        }
        if matches!(part.kind(), PartKind::Multipart) {
            continue;
        }
        attachments.push(AttachmentInfo {
            index,
            name: part.attachment_name().unwrap_or("attachment").to_string(),
            mime,
            size: part.decoded_len(),
        });
    }
    let text = msg.text_body().filter(|p| !is_calendar(p) && !p.is_content_type("text", "html")).find_map(|p| p.text()).map(|t| t.into_owned());
    let html = msg.body_html(0).map(|h| sanitize(&h, &cid_map));
    let has_remote_images = html.as_deref().map(has_remote_content).unwrap_or(false);
    let rights_protected = is_rights_protected(raw, &attachments);
    Some(Body { html, text, has_remote_images, attachments, rights_protected })
}

/// Raw bytes of attachment `index` (same order as `body().attachments` before filtering) + name.
pub fn attachment(raw: &[u8], index: usize) -> Option<(String, Vec<u8>)> {
    let msg = MessageParser::default().parse(raw)?;
    let part = msg.attachments().nth(index)?;
    Some((part.attachment_name().unwrap_or("attachment").to_string(), part.decoded().into_owned()))
}

fn has_remote_content(html: &str) -> bool {
    let l = html.to_ascii_lowercase();
    l.contains("src=\"http") || l.contains("src='http") || l.contains("url(http") || l.contains("url('http") || l.contains("url(\"http")
}

/// Strip scripts, event handlers, forms, iframes and other active content; keep layout and styles.
/// The UI renders the result in a sandboxed iframe with no script permission and a CSP that
/// blocks remote loads until the user clicks "Show images".
pub fn sanitize(html: &str, cid: &std::collections::HashMap<String, String>) -> String {
    let tags: HashSet<&str> = [
        "a", "abbr", "address", "b", "big", "blockquote", "br", "caption", "center", "cite", "code", "col", "colgroup", "dd",
        "del", "div", "dl", "dt", "em", "font", "h1", "h2", "h3", "h4", "h5", "h6", "hr", "i", "img", "ins", "kbd", "li",
        "mark", "ol", "p", "pre", "q", "s", "small", "span", "strike", "strong", "style", "sub", "sup", "table", "tbody",
        "td", "tfoot", "th", "thead", "tr", "tt", "u", "ul", "wbr", "section", "article", "header", "footer", "main",
        "figure", "figcaption", "picture", "source",
    ]
    .into_iter()
    .collect();
    let generic: HashSet<&str> = ["style", "class", "id", "align", "valign", "dir", "lang", "title", "width", "height",
        "bgcolor", "color", "border", "cellpadding", "cellspacing", "colspan", "rowspan", "face", "size", "background"]
        .into_iter()
        .collect();
    let mut clean_content = HashSet::new();
    clean_content.insert("script");
    clean_content.insert("noscript");
    clean_content.insert("title");
    let cid = cid.clone();
    ammonia::Builder::default()
        .tags(tags)
        .clean_content_tags(clean_content)
        .generic_attributes(generic)
        .add_tag_attributes("img", &["src", "alt", "srcset"])
        .add_tag_attributes("source", &["srcset", "media"])
        .add_tag_attributes("a", &["href", "name"])
        .url_schemes(["http", "https", "mailto", "tel", "data", "cid"].into_iter().collect())
        .link_rel(Some("noopener noreferrer"))
        .attribute_filter(move |_el, attr, value| {
            if attr == "src" && value.to_ascii_lowercase().starts_with("cid:") {
                let key = value[4..].trim_matches(|c| c == '<' || c == '>');
                return cid.get(key).map(|d| d.clone().into());
            }
            Some(value.into())
        })
        .clean(html)
        .to_string()
}

fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const RAW: &[u8] = b"From: Ioana Marin <ioana@firma.ro>\r\nTo: Andrei <andrei@firma.ro>, radu@firma.ro\r\n\
Subject: =?UTF-8?Q?Bugetul_Q4_=E2=80=94_cifre?=\r\nMessage-ID: <m2@firma.ro>\r\nIn-Reply-To: <m1@firma.ro>\r\n\
References: <m0@firma.ro> <m1@firma.ro>\r\nDate: Fri, 13 Nov 2026 10:42:00 +0200\r\nMIME-Version: 1.0\r\n\
Content-Type: multipart/mixed; boundary=b\r\n\r\n--b\r\nContent-Type: text/html; charset=utf-8\r\n\r\n\
<p onclick=\"x()\">Salut <b>Andrei</b><script>alert(1)</script><img src=\"https://track.example/p.gif\"></p>\r\n\
--b\r\nContent-Type: application/pdf; name=\"oferta.pdf\"\r\nContent-Disposition: attachment; filename=\"oferta.pdf\"\r\n\
Content-Transfer-Encoding: base64\r\n\r\nSGVsbG8=\r\n--b--\r\n";

    #[test]
    fn parses_headers_threads_and_attachments() {
        let p = parse(RAW).unwrap();
        assert_eq!(p.subject, "Bugetul Q4 — cifre");
        assert_eq!(p.from.email, "ioana@firma.ro");
        assert_eq!(p.to.len(), 2);
        assert_eq!(p.thread_id, "<m0@firma.ro>");
        assert!(p.has_attachments);
        assert!(!p.is_bulk);
        assert!(p.preview.starts_with("Salut Andrei"));
    }

    #[test]
    fn sender_checks() {
        let raw = b"Authentication-Results: mx.firma.ro;\r\n spf=fail smtp.mailfrom=paypa1.com;\r\n dkim=none; dmarc=fail header.from=paypal.com\r\nFrom: x@paypal.com\r\n\r\nhi";
        let a = auth_results(raw).unwrap();
        assert_eq!((a.spf.as_str(), a.dkim.as_str(), a.dmarc.as_str()), ("fail", "none", "fail"));
        assert!(a.suspicious());
        let ok = AuthResults { spf: "pass".into(), dkim: "pass".into(), dmarc: "pass".into() };
        assert!(!ok.suspicious());
        assert!(auth_results(b"From: a@b.ro\r\n\r\nx").is_none());
    }

    #[test]
    fn sanitises_html_and_flags_remote_images() {
        let b = body(RAW).unwrap();
        let html = b.html.unwrap();
        assert!(!html.contains("script"));
        assert!(!html.contains("onclick"));
        assert!(html.contains("<b>Andrei</b>"));
        assert!(b.has_remote_images);
        assert_eq!(b.attachments.len(), 1);
        assert_eq!(b.attachments[0].name, "oferta.pdf");
        let (name, data) = attachment(RAW, b.attachments[0].index).unwrap();
        assert_eq!((name.as_str(), data.as_slice()), ("oferta.pdf", &b"Hello"[..]));
    }

    #[test]
    fn irm_protected_mail_is_flagged() {
        let raw = b"From: a@b.ro\r\nTo: c@d.ro\r\nSubject: Confidential\r\nContent-Class: rpmsg.message\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"x\"\r\n\r\n--x\r\nContent-Type: text/plain\r\n\r\nThis message is protected.\r\n--x\r\nContent-Type: application/x-microsoft-rpmsg-message\r\nContent-Disposition: attachment; filename=\"message.rpmsg\"\r\nContent-Transfer-Encoding: base64\r\n\r\nAAAA\r\n--x--\r\n";
        assert!(body(raw).unwrap().rights_protected);
        assert!(!body(RAW).unwrap().rights_protected);
    }
}
