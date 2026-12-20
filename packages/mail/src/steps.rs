//! Outlook-style organising tools (REQUIREMENTS M3): Quick steps, Sweep, Ignore conversation and
//! Search folders. Everything is stored in the local settings table; nothing needs a special server.
//! "Move future mail" sweeps become ordinary rules, so they run on the server through Sieve.
use rusqlite::params;
use serde::{Deserialize, Serialize};

use crate::error::{MailError, Result};
use crate::model::MessageSummary;
use crate::rules::{Action, Condition, Rule};
use crate::store::now;
use crate::MailEngine;

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct StepAction {
    /// move | archive | delete | junk | read | unread | flag | unflag | pin | category | forward | task
    pub kind: String,
    /// Folder name (move), category name (category) or address (forward).
    #[serde(default)]
    pub value: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct QuickStep {
    pub id: String,
    pub name: String,
    /// Phosphor icon name, e.g. "check-circle".
    #[serde(default)]
    pub icon: String,
    pub actions: Vec<StepAction>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SearchFolder {
    pub id: String,
    pub name: String,
    /// A ⌘K query with operators, e.g. `is:unread from:anaf.ro`.
    pub query: String,
}

/// A standing Sweep rule for one sender ("Always keep the latest" / "Always delete older than N days").
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SweepRule {
    pub account_id: String,
    pub sender: String,
    /// keep-latest | older-than
    pub mode: String,
    #[serde(default)]
    pub days: i64,
    /// delete | archive
    pub action: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SweepRequest {
    /// The message the user swept from: gives the account, sender and folder.
    pub message_id: i64,
    /// all | all-and-future | keep-latest | older-than
    pub mode: String,
    #[serde(default)]
    pub days: i64,
    /// delete | archive | move
    pub action: String,
    /// Target folder for "move".
    #[serde(default)]
    pub folder_id: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Ignored {
    account_id: String,
    thread_id: String,
    at: i64,
}

fn default_steps() -> Vec<QuickStep> {
    let a = |k: &str| StepAction { kind: k.into(), value: String::new() };
    vec![
        QuickStep { id: "done".into(), name: "Done".into(), icon: "check-circle".into(), actions: vec![a("read"), a("archive")] },
        QuickStep { id: "follow-up".into(), name: "Follow up".into(), icon: "flag".into(), actions: vec![a("flag"), a("read")] },
        QuickStep { id: "to-task".into(), name: "Make a task".into(), icon: "check-square".into(), actions: vec![a("task"), a("read")] },
    ]
}

impl MailEngine {
    fn json_setting<T: serde::de::DeserializeOwned>(&self, key: &str) -> Result<Option<T>> {
        Ok(self.db(|s| s.setting(key))?.and_then(|j| serde_json::from_str(&j).ok()))
    }

    fn set_json_setting<T: Serialize>(&self, key: &str, v: &T) -> Result<()> {
        let j = serde_json::to_string(v).map_err(|e| MailError::Other(e.to_string()))?;
        self.db(|s| s.set_setting(key, &j))
    }

    // ── Quick steps ─────────────────────────────────────────────────────────

    pub fn quick_steps(&self) -> Result<Vec<QuickStep>> {
        Ok(self.json_setting("quick_steps")?.unwrap_or_else(default_steps))
    }

    pub fn save_quick_steps(&self, steps: &[QuickStep]) -> Result<()> {
        for s in steps {
            if s.name.trim().is_empty() || s.actions.is_empty() {
                return Err(MailError::Other("a quick step needs a name and at least one action".into()));
            }
        }
        self.set_json_setting("quick_steps", &steps)?;
        (self.notify)("settings", "");
        Ok(())
    }

    /// Run a quick step on the selected messages. Flags first, then copies (forward, task), and the
    /// single move-like action last so it acts on messages that still exist.
    pub async fn run_quick_step(&self, step_id: &str, ids: &[i64]) -> Result<()> {
        let step = self.quick_steps()?.into_iter().find(|s| s.id == step_id).ok_or_else(|| MailError::Other("quick step not found".into()))?;
        let mut mover: Option<&StepAction> = None;
        for a in &step.actions {
            match a.kind.as_str() {
                "read" => self.set_flags(ids, Some(true), None).await?,
                "unread" => self.set_flags(ids, Some(false), None).await?,
                "flag" => self.set_flags(ids, None, Some(true)).await?,
                "unflag" => self.set_flags(ids, None, Some(false)).await?,
                "pin" => self.set_pinned(ids, true)?,
                "category" if !a.value.is_empty() => self.set_category(ids, &a.value, true).await?,
                "forward" if a.value.contains('@') => {
                    for &id in ids {
                        self.forward_as_attachment_to(id, &a.value)?;
                    }
                }
                "task" => {
                    for &id in ids {
                        self.task_from_message(id)?;
                    }
                }
                "move" | "archive" | "delete" | "junk" if mover.is_none() => mover = Some(a),
                _ => {}
            }
        }
        if let Some(a) = mover {
            match a.kind.as_str() {
                "archive" => self.move_messages(ids, Some("archive"), None).await?,
                "delete" => self.move_messages(ids, Some("trash"), None).await?,
                "junk" => self.move_messages(ids, Some("junk"), None).await?,
                _ => {
                    // The folder is named, so one step works in every account that has it.
                    for &id in ids {
                        let Some(m) = self.db(|s| s.summary(id))? else { continue };
                        let folders = self.folders(Some(&m.account_id))?;
                        if let Some(f) = folders.iter().find(|f| f.path == a.value || f.name.eq_ignore_ascii_case(&a.value)) {
                            self.move_messages(&[id], None, Some(f.id)).await?;
                        }
                    }
                }
            }
        }
        Ok(())
    }

    // ── Search folders ──────────────────────────────────────────────────────

    pub fn search_folders(&self) -> Result<Vec<SearchFolder>> {
        Ok(self.json_setting("search_folders")?.unwrap_or_else(|| {
            vec![
                SearchFolder { id: "unread".into(), name: "Unread mail".into(), query: "is:unread".into() },
                SearchFolder { id: "attachments".into(), name: "With attachments".into(), query: "has:attachment".into() },
            ]
        }))
    }

    pub fn save_search_folders(&self, list: &[SearchFolder]) -> Result<()> {
        if list.iter().any(|f| f.name.trim().is_empty() || f.query.trim().is_empty()) {
            return Err(MailError::Other("a search folder needs a name and a query".into()));
        }
        self.set_json_setting("search_folders", &list)?;
        (self.notify)("folders", "");
        Ok(())
    }

    /// Contents of a search folder: a live query over the offline index (archives included).
    pub fn search_folder_messages(&self, id: &str, limit: i64) -> Result<Vec<MessageSummary>> {
        let f = self.search_folders()?.into_iter().find(|f| f.id == id).ok_or_else(|| MailError::Other("search folder not found".into()))?;
        Ok(self.search_all(&f.query, limit)?.mail)
    }

    // ── Ignore conversation ─────────────────────────────────────────────────

    fn ignored(&self) -> Result<Vec<Ignored>> {
        Ok(self.json_setting("ignored_threads")?.unwrap_or_default())
    }

    pub fn is_ignored(&self, account_id: &str, thread_id: &str) -> bool {
        !thread_id.is_empty() && self.ignored().map(|l| l.iter().any(|i| i.account_id == account_id && i.thread_id == thread_id)).unwrap_or(false)
    }

    /// Ignore the conversation of `message_id`: everything in it goes to Deleted items, and so do
    /// later replies (checked by the app on new mail, on every account type).
    pub async fn ignore_conversation(&self, message_id: i64) -> Result<usize> {
        let m = self.db(|s| s.summary(message_id))?.ok_or_else(|| MailError::Other("message not found".into()))?;
        let thread = if m.thread_id.is_empty() { m.id.to_string() } else { m.thread_id.clone() };
        let mut list = self.ignored()?;
        if !list.iter().any(|i| i.account_id == m.account_id && i.thread_id == thread) {
            list.push(Ignored { account_id: m.account_id.clone(), thread_id: thread.clone(), at: now() });
            self.set_json_setting("ignored_threads", &list)?;
        }
        let ids = self.thread_ids_outside_trash(&m.account_id, &thread, message_id)?;
        self.move_messages(&ids, Some("trash"), None).await?;
        Ok(ids.len())
    }

    /// Stop ignoring; messages already deleted stay in Deleted items (the user can move them back).
    pub fn stop_ignoring(&self, message_id: i64) -> Result<()> {
        let m = self.db(|s| s.summary(message_id))?.ok_or_else(|| MailError::Other("message not found".into()))?;
        let mut list = self.ignored()?;
        list.retain(|i| !(i.account_id == m.account_id && i.thread_id == m.thread_id));
        self.set_json_setting("ignored_threads", &list)
    }

    fn thread_ids_outside_trash(&self, account_id: &str, thread_id: &str, fallback: i64) -> Result<Vec<i64>> {
        self.db(|s| {
            let mut st = s.conn.prepare(
                "SELECT m.id FROM messages m JOIN folders f ON f.id=m.folder_id
                 WHERE m.account_id=?1 AND m.thread_id=?2 AND f.role NOT IN ('trash','sent','drafts')",
            )?;
            let mut ids: Vec<i64> = st.query_map(params![account_id, thread_id], |r| r.get(0))?.filter_map(|r| r.ok()).collect();
            if ids.is_empty() {
                ids.push(fallback);
            }
            Ok(ids)
        })
    }

    /// New Inbox mail that belongs to an ignored conversation goes straight to Deleted items.
    /// Returns the ids that are left for rules and automatic replies.
    pub(crate) async fn drop_ignored(&self, account_id: &str, ids: &[i64]) -> Vec<i64> {
        let list = self.ignored().unwrap_or_default();
        if list.is_empty() {
            return ids.to_vec();
        }
        let mut gone = vec![];
        let mut keep = vec![];
        for &id in ids {
            let t = self.db(|s| s.summary(id)).ok().flatten().map(|m| m.thread_id).unwrap_or_default();
            if !t.is_empty() && list.iter().any(|i| i.account_id == account_id && i.thread_id == t) {
                gone.push(id);
            } else {
                keep.push(id);
            }
        }
        if !gone.is_empty() {
            let _ = self.move_messages(&gone, Some("trash"), None).await;
        }
        keep
    }

    // ── Sweep ───────────────────────────────────────────────────────────────

    fn from_sender(&self, account_id: &str, folder_id: i64, sender: &str) -> Result<Vec<(i64, i64)>> {
        self.db(|s| {
            let mut st = s.conn.prepare(
                "SELECT id, date FROM messages WHERE account_id=?1 AND folder_id=?2 AND lower(from_addr)=?3 ORDER BY date DESC",
            )?;
            let rows = st.query_map(params![account_id, folder_id, sender.to_lowercase()], |r| Ok((r.get(0)?, r.get(1)?)))?;
            Ok(rows.filter_map(|r| r.ok()).collect())
        })
    }

    /// Which messages a sweep would touch (shown before confirming).
    pub fn sweep_preview(&self, req: &SweepRequest) -> Result<Vec<i64>> {
        let m = self.db(|s| s.summary(req.message_id))?.ok_or_else(|| MailError::Other("message not found".into()))?;
        let all = self.from_sender(&m.account_id, m.folder_id, &m.from.email)?;
        Ok(select_sweep(&all, &req.mode, req.days, now()))
    }

    /// Sweep the sender of `message_id` in that folder. "all-and-future" also adds a rule;
    /// "keep-latest" and "older-than" keep working on new mail (standing sweep rules).
    pub async fn sweep(&self, req: &SweepRequest) -> Result<usize> {
        let m = self.db(|s| s.summary(req.message_id))?.ok_or_else(|| MailError::Other("message not found".into()))?;
        if m.from.email.is_empty() {
            return Err(MailError::Other("this message has no sender address".into()));
        }
        let ids = self.sweep_preview(req)?;
        self.sweep_apply(&ids, &req.action, req.folder_id).await?;
        match req.mode.as_str() {
            "all-and-future" => {
                let (kind, value) = match (req.action.as_str(), req.folder_id) {
                    ("move", Some(f)) => ("move", self.db(|s| s.folder(f))?.map(|f| f.path).unwrap_or_default()),
                    ("archive", _) => ("move", self.folders(Some(&m.account_id))?.into_iter().find(|f| f.role == "archive").map(|f| f.path).unwrap_or_else(|| "Archive".into())),
                    _ => ("delete", String::new()),
                };
                let rule = Rule {
                    id: String::new(),
                    name: format!("Sweep: {}", m.from.email),
                    enabled: true,
                    match_mode: "all".into(),
                    conditions: vec![Condition { field: "from".into(), op: "is".into(), value: m.from.email.clone() }],
                    actions: vec![Action { kind: kind.into(), value }],
                    exceptions: vec![],
                    stop: true,
                    accounts: vec![m.account_id.clone()],
                };
                self.save_rule(rule).await?;
            }
            "keep-latest" | "older-than" => {
                let mut list: Vec<SweepRule> = self.json_setting("sweep_rules")?.unwrap_or_default();
                list.retain(|r| !(r.account_id == m.account_id && r.sender.eq_ignore_ascii_case(&m.from.email)));
                let action = if req.action == "archive" { "archive" } else { "delete" };
                list.push(SweepRule { account_id: m.account_id.clone(), sender: m.from.email.to_lowercase(), mode: req.mode.clone(), days: req.days, action: action.into() });
                self.set_json_setting("sweep_rules", &list)?;
            }
            _ => {}
        }
        Ok(ids.len())
    }

    pub fn sweep_rules(&self) -> Result<Vec<SweepRule>> {
        Ok(self.json_setting("sweep_rules")?.unwrap_or_default())
    }

    pub fn save_sweep_rules(&self, list: &[SweepRule]) -> Result<()> {
        self.set_json_setting("sweep_rules", &list)
    }

    async fn sweep_apply(&self, ids: &[i64], action: &str, folder_id: Option<i64>) -> Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        match (action, folder_id) {
            ("move", Some(f)) => self.move_messages(ids, None, Some(f)).await,
            ("archive", _) => self.move_messages(ids, Some("archive"), None).await,
            _ => self.move_messages(ids, Some("trash"), None).await,
        }
    }

    /// Standing sweep rules for the senders of newly arrived Inbox mail.
    pub(crate) async fn run_sweep_rules(&self, account_id: &str, ids: &[i64]) {
        let rules: Vec<SweepRule> = self.sweep_rules().unwrap_or_default().into_iter().filter(|r| r.account_id == account_id).collect();
        if rules.is_empty() {
            return;
        }
        for &id in ids {
            let Ok(Some(m)) = self.db(|s| s.summary(id)) else { continue };
            for r in rules.iter().filter(|r| r.sender.eq_ignore_ascii_case(&m.from.email)) {
                let Ok(all) = self.from_sender(account_id, m.folder_id, &r.sender) else { continue };
                let hit = select_sweep(&all, &r.mode, r.days, now());
                let _ = self.sweep_apply(&hit, &r.action, None).await;
            }
        }
    }

    /// Forward a message as an .eml attachment (rules and quick steps).
    pub(crate) fn forward_as_attachment_to(&self, id: i64, to: &str) -> Result<()> {
        self.forward_as_attachment(id, to)
    }
}

/// Pick what a sweep removes from `all` = (id, date) newest first.
pub fn select_sweep(all: &[(i64, i64)], mode: &str, days: i64, now: i64) -> Vec<i64> {
    match mode {
        "keep-latest" => all.iter().skip(1).map(|x| x.0).collect(),
        "older-than" => {
            let cut = now - days.max(1) * 86_400;
            all.iter().filter(|x| x.1 < cut).map(|x| x.0).collect()
        }
        _ => all.iter().map(|x| x.0).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sweep_selection() {
        let now = 100 * 86_400;
        let all = vec![(3, now - 86_400), (2, now - 20 * 86_400), (1, now - 40 * 86_400)];
        assert_eq!(select_sweep(&all, "all", 0, now), vec![3, 2, 1]);
        assert_eq!(select_sweep(&all, "keep-latest", 0, now), vec![2, 1]);
        assert_eq!(select_sweep(&all, "older-than", 10, now), vec![2, 1]);
        assert_eq!(select_sweep(&all, "older-than", 30, now), vec![1]);
        assert!(select_sweep(&[], "keep-latest", 0, now).is_empty());
    }

    #[test]
    fn defaults_are_valid() {
        for s in default_steps() {
            assert!(!s.name.is_empty() && !s.actions.is_empty());
        }
    }
}
