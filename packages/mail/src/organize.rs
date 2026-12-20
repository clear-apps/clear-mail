//! Categories (Outlook-style colour labels, stored as IMAP keywords so other devices see them)
//! and auto-archive (design 5i): move old mail out of the Inbox/Sent into Archive.
use rusqlite::params;
use serde::{Deserialize, Serialize};

use crate::error::Result;
use crate::store::now;
use crate::{imap, MailEngine};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Category {
    pub name: String,
    /// The IMAP keyword stored on messages (ASCII form of the name).
    #[serde(default)]
    pub keyword: String,
    /// OKLCH hue, rendered as oklch(0.72 0.11 hue) like the calendar colours.
    pub hue: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AutoArchive {
    pub enabled: bool,
    /// Archive messages older than this many days.
    pub days: i64,
    /// Folder roles to clean: "inbox", "sent".
    pub folders: Vec<String>,
    /// Keep flagged and pinned messages where they are.
    pub keep_flagged: bool,
    pub last_run: Option<i64>,
    /// Move into this local archive (frees server space) instead of each account's Archive folder.
    #[serde(default)]
    pub target: Option<String>,
}

const DEFAULT_HUES: [u16; 8] = [20, 60, 145, 190, 250, 289, 330, 100];

impl MailEngine {
    /// Saved categories plus any keyword found on messages (e.g. set by another mail app).
    pub fn categories(&self) -> Result<Vec<Category>> {
        let mut list: Vec<Category> = self.db(|s| s.setting("categories"))?.and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_else(|| {
            ["Important", "Work", "Personal", "To Do", "Later"].iter().enumerate().map(|(i, n)| Category { name: n.to_string(), keyword: String::new(), hue: DEFAULT_HUES[i] }).collect()
        });
        let used: Vec<String> = self.db(|s| {
            let mut st = s.conn.prepare("SELECT DISTINCT keywords FROM messages WHERE keywords <> ''")?;
            let rows = st.query_map([], |r| r.get::<_, String>(0))?;
            Ok(rows.filter_map(|r| r.ok()).flat_map(|k| k.split(',').map(String::from).collect::<Vec<_>>()).collect())
        })?;
        for c in &mut list {
            c.keyword = imap::category_to_keyword(&c.name);
        }
        for kw in used {
            let known = list.iter().any(|c| c.keyword.eq_ignore_ascii_case(&kw)) || (kw.eq_ignore_ascii_case("$label1") && list.iter().any(|c| c.name == "Important"));
            if !known {
                let hue = DEFAULT_HUES[list.len() % DEFAULT_HUES.len()];
                let name = imap::keyword_to_category(&kw).unwrap_or_else(|| kw.clone());
                list.push(Category { name, keyword: kw, hue });
            }
        }
        Ok(list)
    }

    pub fn save_categories(&self, list: &[Category]) -> Result<()> {
        self.db(|s| s.set_setting("categories", &serde_json::to_string(list).unwrap_or_default()))?;
        (self.notify)("messages", "");
        Ok(())
    }

    /// Add or remove a category on messages (local first, then the IMAP keyword on the server).
    pub async fn set_category(&self, ids: &[i64], name: &str, on: bool) -> Result<()> {
        for &id in ids {
            self.db(|s| {
                let cur: String = s.conn.query_row("SELECT keywords FROM messages WHERE id=?1", params![id], |r| r.get(0))?;
                let kw = imap::category_to_keyword(name);
                let mut v: Vec<String> = cur.split(',').filter(|x| !x.is_empty() && !x.eq_ignore_ascii_case(&kw)).map(String::from).collect();
                if on {
                    v.push(kw);
                }
                s.conn.execute("UPDATE messages SET keywords=?2 WHERE id=?1", params![id, v.join(",")])?;
                Ok(())
            })?;
        }
        (self.notify)("messages", "");
        let kw = imap::category_to_keyword(name);
        for (account, path, _, uids) in self.group(ids)? {
            if self.is_local_store(&account) {
                continue; // categories stay on this computer
            }
            let mut session = self.session(&account).await?;
            session.select(&path).await?;
            // Servers without PERMANENTFLAGS \* keep the category only in Clear Mail; that's fine.
            let _ = imap::store(&mut session, &imap::uid_set(&uids), &format!("{}FLAGS.SILENT ({kw})", if on { "+" } else { "-" })).await;
            let _ = session.logout().await;
        }
        Ok(())
    }

    pub fn auto_archive(&self) -> Result<AutoArchive> {
        Ok(self
            .db(|s| s.setting("autoarchive"))?
            .and_then(|j| serde_json::from_str(&j).ok())
            .unwrap_or(AutoArchive { enabled: false, days: 180, folders: vec!["inbox".into()], keep_flagged: true, last_run: None, target: None }))
    }

    pub fn set_auto_archive(&self, a: &AutoArchive) -> Result<()> {
        self.db(|s| s.set_setting("autoarchive", &serde_json::to_string(a).unwrap_or_default()))
    }

    /// How many messages the current settings would move now.
    pub fn auto_archive_count(&self, a: &AutoArchive) -> Result<i64> {
        let cutoff = now() - a.days.max(1) * 86_400;
        let roles = a.folders.iter().map(|r| format!("'{}'", r.replace('\'', ""))).collect::<Vec<_>>().join(",");
        if roles.is_empty() {
            return Ok(0);
        }
        self.db(|s| {
            Ok(s.conn.query_row(
                &format!(
                    "SELECT COUNT(*) FROM messages m JOIN folders f ON f.id=m.folder_id WHERE f.role IN ({roles}) AND m.date < ?1 AND m.date > 0
                     AND (?2 = 0 OR (m.flagged = 0 AND m.pinned = 0))"
                ),
                params![cutoff, a.keep_flagged],
                |r| r.get(0),
            )?)
        })
    }

    /// Run now (or from the daily background check). Returns how many messages were archived.
    pub async fn run_auto_archive(&self, force: bool) -> Result<usize> {
        let mut a = self.auto_archive()?;
        if !force && (!a.enabled || a.last_run.is_some_and(|l| now() - l < 86_400)) {
            return Ok(0);
        }
        let cutoff = now() - a.days.max(1) * 86_400;
        let mut moved = 0;
        let archive = a.target.clone().filter(|t| self.is_archive(t));
        for acc in self.accounts()?.into_iter().filter(|x| x.protocol != "local") {
            for role in &a.folders {
                let ids: Vec<i64> = self.db(|s| {
                    let mut st = s.conn.prepare(
                        "SELECT m.id FROM messages m JOIN folders f ON f.id=m.folder_id WHERE f.account_id=?1 AND f.role=?2 AND m.date < ?3 AND m.date > 0
                         AND (?4 = 0 OR (m.flagged = 0 AND m.pinned = 0)) LIMIT 5000",
                    )?;
                    let rows = st.query_map(params![acc.id, role, cutoff, a.keep_flagged], |r| r.get(0))?;
                    Ok(rows.collect::<std::result::Result<Vec<i64>, _>>()?)
                })?;
                for chunk in ids.chunks(500) {
                    let ok = match &archive {
                        // Mirrors the source: "<account>/Inbox", "<account>/Sent".
                        Some(t) => {
                            let label = if role == "sent" { "Sent" } else { "Inbox" };
                            match self.local_folder(t, &format!("{}/{label}", acc.email.replace('/', "-"))) {
                                Ok(f) => self.copy_messages(chunk, f, true).await.is_ok(),
                                Err(_) => false,
                            }
                        }
                        None => self.move_messages(chunk, Some("archive"), None).await.is_ok(),
                    };
                    if ok {
                        moved += chunk.len();
                    }
                }
            }
        }
        a.last_run = Some(now());
        self.set_auto_archive(&a)?;
        Ok(moved)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn keywords_round_trip() {
        use crate::imap::{category_to_keyword, keyword_to_category};
        assert_eq!(category_to_keyword("To Do"), "To_Do");
        assert_eq!(keyword_to_category("To_Do").as_deref(), Some("To Do"));
        assert_eq!(keyword_to_category("$label1").as_deref(), Some("Important"));
        assert_eq!(keyword_to_category("$Forwarded"), None);
        assert_eq!(keyword_to_category("NonJunk"), None);
        assert_eq!(category_to_keyword("Clienți (VIP)"), "Clienti__VIP_");
        assert!(category_to_keyword("Ședință").is_ascii());
    }
}
