//! Clear Mail engine. Standards only (IMAP, SMTP, MIME); no Microsoft dependency.
//! Exchange/M365, Gmail API, JMAP and CalDAV/CardDAV plug in as further connectors.
pub mod autoconfig;
pub mod error;
pub mod ical;
pub mod imap;
pub mod model;
pub mod parse;
pub mod secrets;
pub mod smtp;
pub mod store;
pub mod calstore;
pub mod caldav;
pub mod calendar;
pub mod people;
pub mod rules;
pub mod managesieve;
pub mod rules_engine;
pub mod pstconv;
pub mod importer;
pub mod search;
pub mod oauth;
pub mod connectors;
pub mod delegation;
pub mod organize;
pub mod tasks;
pub mod vcard;
pub mod pgpmail;
pub mod smime;
pub mod ec;
pub mod revocation;
pub mod msg;
pub mod templates;
pub mod olm;
pub mod directory;
pub mod voting;
pub mod atrest;
pub mod tls;
pub mod pop3;
pub mod archives;
pub mod pff;
pub mod pstwrite;
pub mod pstitems;
pub mod pstrecur;
pub mod triage;
pub mod transfer;
pub mod rka;
pub mod sieveparse;
pub mod serverrules;
pub mod gmailfilters;
pub mod graph;
pub mod vtodo;
pub mod polls;
pub mod jmap;
pub mod ews;
pub mod retention;
pub mod junk;
mod live;
pub mod security;
pub mod assistant;
pub mod steps;
pub mod legacy;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use error::{MailError, Result};
use model::*;
use store::{NewMessage, OutboxItem, Store};
#[cfg(test)]
use store::now;

/// Called when local data changes, so the UI can refresh. Arguments: (kind, account id).
pub type Notify = Arc<dyn Fn(&str, &str) + Send + Sync>;
/// Called for new unread mail arriving in an Inbox (desktop notification).
pub type OnNewMail = Arc<dyn Fn(&NewMailAlert) + Send + Sync>;

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NewMailAlert {
    pub account_id: String,
    pub message_id: i64,
    pub from: String,
    pub subject: String,
    pub preview: String,
}

/// Messages up to this size are downloaded whole during sync (available offline + searchable).
const OFFLINE_BODY_LIMIT: u32 = 2 * 1024 * 1024;
/// Newest messages per folder on first sync; older ones download on demand.
const FIRST_SYNC: usize = 1500;
const CHUNK: usize = 50;

#[derive(Clone)]
pub struct MailEngine {
    store: Arc<Mutex<Store>>,
    notify: Notify,
    on_new: OnNewMail,
    syncing: Arc<Mutex<HashSet<String>>>,
    watchers: Arc<Mutex<HashMap<String, tokio::task::JoinHandle<()>>>>,
    /// Reminders already shown: (event id, occurrence start, minutes before).
    fired: Arc<Mutex<HashSet<(i64, i64, i64)>>>,
    imports: Arc<Mutex<Vec<importer::ImportJob>>>,
    /// When the server filters were last synced (unix seconds).
    filters_synced: Arc<Mutex<i64>>,
    flows: Arc<Mutex<HashMap<String, oauth::Flow>>>,
}

impl MailEngine {
    pub fn open(dir: &Path, notify: Notify, on_new: OnNewMail) -> Result<Self> {
        let store = Store::open(dir)?;
        store.outbox_recover()?;
        // Encrypt messages cached unencrypted by an older version, in the background.
        let (key, eml_dir) = (store.key, store.dir.join("eml"));
        std::thread::spawn(move || atrest::seal_existing(&key, &eml_dir));
        let engine = MailEngine {
            store: Arc::new(Mutex::new(store)),
            notify,
            on_new,
            syncing: Default::default(),
            watchers: Default::default(),
            fired: Default::default(),
            imports: Default::default(),
            filters_synced: Default::default(),
            flows: Default::default(),
        };
        engine.load_server_certs();
        Ok(engine)
    }

    fn db<R>(&self, f: impl FnOnce(&Store) -> Result<R>) -> Result<R> {
        let s = self.store.lock().map_err(|_| MailError::Other("store lock poisoned".into()))?;
        f(&s)
    }

    // ── accounts ────────────────────────────────────────────────────────────

    pub async fn detect(&self, email: &str) -> autoconfig::Detected {
        autoconfig::detect(email).await
    }

    /// Connection test shown in Settings → Accounts (3b).
    pub async fn test(&self, cfg: &AccountConfig, password: &str) -> Vec<Check> {
        let login = self.login_secret(password);
        let password = login.as_str();
        let mut checks = vec![];
        let t = Instant::now();
        if cfg.protocol == "dav" {
            let found = match crate::caldav::Dav::new(&cfg.username, password) {
                Ok(d) => d.discover(&cfg.dav_url).await,
                Err(e) => Err(e),
            };
            match found {
                Ok(c) => checks.push(Check { label: "dav-calendars".into(), ok: true, detail: c.len().to_string(), ms: t.elapsed().as_millis() }),
                Err(e) => checks.push(Check { label: "dav-calendars".into(), ok: false, detail: e.to_string(), ms: t.elapsed().as_millis() }),
            }
            return checks;
        }
        if cfg.protocol == "ews" {
            checks.extend(self.ews_test(cfg, password).await);
        } else if cfg.protocol == "jmap" {
            checks.extend(self.jmap_test(cfg, password).await);
        } else if cfg.protocol == "pop3" {
            match self.pop3_test(&cfg.imap, &cfg.username, password).await {
                Ok(n) => checks.push(Check { label: "pop3-login".into(), ok: true, detail: n.to_string(), ms: t.elapsed().as_millis() }),
                Err(e) => checks.push(Check { label: "pop3-login".into(), ok: false, detail: e.to_string(), ms: t.elapsed().as_millis() }),
            }
        } else {
        match imap::connect(&cfg.imap, &cfg.username, password).await {
            Ok(mut s) => {
                checks.push(Check { label: "imap-login".into(), ok: true, detail: cfg.imap.host.clone(), ms: t.elapsed().as_millis() });
                let t = Instant::now();
                match imap::list_folders(&mut s).await {
                    Ok(f) => checks.push(Check { label: "imap-folders".into(), ok: true, detail: f.len().to_string(), ms: t.elapsed().as_millis() }),
                    Err(e) => checks.push(Check { label: "imap-folders".into(), ok: false, detail: e.to_string(), ms: t.elapsed().as_millis() }),
                }
                let _ = s.logout().await;
            }
            Err(e) => checks.push(Check { label: "imap-login".into(), ok: false, detail: e.to_string(), ms: t.elapsed().as_millis() }),
        }
        }
        // EWS accounts send via EWS (CreateItem over HTTPS), not via SMTP — skip the SMTP test
        // so a successful EWS login is enough to enable Save account.
        if cfg.protocol != "ews" {
            let t = Instant::now();
            match smtp::test(&cfg.smtp, &cfg.username, password).await {
                Ok(()) => checks.push(Check { label: "smtp-auth".into(), ok: true, detail: cfg.smtp.host.clone(), ms: t.elapsed().as_millis() }),
                Err(e) => checks.push(Check { label: "smtp-auth".into(), ok: false, detail: e.to_string(), ms: t.elapsed().as_millis() }),
            }
        }
        checks
    }

    pub fn add_account(&self, cfg: &AccountConfig, password: &str) -> Result<Account> {
        let id = uuid::Uuid::new_v4().to_string();
        secrets::set_password(&id, password)?;
        self.db(|s| s.insert_account(&id, cfg))?;
        // Encryption ready from the start: an OpenPGP key for Autocrypt (security.rs).
        let _ = self.crypto_auto_setup(&id);
        (self.notify)("accounts", &id);
        self.db(|s| s.account(&id))?.ok_or_else(|| MailError::Other("account not saved".into()))
    }

    pub fn update_account(&self, id: &str, cfg: &AccountConfig, password: Option<&str>) -> Result<()> {
        if let Some(p) = password.filter(|p| !p.is_empty()) {
            secrets::set_password(id, p)?;
        }
        self.db(|s| s.update_account(id, cfg))?;
        self.unwatch(id); // reconnect with the new settings
        (self.notify)("accounts", id);
        Ok(())
    }

    pub fn remove_account(&self, id: &str) -> Result<()> {
        self.check_remove_account(id)?;
        self.unwatch(id);
        secrets::delete_password(id);
        secrets::delete_password(&format!("{id}#graph"));
        self.db(|s| s.delete_account(id))?;
        (self.notify)("accounts", id);
        Ok(())
    }

    /// Mail accounts (IMAP, POP3, local archives). Calendar & contacts-only (DAV) accounts are left
    /// out: everything mail-related goes through this list.
    pub fn accounts(&self) -> Result<Vec<Account>> {
        Ok(self.db(|s| s.accounts())?.into_iter().filter(|a| a.protocol != "dav").collect())
    }

    /// Every account, the calendar & contacts-only ones included (Settings › Accounts).
    pub fn all_accounts(&self) -> Result<Vec<Account>> {
        self.db(|s| s.accounts())
    }

    pub fn is_dav_only(&self, account_id: &str) -> bool {
        self.db(|s| s.account(account_id)).ok().flatten().map(|a| a.protocol == "dav").unwrap_or(false)
    }

    pub fn signature(&self, account_id: &str) -> Result<String> {
        self.db(|s| s.signature(account_id))
    }

    pub fn set_signature(&self, account_id: &str, html: &str) -> Result<()> {
        self.db(|s| s.set_signature(account_id, &parse::sanitize(html, &Default::default())))
    }

    // ── reading ─────────────────────────────────────────────────────────────

    pub fn folders(&self, account_id: Option<&str>) -> Result<Vec<Folder>> {
        self.db(|s| s.folders(account_id))
    }

    pub fn messages(&self, folder_id: i64, focused: Option<bool>, filter: &str, offset: i64, limit: i64) -> Result<Vec<MessageSummary>> {
        self.db(|s| s.messages(folder_id, focused, filter, offset, limit))
    }

    pub fn flagged(&self, account_id: Option<&str>, offset: i64, limit: i64) -> Result<Vec<MessageSummary>> {
        self.db(|s| s.flagged(account_id, offset, limit))
    }

    pub fn search(&self, query: &str, limit: i64) -> Result<Vec<MessageSummary>> {
        self.db(|s| s.search(query, limit))
    }

    pub fn thread(&self, account_id: &str, thread_id: &str) -> Result<Vec<MessageSummary>> {
        self.db(|s| s.thread(account_id, thread_id))
    }

    pub fn contacts(&self, prefix: &str) -> Result<Vec<Contact>> {
        self.db(|s| s.contacts(prefix, 8))
    }

    /// Raw .eml bytes; downloads from the server when not cached yet.
    pub async fn raw(&self, id: i64) -> Result<Vec<u8>> {
        let (folder_path, _folder_id, uid, eml, _, _) =
            self.db(|s| s.locate(id))?.ok_or_else(|| MailError::Other("message not found".into()))?;
        if let Some(p) = eml {
            if let Ok(b) = std::fs::read(&p) {
                let key = self.db(|s| Ok(s.key))?;
                // Unreadable (other key / damaged): fall through and download it again.
                if let Ok(plain) = atrest::open(&key, &b) {
                    if !atrest::is_sealed(&b) {
                        let _ = atrest::write_sealed(&key, Path::new(&p), &plain);
                    }
                    return Ok(plain);
                }
            }
        }
        let summary = self.db(|s| s.summary(id))?.ok_or_else(|| MailError::Other("message not found".into()))?;
        let body = if self.is_jmap(&summary.account_id) {
            self.jmap_raw(&summary.account_id, uid).await?
        } else if self.is_ews(&summary.account_id) {
            self.ews_raw(&summary.account_id, uid).await?
        } else {
            let mut session = self.session(&summary.account_id).await?;
            session.select(&folder_path).await?;
            let f = imap::fetch(&mut session, &uid.to_string(), "(UID BODY.PEEK[])").await?;
            let _ = session.logout().await;
            f.first().and_then(|f| f.body()).ok_or_else(|| MailError::Imap("message no longer on the server".into()))?.to_vec()
        };
        let path = self.save_eml(&summary.account_id, id, &body)?;
        let p = parse::parse(&body);
        self.db(|s| {
            s.set_eml(
                id,
                &path,
                p.as_ref().map(|p| p.preview.as_str()).unwrap_or(""),
                p.as_ref().map(|p| p.body_text.as_str()).unwrap_or(""),
                p.as_ref().map(|p| p.has_attachments).unwrap_or(false),
            )
        })?;
        Ok(body)
    }

    pub(crate) fn save_eml(&self, account_id: &str, id: i64, body: &[u8]) -> Result<String> {
        let dir = self.db(|s| Ok(s.eml_dir(account_id)))?;
        std::fs::create_dir_all(&dir)?;
        let path = dir.join(format!("{id}.eml"));
        let key = self.db(|s| Ok(s.key))?;
        atrest::write_sealed(&key, &path, body)?;
        Ok(path.to_string_lossy().to_string())
    }

    pub async fn message(&self, id: i64) -> Result<MessageDetail> {
        let summary = self.db(|s| s.summary(id))?.ok_or_else(|| MailError::Other("message not found".into()))?;
        let (_, _, _, _, to_json, cc_json) =
            self.db(|s| s.locate(id))?.ok_or_else(|| MailError::Other("message not found".into()))?;
        let raw = self.raw(id).await;
        let (body, parsed, security) = match &raw {
            Ok(r) => {
                self.collect_autocrypt(r);
                let opened = self.open_secure(r);
                let body = parse::body(opened.as_ref().map(|(inner, _)| inner.as_slice()).unwrap_or(r));
                (body, parse::parse(r), opened.map(|(_, info)| info))
            }
            Err(_) => (None, None, None),
        };
        let summary = self.db(|s| s.summary(id))?.unwrap_or(summary);
        let mut security = security;
        if let Some(sec) = security.as_mut() {
            self.annotate_revocation(sec, false).await;
        }
        Ok(MessageDetail {
            to: serde_json::from_str(&to_json).unwrap_or_default(),
            cc: serde_json::from_str(&cc_json).unwrap_or_default(),
            reply_to: parsed.as_ref().map(|p| p.reply_to.clone()).unwrap_or_default(),
            message_id: parsed.as_ref().map(|p| p.message_id.clone()).unwrap_or_default(),
            references: parsed
                .as_ref()
                .map(|p| {
                    let mut r = p.references.clone();
                    if r.is_empty() {
                        r.extend(p.in_reply_to.clone());
                    }
                    r
                })
                .unwrap_or_default(),
            html: body.as_ref().and_then(|b| b.html.clone()),
            text: body.as_ref().and_then(|b| b.text.clone()),
            has_remote_images: body.as_ref().map(|b| b.has_remote_images).unwrap_or(false),
            rights_protected: body.as_ref().map(|b| b.rights_protected).unwrap_or(false),
            attachments: body.map(|b| b.attachments).unwrap_or_default(),
            body_pending: raw.is_err(),
            auth: raw.as_ref().ok().and_then(|r| parse::auth_results(r)),
            security,
            summary,
        })
    }

    /// Write an attachment into `dest` (a folder, or a full file path). Returns the file path.
    pub async fn save_attachment(&self, id: i64, index: usize, dest: &Path) -> Result<PathBuf> {
        let raw = self.raw(id).await?;
        let raw = self.open_secure(&raw).map(|(inner, _)| inner).unwrap_or(raw);
        let (name, data) = parse::attachment(&raw, index).ok_or_else(|| MailError::Other("attachment not found".into()))?;
        let path = if dest.is_dir() { dest.join(safe_name(&name)) } else { dest.to_path_buf() };
        std::fs::write(&path, data)?;
        Ok(path)
    }

    // ── actions (local first, then the server) ──────────────────────────────

    async fn session(&self, account_id: &str) -> Result<imap::Session> {
        let acc = self.db(|s| s.account(account_id))?.ok_or_else(|| MailError::Other("account not found".into()))?;
        if acc.protocol == "pop3" {
            return Err(MailError::Other("this POP3 account keeps its folders on this computer".into()));
        }
        if acc.protocol == "jmap" {
            return Err(MailError::Other("this is a JMAP account; this action isn't available for JMAP yet".into()));
        }
        if acc.protocol == "ews" {
            return Err(MailError::Other("this is an Exchange (EWS) account; this action isn't available for Exchange yet".into()));
        }
        let password = self.credential(account_id).await?;
        imap::connect(&acc.imap, &acc.username, &password).await
    }

    /// Group message ids by folder → (account, folder path, folder id, uids).
    pub(crate) fn group(&self, ids: &[i64]) -> Result<Vec<(String, String, i64, Vec<u32>)>> {
        let mut out: Vec<(String, String, i64, Vec<u32>)> = vec![];
        for &id in ids {
            let Some(sum) = self.db(|s| s.summary(id))? else { continue };
            let Some((path, folder_id, uid, ..)) = self.db(|s| s.locate(id))? else { continue };
            match out.iter_mut().find(|g| g.0 == sum.account_id && g.2 == folder_id) {
                Some(g) => g.3.push(uid),
                None => out.push((sum.account_id, path, folder_id, vec![uid])),
            }
        }
        Ok(out)
    }

    pub async fn set_flags(&self, ids: &[i64], seen: Option<bool>, flagged: Option<bool>) -> Result<()> {
        for &id in ids {
            self.db(|s| s.set_local_flags(id, seen, flagged, None))?;
        }
        (self.notify)("messages", "");
        for (account, path, _, uids) in self.group(ids)? {
            if self.is_local_store(&account) {
                continue; // flags live on this computer
            }
            if self.is_jmap(&account) {
                let mut ch = vec![];
                if let Some(v) = seen {
                    ch.push(("$seen", v));
                }
                if let Some(v) = flagged {
                    ch.push(("$flagged", v));
                }
                self.jmap_set_keywords(&account, &uids, &ch).await?;
                continue;
            }
            if self.is_ews(&account) {
                self.ews_set_flags(&account, &uids, seen, flagged, false).await?;
                continue;
            }
            let mut session = self.session(&account).await?;
            session.select(&path).await?;
            let set = imap::uid_set(&uids);
            if let Some(v) = seen {
                imap::store(&mut session, &set, &format!("{}FLAGS.SILENT (\\Seen)", if v { "+" } else { "-" })).await?;
            }
            if let Some(v) = flagged {
                imap::store(&mut session, &set, &format!("{}FLAGS.SILENT (\\Flagged)", if v { "+" } else { "-" })).await?;
            }
            let _ = session.logout().await;
        }
        Ok(())
    }

    /// Pin to the top of the folder (local to this device).
    pub fn set_pinned(&self, ids: &[i64], v: bool) -> Result<()> {
        for &id in ids {
            self.db(|s| s.set_pinned(id, v))?;
        }
        (self.notify)("messages", "");
        Ok(())
    }

    /// Hide until `until` (unix seconds), then it comes back unread at the top. `None` un-snoozes.
    pub fn snooze(&self, ids: &[i64], until: Option<i64>) -> Result<()> {
        for &id in ids {
            self.db(|s| s.snooze(id, until))?;
        }
        (self.notify)("messages", "");
        Ok(())
    }

    /// Move to the folder with `role` ("archive", "trash", "junk", "inbox") or to a folder id.
    pub async fn move_messages(&self, ids: &[i64], role: Option<&str>, folder_id: Option<i64>) -> Result<()> {
        // Legal hold / minimum retention: nothing goes to Deleted or Junk.
        let to_bin = matches!(role, Some("trash") | Some("junk"))
            || folder_id.map(|f| self.db(|s| s.folder(f))).transpose()?.flatten().is_some_and(|f| f.role == "trash" || f.role == "junk");
        if to_bin {
            self.check_delete(ids)?;
        }
        // The junk filter learns from "Report junk" and from "Not junk" (out of Junk into Inbox).
        if role == Some("junk") {
            let _ = self.junk_learn(ids, true);
        } else if role == Some("inbox") {
            let from_junk: Vec<i64> = ids.iter().copied().filter(|id| {
                self.db(|s| s.summary(*id)).ok().flatten().and_then(|m| self.db(|s| s.folder(m.folder_id)).ok().flatten()).is_some_and(|f| f.role == "junk")
            }).collect();
            let _ = self.junk_learn(&from_junk, false);
        }
        // Into another account (an archive, or an Outlook / Microsoft 365 mailbox): copy, then delete here.
        let mut ids = ids.to_vec();
        if let Some(dest) = folder_id.map(|f| self.db(|s| s.folder(f))).transpose()?.flatten() {
            let (across, same): (Vec<i64>, Vec<i64>) =
                ids.iter().partition(|id| self.db(|s| s.summary(**id)).ok().flatten().map(|m| m.account_id != dest.account_id).unwrap_or(false));
            if !across.is_empty() {
                self.copy_messages(&across, dest.id, true).await?;
            }
            ids = same;
        }
        let ids = &ids[..];
        let (local, remote): (Vec<i64>, Vec<i64>) =
            ids.iter().partition(|id| self.db(|s| s.summary(**id)).ok().flatten().map(|m| self.is_local_store(&m.account_id)).unwrap_or(false));
        self.move_local_messages(&local, role, folder_id)?;
        let ids = &remote[..];
        let groups = self.group(ids)?;
        for &id in ids {
            self.db(|s| s.delete_message(id))?;
        }
        (self.notify)("messages", "");
        for (account, path, src_folder, uids) in groups {
            let dest = match (role, folder_id) {
                (_, Some(fid)) => self.db(|s| s.folder(fid))?,
                (Some(r), None) => {
                    let mut f = self.db(|s| s.folder_by_role(&account, r))?;
                    // Gmail-style archive: no Archive folder, archive = All Mail.
                    if f.is_none() && r == "archive" {
                        f = self.db(|s| s.folder_by_role(&account, "all"))?;
                    }
                    f
                }
                _ => None,
            };
            if self.is_jmap(&account) {
                match dest {
                    Some(d) if d.account_id != account => return Err(MailError::Other("moving between accounts is not supported yet".into())),
                    Some(d) if d.id != src_folder => self.jmap_move(&account, &uids, &path, Some(&d.path)).await?,
                    _ if role == Some("trash") => self.jmap_move(&account, &uids, &path, None).await?,
                    _ => return Err(MailError::Other(format!("no {} folder on this account", role.unwrap_or("target")))),
                }
                tokio::spawn(self.sync_account_boxed(account.clone()));
                continue;
            }
            if self.is_ews(&account) {
                let from_role = self.db(|s| s.folders(Some(&account)))?.into_iter().find(|f| f.id == src_folder).map(|f| f.role);
                match dest {
                    Some(d) if d.account_id != account => return Err(MailError::Other("moving between accounts is not supported yet".into())),
                    Some(d) if d.id != src_folder => self.ews_move(&account, &uids, from_role.as_deref(), Some(&d.path)).await?,
                    _ if role == Some("trash") => self.ews_move(&account, &uids, from_role.as_deref(), None).await?,
                    _ => return Err(MailError::Other(format!("no {} folder on this account", role.unwrap_or("target")))),
                }
                tokio::spawn(self.sync_account_boxed(account.clone()));
                continue;
            }
            let mut session = self.session(&account).await?;
            session.select(&path).await?;
            let set = imap::uid_set(&uids);
            match dest {
                Some(d) if d.account_id != account => {
                    return Err(MailError::Other("moving between accounts is not supported yet".into()));
                }
                Some(d) if d.id != src_folder => imap::move_uids(&mut session, &set, &d.path).await?,
                _ if role == Some("trash") => {
                    // Already in Trash (or no Trash folder): delete permanently.
                    let caps = session.capabilities().await?;
                    imap::store(&mut session, &set, "+FLAGS.SILENT (\\Deleted)").await?;
                    imap::expunge(&mut session, &set, caps.has_str("UIDPLUS")).await?;
                }
                _ => return Err(MailError::Other(format!("no {} folder on this account", role.unwrap_or("target")))),
            }
            let _ = session.logout().await;
            tokio::spawn(self.sync_account_boxed(account.clone()));
        }
        Ok(())
    }

    // ── sending: everything goes through the outbox ────────────────────────
    // Undo send, Send later and offline sending are the same mechanism: a queued message with a
    // send time. It survives restarts; a worker delivers due messages and retries with backoff.

    /// Queue a message; it is sent at `send_at` (unix seconds). Returns the outbox id (for Undo).
    pub fn queue(&self, msg: &OutgoingMessage, send_at: i64) -> Result<i64> {
        // Validate now so mistakes show immediately, not minutes later.
        let acc = self.db(|s| s.account(&msg.account_id))?.ok_or_else(|| MailError::Other("account not found".into()))?;
        self.build_outgoing(&acc, msg)?;
        for a in &msg.attachments {
            if !Path::new(&a.path).is_file() {
                return Err(MailError::Other(format!("attachment not found: {}", a.path)));
            }
        }
        let id = self.db(|s| s.outbox_add(msg, send_at))?;
        if let Some(d) = &msg.draft_id {
            let _ = self.db(|s| s.draft_delete(d));
        }
        (self.notify)("outbox", &msg.account_id);
        Ok(id)
    }

    /// Undo / cancel a queued message. Returns it so the UI can reopen it, or None if already sent.
    pub fn unqueue(&self, id: i64) -> Result<Option<OutgoingMessage>> {
        let m = self.db(|s| s.outbox_take(id))?;
        (self.notify)("outbox", "");
        Ok(m)
    }

    pub fn outbox(&self) -> Result<Vec<OutboxItem>> {
        self.db(|s| s.outbox())
    }

    pub fn outbox_get(&self, id: i64) -> Result<Option<OutgoingMessage>> {
        self.db(|s| s.outbox_get(id))
    }

    pub fn outbox_retry(&self, id: i64) -> Result<()> {
        self.db(|s| s.outbox_retry(id))?;
        (self.notify)("outbox", "");
        Ok(())
    }

    /// Deliver everything that is due. Called by the background worker.
    pub async fn process_outbox(&self) {
        let Ok(due) = self.db(|s| s.outbox_due()) else { return };
        for (id, msg) in due {
            match self.deliver(&msg).await {
                Ok(()) => {
                    let _ = self.db(|s| s.outbox_done(id));
                    (self.notify)("sent", &msg.account_id);
                }
                Err(e) => {
                    // Wrong addresses or a rejected login won't fix themselves; network errors will.
                    let permanent = matches!(&e, MailError::Secret(_))
                        || e.to_string().contains("was revoked")
                        || e.to_string().contains("invalid address")
                        || e.to_string().contains("attachment not found")
                        || e.to_string().to_ascii_lowercase().contains("authentication");
                    let _ = self.db(|s| s.outbox_failed(id, &e.to_string(), permanent));
                    (self.notify)("outbox-error", &msg.account_id);
                }
            }
        }
        (self.notify)("outbox", "");
    }

    async fn deliver(&self, msg: &OutgoingMessage) -> Result<()> {
        let acc = self.db(|s| s.account(&msg.account_id))?.ok_or_else(|| MailError::Other("account not found".into()))?;
        let password = self.credential(&acc.id).await?;
        self.check_recipient_revocation(msg).await?;
        let message = self.build_outgoing(&acc, msg)?;
        if acc.protocol == "ews" {
            // Exchange sends it and keeps the copy in Sent Items.
            let e = self.ews(&acc.id).await?;
            e.send(&message.formatted(), &msg.bcc).await?;
            if let Some(d) = &msg.draft_id {
                if let Ok(Some(drafts)) = self.db(|s| s.folder_by_role(&acc.id, "drafts")) {
                    let _ = self.ews_drop_draft(&e, &acc.id, &drafts.path, d, &draft_message_id(d, &acc.email)).await;
                }
            }
            if let Some(orig) = msg.reply_to_message {
                let _ = self.db(|s| s.set_local_flags(orig, None, None, Some(true)));
                if let Ok(Some((_, _, _, uids))) = self.group(&[orig]).map(|g| g.into_iter().next()) {
                    let _ = self.ews_set_flags(&acc.id, &uids, None, None, true).await;
                }
            }
            tokio::spawn(self.sync_account_boxed(acc.id.clone()));
            return Ok(());
        }
        smtp::send(&acc.smtp, &acc.username, &password, &message).await?;

        // From here on the mail is sent; the rest is best effort.
        if acc.protocol == "pop3" {
            if let Ok(Some(sent)) = self.db(|s| s.folder_by_role(&acc.id, "sent")) {
                let _ = self.ingest_local(&acc.id, sent.id, &message.formatted(), true);
            }
            if let Some(orig) = msg.reply_to_message {
                let _ = self.db(|s| s.set_local_flags(orig, None, None, Some(true)));
            }
            (self.notify)("messages", &acc.id);
            return Ok(());
        }
        if acc.protocol == "jmap" {
            if let Ok(j) = self.jmap(&acc.id).await {
                if let Ok(Some(sent)) = self.db(|s| s.folder_by_role(&acc.id, "sent")) {
                    let _ = j.import(&sent.path, &message.formatted(), &["$seen"], None).await;
                }
                if let Some(d) = &msg.draft_id {
                    if let Ok(Some(drafts)) = self.db(|s| s.folder_by_role(&acc.id, "drafts")) {
                        let _ = self.jmap_drop_draft(&j, &acc.id, &drafts.path, d, &draft_message_id(d, &acc.email)).await;
                    }
                }
            }
            if let Some(orig) = msg.reply_to_message {
                let _ = self.db(|s| s.set_local_flags(orig, None, None, Some(true)));
                if let Ok(Some((_, _, _, uids))) = self.group(&[orig]).map(|g| g.into_iter().next()) {
                    let _ = self.jmap_set_keywords(&acc.id, &uids, &[("$answered", true)]).await;
                }
            }
            tokio::spawn(self.sync_account_boxed(acc.id.clone()));
            return Ok(());
        }
        if let Ok(mut session) = imap::connect(&acc.imap, &acc.username, &password).await {
            // Gmail stores sent mail itself; everyone else gets an APPEND to Sent.
            if acc.provider != "gmail" {
                if let Ok(Some(sent)) = self.db(|s| s.folder_by_role(&acc.id, "sent")) {
                    let _ = session.append(&sent.path, Some("(\\Seen)"), None, message.formatted()).await;
                }
            }
            if let Some(orig) = msg.reply_to_message {
                let _ = self.db(|s| s.set_local_flags(orig, None, None, Some(true)));
                if let Ok(Some((_, path, _, uids))) = self.group(&[orig]).map(|g| g.into_iter().next()) {
                    if session.select(&path).await.is_ok() {
                        let _ = imap::store(&mut session, &imap::uid_set(&uids), "+FLAGS.SILENT (\\Answered)").await;
                    }
                }
            }
            if let Some(d) = &msg.draft_id {
                let _ = self.remove_server_draft(&mut session, &acc.id, &draft_message_id(d, &acc.email)).await;
            }
            let _ = session.logout().await;
        }
        tokio::spawn(self.sync_account_boxed(acc.id.clone()));
        Ok(())
    }

    // ── drafts ──────────────────────────────────────────────────────────────

    /// Save locally (instant, crash-safe) and upload to the server's Drafts folder.
    pub async fn save_draft(&self, d: &DraftData) -> Result<()> {
        self.db(|s| s.draft_save(&d.id, &d.account_id, &serde_json::to_string(d).unwrap_or_default()))?;
        let acc = self.db(|s| s.account(&d.account_id))?.ok_or_else(|| MailError::Other("account not found".into()))?;
        if acc.protocol == "pop3" {
            return Ok(()); // no server Drafts folder: the local copy is the draft
        }
        let Some(folder) = self.db(|s| s.folder_by_role(&acc.id, "drafts"))? else { return Ok(()) };
        let from = Address { name: acc.display_name.clone(), email: acc.email.clone() };
        let msg = draft_to_outgoing(d);
        let mid = draft_message_id(&d.id, &acc.email);
        let message = smtp::build_with(&from, &msg, Some(mid.clone()), true)?;
        if acc.protocol == "jmap" {
            let j = self.jmap(&acc.id).await?;
            self.jmap_drop_draft(&j, &acc.id, &folder.path, &d.id, &mid).await?;
            let new_id = j.import(&folder.path, &message.formatted(), &["$draft", "$seen"], None).await?;
            self.jmap_remember_draft(&acc.id, &d.id, &new_id)?;
            tokio::spawn(self.sync_account_boxed(acc.id.clone()));
            return Ok(());
        }
        if acc.protocol == "ews" {
            let e = self.ews(&acc.id).await?;
            self.ews_drop_draft(&e, &acc.id, &folder.path, &d.id, &mid).await?;
            let new_id = e.save_draft(&folder.path, &message.formatted()).await?;
            self.ews_remember_draft(&acc.id, &d.id, &new_id)?;
            tokio::spawn(self.sync_account_boxed(acc.id.clone()));
            return Ok(());
        }
        let mut session = self.session(&acc.id).await?;
        self.remove_server_draft(&mut session, &acc.id, &mid).await?;
        session.append(&folder.path, Some("(\\Draft \\Seen)"), None, message.formatted()).await?;
        let _ = session.logout().await;
        tokio::spawn(self.sync_account_boxed(acc.id.clone()));
        Ok(())
    }

    async fn remove_server_draft(&self, session: &mut imap::Session, account_id: &str, message_id: &str) -> Result<()> {
        let Some(folder) = self.db(|s| s.folder_by_role(account_id, "drafts"))? else { return Ok(()) };
        session.select(&folder.path).await?;
        let found = session.uid_search(format!("HEADER Message-ID \"{}\"", message_id.replace('"', ""))).await?;
        if !found.is_empty() {
            let uids: Vec<u32> = found.into_iter().collect();
            let set = imap::uid_set(&uids);
            let caps = session.capabilities().await?;
            imap::store(session, &set, "+FLAGS.SILENT (\\Deleted)").await?;
            imap::expunge(session, &set, caps.has_str("UIDPLUS")).await?;
        }
        Ok(())
    }

    /// Discard a draft everywhere.
    pub async fn delete_draft(&self, id: &str, account_id: &str) -> Result<()> {
        self.db(|s| s.draft_delete(id))?;
        let acc = self.db(|s| s.account(account_id))?.ok_or_else(|| MailError::Other("account not found".into()))?;
        if acc.protocol == "pop3" {
            (self.notify)("messages", account_id);
            return Ok(());
        }
        if acc.protocol == "jmap" {
            let j = self.jmap(account_id).await?;
            if let Some(drafts) = self.db(|s| s.folder_by_role(account_id, "drafts"))? {
                self.jmap_drop_draft(&j, account_id, &drafts.path, id, &draft_message_id(id, &acc.email)).await?;
            }
            (self.notify)("messages", account_id);
            return Ok(());
        }
        if acc.protocol == "ews" {
            let e = self.ews(account_id).await?;
            if let Some(drafts) = self.db(|s| s.folder_by_role(account_id, "drafts"))? {
                self.ews_drop_draft(&e, account_id, &drafts.path, id, &draft_message_id(id, &acc.email)).await?;
            }
            (self.notify)("messages", account_id);
            return Ok(());
        }
        let mut session = self.session(account_id).await?;
        self.remove_server_draft(&mut session, account_id, &draft_message_id(id, &acc.email)).await?;
        let _ = session.logout().await;
        (self.notify)("messages", account_id);
        Ok(())
    }

    /// Unsent local drafts (crash recovery).
    pub fn local_drafts(&self) -> Result<Vec<DraftData>> {
        Ok(self.db(|s| s.drafts())?.into_iter().filter_map(|(_, json, _)| serde_json::from_str(&json).ok()).collect())
    }

    /// Open a message from the Drafts folder for editing. Attachments are copied to `temp_dir`.
    pub async fn draft_from_message(&self, id: i64, temp_dir: &Path) -> Result<DraftData> {
        let summary = self.db(|s| s.summary(id))?.ok_or_else(|| MailError::Other("message not found".into()))?;
        let detail = self.message(id).await?;
        let raw = self.raw(id).await?;
        let p = parse::parse(&raw).ok_or_else(|| MailError::Other("cannot read draft".into()))?;
        std::fs::create_dir_all(temp_dir)?;
        let mut attachments = vec![];
        for a in &detail.attachments {
            attachments.push(self.save_attachment(id, a.index, temp_dir).await?.to_string_lossy().to_string());
        }
        // Clear Mail drafts carry their id in the Message-ID; others get "msg:<Message-ID>" so saving replaces them.
        let mid = p.message_id.trim_matches(|c| c == '<' || c == '>').to_string();
        let draft_id = mid.strip_prefix("clear-draft-").or_else(|| crate::legacy::alt("clear-draft-").and_then(|o| mid.strip_prefix(o.as_str()))).and_then(|s| s.split('@').next()).map(String::from).unwrap_or(format!("msg:{mid}"));
        Ok(DraftData {
            id: draft_id,
            account_id: summary.account_id,
            to: p.to,
            cc: p.cc,
            bcc: vec![],
            subject: p.subject,
            // Plain text is escaped: it must never become live markup in the editor.
            html: detail.html.or(detail.text.map(|t| crate::calendar::html_escape(&t).replace('\n', "<br>"))).unwrap_or_default(),
            in_reply_to: p.in_reply_to,
            references: p.references,
            reply_to_message: None,
            attachments,
        })
    }

    // ── background work ─────────────────────────────────────────────────────

    /// Periodic housekeeping: send due mail, wake snoozed messages. Call every ~15 s.
    pub async fn tick(&self) {
        self.process_outbox().await;
        if let Ok(woke) = self.db(|s| s.wake_snoozed()) {
            if !woke.is_empty() {
                (self.notify)("messages", "");
                let _ = self.set_flags(&woke, Some(false), None).await;
            }
        }
    }

    /// Keep one IMAP IDLE connection per account for instant new-mail push.
    pub fn start_watchers(&self) {
        if let Ok(accounts) = self.accounts() {
            for a in accounts {
                self.watch(&a.id);
            }
        }
    }

    pub fn watch(&self, account_id: &str) {
        if self.is_archive(account_id) || self.is_dav_only(account_id) {
            return;
        }
        let mut w = self.watchers.lock().unwrap();
        if w.get(account_id).is_some_and(|h| !h.is_finished()) {
            return;
        }
        let me = self.clone();
        let id = account_id.to_string();
        let handle = tokio::spawn(async move {
            let mut backoff = 15;
            loop {
                match me.idle_loop(&id).await {
                    Ok(()) => backoff = 15,
                    Err(MailError::Secret(_)) => return, // no password stored: nothing to watch
                    Err(_) => backoff = (backoff * 2).min(300),
                }
                tokio::time::sleep(Duration::from_secs(backoff)).await;
            }
        });
        w.insert(account_id.to_string(), handle);
    }

    fn unwatch(&self, account_id: &str) {
        if let Some(h) = self.watchers.lock().unwrap().remove(account_id) {
            h.abort();
        }
    }

    async fn idle_loop(&self, account_id: &str) -> Result<()> {
        if self.is_ews(account_id) {
            // Exchange: ask for changes every minute (SyncFolderItems is cheap when nothing changed).
            loop {
                tokio::time::sleep(Duration::from_secs(60)).await;
                self.sync_account(account_id).await?;
            }
        }
        if self.is_jmap(account_id) {
            // Push through the server's event stream; servers without one: ask every minute.
            loop {
                let pushed = match self.jmap(account_id).await {
                    Ok(j) => j.wait_change(Duration::from_secs(25 * 60)).await,
                    Err(e) => Err(e),
                };
                match pushed {
                    Ok(true) => {}
                    Ok(false) => continue,
                    Err(_) => tokio::time::sleep(Duration::from_secs(60)).await,
                }
                self.sync_account(account_id).await?;
            }
        }
        if self.is_pop3(account_id) {
            loop {
                tokio::time::sleep(Duration::from_secs(120)).await;
                self.sync_account(account_id).await?;
            }
        }
        let Some(inbox) = self.db(|s| s.folder_by_role(account_id, "inbox"))? else {
            // Not synced yet; the regular sync creates the folders.
            tokio::time::sleep(Duration::from_secs(30)).await;
            return Ok(());
        };
        let mut session = self.session(account_id).await?;
        let caps = session.capabilities().await?;
        if !caps.has_str("IDLE") {
            // No push on this server: poll the Inbox every 2 minutes instead.
            let _ = session.logout().await;
            loop {
                tokio::time::sleep(Duration::from_secs(120)).await;
                let mut s = self.session(account_id).await?;
                self.sync_folder(&mut s, account_id, inbox.id, &inbox.path, "inbox").await?;
                let _ = s.logout().await;
                (self.notify)("messages", account_id);
            }
        }
        session.select(&inbox.path).await?;
        loop {
            let mut idle = session.idle();
            idle.init().await?;
            // Servers drop idle connections after ~30 min; re-issue IDLE every 25.
            let (wait, _stop) = idle.wait_with_timeout(Duration::from_secs(25 * 60));
            let resp = wait.await?;
            session = idle.done().await?;
            if let async_imap::extensions::idle::IdleResponse::NewData(_) = resp {
                self.sync_folder(&mut session, account_id, inbox.id, &inbox.path, "inbox").await?;
                session.select(&inbox.path).await?;
                (self.notify)("messages", account_id);
                (self.notify)("folders", account_id);
            }
        }
    }

    // ── sync ────────────────────────────────────────────────────────────────

    /// Background re-sync with a declared Send future type (breaks the async type cycle
    /// move → sync → desktop rules → move).
    pub fn sync_account_boxed(&self, id: String) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
        let me = self.clone();
        Box::pin(async move {
            let _ = me.sync_account(&id).await;
        })
    }

    pub async fn sync_all(&self) {
        let Ok(accounts) = self.accounts() else { return };
        for a in accounts {
            let _ = self.sync_account(&a.id).await;
        }
        // Filters edited in a webmail reach Clear Mail within ~10 minutes.
        let due = {
            let mut last = self.filters_synced.lock().unwrap();
            let now = store::now();
            let due = now - *last >= 600;
            if due {
                *last = now;
            }
            due
        };
        if due {
            let _ = self.publish_rules().await;
        }
    }

    pub async fn sync_account(&self, account_id: &str) -> Result<()> {
        {
            let mut s = self.syncing.lock().unwrap();
            if !s.insert(account_id.to_string()) {
                return Ok(()); // already syncing
            }
        }
        let _ = self.db(|s| s.set_account_status(account_id, "syncing", None));
        (self.notify)("accounts", account_id);
        let result = self.sync_inner(account_id).await;
        self.syncing.lock().unwrap().remove(account_id);
        let _ = match &result {
            Ok(()) => self.db(|s| s.set_account_status(account_id, "synced", None)),
            Err(MailError::Secret(_)) => self.db(|s| s.set_account_status(account_id, "needs-password", None)),
            Err(e) => self.db(|s| s.set_account_status(account_id, "error", Some(&e.to_string()))),
        };
        if result.is_ok() {
            self.watch(account_id);
        }
        (self.notify)("accounts", account_id);
        (self.notify)("messages", account_id);
        result
    }

    async fn sync_inner(&self, account_id: &str) -> Result<()> {
        if self.is_archive(account_id) {
            return Ok(()); // a local archive has nothing to connect to
        }
        if self.is_dav_only(account_id) {
            // Calendar & contacts only: find the calendars / address books, then sync them.
            self.discover_calendars(account_id).await?;
            self.discover_address_books(account_id).await?;
            self.sync_calendars().await;
            self.sync_contacts().await;
            return Ok(());
        }
        if let Some(acc) = self.db(|s| s.account(account_id))?.filter(|a| a.protocol == "pop3") {
            return self.pop3_sync(&acc).await;
        }
        if let Some(acc) = self.db(|s| s.account(account_id))?.filter(|a| a.protocol == "jmap" || a.protocol == "ews") {
            let new = if acc.protocol == "ews" { self.ews_sync(&acc).await? } else { self.jmap_sync(&acc).await? };
            let mut alerts = vec![];
            for id in &new {
                if let Ok(Some(m)) = self.db(|s| s.summary(*id)) {
                    if !m.seen && !m.is_bulk {
                        alerts.push(NewMailAlert { account_id: account_id.into(), message_id: *id, from: if m.from.name.is_empty() { m.from.email } else { m.from.name }, subject: m.subject, preview: m.preview });
                    }
                }
            }
            self.on_new_inbox_mail(account_id, &new).await;
            for a in alerts.iter().take(if self.notifications_paused() { 0 } else { 3 }) {
                (self.on_new)(a);
            }
            return Ok(());
        }
        let mut session = self.session(account_id).await?;
        let remote = imap::list_folders(&mut session).await?;
        let keep: Vec<String> = remote.iter().map(|f| f.path.clone()).collect();
        let mut targets = vec![];
        for f in &remote {
            let id = self.db(|s| s.upsert_folder(account_id, &f.path, &f.name, &f.role, f.depth))?;
            if f.selectable && f.role != "all" && f.role != "flagged" {
                targets.push((id, f.path.clone(), f.role.clone()));
            }
        }
        self.db(|s| s.retain_folders(account_id, &keep))?;
        (self.notify)("folders", account_id);

        // Inbox first so new mail shows up quickly, then the rest.
        targets.sort_by_key(|(_, _, role)| match role.as_str() {
            "inbox" => 0,
            "sent" => 1,
            "drafts" => 2,
            "" => 3,
            _ => 4,
        });
        for (folder_id, path, role) in targets {
            if let Err(e) = self.sync_folder(&mut session, account_id, folder_id, &path, &role).await {
                // One broken folder must not stop the rest of the account.
                eprintln!("sync {path}: {e}");
            }
        }
        let _ = session.logout().await;
        Ok(())
    }

    async fn sync_folder(&self, session: &mut imap::Session, account_id: &str, folder_id: i64, path: &str, role: &str) -> Result<()> {
        let mailbox = session.select(path).await?;
        // "First sync" = this folder was never synced (or the server reset its UIDs): existing
        // mail is imported quietly. An empty folder that was synced before is NOT a first sync,
        // so the next message still notifies and still gets rules / automatic replies.
        let mut never_synced: Option<bool> = None;
        if let Some(v) = mailbox.uid_validity {
            let known = self.db(|s| s.folder_uid_validity(folder_id))?;
            if known.is_some() && known != Some(v) {
                self.db(|s| s.clear_folder(folder_id))?; // UIDs were reset on the server
            }
            never_synced = Some(known != Some(v));
            self.db(|s| s.set_folder_uid_validity(folder_id, v))?;
        }

        let local: HashSet<u32> = self.db(|s| s.known_uids(folder_id))?.into_iter().collect();
        if mailbox.exists == 0 {
            if !local.is_empty() {
                self.db(|s| s.delete_uids(folder_id, &local.iter().copied().collect::<Vec<_>>()))?;
            }
            return Ok(());
        }
        let server: HashSet<u32> = session.uid_search("ALL").await?;

        // Removed on the server (moved/deleted from another device).
        let gone: Vec<u32> = local.difference(&server).copied().collect();
        if !gone.is_empty() {
            self.db(|s| s.delete_uids(folder_id, &gone))?;
        }

        // Flag changes for what we already have.
        let have: Vec<u32> = local.intersection(&server).copied().collect();
        for chunk in have.chunks(500) {
            for f in imap::fetch(session, &imap::uid_set(chunk), "(UID FLAGS)").await? {
                if let Some(uid) = f.uid {
                    let fl = imap::flags_of(&f);
                    self.db(|s| s.update_flags(folder_id, uid, fl.seen, fl.flagged, fl.answered, &fl.keywords))?;
                }
            }
        }

        // New messages, newest first.
        let first_sync = never_synced.unwrap_or(local.is_empty());
        let mut new: Vec<u32> = server.difference(&local).copied().collect();
        new.sort_unstable_by(|a, b| b.cmp(a));
        if first_sync {
            new.truncate(FIRST_SYNC);
        }
        let mut alerts = vec![];
        let mut all_new: Vec<i64> = vec![];
        for chunk in new.chunks(CHUNK) {
            let sizes = imap::fetch(session, &imap::uid_set(chunk), "(UID RFC822.SIZE)").await?;
            let (small, large): (Vec<_>, Vec<_>) = sizes
                .iter()
                .filter_map(|f| Some((f.uid?, f.size.unwrap_or(0))))
                .partition(|(_, size)| *size <= OFFLINE_BODY_LIMIT);
            let mut ingested = vec![];
            if !small.is_empty() {
                let uids: Vec<u32> = small.iter().map(|x| x.0).collect();
                let fetched =
                    imap::fetch(session, &imap::uid_set(&uids), "(UID FLAGS RFC822.SIZE INTERNALDATE BODY.PEEK[])").await?;
                for f in &fetched {
                    ingested.extend(self.ingest(account_id, folder_id, f, f.body(), true)?);
                }
            }
            if !large.is_empty() {
                let uids: Vec<u32> = large.iter().map(|x| x.0).collect();
                let fetched =
                    imap::fetch(session, &imap::uid_set(&uids), "(UID FLAGS RFC822.SIZE INTERNALDATE BODY.PEEK[HEADER])").await?;
                for f in &fetched {
                    ingested.extend(self.ingest(account_id, folder_id, f, f.header(), false)?);
                }
            }
            all_new.extend(ingested.iter().copied());
            if role == "inbox" && !first_sync {
                for id in ingested {
                    if let Ok(Some(m)) = self.db(|s| s.summary(id)) {
                        if !m.seen && !m.is_bulk {
                            alerts.push(NewMailAlert {
                                account_id: account_id.into(),
                                message_id: id,
                                from: if m.from.name.is_empty() { m.from.email } else { m.from.name },
                                subject: m.subject,
                                preview: m.preview,
                            });
                        }
                    }
                }
            }
            (self.notify)("messages", account_id);
        }
        // Rules and automatic replies run here for servers without Sieve.
        if role == "inbox" && !first_sync {
            self.on_new_inbox_mail(account_id, &all_new).await;
        }
        // One notification per new message, at most 3, so a burst doesn't flood the desktop.
        for a in alerts.iter().take(if self.notifications_paused() { 0 } else { 3 }) {
            (self.on_new)(a);
        }
        Ok(())
    }

    fn ingest(&self, account_id: &str, folder_id: i64, f: &async_imap::types::Fetch, data: Option<&[u8]>, full: bool) -> Result<Option<i64>> {
        let Some(uid) = f.uid else { return Ok(None) };
        let Some(data) = data else { return Ok(None) };
        let p = parse::parse(data);
        let fl = imap::flags_of(f);
        let date = p
            .as_ref()
            .map(|p| p.date)
            .filter(|d| *d > 0)
            .or_else(|| f.internal_date().map(|d| d.timestamp()))
            .unwrap_or(0);
        let msg = NewMessage {
            account_id: account_id.into(),
            folder_id,
            uid,
            message_id: p.as_ref().map(|p| p.message_id.clone()).unwrap_or_default(),
            thread_id: p.as_ref().map(|p| p.thread_id.clone()).unwrap_or_default(),
            subject: p.as_ref().map(|p| p.subject.clone()).unwrap_or_default(),
            from: p.as_ref().map(|p| p.from.clone()).unwrap_or(Address { name: String::new(), email: String::new() }),
            to: p.as_ref().map(|p| p.to.clone()).unwrap_or_default(),
            cc: p.as_ref().map(|p| p.cc.clone()).unwrap_or_default(),
            date,
            preview: if full { p.as_ref().map(|p| p.preview.clone()).unwrap_or_default() } else { String::new() },
            body_text: if full { p.as_ref().map(|p| p.body_text.clone()).unwrap_or_default() } else { String::new() },
            seen: fl.seen,
            flagged: fl.flagged,
            answered: fl.answered,
            has_attachments: p.as_ref().map(|p| p.has_attachments).unwrap_or(false),
            has_invite: p.as_ref().map(|p| p.has_invite).unwrap_or(false),
            is_bulk: p.as_ref().map(|p| p.is_bulk).unwrap_or(false),
            keywords: fl.keywords.clone(),
            size: f.size.unwrap_or(0),
            eml_path: None,
        };
        let id = self.db(|s| s.insert_message(&msg))?;
        if full {
            let path = self.save_eml(account_id, id, data)?;
            self.db(|s| {
                s.conn.execute("UPDATE messages SET eml_path=?2 WHERE id=?1", rusqlite::params![id, path])?;
                Ok(())
            })?;
        }
        Ok(Some(id))
    }
}

fn draft_to_outgoing(d: &DraftData) -> OutgoingMessage {
    OutgoingMessage {
        account_id: d.account_id.clone(),
        to: d.to.clone(),
        cc: d.cc.clone(),
        bcc: d.bcc.clone(),
        subject: d.subject.clone(),
        html: d.html.clone(),
        text: parse::html_to_text(&d.html),
        in_reply_to: d.in_reply_to.clone(),
        references: d.references.clone(),
        attachments: d.attachments.iter().filter(|p| Path::new(p).is_file()).map(|p| OutgoingAttachment { path: p.clone() }).collect(),
        high_importance: false,
        read_receipt: false,
        reply_to_message: d.reply_to_message,
        draft_id: Some(d.id.clone()),
        ics: None,
        security: None,
        voting: vec![],
        recall_of: None,
        extra_headers: vec![],
    }
}

/// Message-ID used for a draft on the server, so each save replaces the previous copy.
pub fn draft_message_id(draft_id: &str, email: &str) -> String {
    if let Some(original) = draft_id.strip_prefix("msg:") {
        return format!("<{original}>");
    }
    let domain = email.rsplit_once('@').map(|(_, d)| d).unwrap_or("clear.local");
    format!("<clear-draft-{draft_id}@{domain}>")
}

pub(crate) fn safe_name(name: &str) -> String {
    let n: String = name.chars().map(|c| if r#"<>:"/\|?*"#.contains(c) || c.is_control() { '_' } else { c }).collect();
    let n = n.trim().trim_matches('.').trim().to_string();
    let stem = n.split('.').next().unwrap_or("").to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ((stem.starts_with("COM") || stem.starts_with("LPT")) && stem.len() == 4 && stem.as_bytes()[3].is_ascii_digit());
    if n.is_empty() {
        "attachment".into()
    } else if reserved {
        format!("_{n}")
    } else {
        n.chars().take(200).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attachment_names_are_safe() {
        assert_eq!(safe_name("../../evil.exe"), "_.._evil.exe");
        assert_eq!(safe_name("Bugetul: Q4?.xlsx"), "Bugetul_ Q4_.xlsx");
        assert_eq!(safe_name(""), "attachment");
    }

    #[test]
    fn draft_ids_round_trip() {
        assert_eq!(draft_message_id("abc", "ana@firma.ro"), "<clear-draft-abc@firma.ro>");
        assert_eq!(draft_message_id("msg:x1@other.ro", "ana@firma.ro"), "<x1@other.ro>");
    }

    #[test]
    fn outbox_undo_retry_and_snooze() {
        let dir = tempfile::tempdir().unwrap();
        let s = Store::open_in_memory(dir.path()).unwrap();
        s.insert_account(
            "a1",
            &AccountConfig {
                email: "ana@firma.ro".into(),
                display_name: "Ana".into(),
                provider: "generic".into(),
                username: "ana".into(),
                imap: ServerConfig { host: "h".into(), port: 993, security: Security::Tls },
                smtp: ServerConfig { host: "h".into(), port: 587, security: Security::Starttls },
                dav_url: String::new(),
                protocol: "imap".into(),
            },
        )
        .unwrap();
        let msg = OutgoingMessage {
            account_id: "a1".into(),
            to: vec![Address { name: "".into(), email: "x@y.ro".into() }],
            cc: vec![],
            bcc: vec![],
            subject: "Salut".into(),
            html: "".into(),
            text: "".into(),
            in_reply_to: None,
            references: vec![],
            attachments: vec![],
            high_importance: false,
            read_receipt: false,
            reply_to_message: None,
            draft_id: None,
            ics: None,
            security: None,
            voting: vec![],
            recall_of: None,
            extra_headers: vec![],
        };
        // Undo before it's due.
        let id = s.outbox_add(&msg, now() + 5).unwrap();
        assert!(s.outbox_due().unwrap().is_empty());
        assert_eq!(s.outbox_take(id).unwrap().unwrap().subject, "Salut");
        assert!(s.outbox().unwrap().is_empty());

        // Due → claimed → network error → back in the queue later.
        let id = s.outbox_add(&msg, now() - 1).unwrap();
        assert_eq!(s.outbox_due().unwrap().len(), 1);
        assert!(s.outbox_take(id).unwrap().is_none(), "can't undo while sending");
        s.outbox_failed(id, "timeout", false).unwrap();
        let item = &s.outbox().unwrap()[0];
        assert_eq!((item.status.as_str(), item.attempts), ("queued", 1));
        assert!(item.send_at > now());
        s.outbox_failed(id, "bad login", true).unwrap();
        assert_eq!(s.outbox().unwrap()[0].status, "failed");

        // Snooze hides, then wakes unread.
        let inbox = s.upsert_folder("a1", "INBOX", "Inbox", "inbox", 0).unwrap();
        let mid = s
            .insert_message(&NewMessage {
                account_id: "a1".into(), folder_id: inbox, uid: 1, message_id: "<1@x>".into(), thread_id: "<1@x>".into(),
                subject: "s".into(), from: Address { name: "".into(), email: "a@b.ro".into() }, to: vec![], cc: vec![],
                date: 1, preview: "".into(), body_text: "".into(), seen: true, flagged: false, answered: false,
                has_attachments: false, has_invite: false, is_bulk: false, keywords: vec![], size: 1, eml_path: None,
            })
            .unwrap();
        s.snooze(mid, Some(now() + 3600)).unwrap();
        assert!(s.messages(inbox, None, "", 0, 10).unwrap().is_empty());
        assert_eq!(s.messages(inbox, None, "snoozed", 0, 10).unwrap().len(), 1);
        s.snooze(mid, Some(now() - 1)).unwrap();
        assert_eq!(s.wake_snoozed().unwrap(), vec![mid]);
        let m = &s.messages(inbox, None, "", 0, 10).unwrap()[0];
        assert!(!m.seen && m.snoozed_until.is_none());
    }
}
