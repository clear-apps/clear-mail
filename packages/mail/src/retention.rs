//! Legal hold and minimum retention per account or archive (REQUIREMENTS V2), for firms that must
//! keep mail (lawyers, accountants):
//! - **Legal hold**: nothing in the account can be deleted or moved to Deleted / Junk, and the
//!   account (or archive) can't be removed, until the hold is lifted. The reason and the date are
//!   recorded.
//! - **Keep at least N years**: messages younger than N years can't be deleted; older ones can.
//!
//! Enforced in Clear Mail at every deletion path (Deleted, permanent delete, Sweep, rules, transfers
//! that move mail out, removing the account). Mail deleted from another program on the server is
//! outside Clear Mail's reach; a hold on a local archive covers everything in it.
use serde::{Deserialize, Serialize};

use crate::error::{MailError, Result};
use crate::store::now;
use crate::MailEngine;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Retention {
    pub hold: bool,
    #[serde(default)]
    pub reason: String,
    /// When the hold was put on (unix seconds).
    #[serde(default)]
    pub since: Option<i64>,
    /// Keep messages at least this many years (0 = no minimum).
    #[serde(default)]
    pub keep_years: u32,
}

impl MailEngine {
    pub fn retention(&self, account_id: &str) -> Result<Retention> {
        Ok(self.db(|s| s.setting(&format!("retention:{account_id}")))?.and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default())
    }

    pub fn set_retention(&self, account_id: &str, mut r: Retention) -> Result<()> {
        let old = self.retention(account_id)?;
        r.since = if r.hold { old.since.filter(|_| old.hold).or(Some(now())) } else { None };
        self.db(|s| s.set_setting(&format!("retention:{account_id}"), &serde_json::to_string(&r).unwrap_or_default()))?;
        (self.notify)("accounts", account_id);
        Ok(())
    }

    /// Err when any of these messages may not be deleted (legal hold, or younger than the minimum).
    pub(crate) fn check_delete(&self, ids: &[i64]) -> Result<()> {
        let t = now();
        let mut cache: std::collections::HashMap<String, Retention> = Default::default();
        for &id in ids {
            let Some(m) = self.db(|s| s.summary(id))? else { continue };
            if !cache.contains_key(&m.account_id) {
                cache.insert(m.account_id.clone(), self.retention(&m.account_id)?);
            }
            let r = &cache[&m.account_id];
            if r.hold {
                let why = if r.reason.trim().is_empty() { String::new() } else { format!(" ({})", r.reason.trim()) };
                return Err(MailError::Other(format!("this mailbox is on legal hold{why}: nothing in it can be deleted until the hold is lifted")));
            }
            if r.keep_years > 0 && m.date > t - r.keep_years as i64 * 365 * 86_400 {
                return Err(MailError::Other(format!("mail is kept at least {} years in this mailbox: \"{}\" can't be deleted yet", r.keep_years, m.subject)));
            }
        }
        Ok(())
    }

    /// Err when the account (or archive) is on legal hold or keeps mail for a minimum time.
    pub(crate) fn check_remove_account(&self, account_id: &str) -> Result<()> {
        let r = self.retention(account_id)?;
        if r.hold {
            return Err(MailError::Other("this mailbox is on legal hold: lift the hold before removing it".into()));
        }
        if r.keep_years > 0 {
            return Err(MailError::Other(format!("mail is kept at least {} years here: set the minimum to none before removing it", r.keep_years)));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::MailEngine;
    use std::sync::Arc;

    #[tokio::test]
    async fn hold_and_minimum_block_deletion() {
        let dir = tempfile::tempdir().unwrap();
        let e = MailEngine::open(dir.path(), Arc::new(|_: &str, _: &str| {}), Arc::new(|_: &crate::NewMailAlert| {})).unwrap();
        let a = e.create_archive("Dosar Delta").unwrap();
        let inbox = e.local_folder(&a.id, "Inbox").unwrap();
        let old = e.ingest_local(&a.id, inbox, b"Message-ID: <o@x>\r\nSubject: vechi\r\nDate: Mon, 11 Jan 2016 10:00:00 +0200\r\n\r\nx", true).unwrap();
        let new = e.ingest_local(&a.id, inbox, format!("Message-ID: <n@x>\r\nSubject: nou\r\nDate: {}\r\n\r\nx", chrono::Utc::now().to_rfc2822()).as_bytes(), true).unwrap();

        e.set_retention(&a.id, super::Retention { hold: true, reason: "Dosar 123/2026".into(), ..Default::default() }).unwrap();
        let err = e.move_messages(&[old], Some("trash"), None).await.unwrap_err().to_string();
        assert!(err.contains("legal hold") && err.contains("Dosar 123/2026"), "{err}");
        assert!(e.delete_permanently(&[old]).await.is_err());
        assert!(e.remove_account(&a.id).is_err());
        assert!(e.retention(&a.id).unwrap().since.is_some());

        // Minimum 5 years: the 2016 message may go, today's may not.
        e.set_retention(&a.id, super::Retention { hold: false, keep_years: 5, ..Default::default() }).unwrap();
        assert!(e.move_messages(&[new], Some("trash"), None).await.is_err());
        e.move_messages(&[old], Some("trash"), None).await.unwrap();
        assert!(e.db(|s| s.summary(old)).unwrap().is_none() || e.db(|s| s.summary(old)).unwrap().is_some_and(|m| m.folder_id != inbox));

        e.set_retention(&a.id, super::Retention::default()).unwrap();
        e.remove_account(&a.id).unwrap();
    }
}
