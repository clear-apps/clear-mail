//! Local offline store (OST-equivalent): SQLite for metadata + FTS5 search index,
//! raw messages as .eml files on disk (open format).
use std::path::{Path, PathBuf};

use rusqlite::{params, Connection, OptionalExtension};

use crate::error::Result;
use crate::model::*;

pub struct Store {
    pub conn: Connection,
    pub dir: PathBuf,
    /// Encryption-at-rest key (database pages and .eml files), from the OS keychain.
    pub key: [u8; 32],
}

const SCHEMA: &str = r#"
PRAGMA journal_mode = WAL;
PRAGMA foreign_keys = ON;
CREATE TABLE IF NOT EXISTS accounts (
  id TEXT PRIMARY KEY,
  email TEXT NOT NULL,
  display_name TEXT NOT NULL,
  provider TEXT NOT NULL,
  username TEXT NOT NULL,
  imap_host TEXT NOT NULL, imap_port INTEGER NOT NULL, imap_security TEXT NOT NULL,
  smtp_host TEXT NOT NULL, smtp_port INTEGER NOT NULL, smtp_security TEXT NOT NULL,
  status TEXT NOT NULL DEFAULT 'syncing',
  status_detail TEXT,
  last_sync INTEGER,
  position INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS folders (
  id INTEGER PRIMARY KEY,
  account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
  path TEXT NOT NULL,
  name TEXT NOT NULL,
  role TEXT NOT NULL DEFAULT '',
  depth INTEGER NOT NULL DEFAULT 0,
  uid_validity INTEGER,
  UNIQUE(account_id, path)
);
CREATE TABLE IF NOT EXISTS messages (
  id INTEGER PRIMARY KEY,
  account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
  folder_id INTEGER NOT NULL REFERENCES folders(id) ON DELETE CASCADE,
  uid INTEGER NOT NULL,
  message_id TEXT NOT NULL DEFAULT '',
  thread_id TEXT NOT NULL DEFAULT '',
  subject TEXT NOT NULL DEFAULT '',
  from_name TEXT NOT NULL DEFAULT '',
  from_addr TEXT NOT NULL DEFAULT '',
  to_json TEXT NOT NULL DEFAULT '[]',
  cc_json TEXT NOT NULL DEFAULT '[]',
  date INTEGER NOT NULL DEFAULT 0,
  preview TEXT NOT NULL DEFAULT '',
  seen INTEGER NOT NULL DEFAULT 0,
  flagged INTEGER NOT NULL DEFAULT 0,
  answered INTEGER NOT NULL DEFAULT 0,
  has_attachments INTEGER NOT NULL DEFAULT 0,
  is_bulk INTEGER NOT NULL DEFAULT 0,
  size INTEGER NOT NULL DEFAULT 0,
  eml_path TEXT,
  UNIQUE(folder_id, uid)
);
CREATE INDEX IF NOT EXISTS messages_folder_date ON messages(folder_id, date DESC);
CREATE INDEX IF NOT EXISTS messages_thread ON messages(account_id, thread_id);
CREATE INDEX IF NOT EXISTS messages_flagged ON messages(flagged) WHERE flagged = 1;
CREATE VIRTUAL TABLE IF NOT EXISTS messages_fts USING fts5(
  subject, sender, recipients, body,
  tokenize = 'unicode61 remove_diacritics 2'
);
CREATE TRIGGER IF NOT EXISTS messages_fts_delete AFTER DELETE ON messages BEGIN
  DELETE FROM messages_fts WHERE rowid = old.id;
END;
"#;

/// Schema changes after v1, applied in order. Never edit a shipped entry; append a new one.
const MIGRATIONS: &[&str] = &[
    // v2: signatures, pin, snooze, outbox (send later / undo / offline), local drafts.
    r#"
    ALTER TABLE accounts ADD COLUMN signature TEXT NOT NULL DEFAULT '';
    ALTER TABLE messages ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE messages ADD COLUMN snoozed_until INTEGER;
    CREATE TABLE IF NOT EXISTS outbox (
      id INTEGER PRIMARY KEY,
      account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
      json TEXT NOT NULL,
      send_at INTEGER NOT NULL,
      status TEXT NOT NULL DEFAULT 'queued',
      attempts INTEGER NOT NULL DEFAULT 0,
      last_error TEXT,
      created INTEGER NOT NULL DEFAULT (strftime('%s','now'))
    );
    CREATE TABLE IF NOT EXISTS drafts (
      id TEXT PRIMARY KEY,
      account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
      json TEXT NOT NULL,
      updated INTEGER NOT NULL DEFAULT (strftime('%s','now'))
    );
    "#,
    // v3: CalDAV URL per account, invitation flag, calendars and events.
    r#"
    ALTER TABLE accounts ADD COLUMN dav_url TEXT NOT NULL DEFAULT '';
    ALTER TABLE messages ADD COLUMN has_invite INTEGER NOT NULL DEFAULT 0;
    CREATE TABLE IF NOT EXISTS calendars (
      id INTEGER PRIMARY KEY,
      account_id TEXT REFERENCES accounts(id) ON DELETE CASCADE,
      name TEXT NOT NULL,
      color TEXT NOT NULL,
      url TEXT NOT NULL DEFAULT '',
      kind TEXT NOT NULL,
      owner TEXT NOT NULL DEFAULT '',
      permission TEXT NOT NULL DEFAULT 'owner',
      shared INTEGER NOT NULL DEFAULT 0,
      visible INTEGER NOT NULL DEFAULT 1,
      ctag TEXT,
      position INTEGER NOT NULL DEFAULT 0
    );
    CREATE TABLE IF NOT EXISTS events (
      id INTEGER PRIMARY KEY,
      calendar_id INTEGER NOT NULL REFERENCES calendars(id) ON DELETE CASCADE,
      uid TEXT NOT NULL,
      recurrence_id INTEGER NOT NULL DEFAULT 0,
      href TEXT,
      etag TEXT,
      json TEXT NOT NULL,
      start INTEGER NOT NULL,
      end INTEGER NOT NULL,
      recurring INTEGER NOT NULL DEFAULT 0,
      dirty INTEGER NOT NULL DEFAULT 0,
      deleted INTEGER NOT NULL DEFAULT 0,
      UNIQUE(calendar_id, uid, recurrence_id)
    );
    CREATE INDEX IF NOT EXISTS events_range ON events(calendar_id, start, end);
    "#,
    // v4: address books + contacts (vCard/CardDAV), task lists + tasks (VTODO-compatible).
    r#"
    CREATE TABLE IF NOT EXISTS address_books (
      id INTEGER PRIMARY KEY,
      account_id TEXT REFERENCES accounts(id) ON DELETE CASCADE,
      name TEXT NOT NULL,
      url TEXT NOT NULL DEFAULT '',
      kind TEXT NOT NULL,
      shared INTEGER NOT NULL DEFAULT 0,
      read_only INTEGER NOT NULL DEFAULT 0,
      ctag TEXT
    );
    CREATE TABLE IF NOT EXISTS contacts (
      id INTEGER PRIMARY KEY,
      book_id INTEGER NOT NULL REFERENCES address_books(id) ON DELETE CASCADE,
      uid TEXT NOT NULL,
      href TEXT,
      etag TEXT,
      json TEXT NOT NULL,
      name TEXT NOT NULL,
      emails TEXT NOT NULL DEFAULT '',
      favorite INTEGER NOT NULL DEFAULT 0,
      dirty INTEGER NOT NULL DEFAULT 0,
      deleted INTEGER NOT NULL DEFAULT 0,
      UNIQUE(book_id, uid)
    );
    CREATE TABLE IF NOT EXISTS task_lists (
      id INTEGER PRIMARY KEY,
      name TEXT NOT NULL,
      color TEXT NOT NULL DEFAULT '',
      shared_with TEXT NOT NULL DEFAULT '',
      position INTEGER NOT NULL DEFAULT 0
    );
    CREATE TABLE IF NOT EXISTS tasks (
      id INTEGER PRIMARY KEY,
      list_id INTEGER NOT NULL REFERENCES task_lists(id) ON DELETE CASCADE,
      uid TEXT NOT NULL,
      title TEXT NOT NULL,
      notes TEXT NOT NULL DEFAULT '',
      due INTEGER,
      reminder INTEGER,
      important INTEGER NOT NULL DEFAULT 0,
      completed INTEGER,
      my_day TEXT,
      steps TEXT NOT NULL DEFAULT '[]',
      source_message INTEGER,
      source_subject TEXT NOT NULL DEFAULT '',
      source_from TEXT NOT NULL DEFAULT '',
      created INTEGER NOT NULL DEFAULT (strftime('%s','now')),
      position INTEGER NOT NULL DEFAULT 0
    );
    "#,
    // v5: rules, key/value settings (automatic replies, Sieve status), replies already sent by the app.
    r#"
    CREATE TABLE IF NOT EXISTS rules (
      id TEXT PRIMARY KEY,
      json TEXT NOT NULL,
      position INTEGER NOT NULL DEFAULT 0
    );
    CREATE TABLE IF NOT EXISTS settings (
      key TEXT PRIMARY KEY,
      value TEXT NOT NULL
    );
    CREATE TABLE IF NOT EXISTS ooo_replied (
      account_id TEXT NOT NULL,
      email TEXT NOT NULL,
      at INTEGER NOT NULL,
      PRIMARY KEY (account_id, email)
    );
    "#,
    // v6: categories (IMAP keywords), comma separated.
    r#"
    ALTER TABLE messages ADD COLUMN keywords TEXT NOT NULL DEFAULT '';
    "#,
    // v7: S/MIME certificates and OpenPGP keys (own + correspondents). One row per (key, email).
    // Own secret material is stored password-protected (.p12 / S2K); the password is in the OS keychain.
    r#"
    CREATE TABLE IF NOT EXISTS crypto_keys (
      kind TEXT NOT NULL,
      fingerprint TEXT NOT NULL,
      email TEXT NOT NULL,
      name TEXT NOT NULL DEFAULT '',
      public BLOB NOT NULL,
      secret BLOB,
      created INTEGER,
      expires INTEGER,
      source TEXT NOT NULL,
      trusted INTEGER NOT NULL DEFAULT 0,
      added INTEGER NOT NULL,
      PRIMARY KEY (kind, fingerprint, email)
    );
    CREATE INDEX IF NOT EXISTS crypto_keys_email ON crypto_keys(email);
    "#,
    // v8: POP3 accounts (local folders) and the server message ids already downloaded.
    r#"
    ALTER TABLE accounts ADD COLUMN protocol TEXT NOT NULL DEFAULT 'imap';
    CREATE TABLE IF NOT EXISTS pop3_seen (
      account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
      uidl TEXT NOT NULL,
      at INTEGER NOT NULL,
      PRIMARY KEY (account_id, uidl)
    );
    "#,
    // v9: task lists on a server (CalDAV VTODO collections, Microsoft To Do lists). `raw` keeps the
    // server's VTODO so properties Clear Mail doesn't edit are written back unchanged; tombstones hold
    // deleted (or moved-away) server tasks until the server confirms.
    r#"
    ALTER TABLE task_lists ADD COLUMN account_id TEXT;
    ALTER TABLE task_lists ADD COLUMN url TEXT NOT NULL DEFAULT '';
    ALTER TABLE task_lists ADD COLUMN kind TEXT NOT NULL DEFAULT 'local';
    ALTER TABLE task_lists ADD COLUMN read_only INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE task_lists ADD COLUMN renamed INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE tasks ADD COLUMN href TEXT;
    ALTER TABLE tasks ADD COLUMN etag TEXT;
    ALTER TABLE tasks ADD COLUMN raw TEXT NOT NULL DEFAULT '';
    ALTER TABLE tasks ADD COLUMN dirty INTEGER NOT NULL DEFAULT 0;
    CREATE TABLE IF NOT EXISTS task_tombstones (
      list_id INTEGER NOT NULL REFERENCES task_lists(id) ON DELETE CASCADE,
      href TEXT NOT NULL,
      etag TEXT,
      PRIMARY KEY (list_id, href)
    );
    "#,
];

fn migrate(conn: &Connection) -> Result<()> {
    conn.execute_batch(SCHEMA)?;
    let version = conn.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? as usize;
    for (i, m) in MIGRATIONS.iter().enumerate().skip(version) {
        let tx = conn.unchecked_transaction()?;
        tx.execute_batch(m)?;
        tx.execute_batch(&format!("PRAGMA user_version = {}", i + 1))?;
        tx.commit()?;
    }
    Ok(())
}

pub fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutboxItem {
    pub id: i64,
    pub account_id: String,
    pub subject: String,
    pub to: Vec<Address>,
    pub send_at: i64,
    /// "queued" | "sending" | "failed"
    pub status: String,
    pub attempts: i64,
    pub last_error: Option<String>,
}

impl Store {
    pub fn open(dir: &Path) -> Result<Self> {
        std::fs::create_dir_all(dir.join("eml"))?;
        let key = crate::atrest::store_key(dir)?;
        let conn = crate::atrest::open_db(&dir.join("mail.db"), &key)?;
        migrate(&conn)?;
        Ok(Store { conn, dir: dir.to_path_buf(), key })
    }

    pub fn open_in_memory(dir: &Path) -> Result<Self> {
        std::fs::create_dir_all(dir.join("eml"))?;
        let conn = Connection::open_in_memory()?;
        migrate(&conn)?;
        let mut key = [0u8; 32];
        rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut key);
        Ok(Store { conn, dir: dir.to_path_buf(), key })
    }

    // ── signatures ──────────────────────────────────────────────────────────

    pub fn signature(&self, account_id: &str) -> Result<String> {
        Ok(self
            .conn
            .query_row("SELECT signature FROM accounts WHERE id=?1", params![account_id], |r| r.get(0))
            .optional()?
            .unwrap_or_default())
    }

    pub fn set_signature(&self, account_id: &str, html: &str) -> Result<()> {
        self.conn.execute("UPDATE accounts SET signature=?2 WHERE id=?1", params![account_id, html])?;
        Ok(())
    }

    // ── pin / snooze ────────────────────────────────────────────────────────

    pub fn set_pinned(&self, id: i64, v: bool) -> Result<()> {
        self.conn.execute("UPDATE messages SET pinned=?2 WHERE id=?1", params![id, v])?;
        Ok(())
    }

    pub fn snooze(&self, id: i64, until: Option<i64>) -> Result<()> {
        self.conn.execute("UPDATE messages SET snoozed_until=?2 WHERE id=?1", params![id, until])?;
        Ok(())
    }

    /// Messages whose snooze has ended: un-snooze them and return their ids (to mark unread).
    pub fn wake_snoozed(&self) -> Result<Vec<i64>> {
        let t = now();
        let mut st = self.conn.prepare("SELECT id FROM messages WHERE snoozed_until IS NOT NULL AND snoozed_until <= ?1")?;
        let ids: Vec<i64> = st.query_map(params![t], |r| r.get(0))?.collect::<std::result::Result<_, _>>()?;
        self.conn.execute("UPDATE messages SET snoozed_until=NULL, seen=0 WHERE snoozed_until IS NOT NULL AND snoozed_until <= ?1", params![t])?;
        Ok(ids)
    }

    // ── outbox ──────────────────────────────────────────────────────────────

    pub fn outbox_add(&self, msg: &OutgoingMessage, send_at: i64) -> Result<i64> {
        self.conn.execute(
            "INSERT INTO outbox (account_id, json, send_at) VALUES (?1, ?2, ?3)",
            params![msg.account_id, serde_json::to_string(msg).unwrap_or_default(), send_at],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    /// Remove a queued message (Undo / cancel). Returns it, unless it is already being sent.
    pub fn outbox_take(&self, id: i64) -> Result<Option<OutgoingMessage>> {
        let row: Option<(String, String)> = self
            .conn
            .query_row("SELECT json, status FROM outbox WHERE id=?1", params![id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        match row {
            Some((json, status)) if status != "sending" => {
                self.conn.execute("DELETE FROM outbox WHERE id=?1", params![id])?;
                Ok(serde_json::from_str(&json).ok())
            }
            _ => Ok(None),
        }
    }

    /// Claim due messages for sending (status → sending).
    pub fn outbox_due(&self) -> Result<Vec<(i64, OutgoingMessage)>> {
        let mut st = self.conn.prepare("SELECT id, json FROM outbox WHERE status='queued' AND send_at <= ?1 ORDER BY send_at")?;
        let rows: Vec<(i64, String)> = st.query_map(params![now()], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<std::result::Result<_, _>>()?;
        let mut out = vec![];
        for (id, json) in rows {
            self.conn.execute("UPDATE outbox SET status='sending' WHERE id=?1", params![id])?;
            if let Ok(m) = serde_json::from_str(&json) {
                out.push((id, m));
            }
        }
        Ok(out)
    }

    pub fn outbox_done(&self, id: i64) -> Result<()> {
        self.conn.execute("DELETE FROM outbox WHERE id=?1", params![id])?;
        Ok(())
    }

    /// Retry later with backoff (1, 2, 4 … 30 min), or mark failed for permanent errors.
    pub fn outbox_failed(&self, id: i64, error: &str, permanent: bool) -> Result<()> {
        if permanent {
            self.conn.execute("UPDATE outbox SET status='failed', last_error=?2, attempts=attempts+1 WHERE id=?1", params![id, error])?;
        } else {
            self.conn.execute(
                "UPDATE outbox SET status='queued', last_error=?2, attempts=attempts+1,
                 send_at = ?3 + 60 * MIN(30, (1 << MIN(attempts, 5))) WHERE id=?1",
                params![id, error, now()],
            )?;
        }
        Ok(())
    }

    /// Messages left in "sending" by a crash go back to the queue on start.
    pub fn outbox_recover(&self) -> Result<()> {
        self.conn.execute("UPDATE outbox SET status='queued' WHERE status='sending'", [])?;
        Ok(())
    }

    pub fn outbox(&self) -> Result<Vec<OutboxItem>> {
        let mut st = self.conn.prepare("SELECT id, account_id, json, send_at, status, attempts, last_error FROM outbox ORDER BY send_at")?;
        let rows = st.query_map([], |r| {
            let json: String = r.get(2)?;
            let m: Option<OutgoingMessage> = serde_json::from_str(&json).ok();
            Ok(OutboxItem {
                id: r.get(0)?,
                account_id: r.get(1)?,
                subject: m.as_ref().map(|m| m.subject.clone()).unwrap_or_default(),
                to: m.map(|m| m.to).unwrap_or_default(),
                send_at: r.get(3)?,
                status: r.get(4)?,
                attempts: r.get(5)?,
                last_error: r.get(6)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn outbox_get(&self, id: i64) -> Result<Option<OutgoingMessage>> {
        Ok(self
            .conn
            .query_row("SELECT json FROM outbox WHERE id=?1", params![id], |r| r.get::<_, String>(0))
            .optional()?
            .and_then(|j| serde_json::from_str(&j).ok()))
    }

    pub fn outbox_retry(&self, id: i64) -> Result<()> {
        self.conn.execute("UPDATE outbox SET status='queued', send_at=?2 WHERE id=?1", params![id, now()])?;
        Ok(())
    }

    // ── local drafts (crash-safe, offline) ──────────────────────────────────

    pub fn draft_save(&self, id: &str, account_id: &str, json: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO drafts (id, account_id, json, updated) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(id) DO UPDATE SET account_id=excluded.account_id, json=excluded.json, updated=excluded.updated",
            params![id, account_id, json, now()],
        )?;
        Ok(())
    }

    pub fn draft_delete(&self, id: &str) -> Result<()> {
        self.conn.execute("DELETE FROM drafts WHERE id=?1", params![id])?;
        Ok(())
    }

    pub fn drafts(&self) -> Result<Vec<(String, String, i64)>> {
        let mut st = self.conn.prepare("SELECT id, json, updated FROM drafts ORDER BY updated DESC")?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    // ── accounts ────────────────────────────────────────────────────────────

    pub fn insert_account(&self, id: &str, c: &AccountConfig) -> Result<()> {
        self.conn.execute(
            "INSERT INTO accounts (id,email,display_name,provider,username,imap_host,imap_port,imap_security,smtp_host,smtp_port,smtp_security,dav_url,protocol,position)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,(SELECT COALESCE(MAX(position)+1,0) FROM accounts))",
            params![id, c.email, c.display_name, c.provider, c.username, c.imap.host, c.imap.port, c.imap.security.as_str(),
                    c.smtp.host, c.smtp.port, c.smtp.security.as_str(), c.dav_url, c.protocol],
        )?;
        Ok(())
    }

    pub fn update_account(&self, id: &str, c: &AccountConfig) -> Result<()> {
        self.conn.execute(
            "UPDATE accounts SET email=?2,display_name=?3,provider=?4,username=?5,imap_host=?6,imap_port=?7,imap_security=?8,
             smtp_host=?9,smtp_port=?10,smtp_security=?11,dav_url=?12,protocol=?13 WHERE id=?1",
            params![id, c.email, c.display_name, c.provider, c.username, c.imap.host, c.imap.port, c.imap.security.as_str(),
                    c.smtp.host, c.smtp.port, c.smtp.security.as_str(), c.dav_url, c.protocol],
        )?;
        Ok(())
    }

    pub fn delete_account(&self, id: &str) -> Result<()> {
        self.conn.execute("DELETE FROM accounts WHERE id=?1", params![id])?;
        let _ = std::fs::remove_dir_all(self.dir.join("eml").join(id));
        Ok(())
    }

    pub fn set_account_status(&self, id: &str, status: &str, detail: Option<&str>) -> Result<()> {
        let synced = status == "synced";
        self.conn.execute(
            "UPDATE accounts SET status=?2, status_detail=?3, last_sync = CASE WHEN ?4 THEN strftime('%s','now') ELSE last_sync END WHERE id=?1",
            params![id, status, detail, synced],
        )?;
        Ok(())
    }

    pub fn accounts(&self) -> Result<Vec<Account>> {
        let mut st = self.conn.prepare(
            "SELECT id,email,display_name,provider,username,imap_host,imap_port,imap_security,smtp_host,smtp_port,smtp_security,status,status_detail,last_sync,dav_url,protocol
             FROM accounts ORDER BY position",
        )?;
        let rows = st.query_map([], |r| {
            Ok(Account {
                id: r.get(0)?,
                email: r.get(1)?,
                display_name: r.get(2)?,
                provider: r.get(3)?,
                username: r.get(4)?,
                imap: ServerConfig { host: r.get(5)?, port: r.get(6)?, security: Security::parse(&r.get::<_, String>(7)?) },
                smtp: ServerConfig { host: r.get(8)?, port: r.get(9)?, security: Security::parse(&r.get::<_, String>(10)?) },
                status: r.get(11)?,
                status_detail: r.get(12)?,
                last_sync: r.get(13)?,
                dav_url: r.get(14)?,
                protocol: r.get(15)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn account(&self, id: &str) -> Result<Option<Account>> {
        Ok(self.accounts()?.into_iter().find(|a| a.id == id))
    }

    // ── folders ─────────────────────────────────────────────────────────────

    /// Insert or update a folder; returns its id.
    pub fn upsert_folder(&self, account_id: &str, path: &str, name: &str, role: &str, depth: u32) -> Result<i64> {
        self.conn.execute(
            "INSERT INTO folders (account_id,path,name,role,depth) VALUES (?1,?2,?3,?4,?5)
             ON CONFLICT(account_id,path) DO UPDATE SET name=excluded.name, role=excluded.role, depth=excluded.depth",
            params![account_id, path, name, role, depth],
        )?;
        Ok(self.conn.query_row(
            "SELECT id FROM folders WHERE account_id=?1 AND path=?2",
            params![account_id, path],
            |r| r.get(0),
        )?)
    }

    /// Remove folders that no longer exist on the server.
    pub fn retain_folders(&self, account_id: &str, keep: &[String]) -> Result<()> {
        let existing = self.folders(Some(account_id))?;
        for f in existing.iter().filter(|f| !keep.contains(&f.path)) {
            self.conn.execute("DELETE FROM folders WHERE id=?1", params![f.id])?;
        }
        Ok(())
    }

    pub fn folder_uid_validity(&self, folder_id: i64) -> Result<Option<u32>> {
        Ok(self
            .conn
            .query_row("SELECT uid_validity FROM folders WHERE id=?1", params![folder_id], |r| r.get::<_, Option<u32>>(0))
            .optional()?
            .flatten())
    }

    pub fn set_folder_uid_validity(&self, folder_id: i64, v: u32) -> Result<()> {
        self.conn.execute("UPDATE folders SET uid_validity=?2 WHERE id=?1", params![folder_id, v])?;
        Ok(())
    }

    pub fn clear_folder(&self, folder_id: i64) -> Result<()> {
        self.conn.execute("DELETE FROM messages WHERE folder_id=?1", params![folder_id])?;
        Ok(())
    }

    pub fn folders(&self, account_id: Option<&str>) -> Result<Vec<Folder>> {
        let sql = "SELECT f.id,f.account_id,f.path,f.name,f.role,f.depth,
                   (SELECT COUNT(*) FROM messages m WHERE m.folder_id=f.id AND m.seen=0),
                   (SELECT COUNT(*) FROM messages m WHERE m.folder_id=f.id)
                   FROM folders f JOIN accounts a ON a.id=f.account_id
                   WHERE (?1 IS NULL OR f.account_id=?1)
                   ORDER BY a.position,
                     CASE f.role WHEN 'inbox' THEN 0 WHEN 'flagged' THEN 1 WHEN 'drafts' THEN 2 WHEN 'sent' THEN 3
                                 WHEN 'archive' THEN 4 WHEN 'junk' THEN 5 WHEN 'trash' THEN 6 WHEN 'all' THEN 7 ELSE 8 END,
                     f.path COLLATE NOCASE";
        let mut st = self.conn.prepare(sql)?;
        let rows = st.query_map(params![account_id], |r| {
            Ok(Folder {
                id: r.get(0)?,
                account_id: r.get(1)?,
                path: r.get(2)?,
                name: r.get(3)?,
                role: r.get(4)?,
                depth: r.get(5)?,
                unread: r.get(6)?,
                total: r.get(7)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn folder(&self, id: i64) -> Result<Option<Folder>> {
        Ok(self.folders(None)?.into_iter().find(|f| f.id == id))
    }

    pub fn folder_by_role(&self, account_id: &str, role: &str) -> Result<Option<Folder>> {
        Ok(self.folders(Some(account_id))?.into_iter().find(|f| f.role == role))
    }

    // ── messages ────────────────────────────────────────────────────────────

    pub fn known_uids(&self, folder_id: i64) -> Result<Vec<u32>> {
        let mut st = self.conn.prepare("SELECT uid FROM messages WHERE folder_id=?1")?;
        let rows = st.query_map(params![folder_id], |r| r.get::<_, u32>(0))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn max_uid(&self, folder_id: i64) -> Result<u32> {
        Ok(self
            .conn
            .query_row("SELECT COALESCE(MAX(uid),0) FROM messages WHERE folder_id=?1", params![folder_id], |r| r.get(0))?)
    }

    pub fn delete_uids(&self, folder_id: i64, uids: &[u32]) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        for uid in uids {
            if let Some(path) = tx
                .query_row(
                    "SELECT eml_path FROM messages WHERE folder_id=?1 AND uid=?2",
                    params![folder_id, uid],
                    |r| r.get::<_, Option<String>>(0),
                )
                .optional()?
                .flatten()
            {
                let _ = std::fs::remove_file(path);
            }
            tx.execute("DELETE FROM messages WHERE folder_id=?1 AND uid=?2", params![folder_id, uid])?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn update_flags(&self, folder_id: i64, uid: u32, seen: bool, flagged: bool, answered: bool, keywords: &[String]) -> Result<()> {
        self.conn.execute(
            "UPDATE messages SET seen=?3, flagged=?4, answered=?5, keywords=?6 WHERE folder_id=?1 AND uid=?2",
            params![folder_id, uid, seen, flagged, answered, keywords.join(",")],
        )?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn insert_message(&self, m: &NewMessage) -> Result<i64> {
        self.conn.execute(
            "INSERT INTO messages (account_id,folder_id,uid,message_id,thread_id,subject,from_name,from_addr,to_json,cc_json,date,preview,
                                   seen,flagged,answered,has_attachments,is_bulk,size,eml_path,has_invite,keywords)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21)
             ON CONFLICT(folder_id,uid) DO UPDATE SET seen=excluded.seen, flagged=excluded.flagged, answered=excluded.answered, keywords=excluded.keywords,
               preview=CASE WHEN excluded.preview<>'' THEN excluded.preview ELSE preview END,
               eml_path=COALESCE(excluded.eml_path, eml_path)",
            params![
                m.account_id, m.folder_id, m.uid, m.message_id, m.thread_id, m.subject, m.from.name, m.from.email,
                serde_json::to_string(&m.to).unwrap_or_default(), serde_json::to_string(&m.cc).unwrap_or_default(),
                m.date, m.preview, m.seen, m.flagged, m.answered, m.has_attachments, m.is_bulk, m.size, m.eml_path, m.has_invite,
                m.keywords.join(",")
            ],
        )?;
        let id: i64 = self.conn.query_row(
            "SELECT id FROM messages WHERE folder_id=?1 AND uid=?2",
            params![m.folder_id, m.uid],
            |r| r.get(0),
        )?;
        let recipients = m.to.iter().chain(m.cc.iter()).map(|a| format!("{} {}", a.name, a.email)).collect::<Vec<_>>().join(" ");
        self.conn.execute("DELETE FROM messages_fts WHERE rowid=?1", params![id])?;
        self.conn.execute(
            "INSERT INTO messages_fts (rowid,subject,sender,recipients,body) VALUES (?1,?2,?3,?4,?5)",
            params![id, m.subject, format!("{} {}", m.from.name, m.from.email), recipients, m.body_text],
        )?;
        Ok(id)
    }

    pub fn set_eml(&self, id: i64, path: &str, preview: &str, body_text: &str, has_attachments: bool) -> Result<()> {
        self.conn.execute(
            "UPDATE messages SET eml_path=?2, preview=?3, has_attachments=?4 WHERE id=?1",
            params![id, path, preview, has_attachments],
        )?;
        self.conn.execute("UPDATE messages_fts SET body=?2 WHERE rowid=?1", params![id, body_text])?;
        Ok(())
    }

    pub(crate) const SUMMARY_COLS: &'static str = "m.id,m.account_id,m.folder_id,m.thread_id,m.subject,m.from_name,m.from_addr,m.date,m.preview,
         m.seen,m.flagged,m.answered,m.has_attachments,m.is_bulk,
         (SELECT COUNT(*) FROM messages t WHERE t.account_id=m.account_id AND t.thread_id=m.thread_id AND t.thread_id<>''),
         m.pinned, m.snoozed_until, m.has_invite, m.keywords";

    pub(crate) fn summary_row(r: &rusqlite::Row) -> rusqlite::Result<MessageSummary> {
        Ok(MessageSummary {
            id: r.get(0)?,
            account_id: r.get(1)?,
            folder_id: r.get(2)?,
            thread_id: r.get(3)?,
            subject: r.get(4)?,
            from: Address { name: r.get(5)?, email: r.get(6)? },
            date: r.get(7)?,
            preview: r.get(8)?,
            seen: r.get(9)?,
            flagged: r.get(10)?,
            answered: r.get(11)?,
            has_attachments: r.get(12)?,
            is_bulk: r.get(13)?,
            thread_count: r.get::<_, i64>(14)?.max(1),
            pinned: r.get(15)?,
            snoozed_until: r.get(16)?,
            has_invite: r.get(17)?,
            categories: r.get::<_, String>(18)?.split(',').filter(|s| !s.is_empty()).map(String::from).collect(),
        })
    }

    /// List messages in a folder. `focused`: Some(true) = Focused tab, Some(false) = Other, None = all.
    /// `filter`: "unread" | "flagged" | "attachments" | "" .
    pub fn messages(&self, folder_id: i64, focused: Option<bool>, filter: &str, offset: i64, limit: i64) -> Result<Vec<MessageSummary>> {
        let sql = format!(
            "SELECT {} FROM messages m WHERE m.folder_id=?1
             AND (?2 IS NULL OR m.is_bulk = (1 - ?2))
             AND (?3 <> 'unread' OR m.seen=0) AND (?3 <> 'flagged' OR m.flagged=1) AND (?3 <> 'attachments' OR m.has_attachments=1)
             AND (?3 NOT LIKE 'category:%' OR (',' || m.keywords || ',') LIKE ('%,' || substr(?3, 10) || ',%'))
             AND (m.snoozed_until IS NULL OR ?3 = 'snoozed')
             AND (?3 <> 'snoozed' OR m.snoozed_until IS NOT NULL)
             ORDER BY m.pinned DESC, m.date DESC LIMIT ?4 OFFSET ?5",
            Self::SUMMARY_COLS
        );
        let mut st = self.conn.prepare(&sql)?;
        let rows = st.query_map(params![folder_id, focused.map(|f| f as i64), filter, limit, offset], Self::summary_row)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Cross-account "Flagged" smart folder.
    pub fn flagged(&self, account_id: Option<&str>, offset: i64, limit: i64) -> Result<Vec<MessageSummary>> {
        let sql = format!(
            "SELECT {} FROM messages m JOIN folders f ON f.id=m.folder_id
             WHERE m.flagged=1 AND f.role NOT IN ('trash','junk','all') AND (?1 IS NULL OR m.account_id=?1)
             ORDER BY m.date DESC LIMIT ?2 OFFSET ?3",
            Self::SUMMARY_COLS
        );
        let mut st = self.conn.prepare(&sql)?;
        let rows = st.query_map(params![account_id, limit, offset], Self::summary_row)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Full-text search over subject, sender, recipients and body (offline index).
    pub fn search(&self, query: &str, limit: i64) -> Result<Vec<MessageSummary>> {
        let q = fts_query(query);
        if q.is_empty() {
            return Ok(vec![]);
        }
        let sql = format!(
            "SELECT {} FROM messages_fts JOIN messages m ON m.id = messages_fts.rowid
             WHERE messages_fts MATCH ?1 ORDER BY m.date DESC LIMIT ?2",
            Self::SUMMARY_COLS
        );
        let mut st = self.conn.prepare(&sql)?;
        let rows = st.query_map(params![q, limit], Self::summary_row)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn summary(&self, id: i64) -> Result<Option<MessageSummary>> {
        let sql = format!("SELECT {} FROM messages m WHERE m.id=?1", Self::SUMMARY_COLS);
        Ok(self.conn.query_row(&sql, params![id], Self::summary_row).optional()?)
    }

    pub fn thread(&self, account_id: &str, thread_id: &str) -> Result<Vec<MessageSummary>> {
        let sql = format!(
            "SELECT {} FROM messages m WHERE m.account_id=?1 AND m.thread_id=?2 ORDER BY m.date ASC",
            Self::SUMMARY_COLS
        );
        let mut st = self.conn.prepare(&sql)?;
        let rows = st.query_map(params![account_id, thread_id], Self::summary_row)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// (folder path, uid, eml path, to_json, cc_json) for one message.
    pub fn locate(&self, id: i64) -> Result<Option<(String, i64, u32, Option<String>, String, String)>> {
        Ok(self
            .conn
            .query_row(
                "SELECT f.path, f.id, m.uid, m.eml_path, m.to_json, m.cc_json FROM messages m JOIN folders f ON f.id=m.folder_id WHERE m.id=?1",
                params![id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
            )
            .optional()?)
    }

    pub fn set_local_flags(&self, id: i64, seen: Option<bool>, flagged: Option<bool>, answered: Option<bool>) -> Result<()> {
        if let Some(v) = seen {
            self.conn.execute("UPDATE messages SET seen=?2 WHERE id=?1", params![id, v])?;
        }
        if let Some(v) = flagged {
            self.conn.execute("UPDATE messages SET flagged=?2 WHERE id=?1", params![id, v])?;
        }
        if let Some(v) = answered {
            self.conn.execute("UPDATE messages SET answered=?2 WHERE id=?1", params![id, v])?;
        }
        Ok(())
    }

    pub fn delete_message(&self, id: i64) -> Result<()> {
        if let Some((_, _, _, Some(p), _, _)) = self.locate(id)? {
            let _ = std::fs::remove_file(p);
        }
        self.conn.execute("DELETE FROM messages WHERE id=?1", params![id])?;
        Ok(())
    }

    /// People you've corresponded with, most frequent first (for To/Cc autocomplete).
    pub fn contacts(&self, prefix: &str, limit: i64) -> Result<Vec<Contact>> {
        let like = format!("%{}%", prefix.replace('%', ""));
        let mut st = self.conn.prepare(
            "SELECT from_name, from_addr, COUNT(*) c FROM messages
             WHERE from_addr<>'' AND (from_addr LIKE ?1 OR from_name LIKE ?1)
             GROUP BY lower(from_addr) ORDER BY c DESC LIMIT ?2",
        )?;
        let rows = st.query_map(params![like, limit], |r| Ok(Contact { name: r.get(0)?, email: r.get(1)?, count: r.get(2)? }))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn eml_dir(&self, account_id: &str) -> PathBuf {
        self.dir.join("eml").join(account_id)
    }
}

pub struct NewMessage {
    pub account_id: String,
    pub folder_id: i64,
    pub uid: u32,
    pub message_id: String,
    pub thread_id: String,
    pub subject: String,
    pub from: Address,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub date: i64,
    pub preview: String,
    pub body_text: String,
    pub seen: bool,
    pub flagged: bool,
    pub answered: bool,
    pub has_attachments: bool,
    pub has_invite: bool,
    pub is_bulk: bool,
    pub keywords: Vec<String>,
    pub size: u32,
    pub eml_path: Option<String>,
}

/// Turn user input into a safe FTS5 query: every word becomes a quoted prefix term.
pub fn fts_query(input: &str) -> String {
    input
        .split_whitespace()
        .map(|w| w.replace('"', ""))
        .filter(|w| !w.is_empty())
        .map(|w| format!("\"{w}\"*"))
        .collect::<Vec<_>>()
        .join(" ")
}

impl Store {
    // ── POP3 / local folders ────────────────────────────────────────────────

    pub fn pop3_seen(&self, account_id: &str) -> Result<std::collections::HashMap<String, i64>> {
        let mut st = self.conn.prepare("SELECT uidl, at FROM pop3_seen WHERE account_id=?1")?;
        let rows = st.query_map(params![account_id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn pop3_mark(&self, account_id: &str, uidl: &str, at: i64) -> Result<()> {
        self.conn.execute("INSERT OR IGNORE INTO pop3_seen (account_id,uidl,at) VALUES (?1,?2,?3)", params![account_id, uidl, at])?;
        Ok(())
    }

    pub fn pop3_forget_others(&self, account_id: &str, keep: &[String]) -> Result<()> {
        let have: Vec<String> = self.pop3_seen(account_id)?.into_keys().collect();
        for u in have.iter().filter(|u| !keep.contains(u)) {
            self.conn.execute("DELETE FROM pop3_seen WHERE account_id=?1 AND uidl=?2", params![account_id, u])?;
        }
        Ok(())
    }

    /// Move a message between local folders (POP3 accounts): new folder, next local uid.
    pub fn move_local(&self, id: i64, folder_id: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE messages SET folder_id=?2, uid=(SELECT COALESCE(MAX(uid),0)+1 FROM messages WHERE folder_id=?2) WHERE id=?1",
            params![id, folder_id],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> AccountConfig {
        AccountConfig {
            email: "ana@firma.ro".into(),
            display_name: "Ana".into(),
            provider: "generic".into(),
            username: "ana@firma.ro".into(),
            imap: ServerConfig { host: "mail.firma.ro".into(), port: 993, security: Security::Tls },
            smtp: ServerConfig { host: "mail.firma.ro".into(), port: 587, security: Security::Starttls },
            dav_url: String::new(),
            protocol: "imap".into(),
        }
    }

    fn msg(folder_id: i64, uid: u32, subject: &str, body: &str, bulk: bool) -> NewMessage {
        NewMessage {
            account_id: "a1".into(),
            folder_id,
            uid,
            message_id: format!("<{uid}@x>"),
            thread_id: "<t1@x>".into(),
            subject: subject.into(),
            from: Address { name: "Ioana Marin".into(), email: "ioana@firma.ro".into() },
            to: vec![],
            cc: vec![],
            date: uid as i64,
            preview: body.into(),
            body_text: body.into(),
            seen: false,
            flagged: uid == 2,
            answered: false,
            has_attachments: false,
            has_invite: false,
            is_bulk: bulk,
            keywords: vec![],
            size: 10,
            eml_path: None,
        }
    }

    #[test]
    fn folders_messages_focused_search() {
        let dir = tempfile::tempdir().unwrap();
        let s = Store::open_in_memory(dir.path()).unwrap();
        s.insert_account("a1", &cfg()).unwrap();
        let inbox = s.upsert_folder("a1", "INBOX", "Inbox", "inbox", 0).unwrap();
        s.insert_message(&msg(inbox, 1, "Bugetul Q4", "cifrele finale pentru ședință", false)).unwrap();
        s.insert_message(&msg(inbox, 2, "Newsletter", "oferte", true)).unwrap();

        let f = s.folders(Some("a1")).unwrap();
        assert_eq!((f[0].unread, f[0].total), (2, 2));
        assert_eq!(s.messages(inbox, Some(true), "", 0, 50).unwrap().len(), 1);
        assert_eq!(s.messages(inbox, Some(false), "", 0, 50).unwrap().len(), 1);
        assert_eq!(s.messages(inbox, None, "flagged", 0, 50).unwrap().len(), 1);
        assert_eq!(s.messages(inbox, None, "", 0, 50).unwrap()[0].thread_count, 2);

        // Diacritics-insensitive, prefix search across body and subject.
        assert_eq!(s.search("sedinta", 10).unwrap().len(), 1);
        assert_eq!(s.search("buget", 10).unwrap().len(), 1);
        assert_eq!(s.search("\"; DROP", 10).unwrap().len(), 0);

        s.delete_uids(inbox, &[1]).unwrap();
        assert_eq!(s.search("buget", 10).unwrap().len(), 0);
        assert_eq!(s.flagged(None, 0, 10).unwrap().len(), 1);
    }
}
