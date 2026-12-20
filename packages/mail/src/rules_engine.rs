//! Rules and automatic replies: storage, publishing to the server (Sieve/ManageSieve),
//! and the desktop fallback for servers without Sieve (POP3, some hosting providers).
use rusqlite::{params, OptionalExtension};
use serde::Serialize;

use crate::error::{MailError, Result};
use crate::model::{Address, OutgoingAttachment, OutgoingMessage};
use crate::rules::{self, LocalMessage, OutOfOffice, Rule};
use crate::store::{now, Store};
use crate::MailEngine;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuleStatus {
    pub account_id: String,
    pub email: String,
    /// "server" (Sieve on the mail server) | "desktop" (the app runs them) | "unknown"
    pub mode: String,
    pub detail: String,
}

impl Store {
    pub fn setting(&self, key: &str) -> Result<Option<String>> {
        Ok(self.conn.query_row("SELECT value FROM settings WHERE key=?1", params![key], |r| r.get(0)).optional()?)
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        self.conn.execute("INSERT INTO settings (key,value) VALUES (?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value", params![key, value])?;
        Ok(())
    }

    pub fn rules(&self) -> Result<Vec<Rule>> {
        let mut st = self.conn.prepare("SELECT json FROM rules ORDER BY position, rowid")?;
        let rows = st.query_map([], |r| r.get::<_, String>(0))?;
        Ok(rows.filter_map(|r| r.ok().and_then(|j| serde_json::from_str(&j).ok())).collect())
    }

    pub fn save_rule(&self, r: &Rule) -> Result<()> {
        self.conn.execute(
            "INSERT INTO rules (id,json,position) VALUES (?1,?2,(SELECT COALESCE(MAX(position)+1,0) FROM rules))
             ON CONFLICT(id) DO UPDATE SET json=excluded.json",
            params![r.id, serde_json::to_string(r).unwrap_or_default()],
        )?;
        Ok(())
    }

    pub(crate) fn message_body_pub(&self, id: i64) -> Result<String> {
        self.message_body(id)
    }

    fn message_body(&self, id: i64) -> Result<String> {
        Ok(self.conn.query_row("SELECT body FROM messages_fts WHERE rowid=?1", params![id], |r| r.get::<_, String>(0)).optional()?.unwrap_or_default())
    }

    fn inbox_ids(&self, account_id: &str) -> Result<Vec<i64>> {
        let mut st = self.conn.prepare("SELECT m.id FROM messages m JOIN folders f ON f.id=m.folder_id WHERE f.role='inbox' AND m.account_id=?1 ORDER BY m.date DESC LIMIT 5000")?;
        let rows = st.query_map(params![account_id], |r| r.get(0))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }
}

impl MailEngine {
    pub fn rules(&self) -> Result<Vec<Rule>> {
        self.db(|s| s.rules())
    }

    pub async fn save_rule(&self, mut r: Rule) -> Result<Vec<RuleStatus>> {
        if r.id.is_empty() {
            r.id = uuid::Uuid::new_v4().to_string();
        }
        self.db(|s| s.save_rule(&r))?;
        Ok(self.publish_rules().await)
    }

    pub async fn delete_rule(&self, id: &str) -> Result<Vec<RuleStatus>> {
        self.db(|s| {
            s.conn.execute("DELETE FROM rules WHERE id=?1", params![id])?;
            Ok(())
        })?;
        Ok(self.publish_rules().await)
    }

    /// New order of rule ids (rules run top to bottom).
    pub async fn reorder_rules(&self, ids: &[String]) -> Result<Vec<RuleStatus>> {
        self.db(|s| {
            for (i, id) in ids.iter().enumerate() {
                s.conn.execute("UPDATE rules SET position=?2 WHERE id=?1", params![id, i as i64])?;
            }
            Ok(())
        })?;
        Ok(self.publish_rules().await)
    }

    pub fn ooo(&self) -> Result<OutOfOffice> {
        Ok(self
            .db(|s| s.setting("ooo"))?
            .and_then(|j| serde_json::from_str(&j).ok())
            .unwrap_or(OutOfOffice { days: 4, external: "contacts".into(), subject: "Automatic reply".into(), ..Default::default() }))
    }

    pub async fn set_ooo(&self, o: &OutOfOffice) -> Result<Vec<RuleStatus>> {
        self.db(|s| s.set_setting("ooo", &serde_json::to_string(o).unwrap_or_default()))?;
        Ok(self.publish_rules().await)
    }

    fn contact_emails(&self) -> Vec<String> {
        self.contacts_list(None, "", false)
            .map(|cs| cs.into_iter().flat_map(|c| c.card.emails.into_iter().map(|e| e.value.to_lowercase())).collect())
            .unwrap_or_default()
    }

    /// The Sieve script Clear Mail would install for this account (shown in the rule editor).
    pub fn sieve_script(&self, account_id: &str) -> Result<String> {
        let acc = self.db(|s| s.account(account_id))?.ok_or_else(|| MailError::Other("account not found".into()))?;
        let domain = acc.email.rsplit_once('@').map(|(_, d)| d.to_string()).unwrap_or_default();
        let rules = self.resolve_folders(account_id, self.rules()?)?;
        let ooo = self.ooo()?;
        Ok(rules::compile_script(&rules, Some(&ooo), account_id, &domain, &[acc.email.clone()], &self.contact_emails()))
    }

    pub(crate) fn resolve_folders_pub(&self, account_id: &str, rs: Vec<Rule>) -> Result<Vec<Rule>> {
        self.resolve_folders(account_id, rs)
    }

    /// Rules name folders by their path in this account; keep them as-is when they exist.
    fn resolve_folders(&self, account_id: &str, mut rs: Vec<Rule>) -> Result<Vec<Rule>> {
        let folders = self.folders(Some(account_id))?;
        for r in &mut rs {
            for a in &mut r.actions {
                if a.kind == "junk" {
                    if let Some(j) = folders.iter().find(|f| f.role == "junk") {
                        a.value = j.path.clone();
                    }
                }
                if (a.kind == "move" || a.kind == "copy") && !folders.iter().any(|f| f.path == a.value) {
                    if let Some(f) = folders.iter().find(|f| f.name.eq_ignore_ascii_case(&a.value)) {
                        a.value = f.path.clone();
                    }
                }
            }
        }
        Ok(rs)
    }

    /// Upload the script to every account's server; accounts without ManageSieve fall back to the app.
    pub async fn publish_rules(&self) -> Vec<RuleStatus> {
        let mut out = vec![];
        let Ok(accounts) = self.accounts() else { return out };
        for a in accounts {
            if a.protocol == "local" || a.protocol == "pop3" || a.protocol == "dav" {
                let _ = self.db(|s| s.set_setting(&format!("sieve:{}", a.id), "desktop|kept on this computer"));
                out.push(RuleStatus { account_id: a.id.clone(), email: a.email.clone(), mode: "desktop".into(), detail: "kept on this computer".into() });
                continue;
            }
            // Microsoft 365 / Outlook.com signed in with Microsoft: Outlook's own inbox rules and
            // automatic replies through Graph (optional connector, see graph.rs).
            if self.is_microsoft(&a.id) {
                let (mode, detail) = match self.sync_graph_rules(&a).await {
                    Ok(n) => {
                        let ooo = match self.graph_ooo(&a.id).await {
                            Ok(true) => "; automatic replies are on the server",
                            Ok(false) => "",
                            Err(_) => "; automatic replies run in Clear Mail while it is open",
                        };
                        let rest = if n == 0 { String::new() } else { format!("; {n} rule(s) Outlook can't hold run in Clear Mail while it is open") };
                        ("server", format!("Outlook rules (Microsoft 365) · synced{rest}{ooo}"))
                    }
                    Err(e) => ("desktop", e.to_string()),
                };
                let _ = self.db(|s| s.set_setting(&format!("ooo-server:{}", a.id), if detail.contains("automatic replies are on the server") { "1" } else { "" }));
                let _ = self.db(|s| s.set_setting(&format!("sieve:{}", a.id), &format!("{mode}|{detail}")));
                out.push(RuleStatus { account_id: a.id.clone(), email: a.email.clone(), mode: mode.into(), detail });
                continue;
            }
            if a.imap.host.to_ascii_lowercase().ends_with("gmail.com") {
                let (mode, detail) = if !self.is_oauth(&a.id) {
                    ("desktop", "Gmail filters sync needs Google sign-in; meanwhile use Import / Export for Gmail".to_string())
                } else {
                    match self.sync_gmail(&a).await {
                        Ok(0) => ("server", "Gmail filters · synced".to_string()),
                        Ok(n) => ("server", format!("Gmail filters · synced; {n} rule(s) Gmail can't hold run in Clear Mail while it is open")),
                        Err(e) => ("desktop", e.to_string()),
                    }
                };
                let _ = self.db(|s| s.set_setting(&format!("sieve:{}", a.id), &format!("{mode}|{detail}")));
                out.push(RuleStatus { account_id: a.id.clone(), email: a.email.clone(), mode: mode.into(), detail });
                continue;
            }
            // Read the server's filters (webmail edits), merge, write back: see serverrules.rs.
            let (mode, mut detail) = match self.sync_sieve(&a).await {
                Ok(script) => ("server", format!("Sieve on {} · synced with \"{script}\"", a.imap.host)),
                Err(e) => ("desktop", e.to_string()),
            };
            // JMAP without Sieve: automatic replies through the server's VacationResponse.
            let mut server_replies = false;
            if mode == "desktop" && a.protocol == "jmap" {
                if let Ok(on) = self.jmap_vacation(&a.id).await {
                    server_replies = on;
                    if on {
                        detail = "rules run in Clear Mail while it is open; automatic replies are on the server (JMAP)".into();
                    }
                }
            }
            let _ = self.db(|s| s.set_setting(&format!("ooo-server:{}", a.id), if server_replies { "1" } else { "" }));
            let _ = self.db(|s| s.set_setting(&format!("sieve:{}", a.id), &format!("{mode}|{detail}")));
            out.push(RuleStatus { account_id: a.id.clone(), email: a.email.clone(), mode: mode.into(), detail });
        }
        (self.notify)("rules", "");
        out
    }

    pub fn rule_status(&self) -> Result<Vec<RuleStatus>> {
        let mut out = vec![];
        for a in self.accounts()? {
            let v = self.db(|s| s.setting(&format!("sieve:{}", a.id)))?.unwrap_or_else(|| "unknown|".into());
            let (mode, detail) = v.split_once('|').unwrap_or(("unknown", ""));
            out.push(RuleStatus { account_id: a.id, email: a.email, mode: mode.into(), detail: detail.into() });
        }
        Ok(out)
    }

    fn uses_desktop_rules(&self, account_id: &str) -> bool {
        self.db(|s| s.setting(&format!("sieve:{account_id}"))).ok().flatten().map(|v| v.starts_with("desktop")).unwrap_or(false)
    }

    fn local_facts(&self, id: i64) -> Result<Option<(crate::model::MessageSummary, Vec<String>, String, i64)>> {
        let Some(m) = self.db(|s| s.summary(id))? else { return Ok(None) };
        let Some((_, _, _, _, to_json, cc_json)) = self.db(|s| s.locate(id))? else { return Ok(None) };
        let to: Vec<Address> = serde_json::from_str(&to_json).unwrap_or_default();
        let cc: Vec<Address> = serde_json::from_str(&cc_json).unwrap_or_default();
        let rcpt: Vec<String> = to.into_iter().chain(cc).map(|a| a.email).collect();
        let body = self.db(|s| s.message_body(id))?;
        let size: i64 = self.db(|s| Ok(s.conn.query_row("SELECT size FROM messages WHERE id=?1", params![id], |r| r.get(0))?))?;
        Ok(Some((m, rcpt, body, size / 1024)))
    }

    fn rule_matches(&self, r: &Rule, id: i64) -> Result<bool> {
        let Some((m, rcpt, body, kb)) = self.local_facts(id)? else { return Ok(false) };
        if !r.accounts.is_empty() && !r.accounts.contains(&m.account_id) {
            return Ok(false);
        }
        Ok(rules::matches(r, &LocalMessage { from: &m.from.email, to: &rcpt, subject: &m.subject, body: &body, size_kb: kb }))
    }

    /// How many Inbox messages a rule would affect ("Run on existing mail (128 matches)").
    pub fn count_matches(&self, r: &Rule) -> Result<usize> {
        let mut n = 0;
        for a in self.accounts()? {
            for id in self.db(|s| s.inbox_ids(&a.id))? {
                if self.rule_matches(r, id)? {
                    n += 1;
                }
            }
        }
        Ok(n)
    }

    /// Apply a rule to messages already in the Inbox.
    pub async fn run_rule(&self, rule_id: &str) -> Result<usize> {
        let r = self.rules()?.into_iter().find(|r| r.id == rule_id).ok_or_else(|| MailError::Other("rule not found".into()))?;
        let mut hits = vec![];
        for a in self.accounts()? {
            for id in self.db(|s| s.inbox_ids(&a.id))? {
                if self.rule_matches(&r, id)? {
                    hits.push(id);
                }
            }
        }
        self.apply_actions(&r, &hits).await?;
        Ok(hits.len())
    }

    async fn apply_actions(&self, r: &Rule, ids: &[i64]) -> Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        let mut moved = false;
        for a in &r.actions {
            match a.kind.as_str() {
                "flag" => self.set_flags(ids, None, Some(true)).await?,
                "read" => self.set_flags(ids, Some(true), None).await?,
                "forward" => {
                    for &id in ids {
                        self.forward_as_attachment(id, &a.value)?;
                    }
                }
                "move" | "junk" | "delete" if !moved => {
                    moved = true;
                    // Group by account: each account resolves the folder by path or name.
                    for &id in ids {
                        let Some(m) = self.db(|s| s.summary(id))? else { continue };
                        let folders = self.folders(Some(&m.account_id))?;
                        let target = match a.kind.as_str() {
                            "delete" => folders.iter().find(|f| f.role == "trash"),
                            "junk" => folders.iter().find(|f| f.role == "junk"),
                            _ => folders.iter().find(|f| f.path == a.value || f.name.eq_ignore_ascii_case(&a.value)),
                        };
                        if let Some(f) = target {
                            self.move_messages(&[id], None, Some(f.id)).await?;
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    pub(crate) fn forward_as_attachment(&self, id: i64, to: &str) -> Result<()> {
        let Some(m) = self.db(|s| s.summary(id))? else { return Ok(()) };
        let eml = self.db(|s| s.locate(id))?.and_then(|l| l.3);
        let msg = OutgoingMessage {
            account_id: m.account_id.clone(),
            to: vec![Address { name: String::new(), email: to.to_string() }],
            cc: vec![],
            bcc: vec![],
            subject: format!("Fwd: {}", m.subject),
            html: format!("<p>Forwarded automatically by a Clear Mail rule.</p><p><b>From:</b> {}<br><b>Subject:</b> {}</p><p>{}</p>", m.from.email, m.subject, m.preview),
            text: format!("Forwarded automatically by a Clear Mail rule.\nFrom: {}\nSubject: {}\n\n{}", m.from.email, m.subject, m.preview),
            in_reply_to: None,
            references: vec![],
            attachments: eml.into_iter().map(|p| OutgoingAttachment { path: p }).collect(),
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
        self.queue(&msg, now())?;
        Ok(())
    }

    /// Desktop fallback, called for new Inbox mail: run rules and automatic replies in the app
    /// for accounts whose server doesn't accept Sieve.
    pub async fn on_new_inbox_mail(&self, account_id: &str, ids: &[i64]) {
        if ids.is_empty() {
            return;
        }
        // Ignored conversations and standing Sweep rules apply on every account type (M3).
        self.handle_recalls(account_id, ids).await;
        let kept = self.drop_ignored(account_id, ids).await;
        let kept = self.junk_check_new(account_id, &kept).await;
        self.run_sweep_rules(account_id, &kept).await;
        let ids = &kept[..];
        if ids.is_empty() {
            return;
        }
        let _ = self.ooo_decline_invites(ids).await;
        // Server accounts: only the rules their server can't hold (e.g. Gmail can't test headers).
        let only: Option<Vec<String>> = if self.uses_desktop_rules(account_id) {
            None
        } else {
            let ids: Vec<String> = self.db(|s| s.setting(&format!("desktop-rules:{account_id}"))).ok().flatten().and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default();
            if ids.is_empty() {
                return; // the server runs every rule (and the automatic replies)
            }
            Some(ids)
        };
        if let Ok(rs) = self.rules() {
            let mut remaining: Vec<i64> = ids.to_vec();
            for r in rs
                .iter()
                .filter(|r| r.enabled && (r.accounts.is_empty() || r.accounts.iter().any(|a| a == account_id)))
                .filter(|r| only.as_ref().is_none_or(|o| o.contains(&r.id)))
            {
                let hits: Vec<i64> = remaining.iter().copied().filter(|&id| self.rule_matches(r, id).unwrap_or(false)).collect();
                let _ = self.apply_actions(r, &hits).await;
                if r.stop {
                    remaining.retain(|i| !hits.contains(i));
                }
            }
        }
        let _ = self.desktop_auto_reply(account_id, ids).await;
    }

    /// Away with "pause notifications" on, right now.
    pub(crate) fn notifications_paused(&self) -> bool {
        let Ok(o) = self.ooo() else { return false };
        let t = now();
        o.enabled && o.pause_notifications && o.from.is_none_or(|f| t >= f) && o.until.is_none_or(|u| t < u)
    }

    /// JMAP VacationResponse (RFC 8621 §8): one message for everyone, on the server.
    /// Ok(true) when the server answers for this account.
    pub(crate) async fn jmap_vacation(&self, account_id: &str) -> Result<bool> {
        let o = self.ooo()?;
        let applies = o.accounts.is_empty() || o.accounts.iter().any(|a| a == account_id);
        // The server can't tell colleagues from others: only "the same message to everyone" fits.
        let one_message = o.external == "everyone" && (o.external_html.trim().is_empty() || o.external_html == o.internal_html);
        let on = o.enabled && applies && one_message;
        let j = self.jmap(account_id).await?;
        let iso = |t: Option<i64>| t.and_then(|x| chrono::DateTime::from_timestamp(x, 0)).map(|d| d.format("%Y-%m-%dT%H:%M:%SZ").to_string());
        let text = crate::parse::html_to_text(&o.internal_html.replace("<br>", "\n").replace("</p>", "\n"));
        j.one(
            "VacationResponse/set",
            serde_json::json!({ "accountId": j.account_id, "update": { "singleton": {
                "isEnabled": on, "fromDate": iso(o.from), "toDate": iso(o.until),
                "subject": if o.subject.trim().is_empty() { "Automatic reply".to_string() } else { o.subject.clone() },
                "textBody": text, "htmlBody": o.internal_html
            } } }),
        )
        .await?;
        Ok(on)
    }

    /// The out-of-office window still ahead: (from, until), None when automatic replies are off or over.
    fn ooo_window(&self) -> Option<(i64, i64)> {
        let o = self.ooo().ok()?;
        let t = now();
        if !o.enabled || o.until.is_some_and(|u| t >= u) {
            return None;
        }
        Some((o.from.unwrap_or(t).max(t), o.until.unwrap_or(i64::MAX)))
    }

    /// "Decline new invitations": new invitations for meetings inside the away period are declined
    /// (the organizer gets the reply), on every account, while Clear Mail runs.
    async fn ooo_decline_invites(&self, ids: &[i64]) -> Result<usize> {
        if !self.ooo()?.decline_invites {
            return Ok(0);
        }
        let Some((from, until)) = self.ooo_window() else { return Ok(0) };
        let mut n = 0;
        for &id in ids {
            let Ok(Some(info)) = self.invite_info(id).await else { continue };
            let undecided = info.my_status.as_deref().is_none_or(|s| s == "NEEDS-ACTION");
            if info.method == "REQUEST" && !info.organizer_is_me && undecided && info.event.start < until && info.event.end.max(info.event.start + 1) > from {
                if self.respond(id, "DECLINED", None, true, Some("Out of office")).await.is_ok() {
                    n += 1;
                }
            }
        }
        Ok(n)
    }

    /// "Cancel or decline meetings in this period": meetings I organise are cancelled (attendees
    /// are told), meetings I was invited to are declined. Returns how many.
    pub async fn ooo_clear_meetings(&self, from: i64, until: i64) -> Result<usize> {
        let mut n = 0;
        for o in self.occurrences(from, until)? {
            if !o.has_attendees || o.all_day || o.status == "CANCELLED" || o.my_status.as_deref() == Some("DECLINED") {
                continue;
            }
            let occurrence = if o.recurring { Some(o.start) } else { None };
            if self.delete_event(o.event_id, occurrence, true).await.is_ok() {
                n += 1;
            }
        }
        Ok(n)
    }

    async fn desktop_auto_reply(&self, account_id: &str, ids: &[i64]) -> Result<()> {
        let o = self.ooo()?;
        let t = now();
        if self.db(|s| s.setting(&format!("ooo-server:{account_id}")))?.as_deref() == Some("1") {
            return Ok(()); // the server replies (JMAP VacationResponse)
        }
        if !o.enabled || o.from.is_some_and(|f| t < f) || o.until.is_some_and(|u| t >= u) || (!o.accounts.is_empty() && !o.accounts.iter().any(|a| a == account_id)) {
            return Ok(());
        }
        let acc = self.db(|s| s.account(account_id))?.ok_or_else(|| MailError::Other("account not found".into()))?;
        let domain = acc.email.rsplit_once('@').map(|(_, d)| d.to_lowercase()).unwrap_or_default();
        let contacts = self.contact_emails();
        for &id in ids {
            let Some(m) = self.db(|s| s.summary(id))? else { continue };
            let from = m.from.email.to_lowercase();
            if m.is_bulk || from.is_empty() || from == acc.email.to_lowercase() || from.contains("noreply") || from.contains("no-reply") || from.contains("mailer-daemon") {
                continue;
            }
            let internal = from.ends_with(&format!("@{domain}"));
            let text = if internal {
                &o.internal_html
            } else {
                match o.external.as_str() {
                    "everyone" => if o.external_html.is_empty() { &o.internal_html } else { &o.external_html },
                    "contacts" if contacts.contains(&from) => if o.external_html.is_empty() { &o.internal_html } else { &o.external_html },
                    _ => continue,
                }
            };
            let last: Option<i64> = self.db(|s| Ok(s.conn.query_row("SELECT at FROM ooo_replied WHERE account_id=?1 AND email=?2", params![account_id, from], |r| r.get(0)).optional()?))?;
            if last.is_some_and(|l| t - l < o.days.max(1) * 86_400) {
                continue;
            }
            let msg = OutgoingMessage {
                account_id: account_id.into(),
                to: vec![m.from.clone()],
                cc: vec![],
                bcc: vec![],
                subject: if o.subject.is_empty() { format!("Automatic reply: {}", m.subject) } else { o.subject.clone() },
                html: text.clone(),
                text: crate::parse::html_to_text(text),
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
            self.queue(&msg, t)?;
            self.db(|s| {
                s.conn.execute("INSERT INTO ooo_replied (account_id,email,at) VALUES (?1,?2,?3) ON CONFLICT DO UPDATE SET at=excluded.at", params![account_id, from, t])?;
                Ok(())
            })?;
        }
        Ok(())
    }
}
