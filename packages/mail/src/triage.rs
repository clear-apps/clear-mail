//! Local triage for the "Triaged inbox" layout (Mail 1b): sorts recent mail into *Needs your
//! reply*, *Waiting on others* and *FYI*, each with a short reason ("why" line). Plain rules on
//! the cached headers and preview: no server, no AI (CLAUDE.md rule 6).
use crate::model::{Address, MessageSummary};
use crate::store::Store;
use rusqlite::params;
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Bucket {
    Reply,
    Waiting,
    Fyi,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Triaged {
    pub summary: MessageSummary,
    pub bucket: Bucket,
    /// Why it is in this group, e.g. "Asks you to approve · by Thursday".
    pub why: String,
    /// Waiting on others: who should answer (first recipient of your message).
    pub waiting_on: Option<Address>,
}

/// What the rules need besides the summary.
pub struct Facts<'a> {
    pub to: &'a [Address],
    pub cc: &'a [Address],
    pub me: &'a [String],
    pub now: i64,
}

const AUTOMATED: &[&str] = &["noreply", "no-reply", "donotreply", "do-not-reply", "notifications", "notification", "mailer-daemon", "postmaster", "newsletter", "bounce"];

/// Request words (English and Romanian) → the verb shown in the "why" line.
const ASKS: &[(&str, &str)] = &[
    ("approve", "approve"),
    ("aprob", "approve"),
    ("confirm", "confirm"),
    ("review", "review"),
    ("revizu", "review"),
    ("sign", "sign"),
    ("semn", "sign"),
    ("let me know", "answer"),
    ("anunță-mă", "answer"),
    ("spune-mi", "answer"),
    ("could you", "act"),
    ("can you", "act"),
    ("would you", "act"),
    ("please", "act"),
    ("te rog", "act"),
    ("vă rog", "act"),
    ("poți", "act"),
    ("puteți", "act"),
    ("ai putea", "act"),
];

const DAYS_EN: &[&str] = &["monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday", "tomorrow", "today", "tonight", "eod", "end of day", "end of week", "next week"];
const DAYS_RO: &[&str] = &["luni", "marți", "marti", "miercuri", "joi", "vineri", "sâmbătă", "sambata", "duminică", "duminica", "mâine", "maine", "azi", "astăzi", "sfârșitul zilei", "săptămâna viitoare"];
const MONTHS: &[&str] = &["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec", "ian", "mai", "iun", "iul", "noi"];

fn is_me(a: &str, me: &[String]) -> bool {
    me.iter().any(|m| m.eq_ignore_ascii_case(a))
}

fn automated(addr: &str) -> bool {
    let local = addr.split('@').next().unwrap_or("").to_lowercase();
    AUTOMATED.iter().any(|w| local.contains(w))
}

/// "by Thursday", "until 20 Nov", "până joi" → the deadline as written.
pub fn deadline(text: &str) -> Option<String> {
    let t = text.to_lowercase();
    for lead in ["by ", "until ", "before ", "până ", "pana ", "până pe ", "până la ", "înainte de "] {
        let mut from = 0;
        while let Some(p) = t[from..].find(lead) {
            let at = from + p + lead.len();
            // Whole word only ("nearby " is not "by ").
            let ok_start = from + p == 0 || !t[..from + p].chars().last().is_some_and(char::is_alphanumeric);
            let rest = &t[at..];
            let word: String = rest.chars().take_while(|c| c.is_alphanumeric() || *c == ' ').collect::<String>();
            let word = word.trim();
            if ok_start {
                if let Some(d) = DAYS_EN.iter().chain(DAYS_RO).find(|d| word.starts_with(*d)) {
                    return Some(capitalize(text.get(at..at + d.len()).unwrap_or(d)));
                }
                // "20 Nov", "Nov 20", "20.11"
                let mut parts = word.split_whitespace();
                if let (Some(a), b) = (parts.next(), parts.next()) {
                    let num = |s: &str| s.parse::<u32>().ok().filter(|n| (1..=31).contains(n));
                    let mon = |s: &str| MONTHS.iter().any(|m| s.starts_with(m));
                    if num(a).is_some() && b.is_some_and(mon) || mon(a) && b.and_then(num).is_some() {
                        return Some(format!("{} {}", a, capitalize(b.unwrap())));
                    }
                }
                let digits: String = rest.chars().take_while(|c| c.is_ascii_digit() || *c == '.' || *c == '/').collect();
                if digits.len() >= 3 && digits.chars().any(|c| c == '.' || c == '/') {
                    return Some(digits.trim_end_matches(['.', '/']).to_string());
                }
            }
            from = at;
        }
    }
    None
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

/// What the text asks for: Some("approve") / Some("answer") for a question / None.
fn ask(text: &str) -> Option<&'static str> {
    let t = text.to_lowercase();
    ASKS.iter().find(|(w, _)| t.contains(w)).map(|(_, v)| *v).or_else(|| t.contains('?').then_some("answer"))
}

fn ago(now: i64, then: i64) -> String {
    match (now - then).max(0) / 86_400 {
        0 => "today".into(),
        1 => "1 day".into(),
        n => format!("{n} days"),
    }
}

/// Classify one incoming message.
pub fn classify(m: &MessageSummary, f: &Facts) -> (Bucket, String) {
    let text = format!("{}\n{}", m.subject, m.preview);
    let direct = f.to.iter().any(|a| is_me(&a.email, f.me));
    let cc_only = !direct && f.cc.iter().any(|a| is_me(&a.email, f.me));
    let due = deadline(&text).map(|d| format!(" · by {d}")).unwrap_or_default();
    if m.has_invite {
        return (Bucket::Reply, format!("Meeting invitation · respond{due}"));
    }
    if m.flagged {
        return (Bucket::Reply, format!("Flagged by you{due}"));
    }
    if m.is_bulk || automated(&m.from.email) {
        let why = if m.is_bulk { "Newsletter or mailing list" } else { "Automated message" };
        return (Bucket::Fyi, why.into());
    }
    if m.answered {
        return (Bucket::Fyi, "You already replied".into());
    }
    if direct {
        let solo = f.to.len() + f.cc.len() <= 1;
        return match ask(&text) {
            Some("answer") if text.matches('?').count() == 1 && solo && m.preview.len() < 140 => (Bucket::Reply, format!("Yes/no question{due}")),
            Some("answer") => (Bucket::Reply, format!("Asks you a question{due}")),
            Some("act") => (Bucket::Reply, format!("Asks you to act{due}")),
            Some(v) => (Bucket::Reply, format!("Asks you to {v}{due}")),
            None if !due.is_empty() => (Bucket::Reply, format!("Mentions a deadline{due}")),
            None if solo && !m.seen => (Bucket::Reply, "Sent only to you".into()),
            None => (Bucket::Fyi, if due.is_empty() { "Sent to you, no question asked".into() } else { format!("Deadline{due}") }),
        };
    }
    if cc_only {
        return (Bucket::Fyi, format!("You're in Cc{due}"));
    }
    (Bucket::Fyi, if due.is_empty() { "For your information".into() } else { format!("Deadline{due}") })
}

/// Window of mail the triaged view looks at.
pub const DAYS: i64 = 14;

impl Store {
    fn recent(&self, role: &str, since: i64, limit: i64) -> crate::error::Result<Vec<(MessageSummary, Vec<Address>, Vec<Address>)>> {
        let sql = format!(
            "SELECT {}, m.to_json, m.cc_json FROM messages m JOIN folders f ON f.id=m.folder_id
             WHERE f.role=?1 AND m.date>=?2 AND m.snoozed_until IS NULL ORDER BY m.date DESC LIMIT ?3",
            Self::SUMMARY_COLS
        );
        let mut st = self.conn.prepare(&sql)?;
        let rows = st.query_map(params![role, since, limit], |r| {
            let to: String = r.get(19)?;
            let cc: String = r.get(20)?;
            Ok((Self::summary_row(r)?, serde_json::from_str(&to).unwrap_or_default(), serde_json::from_str(&cc).unwrap_or_default()))
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Latest message date in a thread from someone other than `me`.
    fn last_reply_from_others(&self, account: &str, thread: &str, me: &[String]) -> crate::error::Result<i64> {
        let mut st = self.conn.prepare("SELECT from_addr, date FROM messages WHERE account_id=?1 AND thread_id=?2 AND thread_id<>''")?;
        let rows = st.query_map(params![account, thread], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
        let mut last = 0;
        for r in rows {
            let (from, date) = r?;
            if !is_me(&from, me) {
                last = last.max(date);
            }
        }
        Ok(last)
    }

    /// Mail of the last two weeks, triaged. `me`: the user's own addresses.
    pub fn triage(&self, me: &[String], now: i64, limit: i64) -> crate::error::Result<Vec<Triaged>> {
        let since = now - DAYS * 86_400;
        let mut out = vec![];
        for (m, to, cc) in self.recent("inbox", since, limit)? {
            let (bucket, why) = classify(&m, &Facts { to: &to, cc: &cc, me, now });
            out.push(Triaged { summary: m, bucket, why, waiting_on: None });
        }
        // Your questions nobody has answered yet.
        let mut seen_threads = std::collections::HashSet::new();
        for (m, to, _) in self.recent("sent", since, limit)? {
            let key = (m.account_id.clone(), m.thread_id.clone());
            if !m.thread_id.is_empty() && !seen_threads.insert(key) {
                continue; // only the newest message you sent in a conversation
            }
            let other = to.iter().find(|a| !is_me(&a.email, me)).cloned();
            let Some(other) = other else { continue };
            if ask(&format!("{}\n{}", m.subject, m.preview)).is_none() {
                continue;
            }
            if !m.thread_id.is_empty() && self.last_reply_from_others(&m.account_id, &m.thread_id, me)? > m.date {
                continue;
            }
            let name = if other.name.is_empty() { other.email.clone() } else { other.name.split_whitespace().next().unwrap_or("").to_string() };
            let due = deadline(&format!("{}\n{}", m.subject, m.preview)).map(|d| format!(" · by {d}")).unwrap_or_default();
            out.push(Triaged { why: format!("You asked {name} · {}{due}", ago(now, m.date)), summary: m, bucket: Bucket::Waiting, waiting_on: Some(other) });
        }
        out.sort_by_key(|t| -t.summary.date);
        Ok(out)
    }
}

impl crate::MailEngine {
    pub fn triage(&self, limit: i64) -> crate::error::Result<Vec<Triaged>> {
        let me: Vec<String> = self.accounts()?.into_iter().map(|a| a.email).collect();
        let now = chrono::Utc::now().timestamp();
        self.db(|s| s.triage(&me, now, limit))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(e: &str) -> Address {
        Address { name: String::new(), email: e.into() }
    }

    fn msg(from: &str, subject: &str, preview: &str) -> MessageSummary {
        MessageSummary {
            id: 1,
            account_id: "a".into(),
            folder_id: 1,
            thread_id: String::new(),
            subject: subject.into(),
            from: a(from),
            date: 0,
            preview: preview.into(),
            seen: false,
            flagged: false,
            answered: false,
            has_attachments: false,
            is_bulk: false,
            has_invite: false,
            categories: vec![],
            thread_count: 1,
            pinned: false,
            snoozed_until: None,
        }
    }

    #[test]
    fn finds_deadlines() {
        assert_eq!(deadline("Please approve by Thursday so we can lock it").as_deref(), Some("Thursday"));
        assert_eq!(deadline("add your days off by 20 Nov").as_deref(), Some("20 Nov"));
        assert_eq!(deadline("Te rog confirmă până joi").as_deref(), Some("Joi"));
        assert_eq!(deadline("termen până la 20.11").as_deref(), Some("20.11"));
        assert_eq!(deadline("the shop nearby closes").as_deref(), None);
        assert_eq!(deadline("by the way, nice work").as_deref(), None);
    }

    #[test]
    fn sorts_like_the_design() {
        let me = vec!["andrei@firma.ro".to_string()];
        let to_me = [a("andrei@firma.ro")];
        let facts = |to: &[Address], cc: &[Address]| -> (Vec<Address>, Vec<Address>) { (to.to_vec(), cc.to_vec()) };
        let run = |m: &MessageSummary, to: &[Address], cc: &[Address]| {
            let (to, cc) = facts(to, cc);
            classify(m, &Facts { to: &to, cc: &cc, me: &me, now: 0 })
        };
        let budget = msg("ioana@firma.ro", "Q4 budget review — final numbers", "Could you approve by Thursday? Attached are the final numbers");
        assert_eq!(run(&budget, &to_me, &[]), (Bucket::Reply, "Asks you to approve · by Thursday".into()));
        let lunch = msg("dan@firma.ro", "Lunch Thursday?", "New place near the office, 13:00 works for me");
        assert_eq!(run(&lunch, &to_me, &[]).0, Bucket::Reply);
        let news = MessageSummary { is_bulk: true, ..msg("news@shop.ro", "Black Friday", "Can you resist?") };
        assert_eq!(run(&news, &to_me, &[]), (Bucket::Fyi, "Newsletter or mailing list".into()));
        let bot = msg("no-reply@github.com", "Build failed", "Please check");
        assert_eq!(run(&bot, &to_me, &[]).0, Bucket::Fyi);
        let cc = msg("mihai@firma.ro", "Server migration this weekend", "Mail will be read-only Saturday");
        assert_eq!(run(&cc, &[a("all@firma.ro")], &to_me), (Bucket::Fyi, "You're in Cc".into()));
        let ro = msg("ana@firma.ro", "Contract Delta", "Te rog revizuiește clauza 7 până vineri");
        assert_eq!(run(&ro, &to_me, &[]), (Bucket::Reply, "Asks you to review · by Vineri".into()));
        let done = MessageSummary { answered: true, ..budget.clone() };
        assert_eq!(run(&done, &to_me, &[]).0, Bucket::Fyi);
    }

    #[test]
    fn waiting_on_unanswered_questions() {
        let dir = tempfile::tempdir().unwrap();
        let s = Store::open_in_memory(dir.path()).unwrap();
        let me = vec!["andrei@firma.ro".to_string()];
        s.conn
            .execute_batch(
                "INSERT INTO accounts (id, email, display_name, provider, username, imap_host, imap_port, imap_security, smtp_host, smtp_port, smtp_security) VALUES ('a','andrei@firma.ro','','','','',0,'','',0,'');
                 INSERT INTO folders (id, account_id, path, name, role) VALUES (1,'a','INBOX','Inbox','inbox'), (2,'a','Sent','Sent','sent');
                 INSERT INTO messages (account_id, folder_id, uid, thread_id, subject, from_addr, to_json, date, preview) VALUES
                   ('a',2,1,'t1','Trade fair costs','andrei@firma.ro','[{\"name\":\"Radu Popa\",\"email\":\"radu@firma.ro\"}]',1000,'Can you send the invoices?'),
                   ('a',2,2,'t2','Offer','andrei@firma.ro','[{\"name\":\"Ana\",\"email\":\"ana@firma.ro\"}]',1000,'Could you check the offer?'),
                   ('a',1,3,'t2','Re: Offer','ana@firma.ro','[{\"name\":\"\",\"email\":\"andrei@firma.ro\"}]',2000,'Looks good'),
                   ('a',2,4,'t3','Thanks','andrei@firma.ro','[{\"name\":\"Dan\",\"email\":\"dan@firma.ro\"}]',1000,'Thanks for lunch');",
            )
            .unwrap();
        let out = s.triage(&me, 1000 + 2 * 86_400, 100).unwrap();
        let waiting: Vec<_> = out.iter().filter(|t| t.bucket == Bucket::Waiting).collect();
        assert_eq!(waiting.len(), 1, "answered and question-less mails don't wait");
        assert_eq!(waiting[0].why, "You asked Radu · 2 days");
        assert_eq!(waiting[0].waiting_on.as_ref().unwrap().email, "radu@firma.ro");
        assert!(out.iter().any(|t| t.summary.subject == "Re: Offer" && t.bucket != Bucket::Waiting));
    }
}
