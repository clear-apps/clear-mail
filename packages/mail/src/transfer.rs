//! Whole-mailbox transfer: copy (or move) every folder of one account into a local archive or into
//! another mail account, the way a lawyer keeps ten years of mail when changing provider.
//!
//! - Reads IMAP sources **from the server** (UID SEARCH + FETCH in chunks), not from the local cache,
//!   which only holds the newest messages of each folder.
//! - Keeps the folder structure, read / flagged / answered state and the original date (APPEND with
//!   INTERNALDATE), so the new provider sorts old mail correctly.
//! - Resumable: every copied message is recorded; running the same transfer again skips it. Messages
//!   already in the destination (same Message-ID) are skipped too.
//! - "Move" deletes a source message only after it was copied (or was already there).
//!
//! Progress is reported through the import jobs list (kind "transfer").
use std::collections::{HashMap, HashSet};

use rusqlite::params;
use serde::Deserialize;

use crate::error::{MailError, Result};
use crate::importer::ImportJob;
use crate::model::Folder;
use crate::{imap, parse, MailEngine};

/// Folders that only mirror others (Gmail "All Mail", the Flagged smart folder): never copied.
const SKIP_ROLES: [&str; 2] = ["all", "flagged"];
/// Roles mapped onto the destination's folder with the same role.
const ROLES: [&str; 6] = ["inbox", "sent", "drafts", "trash", "junk", "archive"];
const CHUNK: usize = 25;

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct TransferOptions {
    /// Source account (ignored when `source_file` is set).
    #[serde(default)]
    pub source: String,
    /// A .rka archive file to put back into a mailbox or archive, folders and flags included.
    pub source_file: Option<String>,
    /// Destination account; None = create a new local archive named `new_archive`.
    pub dest: Option<String>,
    pub new_archive: Option<String>,
    /// Put every folder under this parent in the destination (e.g. "Old mail 2015–2024").
    pub under: Option<String>,
    /// Only messages older than this (unix seconds).
    pub before: Option<i64>,
    /// Delete from the source once copied.
    pub remove: bool,
    /// Also copy Deleted and Junk.
    pub include_trash: bool,
}

/// A source message ready to copy.
struct Item {
    /// Resume key: "<folder>|<uidvalidity>|<uid>" (IMAP) or "local|<id>".
    key: String,
    raw: Vec<u8>,
    seen: bool,
    flagged: bool,
    answered: bool,
    date: i64,
    /// For removal after the copy: IMAP uid or local message id.
    handle: i64,
}

/// `"17-Jul-1996 02:44:25 +0000"` (quoted) for APPEND.
pub fn internal_date(ts: i64) -> Option<String> {
    (ts > 0).then(|| chrono::DateTime::from_timestamp(ts, 0)).flatten().map(|d| format!("\"{}\"", d.format("%d-%b-%Y %H:%M:%S +0000")))
}

fn imap_flags(seen: bool, flagged: bool, answered: bool) -> String {
    let f: Vec<&str> = [(seen, "\\Seen"), (flagged, "\\Flagged"), (answered, "\\Answered")].iter().filter(|x| x.0).map(|x| x.1).collect();
    format!("({})", f.join(" "))
}

/// Destination path parts for a source folder.
fn target_parts(src: &Folder, src_delim: &str, under: Option<&str>, dest_role_path: Option<&str>) -> Vec<String> {
    let human = imap::decode_utf7(&src.path);
    // Role folders get their usual name ("[Gmail]/Sent Mail" → "Sent"); others keep their path.
    let canonical = match src.role.as_str() {
        "inbox" => Some("Inbox"),
        "sent" => Some("Sent"),
        "drafts" => Some("Drafts"),
        "trash" => Some("Deleted"),
        "junk" => Some("Junk"),
        "archive" => Some("Archive"),
        _ => None,
    };
    let parts: Vec<String> = match canonical {
        Some(c) => vec![c.into()],
        None => human.split(src_delim).filter(|p| !p.is_empty()).map(String::from).collect(),
    };
    match under.map(str::trim).filter(|u| !u.is_empty()) {
        Some(u) => std::iter::once(u.to_string()).chain(parts).collect(),
        None => match dest_role_path {
            Some(p) => vec![p.to_string()], // the destination's own Sent / Deleted… (already a full path)
            None => parts,
        },
    }
}

impl MailEngine {
    fn transfer_db(&self) -> Result<()> {
        self.db(|s| {
            s.conn.execute_batch("CREATE TABLE IF NOT EXISTS transfer_done (job TEXT NOT NULL, src TEXT NOT NULL, PRIMARY KEY (job, src))")?;
            Ok(())
        })
    }

    fn transfer_seen(&self, job: &str) -> Result<HashSet<String>> {
        self.db(|s| {
            let mut st = s.conn.prepare("SELECT src FROM transfer_done WHERE job=?1")?;
            let rows = st.query_map(params![job], |r| r.get::<_, String>(0))?;
            Ok(rows.filter_map(|r| r.ok()).collect())
        })
    }

    fn transfer_mark(&self, job: &str, key: &str) -> Result<()> {
        self.db(|s| {
            s.conn.execute("INSERT OR IGNORE INTO transfer_done (job, src) VALUES (?1, ?2)", params![job, key])?;
            Ok(())
        })
    }

    /// Start a transfer; returns the job id (see `import_jobs`).
    pub fn start_transfer(&self, opts: TransferOptions) -> Result<String> {
        let source_label = match &opts.source_file {
            Some(f) => {
                crate::rka::open_rka(std::path::Path::new(f))?;
                std::path::Path::new(f).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()
            }
            None => self.db(|s| s.account(&opts.source))?.ok_or_else(|| MailError::Other("source account not found".into()))?.email,
        };
        let dest = match (&opts.dest, &opts.new_archive) {
            (Some(d), _) => self.db(|s| s.account(d))?.ok_or_else(|| MailError::Other("destination account not found".into()))?,
            (None, Some(name)) => self.create_archive(name)?,
            (None, None) => return Err(MailError::Other("choose where the mail goes".into())),
        };
        if opts.source_file.is_none() && dest.id == opts.source {
            return Err(MailError::Other("source and destination are the same".into()));
        }
        let id = uuid::Uuid::new_v4().to_string();
        self.imports.lock().unwrap().push(ImportJob {
            id: id.clone(),
            file: source_label,
            kind: if opts.source_file.is_some() { "rka".into() } else if opts.remove { "move".into() } else { "transfer".into() },
            size: 0,
            target: dest.email.clone(),
            done: 0,
            skipped: 0,
            failed: 0,
            status: "running".into(),
            error: None,
            folders: vec![],
        });
        let me = self.clone();
        let jid = id.clone();
        let dest_id = dest.id.clone();
        tokio::spawn(async move {
            let res = me.run_transfer(&jid, &opts, &dest_id).await;
            me.job(&jid, |j| match res {
                Ok(()) if j.status == "running" => j.status = "done".into(),
                Ok(()) => {}
                Err(e) => {
                    j.status = "error".into();
                    j.error = Some(e.to_string());
                }
            });
            (me.notify)("messages", &dest_id);
        });
        Ok(id)
    }

    async fn delimiter(&self, account: &str) -> Result<String> {
        if self.is_local_store(account) || self.is_jmap(account) {
            return Ok("/".into());
        }
        let mut s = self.session(account).await?;
        let names: Vec<_> = {
            use futures::TryStreamExt;
            s.list(Some(""), Some("INBOX")).await?.try_collect().await?
        };
        let _ = s.logout().await;
        Ok(names.first().and_then(|n| n.delimiter().map(String::from)).unwrap_or_else(|| "/".into()))
    }

    async fn run_transfer(&self, jid: &str, opts: &TransferOptions, dest: &str) -> Result<()> {
        self.transfer_db()?;
        if opts.remove && opts.source_file.is_none() {
            let r = self.retention(&opts.source)?;
            if r.hold || r.keep_years > 0 {
                return Err(crate::error::MailError::Other("the source is on legal hold or keeps mail for a minimum time: copy instead of move".into()));
            }
        }
        let rka = opts.source_file.as_ref().map(std::path::PathBuf::from);
        let job_key = match &rka {
            Some(f) => format!("rka:{}>{}", f.display(), dest),
            None => format!("{}>{}", opts.source, dest),
        };
        let mut done_keys = self.transfer_seen(&job_key)?;
        let src_local = rka.is_some() || self.is_local_store(&opts.source);
        let src_jmap = if rka.is_none() && self.is_jmap(&opts.source) { Some(self.jmap(&opts.source).await?) } else { None };
        let src_names = match &src_jmap {
            Some(j) => j.paths().await?,
            None => HashMap::new(),
        };
        let dest_local = self.is_local_store(dest);
        let dest_jmap = if self.is_jmap(dest) { Some(self.jmap(dest).await?) } else { None };
        let src_delim = if rka.is_some() { "/".to_string() } else { self.delimiter(&opts.source).await? };
        let dest_delim = self.delimiter(dest).await?;
        let dest_folders = self.folders(Some(dest))?;
        let mut known_ids: HashSet<String> = self.db(|s| {
            // Per folder: the same message may rightly be in Sent and in Inbox.
            let mut st = s.conn.prepare("SELECT f.path || '|' || m.message_id FROM messages m JOIN folders f ON f.id=m.folder_id WHERE m.account_id=?1 AND m.message_id<>''")?;
            let rows = st.query_map(params![dest], |r| r.get::<_, String>(0))?;
            Ok(rows.filter_map(|r| r.ok()).collect())
        })?;
        let all_folders: Vec<Folder> = match &rka {
            Some(f) => crate::rka::rka_folders(f)?
                .into_iter()
                .map(|(path, role)| Folder { id: 0, account_id: String::new(), name: path.clone(), path, role, depth: 0, unread: 0, total: 0 })
                .collect(),
            None => self.folders(Some(&opts.source))?,
        };
        let rka_conn = match &rka {
            // A Mutex makes the connection usable across the awaits below (it is Send, not Sync).
            Some(f) => Some(std::sync::Mutex::new(crate::rka::open_rka(f)?)),
            None => None,
        };
        let mut sources: Vec<Folder> = all_folders
            .into_iter()
            .filter(|f| !SKIP_ROLES.contains(&f.role.as_str()))
            .filter(|f| opts.include_trash || !["trash", "junk"].contains(&f.role.as_str()))
            .collect();
        sources.sort_by_key(|f| (f.role != "inbox", f.path.clone()));

        let mut src_sess = if src_local || rka.is_some() || src_jmap.is_some() { None } else { Some(self.session(&opts.source).await?) };
        let mut dest_sess = if dest_local || dest_jmap.is_some() { None } else { Some(self.session(dest).await?) };
        let mut created: HashSet<String> = HashSet::new();
        let mut local_ids: HashMap<String, i64> = HashMap::new();

        for folder in sources {
            if self.cancelled(jid) {
                break;
            }
            let role_path = (opts.under.is_none() && ROLES.contains(&folder.role.as_str()))
                .then(|| dest_folders.iter().find(|d| d.role == folder.role))
                .flatten()
                .map(|d| if dest_local { d.path.clone() } else { imap::decode_utf7(&d.path) });
            // JMAP folders are stored by mailbox id; their names make the destination path.
            let named = Folder { path: src_names.get(&folder.path).cloned().unwrap_or_else(|| folder.path.clone()), ..folder.clone() };
            let parts = target_parts(&named, &src_delim, opts.under.as_deref(), role_path.as_deref());
            let label = parts.join("/");
            let dest_path = parts.join(&dest_delim);

            // Destination folder.
            let dest_mailbox: Option<String> = match &dest_jmap {
                Some(j) => Some(match &role_path {
                    Some(id) => id.clone(), // a JMAP role folder: its path is the mailbox id
                    None => j.ensure_path(&parts).await?,
                }),
                None => None,
            };
            let local_fid = if dest_local {
                let id = match local_ids.get(&dest_path) {
                    Some(i) => *i,
                    None => {
                        let i = self.local_folder(dest, &dest_path)?;
                        local_ids.insert(dest_path.clone(), i);
                        i
                    }
                };
                Some(id)
            } else if dest_jmap.is_some() {
                None
            } else {
                let encoded = imap::encode_utf7(&dest_path);
                if created.insert(encoded.clone()) && role_path.is_none() {
                    let s = dest_sess.as_mut().unwrap();
                    let enc_parts: Vec<&str> = encoded.split(dest_delim.as_str()).collect();
                    for i in 1..=enc_parts.len() {
                        let _ = s.create(enc_parts[..i].join(&dest_delim)).await; // existing → NO, ignored
                    }
                }
                None
            };

            // Source messages, chunk by chunk.
            let mut removable: Vec<i64> = vec![];
            if let Some(c) = &rka_conn {
                let index = crate::rka::rka_index(&c.lock().unwrap(), &folder.path, opts.before)?;
                for (id, seen, flagged, answered, date) in index {
                    if self.cancelled(jid) {
                        break;
                    }
                    let key = format!("rka|{id}");
                    if done_keys.contains(&key) {
                        self.job(jid, |j| j.skipped += 1);
                        continue;
                    }
                    let raw = crate::rka::rka_eml(&c.lock().unwrap(), id)?;
                    let item = Item { key, raw, seen, flagged, answered, date, handle: id };
                    self.put(jid, &job_key, &item, &label, dest, local_fid, &mut dest_sess, &dest_path, &mut known_ids, &mut done_keys, dest_jmap.as_ref().zip(dest_mailbox.as_deref())).await?;
                }
            } else if let Some(j) = &src_jmap {
                let ids = j.list_all(&folder.path, opts.before).await?;
                let (already, todo): (Vec<&String>, Vec<&String>) = ids.iter().partition(|i| done_keys.contains(&format!("jmap|{i}")));
                let mut gone: Vec<String> = already.iter().map(|s| s.to_string()).collect();
                if !already.is_empty() {
                    self.job(jid, |j| j.skipped += already.len());
                }
                let todo: Vec<String> = todo.into_iter().cloned().collect();
                for chunk in todo.chunks(CHUNK) {
                    if self.cancelled(jid) {
                        break;
                    }
                    for (eid, blob, (seen, flagged, answered), date) in j.meta(chunk).await? {
                        let Ok(raw) = j.download(&blob).await else {
                            self.job(jid, |j| j.failed += 1);
                            continue;
                        };
                        let item = Item { key: format!("jmap|{eid}"), raw, seen, flagged, answered, date, handle: 0 };
                        if self.put(jid, &job_key, &item, &label, dest, local_fid, &mut dest_sess, &dest_path, &mut known_ids, &mut done_keys, dest_jmap.as_ref().zip(dest_mailbox.as_deref())).await? {
                            gone.push(eid);
                        }
                    }
                }
                if opts.remove && !gone.is_empty() && !self.cancelled(jid) {
                    for chunk in gone.chunks(200) {
                        j.one("Email/set", serde_json::json!({ "accountId": j.account_id, "destroy": chunk })).await?;
                    }
                }
            } else if src_local {
                let rows: Vec<(i64, bool, bool, bool, i64)> = self.db(|s| {
                    let mut st = s.conn.prepare("SELECT id, seen, flagged, answered, date FROM messages WHERE folder_id=?1 AND (?2 IS NULL OR date < ?2) ORDER BY date")?;
                    let rows = st.query_map(params![folder.id, opts.before], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?;
                    Ok(rows.filter_map(|r| r.ok()).collect())
                })?;
                for (id, seen, flagged, answered, date) in rows {
                    if self.cancelled(jid) {
                        break;
                    }
                    let key = format!("local|{id}");
                    if done_keys.contains(&key) {
                        self.job(jid, |j| j.skipped += 1);
                        removable.push(id);
                        continue;
                    }
                    let raw = match self.raw(id).await {
                        Ok(r) => r,
                        Err(_) => {
                            self.job(jid, |j| j.failed += 1);
                            continue;
                        }
                    };
                    let item = Item { key, raw, seen, flagged, answered, date, handle: id };
                    if self.put(jid, &job_key, &item, &label, dest, local_fid, &mut dest_sess, &dest_path, &mut known_ids, &mut done_keys, dest_jmap.as_ref().zip(dest_mailbox.as_deref())).await? {
                        removable.push(item.handle);
                    }
                }
                if opts.remove && !removable.is_empty() {
                    self.delete_permanently(&removable).await?;
                }
            } else {
                let s = src_sess.as_mut().unwrap();
                let mailbox = match s.select(&folder.path).await {
                    Ok(m) => m,
                    Err(_) => continue, // \Noselect parents
                };
                let validity = mailbox.uid_validity.unwrap_or(0);
                let query = match opts.before.and_then(|b| chrono::DateTime::from_timestamp(b, 0)) {
                    Some(d) => format!("BEFORE {}", d.format("%d-%b-%Y")),
                    None => "ALL".into(),
                };
                let mut uids: Vec<u32> = s.uid_search(&query).await?.into_iter().collect();
                uids.sort_unstable();
                let key_of = |uid: u32| format!("{}|{validity}|{uid}", folder.path);
                let (already, todo): (Vec<u32>, Vec<u32>) = uids.iter().partition(|u| done_keys.contains(&key_of(**u)));
                if !already.is_empty() {
                    self.job(jid, |j| j.skipped += already.len());
                    removable.extend(already.iter().map(|u| *u as i64));
                }
                for chunk in todo.chunks(CHUNK) {
                    if self.cancelled(jid) {
                        break;
                    }
                    let fetched = match imap::fetch(src_sess.as_mut().unwrap(), &imap::uid_set(chunk), "(UID FLAGS INTERNALDATE BODY.PEEK[])").await {
                        Ok(f) => f,
                        Err(_) => {
                            // Long transfers outlive server sessions: reconnect once and retry.
                            let mut fresh = self.session(&opts.source).await?;
                            fresh.select(&folder.path).await?;
                            src_sess = Some(fresh);
                            imap::fetch(src_sess.as_mut().unwrap(), &imap::uid_set(chunk), "(UID FLAGS INTERNALDATE BODY.PEEK[])").await?
                        }
                    };
                    for f in &fetched {
                        let (Some(uid), Some(body)) = (f.uid, f.body()) else {
                            self.job(jid, |j| j.failed += 1);
                            continue;
                        };
                        let fl = imap::flags_of(f);
                        let date = f.internal_date().map(|d| d.timestamp()).or_else(|| parse::parse(body).map(|p| p.date)).unwrap_or(0);
                        let item = Item { key: key_of(uid), raw: body.to_vec(), seen: fl.seen, flagged: fl.flagged, answered: fl.answered, date, handle: uid as i64 };
                        if self.put(jid, &job_key, &item, &label, dest, local_fid, &mut dest_sess, &dest_path, &mut known_ids, &mut done_keys, dest_jmap.as_ref().zip(dest_mailbox.as_deref())).await? {
                            removable.push(item.handle);
                        }
                    }
                }
                if opts.remove && !removable.is_empty() && !self.cancelled(jid) {
                    let uids: Vec<u32> = removable.iter().map(|u| *u as u32).collect();
                    let s = src_sess.as_mut().unwrap();
                    let caps = s.capabilities().await?;
                    for chunk in uids.chunks(500) {
                        let set = imap::uid_set(chunk);
                        imap::store(s, &set, "+FLAGS.SILENT (\\Deleted)").await?;
                        imap::expunge(s, &set, caps.has_str("UIDPLUS")).await?;
                    }
                }
            }
        }
        if let Some(mut s) = src_sess {
            let _ = s.logout().await;
            let _ = self.sync_account(&opts.source).await;
        }
        if let Some(mut s) = dest_sess {
            let _ = s.logout().await;
            let _ = self.sync_account(dest).await;
        }
        if src_jmap.is_some() {
            let _ = self.sync_account(&opts.source).await;
        }
        if dest_jmap.is_some() {
            let _ = self.sync_account(dest).await;
        }
        Ok(())
    }

    /// Copy one message to the destination. Returns true when it is safely there (copied now or
    /// already present), i.e. the source copy may be removed.
    #[allow(clippy::too_many_arguments)]
    async fn put(
        &self,
        jid: &str,
        job_key: &str,
        item: &Item,
        label: &str,
        dest: &str,
        local_fid: Option<i64>,
        dest_sess: &mut Option<imap::Session>,
        dest_path: &str,
        known_ids: &mut HashSet<String>,
        done_keys: &mut HashSet<String>,
        jmap_dest: Option<(&crate::jmap::Jmap, &str)>,
    ) -> Result<bool> {
        let mid = parse::parse(&item.raw).map(|p| p.message_id).unwrap_or_default();
        // How the destination folder is stored locally: mailbox id (JMAP), UTF-7 path (IMAP) or path.
        let folder_key = match (jmap_dest, local_fid) {
            (Some((_, mb)), _) => mb.to_string(),
            (None, Some(_)) => dest_path.to_string(),
            (None, None) => imap::encode_utf7(dest_path),
        };
        let mid = if mid.is_empty() { mid } else { format!("{folder_key}|{mid}") };
        if !mid.is_empty() && known_ids.contains(&mid) {
            self.transfer_mark(job_key, &item.key)?;
            self.job(jid, |j| j.skipped += 1);
            return Ok(true);
        }
        let ok = match (local_fid, jmap_dest) {
            (_, Some((j, mailbox))) => {
                let kw: Vec<&str> = [(item.seen, "$seen"), (item.flagged, "$flagged"), (item.answered, "$answered")].iter().filter(|x| x.0).map(|x| x.1).collect();
                j.import(mailbox, &item.raw, &kw, Some(item.date)).await.is_ok()
            }
            (Some(fid), None) => match self.ingest_local(dest, fid, &item.raw, item.seen) {
                Ok(nid) => {
                    if item.flagged || item.answered {
                        self.db(|s| s.set_local_flags(nid, None, item.flagged.then_some(true), item.answered.then_some(true)))?;
                    }
                    true
                }
                Err(_) => false,
            },
            (None, None) => {
                let enc = imap::encode_utf7(dest_path);
                let flags = imap_flags(item.seen, item.flagged, item.answered);
                let date = internal_date(item.date);
                let first = dest_sess.as_mut().unwrap().append(&enc, Some(&flags), date.as_deref(), &item.raw).await;
                match first {
                    Ok(()) => true,
                    Err(_) => {
                        *dest_sess = Some(self.session(dest).await?);
                        dest_sess.as_mut().unwrap().append(&enc, Some(&flags), date.as_deref(), &item.raw).await.is_ok()
                    }
                }
            }
        };
        if ok {
            self.transfer_mark(job_key, &item.key)?;
            done_keys.insert(item.key.clone());
            if !mid.is_empty() {
                known_ids.insert(mid);
            }
            self.job(jid, |j| {
                j.done += 1;
                j.size += item.raw.len() as u64;
                match j.folders.iter_mut().find(|f| f.0 == label) {
                    Some(f) => f.1 += 1,
                    None => j.folders.push((label.to_string(), 1)),
                }
            });
        } else {
            self.job(jid, |j| j.failed += 1);
        }
        Ok(ok)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn append_date_and_flags() {
        assert_eq!(internal_date(1_450_000_000).as_deref(), Some("\"13-Dec-2015 09:46:40 +0000\""));
        assert_eq!(internal_date(0), None);
        assert_eq!(imap_flags(true, false, true), "(\\Seen \\Answered)");
        assert_eq!(imap_flags(false, false, false), "()");
    }

    #[test]
    fn folder_mapping() {
        let f = |path: &str, role: &str| Folder { id: 1, account_id: "a".into(), path: path.into(), name: String::new(), role: role.into(), depth: 0, unread: 0, total: 0 };
        // Same structure by default, with the destination's own Sent folder for Sent.
        assert_eq!(target_parts(&f("Clients.Delta SRL", ""), ".", None, None), ["Clients", "Delta SRL"]);
        assert_eq!(target_parts(&f("[Gmail]/Sent Mail", "sent"), "/", None, Some("Sent Items")), ["Sent Items"]);
        assert_eq!(target_parts(&f("INBOX", "inbox"), "/", None, Some("INBOX")), ["INBOX"]);
        // Everything under one parent folder when asked.
        assert_eq!(target_parts(&f("INBOX", "inbox"), "/", Some("Old mail 2015–2024"), None), ["Old mail 2015–2024", "Inbox"]);
        assert_eq!(target_parts(&f("Clienți/2016", ""), "/", Some("Arhivă"), None), ["Arhivă", "Clienți", "2016"]);
        // A destination without that role (a new local archive) gets the usual name.
        assert_eq!(target_parts(&f("[Gmail]/Sent Mail", "sent"), "/", None, None), ["Sent"]);
    }
}

#[cfg(test)]
mod engine_tests {
    use super::*;
    use std::sync::Arc;

    fn engine() -> (MailEngine, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let e = MailEngine::open(dir.path(), Arc::new(|_: &str, _: &str| {}), Arc::new(|_: &crate::NewMailAlert| {})).unwrap();
        (e, dir)
    }

    fn eml(n: u32, year: i32) -> Vec<u8> {
        format!("Message-ID: <m{n}@firma.ro>\r\nFrom: Client {n} <c{n}@client.ro>\r\nTo: avocat@firma.ro\r\nSubject: Dosar {n}\r\nDate: Mon, 11 Jan {year} 10:00:00 +0200\r\n\r\nText {n}\r\n").into_bytes()
    }

    async fn wait(e: &MailEngine, id: &str) -> ImportJob {
        for _ in 0..200 {
            let j = e.import_jobs().into_iter().find(|j| j.id == id).unwrap();
            if j.status != "running" {
                return j;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        panic!("transfer did not finish");
    }

    fn count(e: &MailEngine, account: &str, path: &str) -> usize {
        let f = e.folders(Some(account)).unwrap().into_iter().find(|f| f.path == path).unwrap_or_else(|| panic!("no folder {path}"));
        e.messages(f.id, None, "", 0, 10_000).unwrap().len()
    }

    #[tokio::test]
    async fn archive_to_rka_and_back_keeps_folders_flags_and_dates() {
        let (e, _d) = engine();
        let old = e.create_archive("Avocat 2015-2024").unwrap();
        let inbox = e.local_folder(&old.id, "Inbox").unwrap();
        let client = e.local_folder(&old.id, "Clienți/Delta SRL").unwrap();
        for n in 0..30 {
            let id = e.ingest_local(&old.id, if n % 3 == 0 { client } else { inbox }, &eml(n, 2015 + (n as i32 % 10)), n % 2 == 0).unwrap();
            if n == 4 {
                e.db(|s| s.set_local_flags(id, None, Some(true), None)).unwrap();
            }
        }

        // 1. Whole archive → portable file, verified.
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("avocat.rka");
        assert_eq!(e.export_account_rka(&old.id, &file).await.unwrap(), 30);
        let check = crate::rka::verify_rka(&file).unwrap();
        assert!(check.verifiable && check.manifest_ok && check.damaged.is_empty() && check.count == 30);
        let info = crate::rka::rka_info(&file).unwrap();
        assert!(info.folders.iter().any(|f| f.0 == "Clienți/Delta SRL" && f.1 == 10));

        // 2. File → a new archive (as on a new computer), folders and state kept.
        let id = e.start_transfer(TransferOptions { source_file: Some(file.to_string_lossy().into()), new_archive: Some("Restored".into()), ..Default::default() }).unwrap();
        let j = wait(&e, &id).await;
        assert_eq!((j.status.as_str(), j.done, j.failed), ("done", 30, 0), "{j:?}");
        let restored = e.accounts().unwrap().into_iter().find(|a| a.email == "Restored").unwrap();
        assert_eq!(count(&e, &restored.id, "Clienți/Delta SRL"), 10);
        assert_eq!(count(&e, &restored.id, "Inbox"), 20);
        let f = e.folders(Some(&restored.id)).unwrap().into_iter().find(|f| f.path == "Inbox").unwrap();
        let msgs = e.messages(f.id, None, "", 0, 100).unwrap();
        let m4 = msgs.iter().find(|m| m.subject == "Dosar 4").unwrap();
        assert!(m4.flagged && m4.seen);
        assert!(!msgs.iter().find(|m| m.subject == "Dosar 1").unwrap().seen);
        // Original dates (2015…), not the day of the copy.
        assert!(msgs.iter().all(|m| m.date < 1_800_000_000 && m.date > 1_400_000_000));

        // 3. Running it again copies nothing twice.
        let again = e.start_transfer(TransferOptions { source_file: Some(file.to_string_lossy().into()), dest: Some(restored.id.clone()), ..Default::default() }).unwrap();
        let j = wait(&e, &again).await;
        assert_eq!((j.done, j.skipped), (0, 30));
        assert_eq!(count(&e, &restored.id, "Inbox"), 20);

        // 4. Archive → archive, only mail before 2020, moved: the source keeps the newer mail.
        let cutoff = chrono::NaiveDate::from_ymd_opt(2020, 1, 1).unwrap().and_hms_opt(0, 0, 0).unwrap().and_utc().timestamp();
        let mv = e
            .start_transfer(TransferOptions { source: old.id.clone(), new_archive: Some("Before 2020".into()), before: Some(cutoff), remove: true, under: Some("Old".into()), ..Default::default() })
            .unwrap();
        let j = wait(&e, &mv).await;
        assert_eq!((j.status.as_str(), j.done, j.failed), ("done", 15, 0), "{j:?}");
        let before = e.accounts().unwrap().into_iter().find(|a| a.email == "Before 2020").unwrap();
        assert_eq!(count(&e, &before.id, "Old/Clienți/Delta SRL") + count(&e, &before.id, "Old/Inbox"), 15);
        assert_eq!(count(&e, &old.id, "Inbox") + count(&e, &old.id, "Clienți/Delta SRL"), 15, "moved mail left the source");
    }
}
