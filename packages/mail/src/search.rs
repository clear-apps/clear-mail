//! Global search ⌘K (design 5h): mail, people, events and tasks from the offline index, with operators
//! from: to: subject: has:attachment is:unread is:flagged in:<folder> before:/after:<yyyy-mm-dd>.
use std::time::Instant;

use rusqlite::params_from_iter;
use serde::Serialize;

use crate::error::Result;
use crate::model::MessageSummary;
use crate::store::fts_query;
use crate::MailEngine;

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Query {
    pub words: Vec<String>,
    pub from: Vec<String>,
    pub to: Vec<String>,
    pub subject: Vec<String>,
    pub folder: Option<String>,
    pub has_attachment: bool,
    pub unread: bool,
    pub flagged: bool,
    pub before: Option<i64>,
    pub after: Option<i64>,
}

fn day(s: &str) -> Option<i64> {
    let d = chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").or_else(|_| chrono::NaiveDate::parse_from_str(s, "%d.%m.%Y")).ok()?;
    Some(d.and_hms_opt(0, 0, 0)?.and_utc().timestamp())
}

/// Split respecting quotes: subject:"board pack" → one token.
fn tokens(q: &str) -> Vec<String> {
    let mut out = vec![];
    let mut cur = String::new();
    let mut quoted = false;
    for c in q.chars() {
        match c {
            '"' => quoted = !quoted,
            c if c.is_whitespace() && !quoted => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

pub fn parse_query(q: &str) -> Query {
    let mut r = Query::default();
    for t in tokens(q) {
        let lower = t.to_lowercase();
        match lower.split_once(':') {
            Some(("from", v)) if !v.is_empty() => r.from.push(v.into()),
            Some(("to", v)) if !v.is_empty() => r.to.push(v.into()),
            Some(("subject", v)) if !v.is_empty() => r.subject.push(v.into()),
            Some(("in", v)) if !v.is_empty() => r.folder = Some(v.into()),
            Some(("has", "attachment" | "attachments" | "atasament")) => r.has_attachment = true,
            Some(("is", "unread" | "necitit")) => r.unread = true,
            Some(("is", "flagged" | "starred")) => r.flagged = true,
            Some(("before", v)) => r.before = day(v),
            Some(("after", v)) => r.after = day(v),
            _ => r.words.push(t),
        }
    }
    r
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PersonHit {
    pub contact_id: Option<i64>,
    pub name: String,
    pub email: String,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EventHit {
    pub event_id: i64,
    pub summary: String,
    pub start: i64,
    pub location: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskHit {
    pub task_id: i64,
    pub title: String,
    pub due: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchResults {
    pub mail: Vec<MessageSummary>,
    pub people: Vec<PersonHit>,
    pub events: Vec<EventHit>,
    pub tasks: Vec<TaskHit>,
    /// Size of the offline index and how long the search took (design 5h footer).
    pub indexed: i64,
    pub accounts: i64,
    pub ms: u128,
}

impl MailEngine {
    pub fn search_all(&self, q: &str, limit: i64) -> Result<SearchResults> {
        let t = Instant::now();
        let p = parse_query(q);
        let text = p.words.join(" ");
        let mail = self.db(|s| {
            let mut sql = String::from("SELECT m.id FROM messages m JOIN folders f ON f.id=m.folder_id");
            let mut args: Vec<String> = vec![];
            let mut wh: Vec<String> = vec![];
            let fq = fts_query(&text);
            if !fq.is_empty() {
                sql.push_str(" JOIN messages_fts x ON x.rowid=m.id");
                wh.push("messages_fts MATCH ?".into());
                args.push(fq);
            }
            for v in &p.from {
                wh.push("(lower(m.from_addr) LIKE ? OR lower(m.from_name) LIKE ?)".into());
                args.push(format!("%{v}%"));
                args.push(format!("%{v}%"));
            }
            for v in &p.to {
                wh.push("(lower(m.to_json) LIKE ? OR lower(m.cc_json) LIKE ?)".into());
                args.push(format!("%{v}%"));
                args.push(format!("%{v}%"));
            }
            for v in &p.subject {
                wh.push("lower(m.subject) LIKE ?".into());
                args.push(format!("%{v}%"));
            }
            if let Some(fd) = &p.folder {
                wh.push("(lower(f.name) LIKE ? OR f.role = ?)".into());
                args.push(format!("%{fd}%"));
                args.push(fd.clone());
            }
            if p.has_attachment {
                wh.push("m.has_attachments=1".into());
            }
            if p.unread {
                wh.push("m.seen=0".into());
            }
            if p.flagged {
                wh.push("m.flagged=1".into());
            }
            if let Some(b) = p.before {
                wh.push(format!("m.date < {b}"));
            }
            if let Some(a) = p.after {
                wh.push(format!("m.date >= {a}"));
            }
            if wh.is_empty() {
                return Ok(vec![]);
            }
            sql.push_str(&format!(" WHERE {} ORDER BY m.date DESC LIMIT {limit}", wh.join(" AND ")));
            let mut st = s.conn.prepare(&sql)?;
            let ids: Vec<i64> = st.query_map(params_from_iter(args.iter()), |r| r.get(0))?.collect::<std::result::Result<_, _>>()?;
            let mut out = vec![];
            for id in ids {
                if let Some(m) = s.summary(id)? {
                    out.push(m);
                }
            }
            Ok(out)
        })?;

        let mut people = vec![];
        let mut events = vec![];
        let mut tasks = vec![];
        let plain = text.trim();
        let person_q = if !plain.is_empty() { plain.to_string() } else { p.from.first().cloned().unwrap_or_default() };
        if !person_q.is_empty() {
            for c in self.contacts_list(None, &person_q, false)?.into_iter().take(5) {
                people.push(PersonHit {
                    contact_id: Some(c.id),
                    name: c.card.name(),
                    email: c.card.emails.first().map(|e| e.value.clone()).unwrap_or_default(),
                    detail: [c.card.title.clone(), c.card.company.clone()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · "),
                });
            }
            if people.len() < 5 {
                let room = 5 - people.len();
                let extra: Vec<PersonHit> = self
                    .contacts(&person_q)?
                    .into_iter()
                    .filter(|c| !people.iter().any(|p| p.email.eq_ignore_ascii_case(&c.email)))
                    .take(room)
                    .map(|c| PersonHit { contact_id: None, name: c.name, email: c.email, detail: format!("{} messages", c.count) })
                    .collect();
                people.extend(extra);
            }
        }
        if !plain.is_empty() && p.from.is_empty() && p.to.is_empty() {
            let like = format!("%{}%", plain.to_lowercase());
            self.db(|s| {
                let mut st = s.conn.prepare("SELECT id, json FROM events WHERE deleted=0 AND lower(json) LIKE ?1 ORDER BY abs(start - strftime('%s','now')) LIMIT 5")?;
                for row in st.query_map([&like], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?.flatten() {
                    if let Ok(e) = serde_json::from_str::<crate::ical::Event>(&row.1) {
                        events.push(EventHit { event_id: row.0, summary: e.summary, start: e.start, location: e.location });
                    }
                }
                let mut st = s.conn.prepare("SELECT id, title, due FROM tasks WHERE lower(title) LIKE ?1 OR lower(notes) LIKE ?1 ORDER BY completed IS NOT NULL, created DESC LIMIT 5")?;
                for row in st.query_map([&like], |r| Ok(TaskHit { task_id: r.get(0)?, title: r.get(1)?, due: r.get(2)? }))?.flatten() {
                    tasks.push(row);
                }
                Ok(())
            })?;
        }
        let (indexed, accounts) = self.db(|s| Ok((s.conn.query_row("SELECT COUNT(*) FROM messages", [], |r| r.get(0))?, s.conn.query_row("SELECT COUNT(*) FROM accounts", [], |r| r.get(0))?)))?;
        Ok(SearchResults { mail, people, events, tasks, indexed, accounts, ms: t.elapsed().as_millis() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn operators() {
        let q = parse_query("budget q4 from:ioana has:attachment subject:\"board pack\" is:unread after:2026-11-01");
        assert_eq!(q.words, vec!["budget", "q4"]);
        assert_eq!(q.from, vec!["ioana"]);
        assert_eq!(q.subject, vec!["board pack"]);
        assert!(q.has_attachment && q.unread && !q.flagged);
        assert_eq!(q.after, Some(1_793_491_200));
    }
}
