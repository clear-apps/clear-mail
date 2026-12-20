//! Clear Mail archive files (.rka), version 2: one portable file per mailbox or archive, readable without
//! Clear Mail (SQLite with the original .eml of every message).
//!
//! ```sql
//! info(key, value)            -- format = clear-archive-2, created, source, count, manifest
//! folders(path, role)         -- folder tree, "/" separated
//! messages(id, folder, message_id, subject, sender, date, seen, flagged, answered, sha256, eml)
//! ```
//! Every message carries the SHA-256 of its .eml; `manifest` is the SHA-256 over all of them in id
//! order. `verify_rka` recomputes both, so a copy kept for years can be shown to be unchanged.
//! Version 1 files (one folder, no flags / hashes) still import.
use std::path::Path;

use rusqlite::{params, Connection, OpenFlags};
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::error::{MailError, Result};
use crate::{parse, MailEngine};

pub const FORMAT: &str = "clear-archive-2";

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub fn sha256_hex(data: &[u8]) -> String {
    hex(&Sha256::digest(data))
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RkaInfo {
    pub format: String,
    pub source: String,
    pub created: i64,
    pub count: i64,
    pub folders: Vec<(String, i64)>,
    pub oldest: Option<i64>,
    pub newest: Option<i64>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RkaCheck {
    pub count: i64,
    /// Messages whose content no longer matches their recorded hash: (folder, subject, date).
    pub damaged: Vec<(String, String, i64)>,
    /// The manifest (hash over all messages) still matches: nothing was added, removed or reordered.
    pub manifest_ok: bool,
    /// Version 1 files have no hashes: nothing to verify.
    pub verifiable: bool,
}

/// Writes a .rka v2 file message by message.
pub struct RkaWriter {
    c: Connection,
    manifest: Sha256,
    count: i64,
}

impl RkaWriter {
    pub fn create(dest: &Path, source: &str) -> Result<Self> {
        let _ = std::fs::remove_file(dest);
        let c = Connection::open(dest)?;
        c.execute_batch(
            "PRAGMA journal_mode=OFF; PRAGMA synchronous=OFF;
             CREATE TABLE info (key TEXT PRIMARY KEY, value TEXT);
             CREATE TABLE folders (path TEXT PRIMARY KEY, role TEXT NOT NULL DEFAULT '');
             CREATE TABLE messages (id INTEGER PRIMARY KEY, folder TEXT NOT NULL, message_id TEXT, subject TEXT, sender TEXT,
               date INTEGER, seen INTEGER NOT NULL DEFAULT 1, flagged INTEGER NOT NULL DEFAULT 0, answered INTEGER NOT NULL DEFAULT 0,
               sha256 TEXT NOT NULL, eml BLOB NOT NULL);
             CREATE INDEX messages_folder ON messages(folder, date);
             BEGIN;",
        )?;
        c.execute("INSERT INTO info VALUES ('format', ?1), ('created', strftime('%s','now')), ('source', ?2)", params![FORMAT, source])?;
        Ok(Self { c, manifest: Sha256::new(), count: 0 })
    }

    pub fn folder(&mut self, path: &str, role: &str) -> Result<()> {
        self.c.execute("INSERT OR IGNORE INTO folders (path, role) VALUES (?1, ?2)", params![path, role])?;
        Ok(())
    }

    pub fn add(&mut self, folder: &str, raw: &[u8], seen: bool, flagged: bool, answered: bool, date: i64) -> Result<()> {
        let p = parse::parse(raw);
        let h = sha256_hex(raw);
        self.manifest.update(h.as_bytes());
        self.c.execute(
            "INSERT INTO messages (folder, message_id, subject, sender, date, seen, flagged, answered, sha256, eml) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
            params![
                folder,
                p.as_ref().map(|p| p.message_id.clone()),
                p.as_ref().map(|p| p.subject.clone()),
                p.as_ref().map(|p| p.from.email.clone()),
                if date > 0 { date } else { p.as_ref().map(|p| p.date).unwrap_or(0) },
                seen,
                flagged,
                answered,
                h,
                raw
            ],
        )?;
        self.count += 1;
        if self.count % 2000 == 0 {
            self.c.execute_batch("COMMIT; BEGIN;")?;
        }
        Ok(())
    }

    pub fn finish(self) -> Result<i64> {
        let manifest = hex(&self.manifest.finalize());
        self.c.execute("INSERT INTO info VALUES ('count', ?1), ('manifest', ?2)", params![self.count.to_string(), manifest])?;
        self.c.execute_batch("COMMIT; VACUUM;")?;
        Ok(self.count)
    }
}

fn open_ro(path: &Path) -> Result<Connection> {
    Ok(Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?)
}

fn info_value(c: &Connection, key: &str) -> Option<String> {
    c.query_row("SELECT value FROM info WHERE key=?1", params![key], |r| r.get(0)).ok()
}

fn has_column(c: &Connection, table: &str, col: &str) -> bool {
    c.prepare(&format!("SELECT {col} FROM {table} LIMIT 0")).is_ok()
}

/// Summary of a .rka file (shown before importing it).
pub fn rka_info(path: &Path) -> Result<RkaInfo> {
    let c = open_ro(path)?;
    let format = info_value(&c, "format").ok_or_else(|| MailError::Other("not a Clear Mail archive".into()))?;
    let mut st = c.prepare("SELECT folder, COUNT(*) FROM messages GROUP BY folder ORDER BY folder")?;
    let folders: Vec<(String, i64)> = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.filter_map(|r| r.ok()).collect();
    let (oldest, newest): (Option<i64>, Option<i64>) = c.query_row("SELECT MIN(date), MAX(date) FROM messages WHERE date > 0", [], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(RkaInfo {
        format,
        source: info_value(&c, "source").unwrap_or_default(),
        created: info_value(&c, "created").and_then(|v| v.parse().ok()).unwrap_or(0),
        count: folders.iter().map(|f| f.1).sum(),
        folders,
        oldest,
        newest,
    })
}

/// Recompute every message hash and the manifest.
pub fn verify_rka(path: &Path) -> Result<RkaCheck> {
    let c = open_ro(path)?;
    if !has_column(&c, "messages", "sha256") {
        let count: i64 = c.query_row("SELECT COUNT(*) FROM messages", [], |r| r.get(0))?;
        return Ok(RkaCheck { count, damaged: vec![], manifest_ok: false, verifiable: false });
    }
    let mut manifest = Sha256::new();
    let mut damaged = vec![];
    let mut count = 0;
    let mut st = c.prepare("SELECT folder, subject, date, sha256, eml FROM messages ORDER BY id")?;
    let mut rows = st.query([])?;
    while let Some(r) = rows.next()? {
        let (folder, subject, date, h): (String, Option<String>, Option<i64>, String) = (r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?);
        // Read the content whatever its storage type: a file edited by another tool may hold it as text.
        let eml: Vec<u8> = match r.get_ref(4)? {
            rusqlite::types::ValueRef::Blob(b) | rusqlite::types::ValueRef::Text(b) => b.to_vec(),
            _ => vec![],
        };
        manifest.update(h.as_bytes());
        if sha256_hex(&eml) != h {
            damaged.push((folder, subject.unwrap_or_default(), date.unwrap_or(0)));
        }
        count += 1;
    }
    let manifest_ok = info_value(&c, "manifest").is_some_and(|m| m == hex(&manifest.finalize()));
    Ok(RkaCheck { count, damaged, manifest_ok, verifiable: true })
}

/// A message read back from a .rka file.
pub struct RkaMessage {
    pub id: i64,
    pub folder: String,
    pub seen: bool,
    pub flagged: bool,
    pub answered: bool,
    pub date: i64,
    pub eml: Vec<u8>,
}

/// Folders of a .rka file as (path, role); version 1 files list the folders their messages use.
pub fn rka_folders(path: &Path) -> Result<Vec<(String, String)>> {
    let c = open_ro(path)?;
    let sql = if has_column(&c, "folders", "path") { "SELECT path, role FROM folders ORDER BY path" } else { "SELECT DISTINCT folder, '' FROM messages ORDER BY folder" };
    let mut st = c.prepare(sql)?;
    let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    Ok(rows.filter_map(|r| r.ok()).collect())
}

/// Messages of one folder, oldest first, calling `f` for each (stops when it returns false).
pub fn rka_messages(path: &Path, folder: &str, before: Option<i64>, f: &mut dyn FnMut(RkaMessage) -> bool) -> Result<()> {
    let c = open_ro(path)?;
    let v2 = has_column(&c, "messages", "seen");
    let sql = if v2 {
        "SELECT id, folder, seen, flagged, answered, COALESCE(date,0), eml FROM messages WHERE folder=?1 AND (?2 IS NULL OR date < ?2) ORDER BY date, id"
    } else {
        "SELECT id, folder, 1, 0, 0, COALESCE(date,0), eml FROM messages WHERE folder=?1 AND (?2 IS NULL OR date < ?2) ORDER BY date, id"
    };
    let mut st = c.prepare(sql)?;
    let mut rows = st.query(params![folder, before])?;
    while let Some(r) = rows.next()? {
        let m = RkaMessage { id: r.get(0)?, folder: r.get(1)?, seen: r.get(2)?, flagged: r.get(3)?, answered: r.get(4)?, date: r.get(5)?, eml: r.get(6)? };
        if !f(m) {
            break;
        }
    }
    Ok(())
}

/// (id, seen, flagged, answered, date) of one folder's messages, oldest first.
pub fn rka_index(c: &Connection, folder: &str, before: Option<i64>) -> Result<Vec<(i64, bool, bool, bool, i64)>> {
    let sql = if has_column(c, "messages", "seen") {
        "SELECT id, seen, flagged, answered, COALESCE(date,0) FROM messages WHERE folder=?1 AND (?2 IS NULL OR date < ?2) ORDER BY date, id"
    } else {
        "SELECT id, 1, 0, 0, COALESCE(date,0) FROM messages WHERE folder=?1 AND (?2 IS NULL OR date < ?2) ORDER BY date, id"
    };
    let mut st = c.prepare(sql)?;
    let rows = st.query_map(params![folder, before], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?;
    Ok(rows.filter_map(|r| r.ok()).collect())
}

pub fn rka_eml(c: &Connection, id: i64) -> Result<Vec<u8>> {
    Ok(c.query_row("SELECT eml FROM messages WHERE id=?1", params![id], |r| r.get(0))?)
}

pub fn open_rka(path: &Path) -> Result<Connection> {
    let c = open_ro(path)?;
    info_value(&c, "format").ok_or_else(|| MailError::Other("not a Clear Mail archive".into()))?;
    Ok(c)
}

/// A message found in a .rka file.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RkaHit {
    pub id: i64,
    pub folder: String,
    pub subject: String,
    pub sender: String,
    pub date: i64,
    /// The words were found in the body (not in subject / sender).
    pub in_body: bool,
}

/// Search a .rka file without importing it: every word must appear in the subject, sender,
/// folder or text of the message (case-insensitive). Newest first, at most `limit` results.
pub fn search_rka(path: &Path, query: &str, limit: usize) -> Result<Vec<RkaHit>> {
    let c = open_rka(path)?;
    let words: Vec<String> = query.split_whitespace().map(|w| w.to_lowercase()).filter(|w| !w.is_empty()).collect();
    if words.is_empty() {
        return Ok(vec![]);
    }
    let mut st = c.prepare("SELECT id, folder, COALESCE(subject,''), COALESCE(sender,''), COALESCE(date,0), eml FROM messages ORDER BY date DESC")?;
    let mut rows = st.query([])?;
    let mut out = vec![];
    while let Some(r) = rows.next()? {
        let (id, folder, subject, sender, date): (i64, String, String, String, i64) = (r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?);
        let head = format!("{subject} {sender} {folder}").to_lowercase();
        let mut in_body = false;
        let mut body: Option<String> = None;
        let all = words.iter().all(|w| {
            if head.contains(w.as_str()) {
                return true;
            }
            let b = body.get_or_insert_with(|| {
                let raw: Vec<u8> = r.get(5).unwrap_or_default();
                parse::parse(&raw).map(|p| format!("{} {}", p.body_text, p.from.name)).unwrap_or_else(|| String::from_utf8_lossy(&raw).to_string()).to_lowercase()
            });
            let hit = b.contains(w.as_str());
            in_body |= hit;
            hit
        });
        if all {
            out.push(RkaHit { id, folder, subject, sender, date, in_body });
            if out.len() >= limit {
                break;
            }
        }
    }
    Ok(out)
}

/// Write one message of a .rka file as an .eml file.
pub fn extract_rka(path: &Path, id: i64, dest: &Path) -> Result<std::path::PathBuf> {
    let c = open_rka(path)?;
    let (subject, eml): (Option<String>, Vec<u8>) = c.query_row("SELECT subject, eml FROM messages WHERE id=?1", params![id], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let name: String = subject.unwrap_or_else(|| "message".into()).chars().map(|c| if c.is_alphanumeric() || c == ' ' || c == '-' { c } else { '_' }).take(60).collect();
    let file = if dest.is_dir() { dest.join(format!("{}.eml", name.trim())) } else { dest.to_path_buf() };
    std::fs::write(&file, eml)?;
    Ok(file)
}

impl MailEngine {
    /// Export a whole local archive or POP3 mailbox (every folder) to a .rka file.
    /// Online (IMAP) mailboxes: copy them into a local archive first (`start_transfer`), so mail
    /// that was never downloaded is included too.
    pub async fn export_account_rka(&self, account_id: &str, dest: &Path) -> Result<i64> {
        let account = self.db(|s| s.account(account_id))?.ok_or_else(|| MailError::Other("account not found".into()))?;
        if !self.is_local_store(account_id) {
            return Err(MailError::Other("copy this mailbox into a local archive first: only part of an online mailbox is on this computer".into()));
        }
        let mut w = RkaWriter::create(dest, &account.email)?;
        for folder in self.folders(Some(account_id))? {
            w.folder(&folder.path, &folder.role)?;
            let rows: Vec<(i64, bool, bool, bool, i64)> = self.db(|s| {
                let mut st = s.conn.prepare("SELECT id, seen, flagged, answered, date FROM messages WHERE folder_id=?1 ORDER BY date, id")?;
                let rows = st.query_map(params![folder.id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?;
                Ok(rows.filter_map(|r| r.ok()).collect())
            })?;
            for (id, seen, flagged, answered, date) in rows {
                let raw = self.raw(id).await?;
                w.add(&folder.path, &raw, seen, flagged, answered, date)?;
            }
        }
        w.finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ONE: &[u8] = b"Message-ID: <a@x>\r\nFrom: Ana <ana@firma.ro>\r\nSubject: Contract 2016\r\nDate: Mon, 11 Jan 2016 10:00:00 +0200\r\n\r\nText\r\n";
    const TWO: &[u8] = b"Message-ID: <b@x>\r\nFrom: Radu <radu@firma.ro>\r\nSubject: Re: Contract 2016\r\nDate: Tue, 12 Jan 2016 10:00:00 +0200\r\n\r\nOK\r\n";

    #[test]
    fn write_read_verify() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.rka");
        let mut w = RkaWriter::create(&p, "avocat@firma.ro").unwrap();
        w.folder("Inbox", "inbox").unwrap();
        w.folder("Clienți/Delta", "").unwrap();
        w.add("Inbox", ONE, true, true, false, 0).unwrap();
        w.add("Clienți/Delta", TWO, false, false, true, 0).unwrap();
        assert_eq!(w.finish().unwrap(), 2);

        let info = rka_info(&p).unwrap();
        assert_eq!((info.format.as_str(), info.count, info.source.as_str()), (FORMAT, 2, "avocat@firma.ro"));
        assert_eq!(info.oldest, Some(1_452_499_200));
        assert_eq!(rka_folders(&p).unwrap(), [("Clienți/Delta".to_string(), String::new()), ("Inbox".to_string(), "inbox".to_string())]);
        let mut got = vec![];
        rka_messages(&p, "Inbox", None, &mut |m| {
            got.push((m.seen, m.flagged, m.answered, m.eml));
            true
        })
        .unwrap();
        assert_eq!(got, [(true, true, false, ONE.to_vec())]);

        let ok = verify_rka(&p).unwrap();
        assert!(ok.verifiable && ok.manifest_ok && ok.damaged.is_empty() && ok.count == 2);

        // Change one byte of a stored message: verification names it.
        let c = Connection::open(&p).unwrap();
        c.execute("UPDATE messages SET eml = replace(eml, 'OK', 'NO') WHERE message_id='<b@x>'", []).unwrap();
        drop(c);
        let bad = verify_rka(&p).unwrap();
        assert_eq!(bad.damaged.len(), 1);
        assert_eq!(bad.damaged[0].1, "Re: Contract 2016");
        assert!(bad.manifest_ok, "the manifest covers the recorded hashes; the per-message check finds the change");

        // Remove a message: the manifest no longer matches.
        let c = Connection::open(&p).unwrap();
        c.execute("DELETE FROM messages WHERE message_id='<a@x>'", []).unwrap();
        drop(c);
        assert!(!verify_rka(&p).unwrap().manifest_ok);
    }

    #[test]
    fn search_without_importing() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("s.rka");
        let mut w = RkaWriter::create(&p, "x").unwrap();
        w.add("Inbox", ONE, true, false, false, 0).unwrap();
        w.add("Clienți/Delta", TWO, true, false, false, 0).unwrap();
        w.finish().unwrap();
        assert_eq!(search_rka(&p, "contract", 10).unwrap().len(), 2);
        let h = search_rka(&p, "radu ok", 10).unwrap();
        assert_eq!((h.len(), h[0].subject.as_str(), h[0].in_body), (1, "Re: Contract 2016", true));
        assert!(search_rka(&p, "nimic-de-gasit", 10).unwrap().is_empty());
        let f = extract_rka(&p, h[0].id, dir.path()).unwrap();
        assert_eq!(std::fs::read(f).unwrap(), TWO);
    }

    #[test]
    fn version_1_files_still_read() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("old.rka");
        let c = Connection::open(&p).unwrap();
        c.execute_batch(
            "CREATE TABLE info (key TEXT PRIMARY KEY, value TEXT);
             CREATE TABLE messages (id INTEGER PRIMARY KEY, folder TEXT, message_id TEXT, subject TEXT, sender TEXT, date INTEGER, eml BLOB);
             INSERT INTO info VALUES ('format','clear-archive-1');",
        )
        .unwrap();
        c.execute("INSERT INTO messages (folder, message_id, subject, sender, date, eml) VALUES ('INBOX','<a@x>','s','a@b',1,?1)", params![ONE]).unwrap();
        drop(c);
        assert_eq!(rka_folders(&p).unwrap(), [("INBOX".to_string(), String::new())]);
        let mut n = 0;
        rka_messages(&p, "INBOX", None, &mut |m| {
            assert!(m.seen);
            n += 1;
            true
        })
        .unwrap();
        assert_eq!(n, 1);
        assert!(!verify_rka(&p).unwrap().verifiable);
    }
}
