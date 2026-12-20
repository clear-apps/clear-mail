//! Import (design 5i): .pst/.ost, .mbox, .eml, Maildir into a mailbox (IMAP APPEND, folder structure
//! kept under "Imported/<file>"), .ics into the calendar, .vcf/.csv into contacts.
//! Export: a folder to .mbox or to a .rka archive (open format: SQLite + .eml).
use std::collections::HashSet;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use rusqlite::params;
use serde::Serialize;

use crate::error::{MailError, Result};
use crate::{ical, imap, parse, pstconv, MailEngine};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportJob {
    pub id: String,
    pub file: String,
    pub kind: String,
    pub size: u64,
    pub target: String,
    pub done: usize,
    pub skipped: usize,
    pub failed: usize,
    /// running | done | error | cancelled
    pub status: String,
    pub error: Option<String>,
    /// Destination folders and counts, for the progress table.
    pub folders: Vec<(String, usize)>,
}

fn kind_of(path: &Path) -> String {
    if path.is_dir() {
        return "maildir".into();
    }
    path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default()
}

/// Split an mbox (mboxrd/mboxo) stream into messages.
pub fn read_mbox(path: &Path, sink: &mut dyn FnMut(Vec<u8>) -> bool) -> std::io::Result<()> {
    let mut r = BufReader::new(std::fs::File::open(path)?);
    let mut cur: Vec<u8> = vec![];
    let mut line = vec![];
    let mut prev_blank = true;
    let mut started = false;
    loop {
        line.clear();
        if r.read_until(b'\n', &mut line)? == 0 {
            break;
        }
        if prev_blank && line.starts_with(b"From ") {
            if started && !cur.is_empty() && !sink(std::mem::take(&mut cur)) {
                return Ok(());
            }
            started = true;
            prev_blank = false;
            continue;
        }
        // mboxrd: ">From " (any number of '>') loses one '>'.
        let body: &[u8] = if line.starts_with(b">") && line.iter().skip_while(|&&c| c == b'>').take(5).eq(b"From ".iter()) { &line[1..] } else { &line };
        cur.extend_from_slice(body);
        prev_blank = line == b"\n" || line == b"\r\n";
    }
    if started && !cur.is_empty() {
        sink(cur);
    }
    Ok(())
}

impl MailEngine {
    pub fn import_jobs(&self) -> Vec<ImportJob> {
        self.imports.lock().unwrap().clone()
    }

    pub(crate) fn job(&self, id: &str, f: impl FnOnce(&mut ImportJob)) {
        if let Some(j) = self.imports.lock().unwrap().iter_mut().find(|j| j.id == id) {
            f(j);
        }
        (self.notify)("import", "");
    }

    pub fn cancel_import(&self, id: &str) {
        self.job(id, |j| {
            if j.status == "running" {
                j.status = "cancelled".into();
            }
        });
    }

    pub(crate) fn cancelled(&self, id: &str) -> bool {
        self.imports.lock().unwrap().iter().any(|j| j.id == id && j.status == "cancelled")
    }

    /// Start importing a file or Maildir folder. Mail goes to `account_id`; returns the job id.
    pub fn start_import(&self, path: &str, account_id: Option<String>, skip_duplicates: bool) -> Result<String> {
        let p = PathBuf::from(path);
        if !p.exists() {
            return Err(MailError::Other(format!("not found: {path}")));
        }
        let kind = kind_of(&p);
        let id = uuid::Uuid::new_v4().to_string();
        let target = match kind.as_str() {
            "ics" => "calendar".to_string(),
            "vcf" | "csv" => "contacts".to_string(),
            _ => account_id.clone().ok_or_else(|| MailError::Other("choose the mailbox to import into".into()))?,
        };
        self.imports.lock().unwrap().push(ImportJob {
            id: id.clone(),
            file: p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
            kind: kind.clone(),
            size: std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0),
            target,
            done: 0,
            skipped: 0,
            failed: 0,
            status: "running".into(),
            error: None,
            folders: vec![],
        });
        let me = self.clone();
        let jid = id.clone();
        tokio::spawn(async move {
            let res = me.run_import(&jid, &p, &kind, account_id, skip_duplicates).await;
            me.job(&jid, |j| match res {
                Ok(()) if j.status == "running" => j.status = "done".into(),
                Ok(()) => {}
                Err(e) => {
                    j.status = "error".into();
                    j.error = Some(e.to_string());
                }
            });
        });
        Ok(id)
    }

    async fn run_import(&self, jid: &str, path: &Path, kind: &str, account_id: Option<String>, skip_dups: bool) -> Result<()> {
        match kind {
            "ics" => {
                let text = std::fs::read_to_string(path)?;
                let cal_id = self.calendars()?.into_iter().find(|c| c.kind == "local").map(|c| c.id).ok_or_else(|| MailError::Other("no local calendar".into()))?;
                let parsed = ical::parse(&text);
                for e in &parsed.events {
                    self.db(|s| s.put_event(cal_id, e, None, None, false))?;
                    self.job(jid, |j| j.done += 1);
                }
                (self.notify)("calendar", "");
                return Ok(());
            }
            "vcf" | "csv" => {
                let bytes = std::fs::read(path)?;
                let text = String::from_utf8(bytes.clone()).unwrap_or_else(|_| bytes.iter().map(|&b| b as char).collect());
                let n = self.import_contacts(None, &text).await?;
                self.job(jid, |j| j.done = n);
                return Ok(());
            }
            _ => {}
        }
        let account = account_id.ok_or_else(|| MailError::Other("choose the mailbox to import into".into()))?;
        let stem = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "Import".into());

        // Producer: a blocking thread converts the source; the async side uploads.
        let (tx, mut rx) = tokio::sync::mpsc::channel::<(String, Vec<u8>)>(32);
        let src = path.to_path_buf();
        let k = kind.to_string();
        let producer = tokio::task::spawn_blocking(move || -> std::result::Result<(), String> {
            let send = |folder: String, eml: Vec<u8>| tx.blocking_send((folder, eml)).is_ok();
            match k.as_str() {
                // Clear Mail reader (Unicode PST/OST, incl. Outlook 2013+ 4K OST); the outlook-pst crate for ANSI files.
                "pst" | "ost" => crate::pff::convert(&src, &mut |folder, eml| send(folder, eml))
                    .map(|_| ())
                    .or_else(|_| pstconv::convert(&src, &mut |item| send(item.folder, item.eml)).map(|_| ()))
                    .map_err(|e| {
                    if k == "ost" {
                        format!("This .ost can't be read ({e}). OST files are tied to the Outlook profile that created them; add the same account in Clear Mail to download the mailbox from its server instead.")
                    } else {
                        format!("This .pst can't be read: {e}. If it's password-protected, remove the password in Outlook first.")
                    }
                }),
                // Outlook for Mac archive: ZIP of per-message XML files.
                "olm" => crate::olm::convert(&src, &mut |folder, eml| send(folder, eml)).map(|_| ()).map_err(|e| format!("This .olm can't be read: {e}")),
                "mbox" | "mbx" | "" => read_mbox(&src, &mut |eml| send(String::new(), eml)).map_err(|e| e.to_string()),
                "eml" | "msg822" => std::fs::read(&src).map(|b| {
                    send(String::new(), b);
                }).map_err(|e| e.to_string()),
                "maildir" => {
                    for sub in ["cur", "new"] {
                        if let Ok(rd) = std::fs::read_dir(src.join(sub)) {
                            for f in rd.flatten() {
                                if let Ok(b) = std::fs::read(f.path()) {
                                    if !send(String::new(), b) {
                                        return Ok(());
                                    }
                                }
                            }
                        }
                    }
                    Ok(())
                }
                // Outlook item files (MS-OXMSG): one message each.
                "msg" | "oft" => {
                    let data = std::fs::read(&src).map_err(|e| e.to_string())?;
                    let eml = crate::msg::to_eml(&data).map_err(|e| e.to_string())?;
                    send(String::new(), eml);
                    Ok(())
                }
                other => Err(format!("unsupported file type: .{other}")),
            }
        });

        if self.is_local_store(&account) {
            let base = format!("Imported/{}", stem.replace('/', "-"));
            let known: HashSet<String> = if skip_dups {
                self.db(|s| {
                    let mut st = s.conn.prepare("SELECT message_id FROM messages WHERE account_id=?1 AND message_id<>''")?;
                    let rows = st.query_map(params![account], |r| r.get::<_, String>(0))?;
                    Ok(rows.filter_map(|r| r.ok()).collect())
                })?
            } else {
                HashSet::new()
            };
            let mut seen: HashSet<String> = HashSet::new();
            let mut folders: std::collections::HashMap<String, i64> = Default::default();
            while let Some((folder, eml)) = rx.recv().await {
                if self.cancelled(jid) {
                    break;
                }
                let mid = parse::parse(&eml).map(|p| p.message_id).unwrap_or_default();
                if skip_dups && !mid.is_empty() && (known.contains(&mid) || !seen.insert(mid.clone())) {
                    self.job(jid, |j| j.skipped += 1);
                    continue;
                }
                let target = if folder.is_empty() { base.clone() } else { format!("{base}/{folder}") };
                let fid = match folders.get(&target) {
                    Some(f) => *f,
                    None => {
                        let f = self.local_folder(&account, &target)?;
                        folders.insert(target.clone(), f);
                        f
                    }
                };
                match self.ingest_local(&account, fid, &eml, true) {
                    Ok(_) => self.job(jid, |j| {
                        j.done += 1;
                        match j.folders.iter_mut().find(|f| f.0 == target) {
                            Some(f) => f.1 += 1,
                            None => j.folders.push((target.clone(), 1)),
                        }
                    }),
                    Err(_) => self.job(jid, |j| j.failed += 1),
                }
            }
            if let Ok(Err(e)) = producer.await {
                return Err(MailError::Other(e));
            }
            (self.notify)("messages", &account);
            return Ok(());
        }
        if self.is_jmap(&account) {
            let j = self.jmap(&account).await?;
            let known: HashSet<String> = if skip_dups {
                self.db(|s| {
                    let mut st = s.conn.prepare("SELECT message_id FROM messages WHERE account_id=?1 AND message_id<>''")?;
                    let rows = st.query_map(params![account], |r| r.get::<_, String>(0))?;
                    Ok(rows.filter_map(|r| r.ok()).collect())
                })?
            } else {
                HashSet::new()
            };
            let mut seen: HashSet<String> = HashSet::new();
            let mut boxes: std::collections::HashMap<String, String> = Default::default();
            let base = format!("Imported/{}", stem.replace('/', "-"));
            while let Some((folder, eml)) = rx.recv().await {
                if self.cancelled(jid) {
                    break;
                }
                let parsed = parse::parse(&eml);
                let mid = parsed.as_ref().map(|p| p.message_id.clone()).unwrap_or_default();
                if skip_dups && !mid.is_empty() && (known.contains(&mid) || !seen.insert(mid.clone())) {
                    self.job(jid, |j| j.skipped += 1);
                    continue;
                }
                let target = if folder.is_empty() { base.clone() } else { format!("{base}/{folder}") };
                let mailbox = match boxes.get(&target) {
                    Some(m) => m.clone(),
                    None => {
                        let parts: Vec<String> = target.split('/').filter(|x| !x.is_empty()).map(String::from).collect();
                        let m = j.ensure_path(&parts).await?;
                        boxes.insert(target.clone(), m.clone());
                        m
                    }
                };
                match j.import(&mailbox, &eml, &["$seen"], parsed.as_ref().map(|p| p.date)).await {
                    Ok(_) => self.job(jid, |j| {
                        j.done += 1;
                        match j.folders.iter_mut().find(|f| f.0 == target) {
                            Some(f) => f.1 += 1,
                            None => j.folders.push((target.clone(), 1)),
                        }
                    }),
                    Err(_) => self.job(jid, |j| j.failed += 1),
                }
            }
            if let Ok(Err(e)) = producer.await {
                return Err(MailError::Other(e));
            }
            let _ = self.sync_account(&account).await;
            return Ok(());
        }
        let mut session = self.session(&account).await?;
        let names: Vec<_> = {
            use futures::TryStreamExt;
            session.list(Some(""), Some("INBOX")).await?.try_collect().await?
        };
        let d = names.first().and_then(|n| n.delimiter().map(String::from)).unwrap_or_else(|| "/".into());
        let base = format!("Imported{d}{}", stem.replace(d.as_str(), "-"));
        let mut created: HashSet<String> = HashSet::new();
        let known: HashSet<String> = if skip_dups {
            self.db(|s| {
                let mut st = s.conn.prepare("SELECT message_id FROM messages WHERE account_id=?1 AND message_id<>''")?;
                let rows = st.query_map(params![account], |r| r.get::<_, String>(0))?;
                Ok(rows.filter_map(|r| r.ok()).collect())
            })?
        } else {
            HashSet::new()
        };
        let mut seen: HashSet<String> = HashSet::new();
        while let Some((folder, eml)) = rx.recv().await {
            if self.cancelled(jid) {
                break;
            }
            let parsed = parse::parse(&eml);
            let mid = parsed.as_ref().map(|p| p.message_id.clone()).unwrap_or_default();
            // Keep the original date: providers sort by INTERNALDATE, not by the Date header.
            let date = crate::transfer::internal_date(parsed.as_ref().map(|p| p.date).unwrap_or(0));
            if skip_dups && !mid.is_empty() && (known.contains(&mid) || !seen.insert(mid.clone())) {
                self.job(jid, |j| j.skipped += 1);
                continue;
            }
            let target = if folder.is_empty() { base.clone() } else { format!("{base}{d}{}", folder.replace('/', &d)) };
            let encoded = imap::encode_utf7(&target);
            if created.insert(encoded.clone()) {
                // Create every level ("Imported", "Imported/file", …); existing folders just return NO.
                let parts: Vec<&str> = encoded.split(d.as_str()).collect();
                for i in 1..=parts.len() {
                    let _ = session.create(parts[..i].join(&d)).await;
                }
            }
            let flags = Some("(\\Seen)");
            match session.append(&encoded, flags, date.as_deref(), &eml).await {
                Ok(()) => self.job(jid, |j| {
                    j.done += 1;
                    match j.folders.iter_mut().find(|f| f.0 == target) {
                        Some(f) => f.1 += 1,
                        None => j.folders.push((target.clone(), 1)),
                    }
                }),
                Err(_) => {
                    // Reconnect once (servers drop long sessions), then count as failed.
                    match self.session(&account).await {
                        Ok(s) => {
                            session = s;
                            match session.append(&encoded, flags, date.as_deref(), &eml).await {
                                Ok(()) => self.job(jid, |j| j.done += 1),
                                Err(_) => self.job(jid, |j| j.failed += 1),
                            }
                        }
                        Err(e) => return Err(e),
                    }
                }
            }
        }
        let _ = session.logout().await;
        if let Ok(Err(e)) = producer.await {
            return Err(MailError::Other(e));
        }
        let _ = self.sync_account(&account).await;
        Ok(())
    }

    /// Export a folder to .mbox (any mail app) or .rka (Clear Mail archive: SQLite + .eml, readable by anyone).
    /// Export to an Outlook data file (.pst): a whole account / archive, or one folder with its
    /// sub-folders. Folder structure, read and flagged state, attachments are kept.
    pub async fn export_pst(&self, account_id: Option<&str>, folder_id: Option<i64>, dest: &Path) -> Result<usize> {
        let (account, top) = match (account_id, folder_id) {
            (Some(a), _) => (a.to_string(), None),
            (None, Some(f)) => {
                let f = self.db(|s| s.folder(f))?.ok_or_else(|| MailError::Other("folder not found".into()))?;
                (f.account_id.clone(), Some(f))
            }
            _ => return Err(MailError::Other("choose an account or a folder".into())),
        };
        let acc = self.db(|s| s.account(&account))?.ok_or_else(|| MailError::Other("account not found".into()))?;
        let all: Vec<crate::model::Folder> = self.folders(Some(&account))?.into_iter().filter(|f| f.role != "all" && f.role != "flagged").collect();
        let is_under = |p: &str, parent: &str| p.len() > parent.len() && p.starts_with(parent) && matches!(p.as_bytes()[parent.len()], b'/' | b'.');
        let mut chosen: Vec<crate::model::Folder> = match &top {
            Some(t) => all.iter().filter(|f| f.id == t.id || is_under(&f.path, &t.path)).cloned().collect(),
            None => all.clone(),
        };
        chosen.sort_by(|a, b| a.path.cmp(&b.path));
        let label = |f: &crate::model::Folder| -> String {
            match f.role.as_str() {
                "inbox" => "Inbox".into(),
                "sent" => "Sent Items".into(),
                "drafts" => "Drafts".into(),
                "junk" => "Junk Email".into(),
                // The .pst already has Outlook's own Deleted Items.
                "trash" => format!("{} (Clear Mail)", f.name),
                _ => f.name.clone(),
            }
        };
        let name = match &top {
            Some(t) => label(t),
            None => acc.email.clone(),
        };
        let mut w = crate::pstwrite::PstWriter::create(dest, &name)?;
        let mut ids: std::collections::HashMap<String, u32> = Default::default();
        for f in &chosen {
            let parent = chosen.iter().filter(|p| is_under(&f.path, &p.path)).max_by_key(|p| p.path.len()).and_then(|p| ids.get(&p.path).copied());
            let id = w.folder(parent, &label(f));
            ids.insert(f.path.clone(), id);
            let msgs: Vec<(i64, bool, bool)> = self.db(|s| {
                let mut st = s.conn.prepare("SELECT id, seen, flagged FROM messages WHERE folder_id=?1 ORDER BY date")?;
                let rows = st.query_map(params![f.id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
                Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
            })?;
            for (mid, seen, flagged) in msgs {
                let Ok(raw) = self.raw(mid).await else { continue };
                if let Some(m) = crate::pstwrite::message_from_eml(&raw, seen, flagged) {
                    w.add_message(id, &m)?;
                }
            }
        }
        Ok(w.finish()?)
    }

    pub async fn export_folder(&self, folder_id: i64, dest: &Path) -> Result<usize> {
        if dest.extension().is_some_and(|e| e.eq_ignore_ascii_case("pst")) {
            return self.export_pst(None, Some(folder_id), dest).await;
        }
        let ids: Vec<i64> = self.db(|s| {
            let mut st = s.conn.prepare("SELECT id FROM messages WHERE folder_id=?1 ORDER BY date")?;
            let rows = st.query_map(params![folder_id], |r| r.get(0))?;
            Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
        })?;
        let folder = self.db(|s| s.folder(folder_id))?.ok_or_else(|| MailError::Other("folder not found".into()))?;
        let rka = dest.extension().is_some_and(|e| e.eq_ignore_ascii_case("rka"));
        let mut n = 0;
        if rka {
            let _ = std::fs::remove_file(dest);
            let c = rusqlite::Connection::open(dest)?;
            c.execute_batch(
                "CREATE TABLE info (key TEXT PRIMARY KEY, value TEXT);
                 CREATE TABLE messages (id INTEGER PRIMARY KEY, folder TEXT, message_id TEXT, subject TEXT, sender TEXT, date INTEGER, eml BLOB);",
            )?;
            c.execute("INSERT INTO info VALUES ('format','clear-archive-1'),('created',strftime('%s','now'))", [])?;
            for id in ids {
                let Ok(raw) = self.raw(id).await else { continue };
                let p = parse::parse(&raw);
                c.execute(
                    "INSERT INTO messages (folder,message_id,subject,sender,date,eml) VALUES (?1,?2,?3,?4,?5,?6)",
                    params![folder.path, p.as_ref().map(|p| p.message_id.clone()), p.as_ref().map(|p| p.subject.clone()), p.as_ref().map(|p| p.from.email.clone()), p.as_ref().map(|p| p.date), raw],
                )?;
                n += 1;
            }
        } else {
            use std::io::Write;
            let mut f = std::io::BufWriter::new(std::fs::File::create(dest)?);
            for id in ids {
                let Ok(raw) = self.raw(id).await else { continue };
                let from = parse::parse(&raw).map(|p| p.from.email).unwrap_or_else(|| "MAILER-DAEMON".into());
                writeln!(f, "From {from} {}", chrono::Utc::now().format("%a %b %e %H:%M:%S %Y"))?;
                for line in raw.split_inclusive(|&b| b == b'\n') {
                    if line.iter().skip_while(|&&c| c == b'>').take(5).eq(b"From ".iter()) {
                        f.write_all(b">")?;
                    }
                    f.write_all(line)?;
                }
                if !raw.ends_with(b"\n") {
                    f.write_all(b"\n")?;
                }
                f.write_all(b"\n")?;
                n += 1;
            }
        }
        Ok(n)
    }

    /// Import a .rka archive back into a mailbox: folders, read / flagged state and dates are kept,
    /// under a folder named after the file. Running it again skips what was already imported.
    pub fn start_rka_import(&self, path: &str, account_id: String) -> Result<String> {
        let stem = Path::new(path).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        self.start_transfer(crate::transfer::TransferOptions {
            source_file: Some(path.to_string()),
            dest: Some(account_id),
            under: Some(stem),
            include_trash: true,
            ..Default::default()
        })
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn mbox_split_and_unescape() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("t.mbox");
        std::fs::write(&p, "From a@b.ro Mon Nov 16 10:00:00 2026\nSubject: one\n\nHi\n>From the start\n\nFrom c@d.ro Mon Nov 16 11:00:00 2026\nSubject: two\n\nBye\n").unwrap();
        let mut got = vec![];
        super::read_mbox(&p, &mut |m| {
            got.push(String::from_utf8(m).unwrap());
            true
        })
        .unwrap();
        assert_eq!(got.len(), 2);
        assert!(got[0].contains("Subject: one") && got[0].contains("\nFrom the start"));
        assert!(got[1].contains("Subject: two"));
    }
}
