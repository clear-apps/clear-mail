//! Building and sending outgoing mail (lettre).
use std::time::Duration;

use lettre::message::header::{ContentDisposition, ContentTransferEncoding, ContentType, HeaderName, HeaderValue};
use lettre::message::{Mailbox, MultiPart, SinglePart};
use lettre::transport::smtp::authentication::Credentials;
use lettre::{AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor};

use crate::error::{MailError, Result};
use crate::model::{Address, OutgoingMessage, Security, ServerConfig};

fn mailbox(a: &Address) -> Result<Mailbox> {
    let email = a.email.trim().parse().map_err(|e| MailError::Smtp(format!("invalid address {}: {e}", a.email)))?;
    Ok(Mailbox::new(if a.name.trim().is_empty() { None } else { Some(a.name.trim().to_string()) }, email))
}

fn raw(name: &str, value: &str) -> HeaderValue {
    HeaderValue::new(HeaderName::new_from_ascii(name.to_string()).expect("header name"), value.to_string())
}

/// Build the RFC 5322 message. Returns it ready to send; `.formatted()` gives the bytes for "Sent".
pub fn build(from: &Address, msg: &OutgoingMessage) -> Result<Message> {
    build_with(from, msg, None, false)
}

/// `message_id`: fixed Message-ID (drafts keep theirs so a newer copy can replace the older one).
/// `draft`: allow no recipients (a draft in progress).
pub fn build_with(from: &Address, msg: &OutgoingMessage, message_id: Option<String>, draft: bool) -> Result<Message> {
    headers(from, msg, message_id, draft)?.multipart(body_part(msg)?).map_err(|e| MailError::Smtp(e.to_string()))
}

/// Signed and/or encrypted message. `protect` gets the canonical MIME entity of the body
/// (headers + content, CRLF) and returns the outer Content-Type value and the raw 7-bit body.
pub fn build_protected(
    from: &Address,
    msg: &OutgoingMessage,
    extra_headers: &[(String, String)],
    protect: impl FnOnce(&[u8]) -> Result<(String, String)>,
) -> Result<Message> {
    let inner = body_part(msg)?.formatted();
    let (content_type, body) = protect(&inner)?;
    let mut b = headers(from, msg, None, false)?
        .raw_header(raw("MIME-Version", "1.0"))
        .header(ContentType::parse(&content_type).map_err(|e| MailError::Smtp(e.to_string()))?);
    for (k, v) in extra_headers {
        b = b.raw_header(pre_encoded(k, v));
    }
    // RFC 5322 / 2045 7bit: ASCII, no NUL, CRLF line endings, lines ≤ 998 octets.
    // (lettre's own chooser is stricter than the RFC and would reject normal QP lines.)
    let seven_bit = body.is_ascii()
        && !body.contains('\0')
        && body.split("\r\n").all(|l| l.len() <= 998 && !l.contains('\r') && !l.contains('\n'));
    if !seven_bit {
        return Err(MailError::Smtp("protected body is not 7-bit clean".into()));
    }
    // application/pkcs7-mime bodies arrive base64 encoded (RFC 8551 §3.3); multiparts are 7bit.
    let cte = if content_type.starts_with("application/") { ContentTransferEncoding::Base64 } else { ContentTransferEncoding::SevenBit };
    let body = lettre::message::Body::dangerous_pre_encoded(body.into_bytes(), cte);
    b.body(body).map_err(|e| MailError::Smtp(e.to_string()))
}

/// Header whose value is already folded ASCII (e.g. Autocrypt keydata).
fn pre_encoded(name: &str, value: &str) -> HeaderValue {
    HeaderValue::dangerous_new_pre_encoded(HeaderName::new_from_ascii(name.to_string()).expect("header name"), value.to_string(), value.to_string())
}

/// Plain message with extra headers (Autocrypt).
pub fn build_plain(from: &Address, msg: &OutgoingMessage, extra_headers: &[(String, String)]) -> Result<Message> {
    let mut b = headers(from, msg, None, false)?;
    for (k, v) in extra_headers {
        b = b.raw_header(pre_encoded(k, v));
    }
    b.multipart(body_part(msg)?).map_err(|e| MailError::Smtp(e.to_string()))
}

fn headers(from: &Address, msg: &OutgoingMessage, message_id: Option<String>, draft: bool) -> Result<lettre::message::MessageBuilder> {
    let no_rcpt = msg.to.is_empty() && msg.cc.is_empty() && msg.bcc.is_empty();
    if no_rcpt && !draft {
        return Err(MailError::Smtp("add at least one recipient".into()));
    }
    let domain = from.email.rsplit_once('@').map(|(_, d)| d).unwrap_or("clear.local");
    let mut b = Message::builder()
        .from(mailbox(from)?)
        .subject(msg.subject.clone())
        .message_id(Some(message_id.unwrap_or_else(|| format!("<{}@{}>", uuid::Uuid::new_v4(), domain))))
        .user_agent("Clear Mail".into());
    if no_rcpt {
        // A draft without recipients still needs an envelope to be built; it is never sent like this.
        let me: lettre::Address = from.email.parse().map_err(|e| MailError::Smtp(format!("{e}")))?;
        b = b.envelope(lettre::address::Envelope::new(Some(me.clone()), vec![me]).map_err(|e| MailError::Smtp(e.to_string()))?);
    }
    for a in &msg.to {
        b = b.to(mailbox(a)?);
    }
    for a in &msg.cc {
        b = b.cc(mailbox(a)?);
    }
    for a in &msg.bcc {
        b = b.bcc(mailbox(a)?);
    }
    if let Some(id) = &msg.in_reply_to {
        b = b.in_reply_to(id.clone());
    }
    if !msg.references.is_empty() {
        b = b.references(msg.references.join(" "));
    }
    if msg.high_importance {
        b = b.raw_header(raw("Importance", "high")).raw_header(raw("X-Priority", "1"));
    }
    if msg.read_receipt {
        b = b.raw_header(raw("Disposition-Notification-To", &from.email));
    }
    if !msg.voting.is_empty() {
        b = b.raw_header(raw("X-Clear-Voting", &crate::voting::header_value(&msg.voting)));
    }
    if let Some(id) = &msg.recall_of {
        b = b.raw_header(raw("X-Clear-Recall", id));
    }
    for (k, v) in msg.extra_headers.iter().filter(|(k, _)| k.starts_with("X-Clear-") && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')) {
        b = b.raw_header(raw(k, &v.replace(['\r', '\n'], " ")));
    }
    Ok(b)
}

/// The body: text + HTML (+ iMIP calendar), and attachments.
/// Everything is 7-bit on the wire (quoted-printable text, base64 files): survives any relay
/// and keeps S/MIME / OpenPGP signatures valid (RFC 8551 §3.1.2, RFC 3156 §3).
fn text_part(ct: ContentType, body: &str) -> SinglePart {
    SinglePart::builder().header(ct).header(ContentTransferEncoding::QuotedPrintable).body(body.to_string())
}

fn body_part(msg: &OutgoingMessage) -> Result<MultiPart> {
    let mut alt = MultiPart::alternative()
        .singlepart(text_part(ContentType::TEXT_PLAIN, &msg.text))
        .singlepart(text_part(ContentType::TEXT_HTML, &msg.html));
    if let Some(ics) = &msg.ics {
        // iMIP (RFC 6047): the calendar object rides in multipart/alternative next to the text and HTML.
        let ct = ContentType::parse(&format!("text/calendar; charset=utf-8; method={}", ics.method)).map_err(|e| MailError::Smtp(e.to_string()))?;
        alt = alt.singlepart(text_part(ct, &ics.content));
    }
    Ok(if msg.attachments.is_empty() {
        alt
    } else {
        let mut mixed = MultiPart::mixed().multipart(alt);
        for a in &msg.attachments {
            let path = std::path::Path::new(&a.path);
            let data = crate::atrest::read_attachment(path)?;
            let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "attachment".into());
            let ct = ContentType::parse(mime_for(&name)).unwrap_or(ContentType::parse("application/octet-stream").unwrap());
            let part = SinglePart::builder()
                .header(ct)
                .header(ContentDisposition::attachment(&name))
                .header(ContentTransferEncoding::Base64)
                .body(data);
            mixed = mixed.singlepart(part);
        }
        mixed
    })
}

pub fn mime_for(name: &str) -> &'static str {
    match name.rsplit('.').next().map(|e| e.to_ascii_lowercase()).as_deref() {
        Some("pdf") => "application/pdf",
        Some("docx") => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        Some("xlsx") => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        Some("pptx") => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        Some("doc") => "application/msword",
        Some("xls") => "application/vnd.ms-excel",
        Some("odt") => "application/vnd.oasis.opendocument.text",
        Some("ods") => "application/vnd.oasis.opendocument.spreadsheet",
        Some("png") => "image/png",
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("svg") => "image/svg+xml",
        Some("txt") => "text/plain",
        Some("csv") => "text/csv",
        Some("html") | Some("htm") => "text/html",
        Some("zip") => "application/zip",
        Some("ics") => "text/calendar",
        Some("vcf") => "text/vcard",
        Some("eml") => "message/rfc822",
        _ => "application/octet-stream",
    }
}

fn transport(server: &ServerConfig, username: &str, password: &str) -> Result<AsyncSmtpTransport<Tokio1Executor>> {
    use lettre::transport::smtp::client::Tls;
    // Same trust policy as IMAP (tls.rs); STARTTLS is required, never optional.
    let builder = AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(&server.host);
    let builder = match server.security {
        Security::Tls => builder.tls(Tls::Wrapper(crate::tls::smtp_tls(&server.host)?)),
        Security::Starttls => builder.tls(Tls::Required(crate::tls::smtp_tls(&server.host)?)),
        Security::None => builder,
    };
    let builder = builder.port(server.port).timeout(Some(Duration::from_secs(30)));
    Ok(match password.strip_prefix(crate::oauth::TOKEN_PREFIX) {
        Some(token) => builder
            .credentials(Credentials::new(username.to_string(), token.to_string()))
            .authentication(vec![lettre::transport::smtp::authentication::Mechanism::Xoauth2])
            .build(),
        None => builder.credentials(Credentials::new(username.to_string(), password.to_string())).build(),
    })
}

pub async fn send(server: &ServerConfig, username: &str, password: &str, message: &Message) -> Result<()> {
    transport(server, username, password)?.send(message.clone()).await?;
    Ok(())
}

/// Connection test: connect + authenticate, without sending.
pub async fn test(server: &ServerConfig, username: &str, password: &str) -> Result<()> {
    let ok = transport(server, username, password)?.test_connection().await?;
    if ok {
        Ok(())
    } else {
        Err(MailError::Smtp("server did not accept the connection".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_reply_with_headers() {
        let from = Address { name: "Andrei Popescu".into(), email: "andrei@firma.ro".into() };
        let msg = OutgoingMessage {
            account_id: "a".into(),
            to: vec![Address { name: "Ioana Marin".into(), email: "ioana@firma.ro".into() }],
            cc: vec![],
            bcc: vec![Address { name: "".into(), email: "arhiva@firma.ro".into() }],
            subject: "Re: Bugetul Q4".into(),
            html: "<p>Aprobat</p>".into(),
            text: "Aprobat".into(),
            in_reply_to: Some("<m2@firma.ro>".into()),
            references: vec!["<m0@firma.ro>".into(), "<m2@firma.ro>".into()],
            attachments: vec![],
            high_importance: true,
            read_receipt: false,
            reply_to_message: None,
            draft_id: None,
            ics: None,
            security: None,
            voting: vec![],
            recall_of: None,
            extra_headers: vec![],
        };
        let raw = String::from_utf8(build(&from, &msg).unwrap().formatted()).unwrap();
        assert!(raw.contains("In-Reply-To: <m2@firma.ro>"));
        assert!(raw.contains("References: <m0@firma.ro> <m2@firma.ro>"));
        assert!(raw.contains("Importance: high"));
        assert!(raw.contains("multipart/alternative"));
        assert!(!raw.contains("Bcc:"), "Bcc must not appear in the sent message");
    }

    #[test]
    fn rejects_no_recipients() {
        let from = Address { name: "".into(), email: "a@b.ro".into() };
        let msg = OutgoingMessage {
            account_id: "a".into(), to: vec![], cc: vec![], bcc: vec![], subject: "x".into(), html: "".into(), text: "".into(),
            in_reply_to: None, references: vec![], attachments: vec![], high_importance: false, read_receipt: false, reply_to_message: None, draft_id: None, ics: None, security: None,
            voting: vec![],
            recall_of: None,
            extra_headers: vec![],
        };
        assert!(build(&from, &msg).is_err());
    }
}
