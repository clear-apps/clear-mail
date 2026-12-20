//! IMAP connection (TLS, STARTTLS or plain) and the operations the sync engine needs.
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use async_imap::types::{Fetch, Flag, NameAttribute};
use futures::TryStreamExt;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;
use tokio_rustls::client::TlsStream;

use crate::error::{MailError, Result};
use crate::model::{Security, ServerConfig};

/// TCP stream that may or may not be wrapped in TLS.
#[derive(Debug)]
pub enum Stream {
    Plain(TcpStream),
    Tls(Box<TlsStream<TcpStream>>),
}

impl AsyncRead for Stream {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            Stream::Plain(s) => Pin::new(s).poll_read(cx, buf),
            Stream::Tls(s) => Pin::new(s.as_mut()).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for Stream {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<std::io::Result<usize>> {
        match self.get_mut() {
            Stream::Plain(s) => Pin::new(s).poll_write(cx, buf),
            Stream::Tls(s) => Pin::new(s.as_mut()).poll_write(cx, buf),
        }
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            Stream::Plain(s) => Pin::new(s).poll_flush(cx),
            Stream::Tls(s) => Pin::new(s.as_mut()).poll_flush(cx),
        }
    }
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            Stream::Plain(s) => Pin::new(s).poll_shutdown(cx),
            Stream::Tls(s) => Pin::new(s.as_mut()).poll_shutdown(cx),
        }
    }
}

pub type Session = async_imap::Session<Stream>;

/// The shared trust policy (public CAs + OS roots + certificates the user added), see tls.rs.
pub fn tls_config() -> Arc<rustls::ClientConfig> {
    crate::tls::client_config()
}

async fn tls_wrap(tcp: TcpStream, host: &str) -> Result<Stream> {
    let name = rustls::pki_types::ServerName::try_from(host.to_string()).map_err(|e| MailError::Net(e.to_string()))?;
    let tls = tokio_rustls::TlsConnector::from(tls_config())
        .connect(name, tcp)
        .await
        .map_err(|e| MailError::Net(format!("TLS: {e}")))?;
    Ok(Stream::Tls(Box::new(tls)))
}

const TIMEOUT: Duration = Duration::from_secs(20);

pub async fn connect(server: &ServerConfig, username: &str, password: &str) -> Result<Session> {
    let tcp = tokio::time::timeout(TIMEOUT, TcpStream::connect((server.host.as_str(), server.port)))
        .await
        .map_err(|_| MailError::Net(format!("{}:{} timed out", server.host, server.port)))?
        .map_err(|e| MailError::Net(format!("{}:{}: {e}", server.host, server.port)))?;

    let stream = match server.security {
        Security::Tls => tls_wrap(tcp, &server.host).await?,
        Security::None => Stream::Plain(tcp),
        Security::Starttls => {
            let mut client = async_imap::Client::new(Stream::Plain(tcp));
            client.read_response().await?; // greeting
            client.run_command_and_check_ok("STARTTLS", None).await?;
            let Stream::Plain(tcp) = client.into_inner() else { unreachable!() };
            tls_wrap(tcp, &server.host).await?
        }
    };
    let mut client = async_imap::Client::new(stream);
    if server.security != Security::Starttls {
        client.read_response().await?; // greeting
    }
    let session = match password.strip_prefix(crate::oauth::TOKEN_PREFIX) {
        // OAuth connector (Microsoft 365, Gmail): SASL XOAUTH2 with the access token.
        Some(token) => tokio::time::timeout(TIMEOUT, client.authenticate("XOAUTH2", crate::oauth::XOAuth2 { user: username.into(), token: token.into() }))
            .await
            .map_err(|_| MailError::Imap("login timed out".into()))?
            .map_err(|(e, _)| MailError::Imap(format!("sign-in failed: {e}")))?,
        None => tokio::time::timeout(TIMEOUT, client.login(username, password))
            .await
            .map_err(|_| MailError::Imap("login timed out".into()))?
            .map_err(|(e, _)| MailError::Imap(format!("login failed: {e}")))?,
    };
    Ok(session)
}

pub struct RemoteFolder {
    pub path: String,
    pub name: String,
    pub role: String,
    pub depth: u32,
    pub selectable: bool,
}

/// Folder role from RFC 6154 SPECIAL-USE attributes, falling back to common names (EN + RO).
pub fn role_of(path: &str, attrs: &[NameAttribute]) -> String {
    for a in attrs {
        let r = match a {
            NameAttribute::Sent => "sent",
            NameAttribute::Drafts => "drafts",
            NameAttribute::Trash => "trash",
            NameAttribute::Junk => "junk",
            NameAttribute::Archive => "archive",
            NameAttribute::All => "all",
            NameAttribute::Flagged => "flagged",
            _ => continue,
        };
        return r.into();
    }
    if path.eq_ignore_ascii_case("INBOX") {
        return "inbox".into();
    }
    let leaf = path.rsplit(['/', '.']).next().unwrap_or(path).to_lowercase();
    match leaf.as_str() {
        "sent" | "sent items" | "sent messages" | "sent mail" | "trimise" | "elemente trimise" | "mesaje trimise" => "sent",
        "drafts" | "draft" | "ciorne" | "schițe" => "drafts",
        "trash" | "deleted" | "deleted items" | "deleted messages" | "bin" | "coș de gunoi" | "elemente șterse" => "trash",
        "junk" | "spam" | "junk e-mail" | "junk email" | "bulk mail" | "nedorite" => "junk",
        "archive" | "archives" | "arhivă" | "arhiva" => "archive",
        _ => "",
    }
    .into()
}

pub async fn list_folders(session: &mut Session) -> Result<Vec<RemoteFolder>> {
    let names: Vec<_> = session.list(Some(""), Some("*")).await?.try_collect().await?;
    let mut out = vec![];
    for n in names {
        let path = n.name().to_string();
        let delim = n.delimiter().unwrap_or("/").to_string();
        let attrs = n.attributes();
        let selectable = !attrs.iter().any(|a| matches!(a, NameAttribute::NoSelect));
        let decoded = decode_utf7(&path);
        let parts: Vec<&str> = decoded.split(delim.as_str()).collect();
        let mut role = role_of(&decoded, attrs);
        // Gmail's "Important" and other server-specific virtual folders are skipped.
        if attrs.iter().any(|a| matches!(a, NameAttribute::Extension(e) if e.eq_ignore_ascii_case("\\Important"))) {
            continue;
        }
        if role == "inbox" || path.eq_ignore_ascii_case("INBOX") {
            role = "inbox".into();
        }
        out.push(RemoteFolder {
            name: if role == "inbox" { "Inbox".into() } else { parts.last().unwrap_or(&"").to_string() },
            depth: parts.len().saturating_sub(1) as u32,
            path,
            role,
            selectable,
        });
    }
    Ok(out)
}

pub struct FlagState {
    pub seen: bool,
    pub flagged: bool,
    pub answered: bool,
    /// Custom IMAP keywords = categories (raw keyword; Thunderbird's $label1–5 included).
    pub keywords: Vec<String>,
}

/// Display name for a keyword, or None for system keywords that aren't categories.
pub fn keyword_to_category(k: &str) -> Option<String> {
    let name = match k.to_ascii_lowercase().as_str() {
        "$label1" => "Important",
        "$label2" => "Work",
        "$label3" => "Personal",
        "$label4" => "To Do",
        "$label5" => "Later",
        _ if k.starts_with('$') || k.starts_with('\\') => return None,
        l if matches!(l, "junk" | "nonjunk" | "notjunk" | "forwarded" | "mdnsent" | "phishing") => return None,
        _ => return Some(k.replace('_', " ")),
    };
    Some(name.into())
}

pub fn category_to_keyword(name: &str) -> String {
    // IMAP keywords are ASCII atoms: fold Romanian diacritics, replace the rest.
    name.trim()
        .chars()
        .map(|c| match c {
            'ă' | 'â' => 'a',
            'Ă' | 'Â' => 'A',
            'î' => 'i',
            'Î' => 'I',
            'ș' | 'ş' => 's',
            'Ș' | 'Ş' => 'S',
            'ț' | 'ţ' => 't',
            'Ț' | 'Ţ' => 'T',
            c if c.is_ascii_alphanumeric() || c == '-' || c == '.' => c,
            _ => '_',
        })
        .collect()
}

pub fn flags_of(f: &Fetch) -> FlagState {
    let mut s = FlagState { seen: false, flagged: false, answered: false, keywords: vec![] };
    for fl in f.flags() {
        match fl {
            Flag::Seen => s.seen = true,
            Flag::Flagged => s.flagged = true,
            Flag::Answered => s.answered = true,
            Flag::Custom(k) if keyword_to_category(&k).is_some() => s.keywords.push(k.to_string()),
            _ => {}
        }
    }
    s
}

pub async fn fetch(session: &mut Session, uid_set: &str, query: &str) -> Result<Vec<Fetch>> {
    Ok(session.uid_fetch(uid_set, query).await?.try_collect().await?)
}

pub async fn store(session: &mut Session, uid_set: &str, query: &str) -> Result<()> {
    let _: Vec<_> = session.uid_store(uid_set, query).await?.try_collect().await?;
    Ok(())
}

/// Move messages, using MOVE when the server supports it, else COPY + delete.
pub async fn move_uids(session: &mut Session, uid_set: &str, dest: &str) -> Result<()> {
    let caps = session.capabilities().await?;
    if caps.has_str("MOVE") {
        session.uid_mv(uid_set, dest).await?;
    } else {
        session.uid_copy(uid_set, dest).await?;
        store(session, uid_set, "+FLAGS.SILENT (\\Deleted)").await?;
        expunge(session, uid_set, caps.has_str("UIDPLUS")).await?;
    }
    Ok(())
}

pub async fn expunge(session: &mut Session, uid_set: &str, uidplus: bool) -> Result<()> {
    if uidplus {
        let _: Vec<_> = session.uid_expunge(uid_set).await?.try_collect().await?;
    } else {
        let _: Vec<_> = session.expunge().await?.try_collect().await?;
    }
    Ok(())
}

/// Compress a list of UIDs into an IMAP sequence set ("1:5,9,12:14").
pub fn uid_set(uids: &[u32]) -> String {
    let mut v = uids.to_vec();
    v.sort_unstable();
    v.dedup();
    let mut out = vec![];
    let mut i = 0;
    while i < v.len() {
        let start = v[i];
        let mut end = start;
        while i + 1 < v.len() && v[i + 1] == end + 1 {
            i += 1;
            end = v[i];
        }
        out.push(if start == end { start.to_string() } else { format!("{start}:{end}") });
        i += 1;
    }
    out.join(",")
}

/// Decode IMAP modified UTF-7 folder names (RFC 3501 §5.1.3), e.g. "Co&AV8- de gunoi" → "Coș de gunoi".
pub fn decode_utf7(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i + 1..];
        let Some(end) = rest.find('-') else {
            out.push('&');
            out.push_str(rest);
            return out;
        };
        let chunk = &rest[..end];
        rest = &rest[end + 1..];
        if chunk.is_empty() {
            out.push('&');
            continue;
        }
        let bytes = b64_decode(&chunk.replace(',', "/"));
        let units: Vec<u16> = bytes.chunks(2).filter(|c| c.len() == 2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
        out.push_str(&String::from_utf16_lossy(&units));
    }
    out.push_str(rest);
    out
}

/// Encode a folder name to IMAP modified UTF-7 ("Coș de gunoi" → "Co&AhkA-…").
pub fn encode_utf7(s: &str) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+,";
    let mut out = String::new();
    let mut buf: Vec<u16> = vec![];
    let flush = |buf: &mut Vec<u16>, out: &mut String| {
        if buf.is_empty() {
            return;
        }
        let bytes: Vec<u8> = buf.iter().flat_map(|u| u.to_be_bytes()).collect();
        out.push('&');
        let (mut acc, mut bits) = (0u32, 0);
        for b in bytes {
            acc = (acc << 8) | b as u32;
            bits += 8;
            while bits >= 6 {
                bits -= 6;
                out.push(T[((acc >> bits) & 63) as usize] as char);
            }
        }
        if bits > 0 {
            out.push(T[((acc << (6 - bits)) & 63) as usize] as char);
        }
        out.push('-');
        buf.clear();
    };
    for c in s.chars() {
        if (' '..='~').contains(&c) {
            flush(&mut buf, &mut out);
            if c == '&' {
                out.push_str("&-");
            } else {
                out.push(c);
            }
        } else {
            let mut u = [0u16; 2];
            buf.extend_from_slice(c.encode_utf16(&mut u));
        }
    }
    flush(&mut buf, &mut out);
    out
}

fn b64_decode(s: &str) -> Vec<u8> {
    let val = |c: u8| -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        } as u32)
    };
    let mut out = vec![];
    let (mut acc, mut bits) = (0u32, 0);
    for c in s.bytes().filter_map(val) {
        acc = (acc << 6) | c;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf7_folder_names() {
        assert_eq!(decode_utf7("Co&Ahk- de gunoi"), "Coș de gunoi");
        assert_eq!(decode_utf7("Co&AV8- de gunoi"), "Coş de gunoi");
        assert_eq!(decode_utf7("Elemente &Ahk-terse"), "Elemente șterse");
        assert_eq!(decode_utf7("A&-B"), "A&B");
        assert_eq!(decode_utf7("INBOX"), "INBOX");
        for name in ["Coș de gunoi", "Elemente șterse", "A&B", "Ștefan/Țară", "plain"] {
            assert_eq!(decode_utf7(&encode_utf7(name)), name);
        }
        assert_eq!(encode_utf7("Coș de gunoi"), "Co&Ahk- de gunoi");
    }

    #[test]
    fn uid_sets() {
        assert_eq!(uid_set(&[5, 1, 2, 3, 9, 12, 13, 14]), "1:3,5,9,12:14");
        assert_eq!(uid_set(&[7]), "7");
    }

    #[test]
    fn roles_by_name() {
        assert_eq!(role_of("INBOX", &[]), "inbox");
        assert_eq!(role_of("INBOX.Sent Items", &[]), "sent");
        assert_eq!(role_of("Coș de gunoi", &[]), "trash");
        assert_eq!(role_of("Projects/Delta", &[]), "");
        assert_eq!(role_of("[Gmail]/Toate", &[NameAttribute::All]), "all");
    }
}
