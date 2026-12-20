//! Delegation & sharing (design 5g) with open standards: mailbox delegates via IMAP ACL (RFC 4314),
//! shared mailboxes from the server's shared namespaces, calendar export/publish as iCalendar.
use async_imap::imap_proto::Response;
use serde::Serialize;

use crate::error::{MailError, Result};
use crate::{ical, MailEngine};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Delegate {
    pub identifier: String,
    /// reviewer | editor | full | custom
    pub level: String,
    pub rights: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DelegationInfo {
    /// The server supports IMAP ACL; when false, delegation is managed by the admin.
    pub supported: bool,
    pub delegates: Vec<Delegate>,
    pub shared_mailboxes: Vec<String>,
}

pub fn rights_for(level: &str) -> &'static str {
    match level {
        "reviewer" => "lrs",
        "editor" => "lrswipte",
        _ => "lrswipkxtea",
    }
}

pub fn level_of(rights: &str) -> &'static str {
    if rights.contains('a') {
        "full"
    } else if rights.contains('w') || rights.contains('i') || rights.contains('t') {
        "editor"
    } else if rights.contains('r') {
        "reviewer"
    } else {
        "custom"
    }
}

fn quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

/// Folders that live in another user's or a shared namespace.
pub fn is_shared_path(p: &str) -> bool {
    let l = p.to_ascii_lowercase();
    ["shared folders", "other users", "shared/", "#shared", "user/", "user.", "public folders"].iter().any(|x| l.starts_with(x))
}

impl MailEngine {
    async fn acl_command(&self, session: &mut crate::imap::Session, cmd: &str) -> Result<Vec<(String, String)>> {
        let id = session.run_command(cmd).await?;
        let mut out = vec![];
        loop {
            let r = session.read_response().await?.ok_or_else(|| MailError::Imap("connection closed".into()))?;
            match r.parsed() {
                Response::Acl(acl) => {
                    for e in &acl.acls {
                        out.push((e.identifier.to_string(), e.rights.iter().map(|&x| char::from(x)).collect()));
                    }
                }
                Response::Done { tag, status, outcome } if *tag == id => {
                    if !matches!(status, async_imap::imap_proto::Status::Ok) {
                        return Err(MailError::Imap(outcome.information.as_deref().unwrap_or("ACL command refused").to_string()));
                    }
                    break;
                }
                _ => {}
            }
        }
        Ok(out)
    }

    pub async fn delegation(&self, account_id: &str) -> Result<DelegationInfo> {
        let acc = self.db(|s| s.account(account_id))?.ok_or_else(|| MailError::Other("account not found".into()))?;
        let shared_mailboxes = self.folders(Some(account_id))?.into_iter().filter(|f| is_shared_path(&f.path)).map(|f| f.path).collect();
        let mut session = self.session(account_id).await?;
        let caps = session.capabilities().await?;
        if !caps.has_str("ACL") {
            let _ = session.logout().await;
            return Ok(DelegationInfo { supported: false, delegates: vec![], shared_mailboxes });
        }
        let entries = self.acl_command(&mut session, "GETACL INBOX").await.unwrap_or_default();
        let _ = session.logout().await;
        let me = acc.username.to_lowercase();
        let delegates = entries
            .into_iter()
            .filter(|(id, _)| {
                let l = id.to_lowercase();
                l != me && l != acc.email.to_lowercase() && !l.starts_with('-') && l != "owner" && l != "anyone" && l != "administrators"
            })
            .map(|(identifier, rights)| Delegate { level: level_of(&rights).into(), identifier, rights })
            .collect();
        Ok(DelegationInfo { supported: true, delegates, shared_mailboxes })
    }

    /// Give `user` access to every folder of the account (like Outlook folder permissions for a delegate).
    pub async fn set_delegate(&self, account_id: &str, user: &str, level: Option<&str>) -> Result<usize> {
        let user = user.trim();
        if user.is_empty() || user.contains(char::is_whitespace) {
            return Err(MailError::Other("enter the colleague's login or address".into()));
        }
        let folders: Vec<String> = self.folders(Some(account_id))?.into_iter().filter(|f| !is_shared_path(&f.path)).map(|f| f.path).collect();
        let mut session = self.session(account_id).await?;
        let mut n = 0;
        for f in folders {
            let cmd = match level {
                Some(l) => format!("SETACL {} {} {}", quote(&f), quote(user), rights_for(l)),
                None => format!("DELETEACL {} {}", quote(&f), quote(user)),
            };
            if self.acl_command(&mut session, &cmd).await.is_ok() {
                n += 1;
            }
        }
        let _ = session.logout().await;
        if n == 0 {
            return Err(MailError::Other("the server refused the change (check the colleague's login)".into()));
        }
        Ok(n)
    }

    /// The whole calendar as one .ics (publish on the intranet, share with someone outside, back up).
    pub fn export_calendar(&self, calendar_id: i64) -> Result<String> {
        self.calendar_ics(calendar_id, false)
    }

    /// `busy_only`: times only ("Busy"), no titles, places, notes or attendees.
    pub fn calendar_ics(&self, calendar_id: i64, busy_only: bool) -> Result<String> {
        let mut events: Vec<ical::Event> = self.db(|s| s.calendar_events(calendar_id))?.into_iter().filter(|e| !e.deleted).map(|e| e.event).collect();
        if busy_only {
            for e in &mut events {
                *e = ical::Event {
                    uid: e.uid.clone(),
                    summary: if e.transp == "TRANSPARENT" { "Free".into() } else { "Busy".into() },
                    start: e.start,
                    end: e.end,
                    all_day: e.all_day,
                    tzid: e.tzid.clone(),
                    rrule: e.rrule.clone(),
                    exdates: e.exdates.clone(),
                    recurrence_id: e.recurrence_id,
                    status: e.status.clone(),
                    transp: e.transp.clone(),
                    class: "PRIVATE".into(),
                    ..Default::default()
                };
            }
        }
        Ok(ical::write(&events, Some("PUBLISH")))
    }

    /// Keep a calendar published as an .ics file in a folder (a shared or synced folder, a web
    /// server's folder): rewritten after every change. `None` stops publishing.
    pub fn set_publish(&self, calendar_id: i64, target: Option<(String, bool)>) -> Result<()> {
        let key = format!("publish:{calendar_id}");
        match target {
            Some((path, busy_only)) => {
                std::fs::write(&path, self.calendar_ics(calendar_id, busy_only)?)?;
                self.db(|s| s.set_setting(&key, &serde_json::json!({ "path": path, "busyOnly": busy_only }).to_string()))
            }
            None => self.db(|s| {
                s.conn.execute("DELETE FROM settings WHERE key=?1", rusqlite::params![key])?;
                Ok(())
            }),
        }
    }

    /// (calendar id, path, busy only) of every published calendar.
    pub fn published(&self) -> Result<Vec<(i64, String, bool)>> {
        self.db(|s| {
            let mut st = s.conn.prepare("SELECT key, value FROM settings WHERE key LIKE 'publish:%'")?;
            let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
            Ok(rows
                .filter_map(|r| r.ok())
                .filter_map(|(k, v)| {
                    let id = k.strip_prefix("publish:")?.parse().ok()?;
                    let j: serde_json::Value = serde_json::from_str(&v).ok()?;
                    Some((id, j["path"].as_str()?.to_string(), j["busyOnly"].as_bool().unwrap_or(false)))
                })
                .collect())
        })
    }

    /// Rewrite every published calendar (called after calendar changes).
    pub(crate) fn republish(&self) {
        for (id, path, busy) in self.published().unwrap_or_default() {
            if let Ok(ics) = self.calendar_ics(id, busy) {
                let tmp = format!("{path}.tmp");
                if std::fs::write(&tmp, ics).is_ok() {
                    let _ = std::fs::rename(&tmp, &path);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn levels() {
        for l in ["reviewer", "editor", "full"] {
            assert_eq!(super::level_of(super::rights_for(l)), l);
        }
        assert!(super::is_shared_path("Shared Folders/office@firma.ro/INBOX"));
        assert!(!super::is_shared_path("INBOX/Shared stuff"));
    }
}
