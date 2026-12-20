//! Voting buttons and message recall (REQUIREMENTS M15, "Equivalent": works between Clear Mail users,
//! degrades gracefully elsewhere).
//!
//! Voting: the choices travel in `X-Clear-Voting`. Clear Mail shows buttons; every other mail app sees
//! reply links in the body. A vote is a reply whose subject starts with "<Choice>:", which is also
//! what Outlook sends, so votes from Outlook users are counted too.
//!
//! Recall: a message with `X-Clear-Recall: <Message-ID>` sent to the same recipients. Clear Mail removes
//! the original only if it is still unread, comes from the same sender, and the recall request
//! passed DKIM at the receiving server (so nobody can forge recalls to delete other people's mail).
use mail_parser::MessageParser;
use rusqlite::params;
use serde::Serialize;

use crate::error::{MailError, Result};
use crate::model::{Address, OutgoingMessage};
use crate::{calendar::html_escape, MailEngine};

/// Header value: choices separated by ";" (no separators or line breaks inside a choice).
pub fn header_value(choices: &[String]) -> String {
    choices.iter().map(|c| clean(c)).filter(|c| !c.is_empty()).collect::<Vec<_>>().join(";")
}

fn clean(c: &str) -> String {
    c.chars().filter(|ch| *ch != ';' && *ch != ':' && !ch.is_control()).collect::<String>().trim().chars().take(40).collect()
}

fn header(raw: &[u8], name: &str) -> Option<String> {
    let m = MessageParser::default().parse_headers(raw)?;
    let headers = m.root().headers();
    let h = headers.get(name).or_else(|| crate::legacy::alt(name).and_then(|o| headers.get(o.as_str())))?;
    let v = String::from_utf8_lossy(h.raw_value()).split_whitespace().collect::<Vec<_>>().join(" ");
    (!v.is_empty()).then_some(v)
}

pub fn choices_in(raw: &[u8]) -> Vec<String> {
    header(raw, "X-Clear-Voting").map(|v| v.split(';').map(clean).filter(|c| !c.is_empty()).collect()).unwrap_or_default()
}

pub fn recall_target(raw: &[u8]) -> Option<String> {
    header(raw, "X-Clear-Recall").map(|v| normalize_id(&v))
}

fn normalize_id(id: &str) -> String {
    let id = id.trim();
    if id.starts_with('<') { id.to_string() } else { format!("<{id}>") }
}

fn mailto(to: &str, subject: &str) -> String {
    let enc: String = subject
        .bytes()
        .map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") })
        .collect();
    format!("mailto:{to}?subject={enc}")
}

/// The message as sent: for voting, a footer with reply links any mail app can use.
pub fn with_footer(msg: &OutgoingMessage, from_email: &str) -> OutgoingMessage {
    let mut m = msg.clone();
    if m.voting.is_empty() {
        return m;
    }
    let choices: Vec<String> = m.voting.iter().map(|c| clean(c)).filter(|c| !c.is_empty()).collect();
    let links: Vec<String> = choices
        .iter()
        .map(|c| format!(r#"<a href="{}" style="display:inline-block;margin:0 6px 6px 0;padding:4px 12px;border:1px solid #796cbf;border-radius:6px;color:#5d5294;text-decoration:none">{}</a>"#, html_escape(&mailto(from_email, &format!("{c}: {}", m.subject))), html_escape(c)))
        .collect();
    m.html.push_str(&format!(
        r#"<div style="margin-top:16px;padding:10px 12px;border-top:1px solid #ddd;font:13px sans-serif"><div style="margin-bottom:6px">Vote by replying:</div>{}</div>"#,
        links.join("")
    ));
    m.text.push_str(&format!("\n\n---\nVote by replying with one of these as the start of the subject: {}\n", choices.join(" / ")));
    m
}

/// "Approve: Budget" → Some("Approve") when "Approve" is one of the choices (case-insensitive).
pub fn vote_in_subject(subject: &str, choices: &[String]) -> Option<String> {
    let (head, _) = subject.split_once(':')?;
    let head = head.trim();
    choices.iter().find(|c| c.eq_ignore_ascii_case(head)).cloned()
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct VoteCount {
    pub choice: String,
    pub voters: Vec<Address>,
}

/// Voting state of a message, for the reading pane.
#[derive(Debug, Clone, Serialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct VotingInfo {
    pub choices: Vec<String>,
    /// I sent it: the tally of replies so far (latest vote per person).
    pub mine: bool,
    pub tally: Vec<VoteCount>,
    /// I received it: what I voted, if I did.
    pub my_vote: Option<String>,
}

/// Recall request state, for the reading pane.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RecallInfo {
    /// removed | already-read | not-found | not-verified
    pub status: String,
    pub subject: String,
}

/// Count votes: replies (subject "<Choice>: …") from each person, latest wins.
pub fn tally(choices: &[String], replies: &[(String, Address, i64)]) -> Vec<VoteCount> {
    let mut latest: Vec<(String, Address, i64)> = vec![];
    for (subject, from, date) in replies {
        let Some(choice) = vote_in_subject(subject, choices) else { continue };
        match latest.iter_mut().find(|l| l.1.email.eq_ignore_ascii_case(&from.email)) {
            Some(l) if *date >= l.2 => *l = (choice, from.clone(), *date),
            Some(_) => {}
            None => latest.push((choice, from.clone(), *date)),
        }
    }
    choices.iter().map(|c| VoteCount { choice: c.clone(), voters: latest.iter().filter(|l| &l.0 == c).map(|l| l.1.clone()).collect() }).collect()
}

impl MailEngine {
    fn my_addresses(&self) -> Vec<String> {
        self.accounts().unwrap_or_default().into_iter().map(|a| a.email.to_lowercase()).collect()
    }

    /// Replies in the conversation: (subject, sender, date).
    fn thread_replies(&self, account_id: &str, thread_id: &str) -> Result<Vec<(String, Address, i64)>> {
        self.db(|s| {
            let mut st = s.conn.prepare("SELECT subject, from_name, from_addr, date FROM messages WHERE account_id=?1 AND thread_id=?2")?;
            let rows = st.query_map(params![account_id, thread_id], |r| Ok((r.get(0)?, Address { name: r.get(1)? , email: r.get(2)? }, r.get(3)?)))?;
            Ok(rows.filter_map(|r| r.ok()).collect())
        })
    }

    pub async fn voting_info(&self, id: i64) -> Result<Option<VotingInfo>> {
        let raw = self.raw(id).await?;
        let choices = choices_in(&raw);
        if choices.is_empty() {
            return Ok(None);
        }
        let m = self.db(|s| s.summary(id))?.ok_or_else(|| MailError::Other("message not found".into()))?;
        let me = self.my_addresses();
        let mine = me.contains(&m.from.email.to_lowercase());
        let replies = self.thread_replies(&m.account_id, &m.thread_id)?;
        let (theirs, own): (Vec<_>, Vec<_>) = replies.into_iter().partition(|r| !me.contains(&r.1.email.to_lowercase()));
        Ok(Some(VotingInfo {
            mine,
            tally: if mine { tally(&choices, &theirs) } else { vec![] },
            my_vote: if mine { None } else { own.iter().max_by_key(|r| r.2).and_then(|r| vote_in_subject(&r.0, &choices)) },
            choices,
        }))
    }

    /// Vote: a reply to the sender with subject "<Choice>: <subject>", sent now through the outbox.
    pub async fn vote(&self, id: i64, choice: &str) -> Result<i64> {
        let detail = self.message(id).await?;
        let raw = self.raw(id).await?;
        let choices = choices_in(&raw);
        let choice = choices.iter().find(|c| c.eq_ignore_ascii_case(choice)).cloned().ok_or_else(|| MailError::Other("not one of the voting choices".into()))?;
        let to = detail.reply_to.first().cloned().unwrap_or(detail.summary.from.clone());
        let mut refs = detail.references.clone();
        if !detail.message_id.is_empty() {
            refs.push(detail.message_id.clone());
        }
        let msg = OutgoingMessage {
            account_id: detail.summary.account_id.clone(),
            to: vec![to],
            cc: vec![],
            bcc: vec![],
            subject: format!("{choice}: {}", detail.summary.subject),
            html: format!("<p>Vote: <b>{}</b></p>", html_escape(&choice)),
            text: format!("Vote: {choice}"),
            in_reply_to: (!detail.message_id.is_empty()).then(|| detail.message_id.clone()),
            references: refs,
            attachments: vec![],
            high_importance: false,
            read_receipt: false,
            reply_to_message: Some(id),
            draft_id: None,
            ics: None,
            security: None,
            voting: vec![],
            recall_of: None,
            extra_headers: vec![],
        };
        self.queue(&msg, crate::store::now())
    }

    /// Recall a message I sent: a recall request to the same recipients (Clear Mail users act on it).
    pub async fn recall(&self, id: i64) -> Result<i64> {
        let d = self.message(id).await?;
        if d.message_id.is_empty() {
            return Err(MailError::Other("this message has no Message-ID and can't be recalled".into()));
        }
        if !self.my_addresses().contains(&d.summary.from.email.to_lowercase()) {
            return Err(MailError::Other("only messages you sent can be recalled".into()));
        }
        let msg = OutgoingMessage {
            account_id: d.summary.account_id.clone(),
            to: d.to.clone(),
            cc: d.cc.clone(),
            bcc: vec![],
            subject: format!("Recall: {}", d.summary.subject),
            html: format!(
                "<p>{} would like to recall the message \"{}\".</p><p>Clear Mail removes it automatically if you haven't read it yet. In other mail apps, please delete it.</p>",
                html_escape(&d.summary.from.name.clone().max(d.summary.from.email.clone())),
                html_escape(&d.summary.subject)
            ),
            text: format!("{} would like to recall the message \"{}\". Clear Mail removes it automatically if you haven't read it yet; in other mail apps, please delete it.", d.summary.from.email, d.summary.subject),
            in_reply_to: Some(d.message_id.clone()),
            references: vec![d.message_id.clone()],
            attachments: vec![],
            high_importance: true,
            read_receipt: false,
            reply_to_message: None,
            draft_id: None,
            ics: None,
            security: None,
            voting: vec![],
            recall_of: Some(d.message_id.clone()),
            extra_headers: vec![],
        };
        self.queue(&msg, crate::store::now())
    }

    /// Find the recalled original in this account: same Message-ID, same sender.
    fn recalled_original(&self, account_id: &str, target: &str, sender: &str) -> Result<Option<(i64, bool, String)>> {
        self.db(|s| {
            let mut st = s.conn.prepare(
                "SELECT m.id, m.seen, f.role FROM messages m JOIN folders f ON f.id=m.folder_id WHERE m.account_id=?1 AND m.message_id=?2 AND lower(m.from_addr)=?3",
            )?;
            let mut rows = st.query_map(params![account_id, target, sender.to_lowercase()], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)? != 0, r.get::<_, String>(2)?)))?;
            Ok(rows.next().transpose()?)
        })
    }

    /// New Inbox mail: act on recall requests (unread originals from a DKIM-verified sender are removed).
    pub(crate) async fn handle_recalls(&self, account_id: &str, ids: &[i64]) {
        for &id in ids {
            let Ok(raw) = self.raw(id).await else { continue };
            let Some(target) = recall_target(&raw) else { continue };
            if !crate::parse::auth_results(&raw).is_some_and(|a| a.dkim == "pass") {
                continue; // can't prove who asked: leave everything as it is
            }
            let Ok(Some(m)) = self.db(|s| s.summary(id)) else { continue };
            if let Ok(Some((orig, seen, role))) = self.recalled_original(account_id, &target, &m.from.email) {
                if !seen && role != "trash" {
                    let _ = self.move_messages(&[orig], Some("trash"), None).await;
                }
            }
        }
    }

    /// Reading pane: what happened to a recall request.
    pub async fn recall_info(&self, id: i64) -> Result<Option<RecallInfo>> {
        let raw = self.raw(id).await?;
        let Some(target) = recall_target(&raw) else { return Ok(None) };
        let m = self.db(|s| s.summary(id))?.ok_or_else(|| MailError::Other("message not found".into()))?;
        let subject = m.subject.trim_start_matches("Recall:").trim().to_string();
        let verified = crate::parse::auth_results(&raw).is_some_and(|a| a.dkim == "pass");
        let status = if !verified {
            "not-verified"
        } else {
            match self.recalled_original(&m.account_id, &target, &m.from.email)? {
                Some((_, _, role)) if role == "trash" => "removed",
                Some((_, true, _)) => "already-read",
                Some(_) => "already-read",
                None => "not-found",
            }
        };
        Ok(Some(RecallInfo { status: status.into(), subject }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(voting: &[&str]) -> OutgoingMessage {
        OutgoingMessage {
            account_id: "a".into(),
            to: vec![Address { name: "".into(), email: "ioana@firma.ro".into() }],
            cc: vec![],
            bcc: vec![],
            subject: "Buget Q4".into(),
            html: "<p>Aprobăm?</p>".into(),
            text: "Aprobăm?".into(),
            in_reply_to: None,
            references: vec![],
            attachments: vec![],
            high_importance: false,
            read_receipt: false,
            reply_to_message: None,
            draft_id: None,
            ics: None,
            security: None,
            voting: voting.iter().map(|s| s.to_string()).collect(),
            recall_of: None,
            extra_headers: vec![],
        }
    }

    #[test]
    fn voting_header_footer_and_parse() {
        let m = with_footer(&msg(&["Aprob", "Resping;x", " Poate "]), "andrei@firma.ro");
        assert!(m.html.contains("mailto:andrei@firma.ro?subject=Aprob%3A%20Buget%20Q4"), "{}", m.html);
        assert!(m.text.contains("Aprob / Respingx / Poate"));
        let from = Address { name: "Andrei".into(), email: "andrei@firma.ro".into() };
        let raw = crate::smtp::build(&from, &m).unwrap().formatted();
        assert_eq!(choices_in(&raw), vec!["Aprob", "Respingx", "Poate"]);
        assert_eq!(recall_target(&raw), None);
        let mut r = msg(&[]);
        r.recall_of = Some("<abc@firma.ro>".into());
        let raw = crate::smtp::build(&from, &r).unwrap().formatted();
        assert_eq!(recall_target(&raw).as_deref(), Some("<abc@firma.ro>"));
    }

    #[test]
    fn votes_are_tallied_latest_wins() {
        let ch: Vec<String> = vec!["Approve".into(), "Reject".into()];
        let a = |e: &str| Address { name: String::new(), email: e.into() };
        let replies = vec![
            ("Approve: Budget".to_string(), a("ioana@firma.ro"), 10),
            ("approve: Budget".to_string(), a("radu@firma.ro"), 11),
            ("Reject: Budget".to_string(), a("IOANA@firma.ro"), 20), // changed her mind
            ("Re: Budget".to_string(), a("mihai@firma.ro"), 12),       // not a vote
        ];
        let t = tally(&ch, &replies);
        assert_eq!(t[0].voters.iter().map(|v| v.email.as_str()).collect::<Vec<_>>(), vec!["radu@firma.ro"]);
        assert_eq!(t[1].voters.len(), 1);
        assert_eq!(vote_in_subject("Reject: x", &ch).as_deref(), Some("Reject"));
        assert_eq!(vote_in_subject("RE: x", &ch), None);
    }
}
