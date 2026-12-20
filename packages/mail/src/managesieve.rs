//! ManageSieve client (RFC 5804): upload and activate the Clear Mail Sieve script on the mail server.
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;

use crate::error::{MailError, Result};
use crate::imap::{tls_config, Stream};
use crate::model::Security;

pub const SCRIPT_NAME: &str = "clear";
pub const PORT: u16 = 4190;

struct Conn {
    io: BufReader<Stream>,
}

fn b64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in data.chunks(3) {
        let b = [c[0], *c.get(1).unwrap_or(&0), *c.get(2).unwrap_or(&0)];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

fn quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

impl Conn {
    /// Read a response: lines until OK / NO / BYE. Returns (ok, all lines).
    async fn response(&mut self) -> Result<(bool, Vec<String>)> {
        let mut lines = vec![];
        loop {
            let mut line = String::new();
            let n = tokio::time::timeout(Duration::from_secs(20), self.io.read_line(&mut line))
                .await
                .map_err(|_| MailError::Net("ManageSieve: timed out".into()))?
                .map_err(|e| MailError::Net(e.to_string()))?;
            if n == 0 {
                return Err(MailError::Net("ManageSieve: connection closed".into()));
            }
            let l = line.trim_end().to_string();
            // Literal in a response, e.g. NO {42}: read the bytes that follow.
            if let Some(len) = l.rsplit_once('{').and_then(|(_, r)| r.trim_end_matches(['}', '+']).parse::<usize>().ok()) {
                let mut buf = vec![0; len];
                self.io.read_exact(&mut buf).await.map_err(|e| MailError::Net(e.to_string()))?;
                lines.push(format!("{l} {}", String::from_utf8_lossy(&buf)));
                continue;
            }
            let up = l.to_ascii_uppercase();
            if up.starts_with("OK") {
                lines.push(l);
                return Ok((true, lines));
            }
            if up.starts_with("NO") || up.starts_with("BYE") {
                lines.push(l);
                return Ok((false, lines));
            }
            lines.push(l);
        }
    }

    async fn cmd(&mut self, c: &str) -> Result<(bool, Vec<String>)> {
        self.io.get_mut().write_all(format!("{c}\r\n").as_bytes()).await.map_err(|e| MailError::Net(e.to_string()))?;
        self.io.get_mut().flush().await.map_err(|e| MailError::Net(e.to_string()))?;
        self.response().await
    }

    async fn expect(&mut self, c: &str, what: &str) -> Result<Vec<String>> {
        let (ok, lines) = self.cmd(c).await?;
        if !ok {
            return Err(MailError::Other(format!("ManageSieve {what}: {}", lines.last().cloned().unwrap_or_default())));
        }
        Ok(lines)
    }
}

async fn connect(host: &str, security: Security, user: &str, pass: &str) -> Result<(Conn, Vec<String>)> {
    if pass.starts_with(crate::oauth::TOKEN_PREFIX) {
        // Microsoft 365 and Gmail have no ManageSieve; Clear Mail runs the rules itself for these accounts.
        return Err(MailError::Other("this provider has no Sieve service".into()));
    }
    let tcp = tokio::time::timeout(Duration::from_secs(10), TcpStream::connect((host, PORT)))
        .await
        .map_err(|_| MailError::Net(format!("{host}:{PORT} timed out")))?
        .map_err(|e| MailError::Net(format!("{host}:{PORT}: {e}")))?;
    let mut c = Conn { io: BufReader::new(Stream::Plain(tcp)) };
    let (_, mut caps) = c.response().await?;
    let has = |caps: &[String], k: &str| caps.iter().any(|l| l.to_ascii_uppercase().starts_with(&format!("\"{k}\"")));
    if has(&caps, "STARTTLS") {
        c.expect("STARTTLS", "STARTTLS").await?;
        let Stream::Plain(tcp) = c.io.into_inner() else { unreachable!() };
        let name = rustls::pki_types::ServerName::try_from(host.to_string()).map_err(|e| MailError::Net(e.to_string()))?;
        let tls = tokio_rustls::TlsConnector::from(tls_config()).connect(name, tcp).await.map_err(|e| MailError::Net(format!("TLS: {e}")))?;
        c = Conn { io: BufReader::new(Stream::Tls(Box::new(tls))) };
        caps = c.response().await?.1; // capabilities again after TLS
    } else if security != Security::None {
        return Err(MailError::Net("ManageSieve server doesn't offer STARTTLS; refusing to send the password unencrypted".into()));
    }
    let token = b64(format!("\0{user}\0{pass}").as_bytes());
    c.expect(&format!("AUTHENTICATE \"PLAIN\" {}", quote(&token)), "login").await?;
    Ok((c, caps))
}

/// The server's Sieve extensions (e.g. "fileinto vacation imap4flags …").
pub async fn extensions(host: &str, security: Security, user: &str, pass: &str) -> Result<Vec<String>> {
    let (mut c, caps) = connect(host, security, user, pass).await?;
    let _ = c.cmd("LOGOUT").await;
    Ok(caps
        .iter()
        .find(|l| l.to_ascii_uppercase().starts_with("\"SIEVE\""))
        .map(|l| l.split('"').nth(3).unwrap_or("").split_whitespace().map(|s| s.to_ascii_lowercase()).collect())
        .unwrap_or_default())
}

/// Upload and activate the script (replaces any previous Clear Mail script).
pub async fn put_script(host: &str, security: Security, user: &str, pass: &str, script: &str) -> Result<()> {
    let (mut c, _) = connect(host, security, user, pass).await?;
    let check = format!("CHECKSCRIPT {{{}+}}\r\n{}", script.len(), script);
    let (ok, lines) = c.cmd(&check).await?;
    if !ok {
        let _ = c.cmd("LOGOUT").await;
        return Err(MailError::Other(format!("the server rejected the rules: {}", lines.join(" "))));
    }
    c.expect(&format!("PUTSCRIPT {} {{{}+}}\r\n{}", quote(SCRIPT_NAME), script.len(), script), "upload").await?;
    c.expect(&format!("SETACTIVE {}", quote(SCRIPT_NAME)), "activate").await?;
    let _ = c.cmd("LOGOUT").await;
    Ok(())
}

/// A script on the server.
#[derive(Debug, Clone, PartialEq)]
pub struct Script {
    pub name: String,
    pub active: bool,
    pub content: String,
}

/// `"name" ACTIVE` / `"name"` lines of LISTSCRIPTS (names may also come as literals: `{5} name`).
fn script_names(lines: &[String]) -> Vec<(String, bool)> {
    let mut out = vec![];
    for l in lines {
        let up = l.to_ascii_uppercase();
        if up.starts_with("OK") || up.starts_with("NO") {
            continue;
        }
        let active = up.trim_end().ends_with(" ACTIVE");
        let body = if active { l.trim_end()[..l.trim_end().len() - 7].trim() } else { l.trim() };
        let name = if let Some(q) = body.strip_prefix('"') {
            q.strip_suffix('"').unwrap_or(q).replace("\\\"", "\"").replace("\\\\", "\\")
        } else if let Some((_, rest)) = body.split_once("} ") {
            rest.to_string()
        } else {
            continue;
        };
        out.push((name, active));
    }
    out
}

/// The script text of a GETSCRIPT response (`{len} <content>` as `response` joins it).
fn script_body(lines: &[String]) -> String {
    lines.first().and_then(|l| l.split_once("} ")).map(|(_, c)| c.to_string()).unwrap_or_default()
}

/// Read every script, let `decide` pick what to write (name + content), then check, upload and
/// activate it, all in one session. `decide` returns None to leave the server unchanged.
pub async fn sync_script(
    host: &str,
    security: Security,
    user: &str,
    pass: &str,
    decide: impl FnOnce(&[Script]) -> Result<Option<(String, String)>>,
) -> Result<Option<String>> {
    let (mut c, _) = connect(host, security, user, pass).await?;
    let names = script_names(&c.expect("LISTSCRIPTS", "list").await?);
    let mut scripts = vec![];
    for (name, active) in names {
        let content = script_body(&c.expect(&format!("GETSCRIPT {}", quote(&name)), "read").await?);
        scripts.push(Script { name, active, content });
    }
    let Some((name, script)) = decide(&scripts)? else {
        let _ = c.cmd("LOGOUT").await;
        return Ok(None);
    };
    let (ok, lines) = c.cmd(&format!("CHECKSCRIPT {{{}+}}\r\n{}", script.len(), script)).await?;
    if !ok {
        let _ = c.cmd("LOGOUT").await;
        return Err(MailError::Other(format!("the server rejected the rules: {}", lines.join(" "))));
    }
    let unchanged = scripts.iter().any(|s| s.name == name && s.content == script && s.active);
    if !unchanged {
        c.expect(&format!("PUTSCRIPT {} {{{}+}}\r\n{}", quote(&name), script.len(), script), "upload").await?;
        c.expect(&format!("SETACTIVE {}", quote(&name)), "activate").await?;
    }
    let _ = c.cmd("LOGOUT").await;
    Ok(Some(name))
}

#[cfg(test)]
mod tests {
    #[test]
    fn listscripts_and_getscript_responses() {
        let lines: Vec<String> = ["\"roundcube\" ACTIVE", "\"clear\"", "{9} my \"list\"", "OK \"Listscripts completed.\""].iter().map(|s| s.to_string()).collect();
        assert_eq!(super::script_names(&lines), [("roundcube".to_string(), true), ("clear".to_string(), false), ("my \"list\"".to_string(), false)]);
        let got = vec!["{24} require \"fileinto\";\r\nkeep;\r\n".to_string(), "OK".to_string()];
        assert_eq!(super::script_body(&got), "require \"fileinto\";\r\nkeep;\r\n");
    }

    #[test]
    fn sasl_plain() {
        assert_eq!(super::b64(b"\0ana\0parola"), "AGFuYQBwYXJvbGE=");
    }
}
