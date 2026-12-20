//! JMAP accounts (RFC 8620 core, RFC 8621 mail): Fastmail, Stalwart and other JMAP servers.
//!
//! The local store stays the same as for IMAP: a folder per mailbox (path = the JMAP mailbox id)
//! and one row per (mailbox, message). Each JMAP email id gets a stable number in `jmap_map`, used as
//! the row's uid, so every action that works on (folder, uids) works for JMAP too.
//! Sync: Mailbox/get, then Email/query on first sync (newest 1,500 per mailbox, like IMAP) and
//! Email/changes afterwards. Flags, moves and deletes go through Email/set; Sent copies and drafts
//! through blob upload + Email/import. Sending stays on SMTP (every JMAP provider offers it).
use std::collections::{HashMap, HashSet};
use std::time::Duration;

use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};

use crate::error::{MailError, Result};
use crate::model::{Account, AccountConfig, Address, Check};
use crate::store::NewMessage;
use crate::{parse, MailEngine};

const CORE: &str = "urn:ietf:params:jmap:core";
const MAIL: &str = "urn:ietf:params:jmap:mail";
const FIRST_SYNC: usize = 1500;
const BODY_LIMIT: i64 = 2 * 1024 * 1024;

fn err(e: impl std::fmt::Display) -> MailError {
    MailError::Net(format!("JMAP: {e}"))
}

/// A logged-in JMAP session.
pub struct Jmap {
    http: reqwest::Client,
    auth: String,
    pub api_url: String,
    download_url: String,
    upload_url: String,
    event_source_url: String,
    pub account_id: String,
}

/// The session resource URL for a host or URL ("api.fastmail.com", "https://mail.firma.ro/jmap").
pub fn session_url(host: &str, port: u16) -> String {
    let h = host.trim().trim_end_matches('/');
    if h.starts_with("http://") || h.starts_with("https://") {
        if h.contains("/.well-known/jmap") || h.ends_with("/session") || h.ends_with("/jmap") {
            return h.to_string();
        }
        return format!("{h}/.well-known/jmap");
    }
    if port == 443 || port == 0 {
        format!("https://{h}/.well-known/jmap")
    } else {
        format!("https://{h}:{port}/.well-known/jmap")
    }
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

impl Jmap {
    /// Log in: Basic auth with the (app) password, or a Bearer API token / OAuth access token.
    pub async fn connect(host: &str, port: u16, user: &str, secret: &str) -> Result<Self> {
        let http = crate::tls::http_client(Duration::from_secs(30));
        let url = session_url(host, port);
        let token = secret.strip_prefix(crate::oauth::TOKEN_PREFIX);
        let mut tries: Vec<String> = vec![];
        match token {
            Some(t) => tries.push(format!("Bearer {t}")),
            None => {
                tries.push(format!("Basic {}", b64(format!("{user}:{secret}").as_bytes())));
                tries.push(format!("Bearer {secret}")); // Fastmail API tokens
            }
        }
        let mut last = String::new();
        for auth in tries {
            let resp = http.get(&url).header("Authorization", &auth).send().await.map_err(err)?;
            let status = resp.status();
            if status.as_u16() == 401 {
                last = "wrong user name or password (or API token)".into();
                continue;
            }
            let text = resp.text().await.map_err(err)?;
            if !status.is_success() {
                return Err(err(format!("{status} from {url}")));
            }
            let s: Value = serde_json::from_str(&text).map_err(|_| err(format!("{url} is not a JMAP server")))?;
            let account_id = s["primaryAccounts"][MAIL].as_str().ok_or_else(|| err("the server has no mail account for this user"))?.to_string();
            let base = reqwest::Url::parse(&url).map_err(err)?;
            let abs = |k: &str| -> String {
                let v = s[k].as_str().unwrap_or_default();
                base.join(v).map(|u| u.to_string()).unwrap_or_else(|_| v.to_string()).replace("%7B", "{").replace("%7D", "}")
            };
            let mut urls = [abs("apiUrl"), abs("downloadUrl"), abs("uploadUrl"), abs("eventSourceUrl")];
            for u in urls.iter_mut() {
                *u = reachable(u, &base).await;
            }
            let [api_url, download_url, upload_url, event_source_url] = urls;
            return Ok(Jmap { http, auth, api_url, download_url, upload_url, event_source_url, account_id });
        }
        Err(MailError::Net(format!("JMAP: {last}")))
    }

    /// One request with several method calls; returns the method responses.
    pub async fn call(&self, calls: Vec<Value>) -> Result<Vec<Value>> {
        self.call_using(calls, &[]).await
    }

    /// With extra capabilities (only those the call needs: servers reject unknown ones).
    pub async fn call_using(&self, calls: Vec<Value>, extra: &[&str]) -> Result<Vec<Value>> {
        let using: Vec<&str> = [CORE, MAIL].into_iter().chain(extra.iter().copied()).collect();
        let body = json!({ "using": using, "methodCalls": calls });
        let resp = self
            .http
            .post(&self.api_url)
            .header("Authorization", &self.auth)
            .header("Content-Type", "application/json")
            .body(serde_json::to_vec(&body).unwrap_or_default())
            .send()
            .await
            .map_err(err)?;
        let status = resp.status();
        let text = resp.text().await.map_err(err)?;
        if !status.is_success() {
            return Err(err(format!("{status}: {}", text.chars().take(200).collect::<String>())));
        }
        let v: Value = serde_json::from_str(&text).map_err(err)?;
        let out = v["methodResponses"].as_array().cloned().unwrap_or_default();
        for r in &out {
            if r[0] == "error" {
                return Err(err(format!("{}: {}", r[1]["type"].as_str().unwrap_or("error"), r[1]["description"].as_str().unwrap_or_default())));
            }
        }
        Ok(out)
    }

    /// Single call → its arguments.
    pub async fn one(&self, method: &str, args: Value) -> Result<Value> {
        let extra: &[&str] = if method.starts_with("VacationResponse/") { &["urn:ietf:params:jmap:vacationresponse"] } else { &[] };
        let mut r = self.call_using(vec![json!([method, args, "0"])], extra).await?;
        Ok(r.pop().map(|x| x[1].clone()).unwrap_or(Value::Null))
    }

    /// Push (RFC 8620 §7.3): wait for a StateChange on the server's event stream. Ok(true) when
    /// something changed, Ok(false) when the stream ended; Err when the server has no push.
    pub async fn wait_change(&self, max: Duration) -> Result<bool> {
        if self.event_source_url.is_empty() {
            return Err(err("no event source"));
        }
        let url = self
            .event_source_url
            .replace("{types}", "Email,Mailbox")
            .replace("{closeafter}", "state")
            .replace("{ping}", "60");
        let client = reqwest::Client::builder().use_preconfigured_tls((*crate::tls::client_config()).clone()).build().map_err(err)?;
        let mut resp = client.get(&url).header("Authorization", &self.auth).header("Accept", "text/event-stream").send().await.map_err(err)?;
        if !resp.status().is_success() {
            return Err(err(format!("event source {}", resp.status())));
        }
        let deadline = tokio::time::Instant::now() + max;
        let mut buf = String::new();
        loop {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            if left.is_zero() {
                return Ok(false);
            }
            match tokio::time::timeout(left, resp.chunk()).await {
                Err(_) => return Ok(false),
                Ok(Ok(Some(c))) => {
                    buf.push_str(&String::from_utf8_lossy(&c));
                    if buf.contains("event: state") || buf.contains("\"@type\":\"StateChange\"") || buf.contains("StateChange") {
                        return Ok(true);
                    }
                    if buf.len() > 65_536 {
                        buf.clear();
                    }
                }
                Ok(Ok(None)) => return Ok(false),
                Ok(Err(e)) => return Err(err(e)),
            }
        }
    }

    pub async fn download(&self, blob: &str) -> Result<Vec<u8>> {
        let url = self.download_url.replace("{accountId}", &self.account_id).replace("{blobId}", blob).replace("{name}", "message.eml").replace("{type}", "message/rfc822");
        let resp = self.http.get(&url).header("Authorization", &self.auth).send().await.map_err(err)?;
        if !resp.status().is_success() {
            return Err(err(format!("download {}", resp.status())));
        }
        Ok(resp.bytes().await.map_err(err)?.to_vec())
    }

    pub async fn upload(&self, data: &[u8]) -> Result<String> {
        let url = self.upload_url.replace("{accountId}", &self.account_id);
        let resp = self.http.post(&url).header("Authorization", &self.auth).header("Content-Type", "message/rfc822").body(data.to_vec()).send().await.map_err(err)?;
        let v: Value = serde_json::from_str(&resp.text().await.map_err(err)?).map_err(err)?;
        v["blobId"].as_str().map(String::from).ok_or_else(|| err("upload failed"))
    }

    /// Put a message into a mailbox (Sent copy, draft, import, transfer).
    pub async fn import(&self, mailbox: &str, raw: &[u8], keywords: &[&str], received: Option<i64>) -> Result<String> {
        let blob = self.upload(raw).await?;
        let kw: serde_json::Map<String, Value> = keywords.iter().map(|k| (k.to_string(), Value::Bool(true))).collect();
        let mut e = json!({ "blobId": blob, "mailboxIds": { mailbox: true }, "keywords": kw });
        if let Some(t) = received.filter(|t| *t > 0).and_then(|t| chrono::DateTime::from_timestamp(t, 0)) {
            e["receivedAt"] = json!(t.format("%Y-%m-%dT%H:%M:%SZ").to_string());
        }
        let r = self.one("Email/import", json!({ "accountId": self.account_id, "emails": { "m": e } })).await?;
        if let Some(id) = r["created"]["m"]["id"].as_str() {
            return Ok(id.to_string());
        }
        // The same message already there (RFC 8621 §4.8: alreadyExists) counts as done.
        if let Some(id) = r["notCreated"]["m"]["existingId"].as_str() {
            return Ok(id.to_string());
        }
        Err(err(format!("import refused: {}", r["notCreated"]["m"]["type"].as_str().unwrap_or("?"))))
    }
}

/// A server behind a proxy (or set up with an internal name) may advertise URLs on a host that
/// doesn't resolve from here: then use the host the session came from.
async fn reachable(url: &str, session: &reqwest::Url) -> String {
    let Ok(u) = reqwest::Url::parse(&url.replace('{', "%7B").replace('}', "%7D")) else { return url.to_string() };
    let (Some(host), Some(port)) = (u.host_str(), u.port_or_known_default()) else { return url.to_string() };
    if Some(host) == session.host_str() || tokio::net::lookup_host((host, port)).await.map(|mut a| a.next().is_some()).unwrap_or(false) {
        return url.to_string();
    }
    let mut fixed = u.clone();
    let _ = fixed.set_host(session.host_str());
    let _ = fixed.set_port(session.port());
    let _ = fixed.set_scheme(session.scheme());
    fixed.to_string().replace("%7B", "{").replace("%7D", "}")
}

/// Clear Mail's flags from JMAP keywords.
fn flags(e: &Value) -> (bool, bool, bool, Vec<String>) {
    let kw = e["keywords"].as_object().cloned().unwrap_or_default();
    let has = |k: &str| kw.get(k).and_then(Value::as_bool).unwrap_or(false);
    let cats = kw.keys().filter(|k| !k.starts_with('$') && crate::imap::keyword_to_category(k).is_some()).cloned().collect();
    (has("$seen"), has("$flagged"), has("$answered"), cats)
}

fn ts(v: &Value) -> i64 {
    v.as_str().and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok()).map(|d| d.timestamp()).unwrap_or(0)
}

const PROPS: [&str; 15] = ["id", "blobId", "mailboxIds", "keywords", "receivedAt", "size", "messageId", "threadId", "subject", "from", "to", "cc", "sentAt", "preview", "hasAttachment"];

fn addrs(v: &Value) -> Vec<Address> {
    v.as_array().map(|a| a.iter().map(|x| Address { name: x["name"].as_str().unwrap_or_default().into(), email: x["email"].as_str().unwrap_or_default().into() }).collect()).unwrap_or_default()
}

impl MailEngine {
    pub(crate) fn is_jmap(&self, account_id: &str) -> bool {
        self.db(|s| s.account(account_id)).ok().flatten().is_some_and(|a| a.protocol == "jmap")
    }

    pub(crate) async fn jmap(&self, account_id: &str) -> Result<Jmap> {
        let acc = self.db(|s| s.account(account_id))?.ok_or_else(|| MailError::Other("account not found".into()))?;
        let secret = self.credential(account_id).await?;
        Jmap::connect(&acc.imap.host, acc.imap.port, &acc.username, &secret).await
    }

    pub(crate) async fn jmap_test(&self, cfg: &AccountConfig, secret: &str) -> Vec<Check> {
        let t = std::time::Instant::now();
        let mut checks = vec![];
        match Jmap::connect(&cfg.imap.host, cfg.imap.port, &cfg.username, secret).await {
            Ok(j) => {
                checks.push(Check { label: "jmap-login".into(), ok: true, detail: cfg.imap.host.clone(), ms: t.elapsed().as_millis() });
                let t = std::time::Instant::now();
                match j.one("Mailbox/get", json!({ "accountId": j.account_id, "ids": null, "properties": ["id"] })).await {
                    Ok(r) => checks.push(Check { label: "imap-folders".into(), ok: true, detail: r["list"].as_array().map(|l| l.len()).unwrap_or(0).to_string(), ms: t.elapsed().as_millis() }),
                    Err(e) => checks.push(Check { label: "imap-folders".into(), ok: false, detail: e.to_string(), ms: t.elapsed().as_millis() }),
                }
            }
            Err(e) => checks.push(Check { label: "jmap-login".into(), ok: false, detail: e.to_string(), ms: t.elapsed().as_millis() }),
        }
        checks
    }

    fn jmap_db(&self) -> Result<()> {
        self.db(|s| {
            s.conn.execute_batch(
                "CREATE TABLE IF NOT EXISTS jmap_map (account_id TEXT NOT NULL, email_id TEXT NOT NULL, num INTEGER NOT NULL, blob_id TEXT NOT NULL DEFAULT '',
                   PRIMARY KEY (account_id, email_id));
                 CREATE UNIQUE INDEX IF NOT EXISTS jmap_map_num ON jmap_map(account_id, num);",
            )?;
            Ok(())
        })
    }

    /// The stable number of a JMAP email (the uid of its rows).
    fn jmap_num(&self, account: &str, email_id: &str, blob: &str) -> Result<u32> {
        self.db(|s| {
            if let Some(n) = s.conn.query_row("SELECT num FROM jmap_map WHERE account_id=?1 AND email_id=?2", params![account, email_id], |r| r.get::<_, i64>(0)).optional()? {
                s.conn.execute("UPDATE jmap_map SET blob_id=?3 WHERE account_id=?1 AND email_id=?2 AND blob_id<>?3", params![account, email_id, blob])?;
                return Ok(n as u32);
            }
            let n: i64 = s.conn.query_row("SELECT COALESCE(MAX(num), 0) + 1 FROM jmap_map WHERE account_id=?1", params![account], |r| r.get(0))?;
            s.conn.execute("INSERT INTO jmap_map (account_id, email_id, num, blob_id) VALUES (?1,?2,?3,?4)", params![account, email_id, n, blob])?;
            Ok(n as u32)
        })
    }

    /// (email id, blob id) of a row's uid.
    pub(crate) fn jmap_ids(&self, account: &str, num: u32) -> Result<Option<(String, String)>> {
        self.db(|s| Ok(s.conn.query_row("SELECT email_id, blob_id FROM jmap_map WHERE account_id=?1 AND num=?2", params![account, num as i64], |r| Ok((r.get(0)?, r.get(1)?))).optional()?))
    }

    /// Mailboxes → folders (path = mailbox id). Returns mailbox id → folder id.
    async fn jmap_mailboxes(&self, j: &Jmap, account: &str) -> Result<HashMap<String, (i64, String)>> {
        let r = j.one("Mailbox/get", json!({ "accountId": j.account_id, "ids": null })).await?;
        let list = r["list"].as_array().cloned().unwrap_or_default();
        let parent: HashMap<String, Option<String>> = list.iter().map(|m| (m["id"].as_str().unwrap_or_default().to_string(), m["parentId"].as_str().map(String::from))).collect();
        let mut out = HashMap::new();
        let mut keep = vec![];
        for m in &list {
            let id = m["id"].as_str().unwrap_or_default().to_string();
            let mut depth = 0;
            let mut p = parent.get(&id).cloned().flatten();
            while let Some(x) = p {
                depth += 1;
                p = parent.get(&x).cloned().flatten();
                if depth > 20 {
                    break;
                }
            }
            let role = m["role"].as_str().unwrap_or_default().to_string();
            let role = if role == "archive" || ["inbox", "sent", "drafts", "trash", "junk"].contains(&role.as_str()) { role } else { String::new() };
            let name = m["name"].as_str().unwrap_or_default().to_string();
            let fid = self.db(|s| s.upsert_folder(account, &id, &name, &role, depth))?;
            out.insert(id.clone(), (fid, role));
            keep.push(id);
        }
        self.db(|s| s.retain_folders(account, &keep))?;
        Ok(out)
    }

    /// Bring one email's rows in line with the server (mailboxes, flags; new rows downloaded).
    async fn jmap_apply(&self, j: &Jmap, account: &str, e: &Value, folders: &HashMap<String, (i64, String)>) -> Result<Vec<i64>> {
        let id = e["id"].as_str().unwrap_or_default();
        let blob = e["blobId"].as_str().unwrap_or_default();
        let num = self.jmap_num(account, id, blob)?;
        let (seen, flagged, answered, keywords) = flags(e);
        let want: HashSet<i64> = e["mailboxIds"].as_object().map(|m| m.keys().filter_map(|k| folders.get(k).map(|f| f.0)).collect()).unwrap_or_default();
        let have: Vec<(i64, i64, Option<String>)> = self.db(|s| {
            let mut st = s.conn.prepare("SELECT id, folder_id, eml_path FROM messages WHERE account_id=?1 AND uid=?2")?;
            let rows = st.query_map(params![account, num as i64], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            Ok(rows.filter_map(|r| r.ok()).collect())
        })?;
        for (row, folder, _) in &have {
            if want.contains(folder) {
                self.db(|s| s.update_flags(*folder, num, seen, flagged, answered, &keywords))?;
            } else {
                self.db(|s| s.delete_message(*row))?;
            }
        }
        let missing: Vec<i64> = want.iter().copied().filter(|f| !have.iter().any(|h| h.1 == *f)).collect();
        if missing.is_empty() {
            return Ok(vec![]);
        }
        let size = e["size"].as_i64().unwrap_or(0);
        let raw = if size <= BODY_LIMIT { j.download(blob).await.ok() } else { None };
        let p = raw.as_deref().and_then(parse::parse);
        let mut new = vec![];
        for folder in missing {
            let msg = NewMessage {
                account_id: account.into(),
                folder_id: folder,
                uid: num,
                message_id: p.as_ref().map(|p| p.message_id.clone()).or_else(|| e["messageId"][0].as_str().map(|m| format!("<{m}>"))).unwrap_or_default(),
                thread_id: p.as_ref().map(|p| p.thread_id.clone()).unwrap_or_else(|| e["threadId"].as_str().unwrap_or_default().to_string()),
                subject: p.as_ref().map(|p| p.subject.clone()).unwrap_or_else(|| e["subject"].as_str().unwrap_or_default().to_string()),
                from: p.as_ref().map(|p| p.from.clone()).or_else(|| addrs(&e["from"]).into_iter().next()).unwrap_or(Address { name: String::new(), email: String::new() }),
                to: p.as_ref().map(|p| p.to.clone()).unwrap_or_else(|| addrs(&e["to"])),
                cc: p.as_ref().map(|p| p.cc.clone()).unwrap_or_else(|| addrs(&e["cc"])),
                date: p.as_ref().map(|p| p.date).filter(|d| *d > 0).unwrap_or_else(|| ts(&e["receivedAt"])),
                preview: p.as_ref().map(|p| p.preview.clone()).unwrap_or_else(|| e["preview"].as_str().unwrap_or_default().to_string()),
                body_text: p.as_ref().map(|p| p.body_text.clone()).unwrap_or_default(),
                seen,
                flagged,
                answered,
                has_attachments: p.as_ref().map(|p| p.has_attachments).unwrap_or_else(|| e["hasAttachment"].as_bool().unwrap_or(false)),
                has_invite: p.as_ref().map(|p| p.has_invite).unwrap_or(false),
                is_bulk: p.as_ref().map(|p| p.is_bulk).unwrap_or(false),
                keywords: keywords.clone(),
                size: size as u32,
                eml_path: None,
            };
            let rid = self.db(|s| s.insert_message(&msg))?;
            if let Some(r) = &raw {
                let path = self.save_eml(account, rid, r)?;
                self.db(|s| {
                    s.conn.execute("UPDATE messages SET eml_path=?2 WHERE id=?1", params![rid, path])?;
                    Ok(())
                })?;
            }
            new.push(rid);
        }
        Ok(new)
    }

    async fn jmap_get(&self, j: &Jmap, ids: &[String]) -> Result<Vec<Value>> {
        let mut out = vec![];
        for chunk in ids.chunks(200) {
            let r = j.one("Email/get", json!({ "accountId": j.account_id, "ids": chunk, "properties": PROPS })).await?;
            out.extend(r["list"].as_array().cloned().unwrap_or_default());
        }
        Ok(out)
    }

    /// Full or incremental sync of a JMAP account. Returns the new Inbox rows.
    pub(crate) async fn jmap_sync(&self, acc: &Account) -> Result<Vec<i64>> {
        self.jmap_db()?;
        let j = self.jmap(&acc.id).await?;
        let folders = self.jmap_mailboxes(&j, &acc.id).await?;
        (self.notify)("folders", &acc.id);
        let state_key = format!("jmap-state:{}", acc.id);
        let since = self.db(|s| s.setting(&state_key))?;
        let mut changed: Vec<String> = vec![];
        let mut destroyed: Vec<String> = vec![];
        let mut first = since.is_none();
        let mut new_state = String::new();
        if let Some(st) = since {
            let mut state = st;
            loop {
                match j.one("Email/changes", json!({ "accountId": j.account_id, "sinceState": state, "maxChanges": 500 })).await {
                    Ok(r) => {
                        for k in ["created", "updated"] {
                            changed.extend(r[k].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(String::from)));
                        }
                        destroyed.extend(r["destroyed"].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(String::from)));
                        state = r["newState"].as_str().unwrap_or_default().to_string();
                        if !r["hasMoreChanges"].as_bool().unwrap_or(false) {
                            new_state = state;
                            break;
                        }
                    }
                    Err(e) if e.to_string().contains("cannotCalculateChanges") => {
                        first = true; // too old: start over
                        break;
                    }
                    Err(e) => return Err(e),
                }
            }
        }
        let inbox = folders.values().find(|f| f.1 == "inbox").map(|f| f.0);
        let mut new_inbox = vec![];
        if first {
            // State first, so mail arriving during the first sync comes with the next changes.
            let st = j.one("Email/get", json!({ "accountId": j.account_id, "ids": [], "properties": ["id"] })).await?;
            new_state = st["state"].as_str().unwrap_or_default().to_string();
            // Newest messages of every mailbox, like the IMAP first sync.
            let mut ids: Vec<String> = vec![];
            for mb in folders.keys() {
                let r = j
                    .one("Email/query", json!({ "accountId": j.account_id, "filter": { "inMailbox": mb }, "sort": [{ "property": "receivedAt", "isAscending": false }], "limit": FIRST_SYNC }))
                    .await?;
                ids.extend(r["ids"].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(String::from)));
            }
            ids.sort();
            ids.dedup();
            changed = ids;
        }
        for e in self.jmap_get(&j, &changed).await? {
            let rows = self.jmap_apply(&j, &acc.id, &e, &folders).await?;
            if !first {
                new_inbox.extend(rows.into_iter().filter(|r| self.db(|s| s.summary(*r)).ok().flatten().is_some_and(|m| Some(m.folder_id) == inbox)));
            }
        }
        for id in destroyed {
            let rows: Vec<i64> = self.db(|s| {
                let mut st = s.conn.prepare("SELECT m.id FROM messages m JOIN jmap_map j ON j.account_id=m.account_id AND j.num=m.uid WHERE m.account_id=?1 AND j.email_id=?2")?;
                let rows = st.query_map(params![acc.id, id], |r| r.get(0))?;
                Ok(rows.filter_map(|r| r.ok()).collect())
            })?;
            for r in rows {
                self.db(|s| s.delete_message(r))?;
            }
        }
        if !new_state.is_empty() {
            self.db(|s| s.set_setting(&state_key, &new_state))?;
        }
        (self.notify)("messages", &acc.id);
        Ok(new_inbox)
    }

    /// Email ids for rows (uids) of an account.
    fn jmap_email_ids(&self, account: &str, uids: &[u32]) -> Result<Vec<String>> {
        Ok(uids.iter().filter_map(|u| self.jmap_ids(account, *u).ok().flatten().map(|x| x.0)).collect())
    }

    pub(crate) async fn jmap_set_keywords(&self, account: &str, uids: &[u32], changes: &[(&str, bool)]) -> Result<()> {
        let j = self.jmap(account).await?;
        let mut update = serde_json::Map::new();
        for id in self.jmap_email_ids(account, uids)? {
            let mut patch = serde_json::Map::new();
            for (k, v) in changes {
                patch.insert(format!("keywords/{k}"), if *v { Value::Bool(true) } else { Value::Null });
            }
            update.insert(id, Value::Object(patch));
        }
        if !update.is_empty() {
            j.one("Email/set", json!({ "accountId": j.account_id, "update": update })).await?;
        }
        Ok(())
    }

    /// Move rows from one mailbox to another, or destroy them (`to` = None).
    pub(crate) async fn jmap_move(&self, account: &str, uids: &[u32], from: &str, to: Option<&str>) -> Result<()> {
        let j = self.jmap(account).await?;
        let ids = self.jmap_email_ids(account, uids)?;
        if ids.is_empty() {
            return Ok(());
        }
        match to {
            Some(to) => {
                let update: serde_json::Map<String, Value> = ids.iter().map(|id| (id.clone(), json!({ format!("mailboxIds/{from}"): null, format!("mailboxIds/{to}"): true }))).collect();
                j.one("Email/set", json!({ "accountId": j.account_id, "update": update })).await?;
            }
            None => {
                j.one("Email/set", json!({ "accountId": j.account_id, "destroy": ids })).await?;
            }
        }
        Ok(())
    }

    pub(crate) async fn jmap_raw(&self, account: &str, uid: u32) -> Result<Vec<u8>> {
        let (_, blob) = self.jmap_ids(account, uid)?.ok_or_else(|| MailError::Other("message not found".into()))?;
        self.jmap(account).await?.download(&blob).await
    }

    /// Remove the server copy of a Clear Mail draft: by the id remembered when it was uploaded (search
    /// indexes lag behind), plus anything a search finds with its Message-ID.
    pub(crate) async fn jmap_drop_draft(&self, j: &Jmap, account: &str, drafts_mailbox: &str, draft_id: &str, message_id: &str) -> Result<()> {
        let key = format!("jmap-draft:{account}:{draft_id}");
        let mut ids: Vec<String> = self.db(|s| s.setting(&key))?.into_iter().collect();
        ids.extend(self.jmap_find(j, drafts_mailbox, message_id).await.unwrap_or_default());
        ids.sort();
        ids.dedup();
        if !ids.is_empty() {
            j.one("Email/set", json!({ "accountId": j.account_id, "destroy": ids })).await?;
        }
        self.db(|s| {
            s.conn.execute("DELETE FROM settings WHERE key=?1", params![key])?;
            Ok(())
        })
    }

    pub(crate) fn jmap_remember_draft(&self, account: &str, draft_id: &str, email_id: &str) -> Result<()> {
        self.db(|s| s.set_setting(&format!("jmap-draft:{account}:{draft_id}"), email_id))
    }

    /// Ids of messages with this Message-ID in a mailbox (to replace a server draft).
    pub(crate) async fn jmap_find(&self, j: &Jmap, mailbox: &str, message_id: &str) -> Result<Vec<String>> {
        let r = j
            .one("Email/query", json!({ "accountId": j.account_id, "filter": { "operator": "AND", "conditions": [{ "inMailbox": mailbox }, { "header": ["Message-ID", message_id.trim_matches(['<', '>'])] }] } }))
            .await?;
        Ok(r["ids"].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(String::from)).collect())
    }
}

impl Jmap {
    /// Mailbox id → "Parent/Child" names.
    pub async fn paths(&self) -> Result<HashMap<String, String>> {
        let r = self.one("Mailbox/get", json!({ "accountId": self.account_id, "ids": null, "properties": ["id", "name", "parentId"] })).await?;
        let list = r["list"].as_array().cloned().unwrap_or_default();
        let by: HashMap<String, (String, Option<String>)> =
            list.iter().map(|m| (m["id"].as_str().unwrap_or_default().to_string(), (m["name"].as_str().unwrap_or_default().to_string(), m["parentId"].as_str().map(String::from)))).collect();
        let mut out = HashMap::new();
        for id in by.keys() {
            let mut parts = vec![];
            let mut cur = Some(id.clone());
            while let Some(c) = cur {
                let Some((name, parent)) = by.get(&c) else { break };
                parts.push(name.clone());
                cur = parent.clone();
                if parts.len() > 20 {
                    break;
                }
            }
            parts.reverse();
            out.insert(id.clone(), parts.join("/"));
        }
        Ok(out)
    }

    /// The mailbox for "A/B/C", created level by level when missing.
    pub async fn ensure_path(&self, parts: &[String]) -> Result<String> {
        let r = self.one("Mailbox/get", json!({ "accountId": self.account_id, "ids": null, "properties": ["id", "name", "parentId"] })).await?;
        let mut list: Vec<(String, String, Option<String>)> = r["list"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|m| (m["id"].as_str().unwrap_or_default().to_string(), m["name"].as_str().unwrap_or_default().to_string(), m["parentId"].as_str().map(String::from)))
            .collect();
        let mut parent: Option<String> = None;
        for part in parts {
            let found = list.iter().find(|(_, n, p)| n == part && *p == parent).map(|x| x.0.clone());
            let id = match found {
                Some(id) => id,
                None => {
                    let c = self.one("Mailbox/set", json!({ "accountId": self.account_id, "create": { "m": { "name": part, "parentId": parent } } })).await?;
                    let id = c["created"]["m"]["id"].as_str().map(String::from).ok_or_else(|| err(format!("can't create folder {part}")))?;
                    list.push((id.clone(), part.clone(), parent.clone()));
                    id
                }
            };
            parent = Some(id);
        }
        parent.ok_or_else(|| err("empty folder path"))
    }

    /// Every email id in a mailbox (oldest first), optionally received before a time.
    pub async fn list_all(&self, mailbox: &str, before: Option<i64>) -> Result<Vec<String>> {
        let mut filter = json!({ "inMailbox": mailbox });
        if let Some(t) = before.and_then(|b| chrono::DateTime::from_timestamp(b, 0)) {
            filter["before"] = json!(t.format("%Y-%m-%dT%H:%M:%SZ").to_string());
        }
        let mut out = vec![];
        loop {
            let r = self
                .one("Email/query", json!({ "accountId": self.account_id, "filter": filter, "sort": [{ "property": "receivedAt", "isAscending": true }], "position": out.len(), "limit": 500 }))
                .await?;
            let ids: Vec<String> = r["ids"].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(String::from)).collect();
            if ids.is_empty() {
                break;
            }
            out.extend(ids);
        }
        Ok(out)
    }

    /// (id, blobId, keywords, receivedAt) of some emails.
    pub async fn meta(&self, ids: &[String]) -> Result<Vec<(String, String, (bool, bool, bool), i64)>> {
        let r = self.one("Email/get", json!({ "accountId": self.account_id, "ids": ids, "properties": ["id", "blobId", "keywords", "receivedAt"] })).await?;
        Ok(r["list"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|e| {
                let (s, f, a, _) = flags(e);
                (e["id"].as_str().unwrap_or_default().to_string(), e["blobId"].as_str().unwrap_or_default().to_string(), (s, f, a), ts(&e["receivedAt"]))
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_urls() {
        assert_eq!(session_url("api.fastmail.com", 443), "https://api.fastmail.com/.well-known/jmap");
        assert_eq!(session_url("localhost", 8443), "https://localhost:8443/.well-known/jmap");
        assert_eq!(session_url("https://mail.firma.ro/jmap/session", 0), "https://mail.firma.ro/jmap/session");
    }

    #[test]
    fn keywords_to_flags() {
        let e = json!({ "keywords": { "$seen": true, "$answered": true, "$flagged": false } });
        let (seen, flagged, answered, _) = flags(&e);
        assert!(seen && answered && !flagged);
    }
}
