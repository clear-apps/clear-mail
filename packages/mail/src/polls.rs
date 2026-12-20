//! Meeting polls by email (REQUIREMENTS M11, "Equivalent" of Outlook's FindTime, no server):
//! the organizer proposes a few times; everyone answers by email; Clear Mail counts the answers and
//! sends the real invitation for the chosen time.
//!
//! - The poll mail carries `X-Clear-Poll: <code>; <start>,<start>…; <minutes>`. Clear Mail recipients see
//!   a card with Yes / If need be / No per time and answer with `X-Clear-Poll-Vote: <code>; 1=yes,2=maybe`.
//! - Every other mail app gets a table with one-click reply links per time ("[Poll CODE] 2=yes") and
//!   a reply template to tick (`[x] 1.`, `[?] 2.`, `[ ] 3.`). Clear Mail reads all three forms.
//! - Optional tentative holds in the organizer's calendar; removed when the poll is closed.
use std::collections::HashMap;

use mail_parser::MessageParser;
use serde::{Deserialize, Serialize};

use crate::calendar::{html_escape, EventInput};
use crate::error::{MailError, Result};
use crate::ical::Attendee;
use crate::model::{Address, OutgoingMessage};
use crate::MailEngine;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Poll {
    pub id: String,
    /// Short code in subjects and headers ("K7Q2MX").
    pub code: String,
    pub account_id: String,
    pub title: String,
    #[serde(default)]
    pub location: String,
    #[serde(default)]
    pub note: String,
    pub minutes: i64,
    /// Proposed start times (unix seconds).
    pub options: Vec<i64>,
    pub invitees: Vec<Address>,
    pub created: i64,
    /// open | scheduled | cancelled
    pub status: String,
    #[serde(default)]
    pub chosen: Option<i64>,
    /// Tentative events holding the proposed times.
    #[serde(default)]
    pub holds: Vec<i64>,
    #[serde(default)]
    pub event_id: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct PollInput {
    pub account_id: String,
    pub title: String,
    #[serde(default)]
    pub location: String,
    #[serde(default)]
    pub note: String,
    pub minutes: i64,
    pub options: Vec<i64>,
    pub invitees: Vec<Address>,
    #[serde(default)]
    pub hold: bool,
}

/// One answer per (person, option): "yes" | "maybe" | "no".
pub type Answers = HashMap<usize, String>;

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Voter {
    pub who: Address,
    /// One entry per option: "yes" | "maybe" | "no" | "" (no answer).
    pub answers: Vec<String>,
    pub at: i64,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PollState {
    pub poll: Poll,
    pub voters: Vec<Voter>,
    /// Per option: (yes, maybe, no).
    pub counts: Vec<(usize, usize, usize)>,
    /// The option most people can make (yes counts 1, if-need-be 0.5), when anyone answered.
    pub best: Option<usize>,
}

/// What a received poll mail asks (for the reading-pane card).
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PollInvite {
    pub code: String,
    pub options: Vec<i64>,
    pub minutes: i64,
    pub organizer: Address,
    /// My earlier answers, if I replied already.
    pub mine: Vec<String>,
    /// Per option: busy in my calendar.
    pub busy: Vec<bool>,
}

const CODE_CHARS: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

fn new_code() -> String {
    let u = uuid::Uuid::new_v4();
    u.as_bytes().iter().take(6).map(|b| CODE_CHARS[*b as usize % CODE_CHARS.len()] as char).collect()
}

pub fn subject_tag(code: &str) -> String {
    format!("[Poll {code}]")
}

fn when(t: i64, minutes: i64) -> String {
    let tz = crate::ical::system_tz();
    use chrono::TimeZone;
    let s = tz.timestamp_opt(t, 0).single();
    let e = tz.timestamp_opt(t + minutes * 60, 0).single();
    match (s, e) {
        (Some(s), Some(e)) => format!("{}–{} (UTC{})", s.format("%a %d %b %Y, %H:%M"), e.format("%H:%M"), s.format("%:z")),
        _ => String::new(),
    }
}

fn header(raw: &[u8], name: &str) -> Option<String> {
    let m = MessageParser::default().parse_headers(raw)?;
    let headers = m.root().headers();
    let h = headers.get(name).or_else(|| crate::legacy::alt(name).and_then(|o| headers.get(o.as_str())))?;
    let v = String::from_utf8_lossy(h.raw_value()).split_whitespace().collect::<Vec<_>>().join(" ");
    (!v.is_empty()).then_some(v)
}

/// `X-Clear-Poll` → (code, options, minutes).
pub fn poll_header(raw: &[u8]) -> Option<(String, Vec<i64>, i64)> {
    let v = header(raw, "X-Clear-Poll")?;
    let mut p = v.split(';').map(str::trim);
    let code = p.next()?.to_string();
    let options: Vec<i64> = p.next()?.split(',').filter_map(|x| x.trim().parse().ok()).collect();
    let minutes = p.next()?.parse().ok()?;
    (!code.is_empty() && !options.is_empty()).then_some((code, options, minutes))
}

fn word(w: &str) -> Option<&'static str> {
    match w.to_ascii_lowercase().as_str() {
        "yes" | "da" | "y" | "ok" => Some("yes"),
        "maybe" | "poate" | "ifneedbe" => Some("maybe"),
        "no" | "nu" | "n" => Some("no"),
        _ => None,
    }
}

/// `1=yes,2=maybe,3=no` (also "1 = da").
fn pairs(s: &str, n: usize) -> Answers {
    let mut out = Answers::new();
    let cleaned = s.replace(' ', "");
    for part in cleaned.split([',', ';', '\n']) {
        let Some((k, v)) = part.split_once('=') else { continue };
        let Ok(i) = k.trim_start_matches(|c: char| !c.is_ascii_digit()).parse::<usize>() else { continue };
        let v: String = v.chars().take_while(|c| c.is_alphabetic()).collect();
        if (1..=n).contains(&i) {
            if let Some(w) = word(&v) {
                out.insert(i - 1, w.into());
            }
        }
    }
    out
}

/// Read one reply: header (Clear Mail), subject links, or the ticked template in the body.
pub fn answers_in(raw: &[u8], code: &str, n: usize) -> Answers {
    if let Some(v) = header(raw, "X-Clear-Poll-Vote") {
        if let Some((c, rest)) = v.split_once(';') {
            if c.trim().eq_ignore_ascii_case(code) {
                return pairs(rest, n);
            }
        }
    }
    let Some(msg) = MessageParser::default().parse(raw) else { return Answers::new() };
    let tag = subject_tag(code).to_ascii_lowercase();
    let subject = msg.subject().unwrap_or_default();
    let mut out = Answers::new();
    if let Some(pos) = subject.to_ascii_lowercase().find(&tag) {
        out.extend(pairs(&subject[pos + tag.len()..], n));
    }
    // The template: "[x] 1. …" yes, "[?] 2. …" if need be, "[ ] 3. …" no (only when something is ticked).
    let body = msg.body_text(0).map(|b| b.to_string()).unwrap_or_default();
    let mut ticks = Answers::new();
    let mut any = false;
    for line in body.lines().map(str::trim).filter(|l| !l.starts_with('>')) {
        let Some(rest) = line.strip_prefix('[') else { continue };
        let Some((mark, after)) = rest.split_once(']') else { continue };
        let num: String = after.trim().chars().take_while(|c| c.is_ascii_digit()).collect();
        let Ok(i) = num.parse::<usize>() else { continue };
        if !(1..=n).contains(&i) {
            continue;
        }
        let v = match mark.trim().to_ascii_lowercase().as_str() {
            "x" | "✓" | "✔" | "v" | "da" | "yes" => "yes",
            "?" | "~" => "maybe",
            _ => "no",
        };
        any |= v != "no";
        ticks.insert(i - 1, v.into());
    }
    if any {
        out.extend(ticks);
    }
    // A plain written answer in the first lines ("1=yes, 3=no").
    out.extend(pairs(&body.lines().filter(|l| !l.trim_start().starts_with('>')).take(10).collect::<Vec<_>>().join("\n"), n).into_iter().filter(|(k, _)| !out.contains_key(k)).collect::<Vec<_>>());
    out
}

/// Votes per person, latest answer per option wins.
pub fn tally(poll: &Poll, replies: &[(Address, i64, Answers)]) -> PollState {
    let n = poll.options.len();
    let mut by: Vec<Voter> = vec![];
    let mut sorted: Vec<&(Address, i64, Answers)> = replies.iter().collect();
    sorted.sort_by_key(|r| r.1);
    for (who, at, a) in sorted {
        if a.is_empty() {
            continue;
        }
        let v = match by.iter_mut().position(|v| v.who.email.eq_ignore_ascii_case(&who.email)) {
            Some(i) => &mut by[i],
            None => {
                by.push(Voter { who: who.clone(), answers: vec![String::new(); n], at: *at });
                by.last_mut().unwrap()
            }
        };
        for (i, x) in a {
            v.answers[*i] = x.clone();
        }
        v.at = *at;
    }
    let counts: Vec<(usize, usize, usize)> = (0..n)
        .map(|i| {
            let c = |w: &str| by.iter().filter(|v| v.answers[i] == w).count();
            (c("yes"), c("maybe"), c("no"))
        })
        .collect();
    let best = (!by.is_empty()).then(|| (0..n).max_by_key(|i| (counts[*i].0 * 2 + counts[*i].1, usize::MAX - *i)).unwrap_or(0));
    PollState { poll: poll.clone(), voters: by, counts, best }
}

fn mailto(to: &str, subject: &str, body: &str) -> String {
    let enc = |s: &str| -> String { s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect() };
    format!("mailto:{to}?subject={}&body={}", enc(subject), enc(body))
}

/// The poll mail: a table with reply links (any mail app) and a template to tick.
pub fn poll_message(p: &Poll, from: &str) -> (String, String, String) {
    let subject = format!("Meeting poll: {} {}", p.title, subject_tag(&p.code));
    let template: String = p.options.iter().enumerate().map(|(i, t)| format!("[ ] {}. {}\n", i + 1, when(*t, p.minutes))).collect();
    let all_body = format!("Mark the times that work for you: [x] = yes, [?] = if need be, [ ] = no.\n\n{template}");
    let btn = |href: &str, label: &str, color: &str| {
        format!(r#"<a href="{}" style="display:inline-block;margin:0 4px 0 0;padding:3px 10px;border:1px solid {color};border-radius:6px;color:{color};text-decoration:none;font-size:12px">{label}</a>"#, html_escape(href))
    };
    let rows: String = p
        .options
        .iter()
        .enumerate()
        .map(|(i, t)| {
            let link = |w: &str| mailto(from, &format!("Re: {subject} {}={w}", i + 1), "");
            format!(
                r#"<tr><td style="padding:6px 12px 6px 0;font-weight:600">{}.</td><td style="padding:6px 16px 6px 0">{}</td><td style="padding:6px 0">{}{}{}</td></tr>"#,
                i + 1,
                html_escape(&when(*t, p.minutes)),
                btn(&link("yes"), "Yes", "#2e7d4f"),
                btn(&link("maybe"), "If need be", "#8a6d1d"),
                btn(&link("no"), "No", "#9b3b3b")
            )
        })
        .collect();
    let html = format!(
        r#"<div style="font:14px sans-serif"><p>{} would like to find a time for <b>{}</b>{}.</p>{}<table style="border-collapse:collapse;margin:8px 0 14px">{rows}</table><p style="font-size:13px">Click an answer for each time (each click sends a short reply), or <a href="{}">reply with all your answers at once</a>.</p><p style="font-size:12px;color:#777">Duration: {} minutes. You'll get a normal calendar invitation once a time is chosen.</p></div>"#,
        html_escape(from),
        html_escape(&p.title),
        if p.location.is_empty() { String::new() } else { format!(" ({})", html_escape(&p.location)) },
        if p.note.is_empty() { String::new() } else { format!("<p>{}</p>", html_escape(&p.note)) },
        html_escape(&mailto(from, &format!("Re: {subject}"), &all_body)),
        p.minutes
    );
    let text = format!(
        "{from} would like to find a time for \"{}\"{}.\n\n{}\nReply and mark the times that work for you: [x] = yes, [?] = if need be, [ ] = no.\n\n{template}\nDuration: {} minutes. You'll get a calendar invitation once a time is chosen.\n",
        p.title,
        if p.location.is_empty() { String::new() } else { format!(" ({})", p.location) },
        if p.note.is_empty() { String::new() } else { format!("{}\n", p.note) },
        p.minutes
    );
    (subject, html, text)
}

fn outgoing(account_id: &str, to: Vec<Address>, subject: String, html: String, text: String, headers: Vec<(String, String)>) -> OutgoingMessage {
    OutgoingMessage {
        account_id: account_id.into(),
        to,
        cc: vec![],
        bcc: vec![],
        subject,
        html,
        text,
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
        extra_headers: headers,
    }
}

impl MailEngine {
    pub fn polls(&self) -> Result<Vec<Poll>> {
        Ok(self.db(|s| s.setting("polls"))?.and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default())
    }

    fn save_polls(&self, polls: &[Poll]) -> Result<()> {
        self.db(|s| s.set_setting("polls", &serde_json::to_string(polls).unwrap_or_default()))
    }

    /// Create a poll, hold the times (optional) and mail it to the invitees.
    pub async fn create_poll(&self, input: PollInput) -> Result<Poll> {
        if input.options.len() < 2 || input.options.len() > 10 {
            return Err(MailError::Other("propose between 2 and 10 times".into()));
        }
        if input.invitees.is_empty() {
            return Err(MailError::Other("add the people to ask".into()));
        }
        let acc = self.db(|s| s.account(&input.account_id))?.ok_or_else(|| MailError::Other("account not found".into()))?;
        let mut options = input.options.clone();
        options.sort_unstable();
        options.dedup();
        let mut p = Poll {
            id: uuid::Uuid::new_v4().to_string(),
            code: new_code(),
            account_id: acc.id.clone(),
            title: input.title.trim().to_string(),
            location: input.location.trim().to_string(),
            note: input.note.trim().to_string(),
            minutes: input.minutes.clamp(5, 24 * 60),
            options,
            invitees: input.invitees.clone(),
            created: crate::store::now(),
            status: "open".into(),
            chosen: None,
            holds: vec![],
            event_id: None,
        };
        if p.title.is_empty() {
            p.title = "Meeting".into();
        }
        if input.hold {
            let cal = self.poll_calendar(&acc.id)?;
            for t in &p.options {
                let hold = EventInput {
                    calendar_id: cal,
                    summary: format!("Hold: {} ({})", p.title, subject_tag(&p.code)),
                    location: p.location.clone(),
                    description: "Proposed in a meeting poll; removed when a time is chosen.".into(),
                    start: *t,
                    end: t + p.minutes * 60,
                    all_day: false,
                    rrule: None,
                    attendees: vec![],
                    alarm_minutes: None,
                    transp: "OPAQUE".into(),
                    class: "PRIVATE".into(),
                    join_url: None,
                    busy_status: Some("TENTATIVE".into()),
                };
                if let Ok(id) = self.save_event(&hold, None, false).await {
                    p.holds.push(id);
                }
            }
        }
        let (subject, html, text) = poll_message(&p, &acc.email);
        let header = format!("{}; {}; {}", p.code, p.options.iter().map(|o| o.to_string()).collect::<Vec<_>>().join(","), p.minutes);
        let msg = outgoing(&acc.id, p.invitees.clone(), subject, html, text, vec![("X-Clear-Poll".into(), header)]);
        self.queue(&msg, crate::store::now())?;
        let mut all = self.polls()?;
        all.push(p.clone());
        self.save_polls(&all)?;
        (self.notify)("polls", &acc.id);
        Ok(p)
    }

    fn poll_calendar(&self, account_id: &str) -> Result<i64> {
        let cals = self.calendars()?;
        cals.iter()
            .find(|c| c.account_id.as_deref() == Some(account_id) && !c.shared && c.permission == "owner")
            .or_else(|| cals.iter().find(|c| c.kind == "local"))
            .map(|c| c.id)
            .ok_or_else(|| MailError::Other("no calendar to hold the times in".into()))
    }

    /// Answers so far (replies found in any folder of the poll's account).
    pub async fn poll_state(&self, id: &str) -> Result<PollState> {
        let p = self.polls()?.into_iter().find(|p| p.id == id).ok_or_else(|| MailError::Other("poll not found".into()))?;
        let me: Vec<String> = self.accounts()?.into_iter().map(|a| a.email.to_lowercase()).collect();
        let like = format!("%{}%", subject_tag(&p.code));
        let ids: Vec<(i64, String, String, i64)> = self.db(|s| {
            let mut st = s.conn.prepare("SELECT id, from_name, from_addr, date FROM messages WHERE account_id=?1 AND subject LIKE ?2")?;
            let rows = st.query_map(rusqlite::params![p.account_id, like], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
            Ok(rows.filter_map(|r| r.ok()).collect())
        })?;
        let mut replies = vec![];
        for (mid, name, email, date) in ids {
            if me.contains(&email.to_lowercase()) {
                continue;
            }
            let Ok(raw) = self.raw(mid).await else { continue };
            replies.push((Address { name, email }, date, answers_in(&raw, &p.code, p.options.len())));
        }
        Ok(tally(&p, &replies))
    }

    /// Close the poll on one time: send the real invitation, remove the holds.
    pub async fn schedule_poll(&self, id: &str, option: usize) -> Result<i64> {
        let mut all = self.polls()?;
        let p = all.iter_mut().find(|p| p.id == id).ok_or_else(|| MailError::Other("poll not found".into()))?;
        let start = *p.options.get(option).ok_or_else(|| MailError::Other("no such time".into()))?;
        for h in std::mem::take(&mut p.holds) {
            let _ = self.delete_event(h, None, false).await;
        }
        let input = EventInput {
            calendar_id: self.poll_calendar(&p.account_id)?,
            summary: p.title.clone(),
            location: p.location.clone(),
            description: p.note.clone(),
            start,
            end: start + p.minutes * 60,
            all_day: false,
            rrule: None,
            attendees: p.invitees.iter().map(|a| Attendee { email: a.email.clone(), name: a.name.clone(), partstat: "NEEDS-ACTION".into(), role: "REQ-PARTICIPANT".into(), cutype: "INDIVIDUAL".into() }).collect(),
            alarm_minutes: Some(15),
            transp: "OPAQUE".into(),
            class: "PUBLIC".into(),
            join_url: None,
            busy_status: None,
        };
        let ev = self.save_event(&input, None, true).await?;
        p.status = "scheduled".into();
        p.chosen = Some(start);
        p.event_id = Some(ev);
        let acc = p.account_id.clone();
        self.save_polls(&all)?;
        (self.notify)("polls", &acc);
        Ok(ev)
    }

    /// Cancel: holds removed, a short note to everyone.
    pub async fn cancel_poll(&self, id: &str, notify: bool) -> Result<()> {
        let mut all = self.polls()?;
        let p = all.iter_mut().find(|p| p.id == id).ok_or_else(|| MailError::Other("poll not found".into()))?;
        for h in std::mem::take(&mut p.holds) {
            let _ = self.delete_event(h, None, false).await;
        }
        p.status = "cancelled".into();
        if notify {
            let text = format!("The meeting poll \"{}\" was cancelled. No need to answer.", p.title);
            let msg = outgoing(&p.account_id, p.invitees.clone(), format!("Cancelled: Meeting poll: {} {}", p.title, subject_tag(&p.code)), format!("<p>{}</p>", html_escape(&text)), text, vec![]);
            self.queue(&msg, crate::store::now())?;
        }
        let acc = p.account_id.clone();
        self.save_polls(&all)?;
        (self.notify)("polls", &acc);
        Ok(())
    }

    /// A received poll mail: the times, my calendar for each, and what I answered.
    pub async fn poll_invite(&self, message_id: i64) -> Result<Option<PollInvite>> {
        let raw = self.raw(message_id).await?;
        let Some((code, options, minutes)) = poll_header(&raw) else { return Ok(None) };
        let m = self.db(|s| s.summary(message_id))?.ok_or_else(|| MailError::Other("message not found".into()))?;
        let busy = options
            .iter()
            .map(|t| {
                self.occurrences(*t, t + minutes * 60)
                    .map(|o| o.iter().any(|x| !x.all_day && x.transp != "TRANSPARENT" && x.status != "CANCELLED" && !x.summary.contains(&subject_tag(&code))))
                    .unwrap_or(false)
            })
            .collect();
        // My answers: my own replies (Sent) carrying the tag.
        let like = format!("%{}%", subject_tag(&code));
        let me: Vec<String> = self.accounts()?.into_iter().map(|a| a.email.to_lowercase()).collect();
        let mine_ids: Vec<(i64, String, i64)> = self.db(|s| {
            let mut st = s.conn.prepare("SELECT id, from_addr, date FROM messages WHERE account_id=?1 AND subject LIKE ?2 ORDER BY date")?;
            let rows = st.query_map(rusqlite::params![m.account_id, like], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            Ok(rows.filter_map(|r| r.ok()).collect())
        })?;
        let mut mine = vec![String::new(); options.len()];
        for (id, _, _) in mine_ids.into_iter().filter(|x| me.contains(&x.1.to_lowercase()) && x.0 != message_id) {
            if let Ok(r) = self.raw(id).await {
                for (i, a) in answers_in(&r, &code, options.len()) {
                    mine[i] = a;
                }
            }
        }
        Ok(Some(PollInvite { code, options, minutes, organizer: m.from, mine, busy }))
    }

    /// Answer a poll from Clear Mail: one reply with the machine-readable header and a readable list.
    pub async fn answer_poll(&self, message_id: i64, answers: Vec<String>) -> Result<i64> {
        let d = self.message(message_id).await?;
        let raw = self.raw(message_id).await?;
        let (code, options, minutes) = poll_header(&raw).ok_or_else(|| MailError::Other("not a meeting poll".into()))?;
        if answers.len() != options.len() {
            return Err(MailError::Other("answer every time".into()));
        }
        let label = |a: &str| match a {
            "yes" => "Yes",
            "maybe" => "If need be",
            _ => "No",
        };
        let pairs: Vec<String> = answers.iter().enumerate().map(|(i, a)| format!("{}={}", i + 1, if a.is_empty() { "no" } else { a })).collect();
        let lines: Vec<String> = options.iter().zip(&answers).enumerate().map(|(i, (t, a))| format!("{}. {} — {}", i + 1, when(*t, minutes), label(a))).collect();
        let subject = if d.summary.subject.contains(&subject_tag(&code)) { format!("Re: {}", d.summary.subject.trim_start_matches("Re: ")) } else { format!("Re: {} {}", d.summary.subject, subject_tag(&code)) };
        let to = d.reply_to.first().cloned().unwrap_or(d.summary.from.clone());
        let mut msg = outgoing(
            &d.summary.account_id,
            vec![to],
            subject,
            format!("<p>My answers:</p><ul>{}</ul>", lines.iter().map(|l| format!("<li>{}</li>", html_escape(l))).collect::<String>()),
            format!("My answers:\n{}\n", lines.join("\n")),
            vec![("X-Clear-Poll-Vote".into(), format!("{code}; {}", pairs.join(",")))],
        );
        msg.in_reply_to = (!d.message_id.is_empty()).then(|| d.message_id.clone());
        msg.references = d.references.iter().cloned().chain((!d.message_id.is_empty()).then(|| d.message_id.clone())).collect();
        msg.reply_to_message = Some(message_id);
        self.queue(&msg, crate::store::now())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn poll() -> Poll {
        Poll {
            id: "p".into(),
            code: "K7Q2MX".into(),
            account_id: "a".into(),
            title: "Buget Q1".into(),
            location: String::new(),
            note: String::new(),
            minutes: 30,
            options: vec![1_800_000_000, 1_800_003_600, 1_800_090_000],
            invitees: vec![],
            created: 0,
            status: "open".into(),
            chosen: None,
            holds: vec![],
            event_id: None,
        }
    }

    fn mail(subject: &str, headers: &str, body: &str) -> Vec<u8> {
        format!("From: Ana <ana@firma.ro>\r\nTo: org@firma.ro\r\nSubject: {subject}\r\n{headers}Content-Type: text/plain; charset=utf-8\r\n\r\n{body}").into_bytes()
    }

    #[test]
    fn reads_every_kind_of_answer() {
        // Clear Mail → header
        let r = mail("Re: Meeting poll: Buget Q1 [Poll K7Q2MX]", "X-Clear-Poll-Vote: K7Q2MX; 1=yes,2=maybe,3=no\r\n", "My answers: …");
        let a = answers_in(&r, "K7Q2MX", 3);
        assert_eq!((a[&0].as_str(), a[&1].as_str(), a[&2].as_str()), ("yes", "maybe", "no"));
        // One-click link from any mail app → subject
        let r = mail("Re: Meeting poll: Buget Q1 [Poll K7Q2MX] 2=yes", "", "");
        assert_eq!(answers_in(&r, "K7Q2MX", 3), HashMap::from([(1, "yes".to_string())]));
        // Template ticked in a reply (quoted original ignored)
        let r = mail("Re: Meeting poll: Buget Q1 [Poll K7Q2MX]", "", "[x] 1. Tue\n[?] 2. Tue\n[ ] 3. Wed\n\n> [x] 3. quoted\n");
        let a = answers_in(&r, "K7Q2MX", 3);
        assert_eq!((a[&0].as_str(), a[&1].as_str(), a[&2].as_str()), ("yes", "maybe", "no"));
        // Untouched template = no answer
        assert!(answers_in(&mail("Re: x [Poll K7Q2MX]", "", "[ ] 1. a\n[ ] 2. b\n"), "K7Q2MX", 3).is_empty());
        // Romanian written answer
        let a = answers_in(&mail("Re: x [Poll K7Q2MX]", "", "1 = da, 3 = nu\nMulțumesc"), "K7Q2MX", 3);
        assert_eq!((a[&0].as_str(), a[&2].as_str()), ("yes", "no"));
        // Another poll's code is ignored
        assert!(answers_in(&mail("Re: x [Poll ZZZZZZ] 1=yes", "", ""), "K7Q2MX", 3).is_empty());
    }

    #[test]
    fn tally_keeps_the_latest_answer_per_option() {
        let ana = Address { name: "Ana".into(), email: "ana@firma.ro".into() };
        let radu = Address { name: "Radu".into(), email: "radu@firma.ro".into() };
        let ans = |v: &[(usize, &str)]| v.iter().map(|(i, s)| (*i, s.to_string())).collect::<Answers>();
        let s = tally(
            &poll(),
            &[
                (ana.clone(), 10, ans(&[(0, "yes"), (1, "no")])),
                (ana.clone(), 20, ans(&[(1, "yes")])), // changed her mind on time 2
                (radu.clone(), 15, ans(&[(0, "maybe"), (1, "yes"), (2, "no")])),
            ],
        );
        assert_eq!(s.voters.len(), 2);
        assert_eq!(s.voters[0].answers, ["yes", "yes", ""]);
        assert_eq!(s.counts, [(1, 1, 0), (2, 0, 0), (0, 0, 1)]);
        assert_eq!(s.best, Some(1));
    }

    #[test]
    fn poll_mail_works_without_clear() {
        let (subject, html, text) = poll_message(&poll(), "org@firma.ro");
        assert_eq!(subject, "Meeting poll: Buget Q1 [Poll K7Q2MX]");
        assert!(html.contains("mailto:org@firma.ro?subject=Re%3A%20Meeting%20poll%3A%20Buget%20Q1%20%5BPoll%20K7Q2MX%5D%202%3Dyes"));
        assert!(text.contains("[ ] 3. "));
        let raw = format!("From: org@firma.ro\r\nX-Clear-Poll: K7Q2MX; 1800000000,1800003600; 30\r\nSubject: s\r\n\r\nx").into_bytes();
        assert_eq!(poll_header(&raw), Some(("K7Q2MX".into(), vec![1_800_000_000, 1_800_003_600], 30)));
    }
}
