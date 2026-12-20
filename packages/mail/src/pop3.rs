//! POP3 accounts (RFC 1939, STLS RFC 2595, XOAUTH2): mail is downloaded into folders kept on
//! this computer (Inbox, Sent, Drafts, Deleted, Junk, Archive). Messages are remembered by UIDL
//! so nothing downloads twice; optionally they are removed from the server right away or after
//! N days. Same TLS trust policy as every other connection (tls.rs).
use std::collections::HashMap;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;

use crate::error::{MailError, Result};
use crate::model::{Account, Security, ServerConfig};
use crate::NewMailAlert;
use crate::store::now;
use crate::MailEngine;

const TIMEOUT: Duration = Duration::from_secs(30);
/// Messages larger than this are skipped (still on the server), so one huge mail can't stall sync.
const MAX_MESSAGE: usize = 60 * 1024 * 1024;

trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}

pub struct Pop3 {
    io: BufReader<Box<dyn Io>>,
}

fn err(m: impl Into<String>) -> MailError {
    MailError::Net(format!("POP3: {}", m.into()))
}

async fn tls(tcp: TcpStream, host: &str) -> Result<Box<dyn Io>> {
    let name = rustls::pki_types::ServerName::try_from(host.to_string()).map_err(|e| err(e.to_string()))?;
    let s = tokio_rustls::TlsConnector::from(crate::tls::client_config())
        .connect(name, tcp)
        .await
        .map_err(|e| MailError::Net(format!("TLS: {e}")))?;
    Ok(Box::new(s))
}

/// One line from a raw socket (before TLS, for STLS).
async fn raw_line(tcp: &mut TcpStream) -> Result<String> {
    let mut out = Vec::new();
    let mut b = [0u8; 1];
    while out.len() < 4096 {
        let n = tcp.read(&mut b).await?;
        if n == 0 {
            return Err(err("connection closed"));
        }
        out.push(b[0]);
        if b[0] == b'\n' {
            break;
        }
    }
    Ok(String::from_utf8_lossy(&out).trim_end().to_string())
}

impl Pop3 {
    pub async fn connect(server: &ServerConfig, user: &str, pass: &str) -> Result<Pop3> {
        let tcp = tokio::time::timeout(TIMEOUT, TcpStream::connect((server.host.as_str(), server.port)))
            .await
            .map_err(|_| err(format!("{}:{} timed out", server.host, server.port)))?
            .map_err(|e| err(format!("{}:{}: {e}", server.host, server.port)))?;
        let (io, greeted): (Box<dyn Io>, bool) = match server.security {
            Security::Tls => (tls(tcp, &server.host).await?, false),
            Security::None => (Box::new(tcp), false),
            Security::Starttls => {
                let mut tcp = tcp;
                let g = raw_line(&mut tcp).await?;
                if !g.starts_with("+OK") {
                    return Err(err(g));
                }
                tcp.write_all(b"STLS\r\n").await?;
                let r = raw_line(&mut tcp).await?;
                if !r.starts_with("+OK") {
                    return Err(err("the server doesn't offer STLS; refusing to send the password unencrypted"));
                }
                (tls(tcp, &server.host).await?, true)
            }
        };
        let mut p = Pop3 { io: BufReader::new(io) };
        if !greeted {
            p.ok_line().await?;
        }
        match pass.strip_prefix(crate::oauth::TOKEN_PREFIX) {
            Some(token) => {
                use base64::Engine as _;
                let sasl = base64::engine::general_purpose::STANDARD.encode(format!("user={user}\x01auth=Bearer {token}\x01\x01"));
                p.cmd(&format!("AUTH XOAUTH2 {sasl}")).await.map_err(|_| MailError::Secret("sign-in rejected by the POP3 server".into()))?;
            }
            None => {
                p.cmd(&format!("USER {user}")).await?;
                p.cmd(&format!("PASS {pass}")).await.map_err(|e| MailError::Smtp(format!("authentication failed: {e}")))?;
            }
        }
        Ok(p)
    }

    async fn line(&mut self) -> Result<String> {
        let mut buf = Vec::new();
        let n = tokio::time::timeout(TIMEOUT, self.io.read_until(b'\n', &mut buf)).await.map_err(|_| err("timed out"))??;
        if n == 0 {
            return Err(err("connection closed"));
        }
        Ok(String::from_utf8_lossy(&buf).trim_end_matches(['\r', '\n']).to_string())
    }

    async fn ok_line(&mut self) -> Result<String> {
        let l = self.line().await?;
        if l.starts_with("+OK") {
            Ok(l)
        } else {
            Err(err(l.trim_start_matches("-ERR").trim().to_string()))
        }
    }

    async fn cmd(&mut self, c: &str) -> Result<String> {
        self.io.get_mut().write_all(format!("{c}\r\n").as_bytes()).await?;
        self.io.get_mut().flush().await?;
        self.ok_line().await
    }

    /// Multi-line body after +OK, dot-unstuffed, CRLF line endings.
    async fn multiline(&mut self, limit: usize) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        loop {
            let mut buf = Vec::new();
            let n = tokio::time::timeout(TIMEOUT, self.io.read_until(b'\n', &mut buf)).await.map_err(|_| err("timed out"))??;
            if n == 0 {
                return Err(err("connection closed"));
            }
            let line = buf.strip_suffix(b"\n").unwrap_or(&buf);
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            if line == b"." {
                return Ok(out);
            }
            let line = if line.starts_with(b"..") { &line[1..] } else { line };
            if out.len() + line.len() > limit {
                return Err(err("message too large"));
            }
            out.extend_from_slice(line);
            out.extend_from_slice(b"\r\n");
        }
    }

    /// (message number, unique id) for every message on the server.
    pub async fn uidl(&mut self) -> Result<Vec<(u32, String)>> {
        self.cmd("UIDL").await?;
        let body = self.multiline(16 * 1024 * 1024).await?;
        Ok(String::from_utf8_lossy(&body)
            .lines()
            .filter_map(|l| {
                let mut it = l.split_whitespace();
                Some((it.next()?.parse().ok()?, it.next()?.to_string()))
            })
            .collect())
    }

    /// Message sizes by number.
    pub async fn list(&mut self) -> Result<HashMap<u32, usize>> {
        self.cmd("LIST").await?;
        let body = self.multiline(16 * 1024 * 1024).await?;
        Ok(String::from_utf8_lossy(&body)
            .lines()
            .filter_map(|l| {
                let mut it = l.split_whitespace();
                Some((it.next()?.parse().ok()?, it.next()?.parse().ok()?))
            })
            .collect())
    }

    pub async fn retr(&mut self, n: u32) -> Result<Vec<u8>> {
        self.cmd(&format!("RETR {n}")).await?;
        self.multiline(MAX_MESSAGE).await
    }

    pub async fn dele(&mut self, n: u32) -> Result<()> {
        self.cmd(&format!("DELE {n}")).await.map(|_| ())
    }

    /// QUIT commits deletions (RFC 1939 UPDATE state).
    pub async fn quit(mut self) -> Result<()> {
        self.cmd("QUIT").await.map(|_| ())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Pop3Options {
    /// Keep a copy on the server (so webmail / a phone still see it).
    pub leave_on_server: bool,
    /// When keeping copies: remove them from the server after this many days (None = never).
    pub delete_after_days: Option<i64>,
}

impl Default for Pop3Options {
    fn default() -> Self {
        Pop3Options { leave_on_server: true, delete_after_days: None }
    }
}

/// Local folders of a POP3 account: (path, name, role).
pub const LOCAL_FOLDERS: [(&str, &str, &str); 6] =
    [("INBOX", "Inbox", "inbox"), ("Sent", "Sent", "sent"), ("Drafts", "Drafts", "drafts"), ("Trash", "Deleted", "trash"), ("Junk", "Junk", "junk"), ("Archive", "Archive", "archive")];

impl MailEngine {
    pub fn is_pop3(&self, account_id: &str) -> bool {
        self.db(|s| s.account(account_id)).ok().flatten().map(|a| a.protocol == "pop3").unwrap_or(false)
    }

    pub fn pop3_options(&self, account_id: &str) -> Pop3Options {
        self.db(|s| s.setting(&format!("pop3:{account_id}"))).ok().flatten().and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default()
    }

    pub fn set_pop3_options(&self, account_id: &str, o: &Pop3Options) -> Result<()> {
        self.db(|s| s.set_setting(&format!("pop3:{account_id}"), &serde_json::to_string(o).unwrap_or_default()))
    }

    /// Create the local folders; returns the Inbox id.
    pub(crate) fn ensure_local_folders(&self, account_id: &str) -> Result<i64> {
        let mut inbox = 0;
        for (path, name, role) in LOCAL_FOLDERS {
            let id = self.db(|s| s.upsert_folder(account_id, path, name, role, 0))?;
            if role == "inbox" {
                inbox = id;
            }
        }
        (self.notify)("folders", account_id);
        Ok(inbox)
    }

    pub(crate) async fn pop3_sync(&self, acc: &Account) -> Result<()> {
        let inbox = self.ensure_local_folders(&acc.id)?;
        let password = self.credential(&acc.id).await?;
        let opts = self.pop3_options(&acc.id);
        let mut p = Pop3::connect(&acc.imap, &acc.username, &password).await?;
        let list = p.uidl().await?;
        let sizes = p.list().await.unwrap_or_default();
        let seen: HashMap<String, i64> = self.db(|s| s.pop3_seen(&acc.id))?;
        // First download of this account: import quietly (no notifications, no rules).
        let first = seen.is_empty() && self.db(|s| s.setting(&format!("pop3-synced:{}", acc.id)))?.is_none();
        let mut new_ids = vec![];
        let now = now();
        for (n, uidl) in &list {
            match seen.get(uidl) {
                None => {
                    if sizes.get(n).copied().unwrap_or(0) > MAX_MESSAGE {
                        continue;
                    }
                    let raw = p.retr(*n).await?;
                    let id = self.ingest_local(&acc.id, inbox, &raw, false)?;
                    self.db(|s| s.pop3_mark(&acc.id, uidl, now))?;
                    new_ids.push(id);
                    if !opts.leave_on_server {
                        p.dele(*n).await?;
                    }
                }
                Some(at) => {
                    let expired = opts.delete_after_days.map(|d| now - at >= d * 86_400).unwrap_or(false);
                    if !opts.leave_on_server || expired {
                        p.dele(*n).await?;
                    }
                }
            }
        }
        p.quit().await?;
        // Forget ids the server no longer has, so the table stays small.
        let on_server: Vec<String> = list.into_iter().map(|(_, u)| u).collect();
        self.db(|s| s.pop3_forget_others(&acc.id, &on_server))?;
        self.db(|s| s.set_setting(&format!("pop3-synced:{}", acc.id), "1"))?;
        (self.notify)("messages", &acc.id);
        if !first && !new_ids.is_empty() {
            self.on_new_inbox_mail(&acc.id, &new_ids).await;
            let mut shown = 0;
            for id in &new_ids {
                if let Ok(Some(m)) = self.db(|s| s.summary(*id)) {
                    if !m.seen && !m.is_bulk && shown < 3 {
                        shown += 1;
                        (self.on_new)(&NewMailAlert {
                            account_id: acc.id.clone(),
                            message_id: *id,
                            from: if m.from.name.is_empty() { m.from.email } else { m.from.name },
                            subject: m.subject,
                            preview: m.preview,
                        });
                    }
                }
            }
        }
        Ok(())
    }

    /// Connection check for the account setup screen.
    pub(crate) async fn pop3_test(&self, server: &ServerConfig, user: &str, password: &str) -> Result<usize> {
        let mut p = Pop3::connect(server, user, password).await?;
        let n = p.uidl().await?.len();
        p.quit().await?;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncWriteExt;

    /// A tiny scripted POP3 server: checks the client's commands and parsing.
    #[tokio::test]
    async fn talks_pop3() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let (s, _) = listener.accept().await.unwrap();
            let mut s = BufReader::new(s);
            s.get_mut().write_all(b"+OK ready\r\n").await.unwrap();
            let mut log = vec![];
            loop {
                let mut l = String::new();
                if s.read_line(&mut l).await.unwrap() == 0 {
                    break;
                }
                let l = l.trim_end().to_string();
                log.push(l.clone());
                let reply: &[u8] = match l.split(' ').next().unwrap() {
                    "USER" => b"+OK\r\n",
                    "PASS" => if l.ends_with("parola") { b"+OK logged in\r\n" } else { b"-ERR bad password\r\n" },
                    "UIDL" => b"+OK\r\n1 aaa\r\n2 bbb\r\n.\r\n",
                    "LIST" => b"+OK\r\n1 40\r\n2 50\r\n.\r\n",
                    "RETR" => b"+OK\r\nSubject: Salut\r\n\r\n..dot line\r\nend\r\n.\r\n",
                    "DELE" => b"+OK deleted\r\n",
                    "QUIT" => b"+OK bye\r\n",
                    _ => b"-ERR ?\r\n",
                };
                s.get_mut().write_all(reply).await.unwrap();
                if l == "QUIT" {
                    break;
                }
            }
            log
        });
        let cfg = ServerConfig { host: "127.0.0.1".into(), port, security: Security::None };
        let mut p = Pop3::connect(&cfg, "ana", "parola").await.unwrap();
        assert_eq!(p.uidl().await.unwrap(), vec![(1, "aaa".to_string()), (2, "bbb".to_string())]);
        assert_eq!(p.list().await.unwrap().get(&2), Some(&50));
        assert_eq!(p.retr(1).await.unwrap(), b"Subject: Salut\r\n\r\n.dot line\r\nend\r\n");
        p.dele(2).await.unwrap();
        p.quit().await.unwrap();
        let log = server.await.unwrap();
        assert_eq!(log, ["USER ana", "PASS parola", "UIDL", "LIST", "RETR 1", "DELE 2", "QUIT"]);
    }
}

impl MailEngine {
    /// Store a downloaded / sent message in a local folder; returns its id.
    pub(crate) fn ingest_local(&self, account_id: &str, folder_id: i64, data: &[u8], seen: bool) -> Result<i64> {
        let p = crate::parse::parse(data);
        let uid = self.db(|s| s.max_uid(folder_id))? + 1;
        let msg = crate::store::NewMessage {
            account_id: account_id.into(),
            folder_id,
            uid,
            message_id: p.as_ref().map(|p| p.message_id.clone()).unwrap_or_default(),
            thread_id: p.as_ref().map(|p| p.thread_id.clone()).unwrap_or_default(),
            subject: p.as_ref().map(|p| p.subject.clone()).unwrap_or_default(),
            from: p.as_ref().map(|p| p.from.clone()).unwrap_or(crate::model::Address { name: String::new(), email: String::new() }),
            to: p.as_ref().map(|p| p.to.clone()).unwrap_or_default(),
            cc: p.as_ref().map(|p| p.cc.clone()).unwrap_or_default(),
            date: p.as_ref().map(|p| p.date).filter(|d| *d > 0).unwrap_or_else(now),
            preview: p.as_ref().map(|p| p.preview.clone()).unwrap_or_default(),
            body_text: p.as_ref().map(|p| p.body_text.clone()).unwrap_or_default(),
            seen,
            flagged: false,
            answered: false,
            has_attachments: p.as_ref().map(|p| p.has_attachments).unwrap_or(false),
            has_invite: p.as_ref().map(|p| p.has_invite).unwrap_or(false),
            is_bulk: p.as_ref().map(|p| p.is_bulk).unwrap_or(false),
            keywords: vec![],
            size: data.len() as u32,
            eml_path: None,
        };
        let id = self.db(|s| s.insert_message(&msg))?;
        let path = self.save_eml(account_id, id, data)?;
        self.db(|s| {
            s.conn.execute("UPDATE messages SET eml_path=?2 WHERE id=?1", rusqlite::params![id, path])?;
            Ok(())
        })?;
        Ok(id)
    }

    /// Move messages of POP3 accounts between their local folders (Deleted twice = gone).
    pub(crate) fn move_local_messages(&self, ids: &[i64], role: Option<&str>, folder_id: Option<i64>) -> Result<()> {
        for &id in ids {
            let Some(m) = self.db(|s| s.summary(id))? else { continue };
            let Some((_, src, ..)) = self.db(|s| s.locate(id))? else { continue };
            let dest = match (role, folder_id) {
                (_, Some(f)) => self.db(|s| s.folder(f))?,
                (Some(r), None) => self.db(|s| s.folder_by_role(&m.account_id, r))?,
                _ => None,
            };
            match dest {
                Some(d) if d.account_id != m.account_id => return Err(MailError::Other("moving between accounts is not supported yet".into())),
                Some(d) if d.id != src => self.db(|s| s.move_local(id, d.id))?,
                _ if role == Some("trash") => self.db(|s| s.delete_message(id))?,
                _ => return Err(MailError::Other(format!("no {} folder on this account", role.unwrap_or("target")))),
            }
        }
        if !ids.is_empty() {
            (self.notify)("messages", "");
            (self.notify)("folders", "");
        }
        Ok(())
    }
}
