//! Optional Microsoft 365 / Outlook.com connector through Microsoft Graph (CLAUDE.md rule 1: one
//! connector among others; with it removed every feature still works through IMAP/SMTP, CalDAV,
//! Sieve or locally).
//!
//! Mail keeps going over IMAP/SMTP with the Outlook token. Graph carries what Exchange Online
//! doesn't offer over open protocols:
//! - **calendars** (own and shared with me): two-way sync, series with their changed and removed
//!   occurrences, answering invitations on the server (Exchange sends the replies, invitations and
//!   cancellations itself);
//! - **inbox rules** (`messageRules`): two-way sync with Clear Mail's rules, like Sieve and Gmail;
//! - **automatic replies** (`mailboxSettings`): inside / outside the organisation, scheduled.
//!
//! The same Microsoft sign-in covers both resources: the consent asks for Outlook and Graph
//! scopes, and the refresh token gets a Graph access token on demand (`oauth::refresh_scoped`).
use std::collections::{HashMap, HashSet};
use std::time::Duration;

use chrono::{DateTime, Datelike, NaiveDate, NaiveDateTime, TimeZone, Timelike, Utc};
use chrono_tz::Tz;
use reqwest::Method;
use serde_json::{json, Value};

use crate::calstore::{CalendarInfo, StoredEvent};
use crate::error::{MailError, Result};
use crate::ical::{self, Attendee, Event};
use crate::imap::{decode_utf7, encode_utf7};
use crate::oauth::{self, Tokens};
use crate::rules::{split_values, Action, Condition, Rule};
use crate::store::now;
use crate::{secrets, MailEngine};

const API: &str = "https://graph.microsoft.com/v1.0";

/// Event fields Clear Mail reads.
const SELECT: &str = "$select=id,iCalUId,changeKey,subject,body,start,end,isAllDay,location,recurrence,organizer,attendees,showAs,sensitivity,isCancelled,isReminderOn,reminderMinutesBeforeStart,onlineMeeting,onlineMeetingProvider,type,seriesMasterId,originalStart,originalStartTimeZone";

fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn iso(t: i64) -> String {
    Utc.timestamp_opt(t, 0).single().unwrap_or_default().format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

pub(crate) fn is_not_found(e: &MailError) -> bool {
    e.to_string().contains("Microsoft 365: not found")
}

// ── HTTP ────────────────────────────────────────────────────────────────────

pub(crate) struct Graph {
    http: reqwest::Client,
    token: String,
    base: String,
}

impl Graph {
    fn url(&self, path: &str) -> String {
        if path.starts_with("http://") || path.starts_with("https://") {
            path.to_string()
        } else {
            format!("{}{}", self.base, path)
        }
    }

    pub(crate) async fn call(&self, method: Method, path: &str, body: Option<Value>) -> Result<Value> {
        for attempt in 0..3 {
            let mut req = self
                .http
                .request(method.clone(), self.url(path))
                .bearer_auth(&self.token)
                // Times in UTC and bodies as plain text, whatever the mailbox's settings are.
                .header("Prefer", "outlook.timezone=\"UTC\", outlook.body-content-type=\"text\"");
            if let Some(b) = &body {
                req = req.header(reqwest::header::CONTENT_TYPE, "application/json").body(serde_json::to_vec(b).unwrap_or_default());
            }
            let resp = req.send().await.map_err(|e| MailError::Net(format!("Microsoft 365: {e}")))?;
            let status = resp.status().as_u16();
            let retry = resp.headers().get("Retry-After").and_then(|v| v.to_str().ok()).and_then(|v| v.trim().parse::<u64>().ok());
            let text = resp.text().await.unwrap_or_default();
            if (status == 429 || status == 503) && attempt < 2 {
                tokio::time::sleep(Duration::from_secs(retry.unwrap_or(2).clamp(1, 30))).await;
                continue;
            }
            if !(200..300).contains(&status) {
                let msg = serde_json::from_str::<Value>(&text).ok().and_then(|v| v["error"]["message"].as_str().map(String::from)).unwrap_or(text);
                return Err(MailError::Other(match status {
                    401 | 403 => format!("Microsoft 365 refused access ({msg}); sign in to Microsoft again in Settings › Accounts"),
                    404 => format!("Microsoft 365: not found ({msg})"),
                    _ => format!("Microsoft 365: {msg}"),
                }));
            }
            return if text.trim().is_empty() { Ok(Value::Null) } else { serde_json::from_str(&text).map_err(|e| MailError::Other(format!("Microsoft 365: {e}"))) };
        }
        Err(MailError::Net("Microsoft 365 is busy; Clear Mail tries again at the next sync".into()))
    }

    /// Every item of a collection (follows `@odata.nextLink`).
    pub(crate) async fn list(&self, path: &str) -> Result<Vec<Value>> {
        let mut out = vec![];
        let mut next = Some(path.to_string());
        while let Some(p) = next.take() {
            let v = self.call(Method::GET, &p, None).await?;
            if let Some(items) = v["value"].as_array() {
                out.extend(items.iter().cloned());
            }
            next = v["@odata.nextLink"].as_str().map(String::from);
            if out.len() > 100_000 {
                break;
            }
        }
        Ok(out)
    }
}

impl MailEngine {
    /// Signed in with Microsoft (not an app password): the Graph connector can be used.
    pub fn is_microsoft(&self, account_id: &str) -> bool {
        secrets::get_password(account_id).ok().and_then(|s| serde_json::from_str::<Tokens>(&s).ok()).is_some_and(|t| t.provider == "microsoft")
    }

    fn graph_base(&self) -> String {
        #[cfg(test)]
        if let Ok(Some(b)) = self.setting("graph-test-base") {
            return b;
        }
        API.to_string()
    }

    /// A Graph client with a fresh access token for this account.
    pub(crate) async fn graph(&self, account_id: &str) -> Result<Graph> {
        let http = crate::tls::http_client(Duration::from_secs(60));
        let base = self.graph_base();
        let key = format!("{account_id}#graph");
        if let Some(t) = secrets::get_password(&key).ok().and_then(|s| serde_json::from_str::<Tokens>(&s).ok()) {
            if t.expires_at > now() {
                return Ok(Graph { http, token: t.access_token, base });
            }
        }
        let stored: Tokens = secrets::get_password(account_id)
            .ok()
            .and_then(|s| serde_json::from_str::<Tokens>(&s).ok())
            .filter(|t| t.provider == "microsoft")
            .ok_or_else(|| MailError::Other("Microsoft 365 features need Microsoft sign-in (not an app password)".into()))?;
        let client = self.oauth_client("microsoft")?;
        let fresh = oauth::refresh_scoped(&stored, &client, Some(oauth::MS_GRAPH_SCOPE))
            .await
            .map_err(|e| MailError::Other(format!("sign in to Microsoft again in Settings › Accounts so Clear Mail may use the Microsoft 365 calendar and rules ({e})")))?;
        // Microsoft may rotate the refresh token: keep the newest one for the mail token too.
        if !fresh.refresh_token.is_empty() && fresh.refresh_token != stored.refresh_token {
            let mut s = stored.clone();
            s.refresh_token = fresh.refresh_token.clone();
            secrets::set_password(account_id, &serde_json::to_string(&s).unwrap_or_default())?;
        }
        secrets::set_password(&key, &serde_json::to_string(&fresh).unwrap_or_default())?;
        Ok(Graph { http, token: fresh.access_token, base })
    }
}

// ── events: Graph JSON ↔ iCalendar model ───────────────────────────────────

fn naive_of(v: &Value) -> Option<NaiveDateTime> {
    let s = v["dateTime"].as_str()?;
    let s = s.split('.').next()?.trim_end_matches('Z');
    NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S").ok()
}

/// `{dateTime, timeZone}` → unix seconds.
fn parse_dt(v: &Value) -> Option<i64> {
    let naive = naive_of(v)?;
    let zone = v["timeZone"].as_str().unwrap_or("UTC");
    if zone.is_empty() || zone.eq_ignore_ascii_case("UTC") || zone.eq_ignore_ascii_case("tzone://Microsoft/Utc") {
        return Some(Utc.from_utc_datetime(&naive).timestamp());
    }
    let tz = ical::resolve_tz(zone).unwrap_or(Tz::UTC);
    tz.from_local_datetime(&naive).earliest().map(|d| d.timestamp())
}

/// The calendar date of an all-day time, as Clear Mail stores it (UTC midnight of that date). Graph
/// gives all-day times as midnight in the event's zone, or converted to UTC (then shifted).
fn all_day_date(t: i64, naive_midnight: bool, zone: Option<&str>) -> i64 {
    let utc = Utc.timestamp_opt(t, 0).single().unwrap_or_default();
    let date = if naive_midnight {
        utc.date_naive()
    } else {
        let local = utc.with_timezone(&zone.and_then(ical::resolve_tz).unwrap_or(Tz::UTC));
        if local.hour() >= 12 {
            local.date_naive().succ_opt().unwrap_or(local.date_naive())
        } else {
            local.date_naive()
        }
    };
    Utc.from_utc_datetime(&date.and_hms_opt(0, 0, 0).unwrap_or_default()).timestamp()
}

fn when(v: &Value, all_day: bool, zone: Option<&str>) -> Option<i64> {
    let t = parse_dt(v)?;
    if !all_day {
        return Some(t);
    }
    let midnight = naive_of(v).is_some_and(|n| n.hour() == 0 && n.minute() == 0) && v["timeZone"].as_str().is_none_or(|z| z.eq_ignore_ascii_case("UTC"));
    Some(all_day_date(if midnight { t } else { t }, midnight, zone))
}

/// The occurrence an instance stands for (its original start), in Clear Mail's convention.
fn original_start(v: &Value, all_day: bool, zone: Option<&str>) -> Option<i64> {
    let s = v["originalStart"].as_str()?;
    let t = DateTime::parse_from_rfc3339(s).ok()?.timestamp();
    Some(if all_day { all_day_date(t, false, zone) } else { t })
}

const DAYS: [(&str, &str); 7] = [("sunday", "SU"), ("monday", "MO"), ("tuesday", "TU"), ("wednesday", "WE"), ("thursday", "TH"), ("friday", "FR"), ("saturday", "SA")];

fn day_code(d: &str) -> Option<&'static str> {
    DAYS.iter().find(|(n, _)| n.eq_ignore_ascii_case(d)).map(|(_, c)| *c)
}

fn day_name(c: &str) -> Option<&'static str> {
    DAYS.iter().find(|(_, x)| x.eq_ignore_ascii_case(c)).map(|(n, _)| *n)
}

/// Graph `patternedRecurrence` → RRULE.
pub fn rrule_of(rec: &Value) -> Option<String> {
    let p = &rec["pattern"];
    let r = &rec["range"];
    let interval = p["interval"].as_i64().unwrap_or(1).max(1);
    let byday = || -> Option<String> {
        let d: Vec<&str> = p["daysOfWeek"].as_array()?.iter().filter_map(|d| day_code(d.as_str()?)).collect();
        (!d.is_empty()).then(|| d.join(","))
    };
    let setpos = match p["index"].as_str() {
        Some("second") => 2,
        Some("third") => 3,
        Some("fourth") => 4,
        Some("last") => -1,
        _ => 1,
    };
    let mut parts: Vec<String> = match p["type"].as_str()? {
        "daily" => vec!["FREQ=DAILY".into()],
        "weekly" => {
            let mut v = vec!["FREQ=WEEKLY".to_string()];
            if let Some(d) = byday() {
                v.push(format!("BYDAY={d}"));
            }
            if interval > 1 {
                if let Some(f) = p["firstDayOfWeek"].as_str().and_then(day_code) {
                    v.push(format!("WKST={f}"));
                }
            }
            v
        }
        "absoluteMonthly" => vec!["FREQ=MONTHLY".into(), format!("BYMONTHDAY={}", p["dayOfMonth"].as_i64()?)],
        "relativeMonthly" => vec!["FREQ=MONTHLY".into(), format!("BYDAY={}", byday()?), format!("BYSETPOS={setpos}")],
        "absoluteYearly" => vec!["FREQ=YEARLY".into(), format!("BYMONTH={}", p["month"].as_i64()?), format!("BYMONTHDAY={}", p["dayOfMonth"].as_i64()?)],
        "relativeYearly" => vec!["FREQ=YEARLY".into(), format!("BYMONTH={}", p["month"].as_i64()?), format!("BYDAY={}", byday()?), format!("BYSETPOS={setpos}")],
        _ => return None,
    };
    if interval > 1 {
        parts.push(format!("INTERVAL={interval}"));
    }
    match r["type"].as_str() {
        Some("endDate") => {
            let d = NaiveDate::parse_from_str(r["endDate"].as_str()?, "%Y-%m-%d").ok()?;
            parts.push(format!("UNTIL={}T235959Z", d.format("%Y%m%d")));
        }
        Some("numbered") => parts.push(format!("COUNT={}", r["numberOfOccurrences"].as_i64()?)),
        _ => {}
    }
    Some(parts.join(";"))
}

/// RRULE → Graph `patternedRecurrence` (start = the series' first start).
pub fn recurrence_of(rrule: &str, start: i64, tz: Tz, all_day: bool) -> Option<Value> {
    let kv: HashMap<String, String> = rrule.split(';').filter_map(|p| p.split_once('=')).map(|(k, v)| (k.trim().to_ascii_uppercase(), v.trim().to_string())).collect();
    let utc = Utc.timestamp_opt(start, 0).single()?;
    let local = if all_day { utc.naive_utc() } else { utc.with_timezone(&tz).naive_local() };
    let interval = kv.get("INTERVAL").and_then(|v| v.parse::<i64>().ok()).unwrap_or(1).max(1);
    // BYDAY items may carry an ordinal ("2MO", "-1FR").
    let mut ordinal: Option<i64> = None;
    let days: Vec<&str> = kv
        .get("BYDAY")
        .map(|v| {
            v.split(',')
                .filter_map(|d| {
                    let code = d.trim_start_matches(|c: char| c == '+' || c == '-' || c.is_ascii_digit());
                    let n = &d[..d.len() - code.len()];
                    if !n.is_empty() {
                        ordinal = n.parse().ok();
                    }
                    day_name(code)
                })
                .collect()
        })
        .unwrap_or_default();
    let index = match kv.get("BYSETPOS").and_then(|v| v.parse::<i64>().ok()).or(ordinal).unwrap_or(1) {
        2 => "second",
        3 => "third",
        4 => "fourth",
        n if n < 0 => "last",
        _ => "first",
    };
    let weekday = DAYS[local.weekday().num_days_from_sunday() as usize].0;
    let month = kv.get("BYMONTH").and_then(|v| v.parse::<i64>().ok()).unwrap_or(local.month() as i64);
    let day_of_month = kv.get("BYMONTHDAY").and_then(|v| v.parse::<i64>().ok()).unwrap_or(local.day() as i64);
    let pattern = match kv.get("FREQ")?.as_str() {
        "DAILY" => json!({"type": "daily", "interval": interval}),
        "WEEKLY" => json!({
            "type": "weekly", "interval": interval,
            "daysOfWeek": if days.is_empty() { vec![weekday] } else { days.clone() },
            "firstDayOfWeek": kv.get("WKST").and_then(|w| day_name(w)).unwrap_or("sunday"),
        }),
        "MONTHLY" if !days.is_empty() => json!({"type": "relativeMonthly", "interval": interval, "daysOfWeek": days, "index": index}),
        "MONTHLY" => json!({"type": "absoluteMonthly", "interval": interval, "dayOfMonth": day_of_month}),
        "YEARLY" if !days.is_empty() => json!({"type": "relativeYearly", "interval": interval, "month": month, "daysOfWeek": days, "index": index}),
        "YEARLY" => json!({"type": "absoluteYearly", "interval": interval, "month": month, "dayOfMonth": day_of_month}),
        _ => return None,
    };
    let start_date = local.date().format("%Y-%m-%d").to_string();
    let zone = if all_day { "UTC" } else { ical::windows_tz_name(tz.name()).unwrap_or("UTC") };
    let range = if let Some(u) = kv.get("UNTIL") {
        let d = if u.len() >= 15 {
            let t = NaiveDateTime::parse_from_str(u.trim_end_matches('Z'), "%Y%m%dT%H%M%S").ok()?;
            // "End of that day" (as Clear Mail and Outlook write it) names the date itself.
            if all_day || u.ends_with("T235959Z") { t.date() } else { Utc.from_utc_datetime(&t).with_timezone(&tz).date_naive() }
        } else {
            NaiveDate::parse_from_str(u, "%Y%m%d").ok()?
        };
        json!({"type": "endDate", "startDate": start_date, "endDate": d.format("%Y-%m-%d").to_string(), "recurrenceTimeZone": zone})
    } else if let Some(n) = kv.get("COUNT").and_then(|v| v.parse::<i64>().ok()) {
        json!({"type": "numbered", "startDate": start_date, "numberOfOccurrences": n, "recurrenceTimeZone": zone})
    } else {
        json!({"type": "noEnd", "startDate": start_date, "recurrenceTimeZone": zone})
    };
    Some(json!({"pattern": pattern, "range": range}))
}

fn person(v: &Value) -> (String, String) {
    (v["emailAddress"]["address"].as_str().unwrap_or("").to_string(), v["emailAddress"]["name"].as_str().unwrap_or("").to_string())
}

/// A Graph event → Clear Mail's event (iCalendar model).
pub fn event_from_graph(v: &Value) -> Event {
    let zone = v["originalStartTimeZone"].as_str();
    let all_day = v["isAllDay"].as_bool().unwrap_or(false);
    let start = when(&v["start"], all_day, zone).unwrap_or(0);
    let end = when(&v["end"], all_day, zone).unwrap_or(start);
    let tzid = zone.and_then(ical::resolve_tz).filter(|z| *z != Tz::UTC).map(|z| z.name().to_string());
    let attendees = v["attendees"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|x| {
                    let (email, name) = person(x);
                    let kind = x["type"].as_str().unwrap_or("required");
                    Attendee {
                        email,
                        name,
                        partstat: match x["status"]["response"].as_str() {
                            Some("accepted") | Some("organizer") => "ACCEPTED",
                            Some("declined") => "DECLINED",
                            Some("tentativelyAccepted") => "TENTATIVE",
                            _ => "NEEDS-ACTION",
                        }
                        .into(),
                        role: match kind {
                            "optional" => "OPT-PARTICIPANT",
                            "resource" => "NON-PARTICIPANT",
                            _ => "REQ-PARTICIPANT",
                        }
                        .into(),
                        cutype: if kind == "resource" { "RESOURCE" } else { "INDIVIDUAL" }.into(),
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    let organizer = v["organizer"]["emailAddress"]["address"].as_str().filter(|a| !a.is_empty()).map(|_| {
        let (email, name) = person(&v["organizer"]);
        Attendee { email, name, partstat: "ACCEPTED".into(), role: "CHAIR".into(), cutype: "INDIVIDUAL".into() }
    });
    let mut description = v["body"]["content"].as_str().unwrap_or("").to_string();
    if v["body"]["contentType"].as_str() == Some("html") {
        description = crate::parse::html_to_text(&description);
    }
    let location = v["location"]["displayName"].as_str().unwrap_or("").to_string();
    let (join_url, platform) = match v["onlineMeeting"]["joinUrl"].as_str().filter(|u| !u.is_empty()) {
        Some(u) => (
            Some(u.to_string()),
            Some(
                match v["onlineMeetingProvider"].as_str() {
                    Some("skypeForBusiness") | Some("skypeForConsumer") => "Skype",
                    _ => "Teams",
                }
                .to_string(),
            ),
        ),
        None => match ical::detect_meeting(&[&location, &description]) {
            Some((u, p)) => (Some(u), Some(p)),
            None => (None, None),
        },
    };
    let show = v["showAs"].as_str().unwrap_or("busy");
    let kind = v["type"].as_str().unwrap_or("singleInstance");
    Event {
        uid: v["iCalUId"].as_str().or(v["id"].as_str()).unwrap_or("").to_string(),
        sequence: 0,
        summary: v["subject"].as_str().unwrap_or("").to_string(),
        description: description.trim_end().to_string(),
        location,
        start,
        end,
        all_day,
        tzid,
        rrule: if kind == "seriesMaster" { rrule_of(&v["recurrence"]) } else { None },
        exdates: vec![],
        recurrence_id: if kind == "exception" || kind == "occurrence" { original_start(v, all_day, zone) } else { None },
        organizer,
        attendees,
        status: if v["isCancelled"].as_bool().unwrap_or(false) { "CANCELLED" } else { "CONFIRMED" }.into(),
        transp: if show == "free" { "TRANSPARENT" } else { "OPAQUE" }.into(),
        class: match v["sensitivity"].as_str() {
            Some("private") | Some("personal") => "PRIVATE",
            Some("confidential") => "CONFIDENTIAL",
            _ => "PUBLIC",
        }
        .into(),
        url: None,
        alarm_minutes: if v["isReminderOn"].as_bool().unwrap_or(false) { v["reminderMinutesBeforeStart"].as_i64() } else { None },
        join_url,
        platform,
        busy_status: Some(
            match show {
                "free" => "FREE",
                "tentative" => "TENTATIVE",
                "oof" => "OOF",
                "workingElsewhere" => "WORKINGELSEWHERE",
                _ => "BUSY",
            }
            .into(),
        ),
    }
}

/// Clear Mail's event → Graph JSON for create (`new`) or update. An occurrence carries no recurrence.
pub fn event_to_graph(e: &Event, new: bool) -> Value {
    let tz = e.tzid.as_deref().and_then(ical::resolve_tz);
    let win = tz.and_then(|z| ical::windows_tz_name(z.name()));
    let at = |t: i64| -> Value {
        let utc = Utc.timestamp_opt(t, 0).single().unwrap_or_default();
        match (e.all_day, tz, win) {
            (true, _, _) => json!({"dateTime": utc.format("%Y-%m-%dT00:00:00").to_string(), "timeZone": "UTC"}),
            (false, Some(z), Some(w)) => json!({"dateTime": utc.with_timezone(&z).format("%Y-%m-%dT%H:%M:%S").to_string(), "timeZone": w}),
            _ => json!({"dateTime": utc.format("%Y-%m-%dT%H:%M:%S").to_string(), "timeZone": "UTC"}),
        }
    };
    let show = match e.busy_status.as_deref() {
        Some("FREE") => "free",
        Some("TENTATIVE") => "tentative",
        Some("OOF") => "oof",
        Some("WORKINGELSEWHERE") => "workingElsewhere",
        _ if e.transp == "TRANSPARENT" => "free",
        _ => "busy",
    };
    let mut v = json!({
        "subject": e.summary,
        "body": {"contentType": "text", "content": e.description},
        "start": at(e.start),
        "end": at(e.end.max(e.start)),
        "isAllDay": e.all_day,
        "location": {"displayName": e.location},
        "showAs": show,
        "sensitivity": match e.class.as_str() { "PRIVATE" => "private", "CONFIDENTIAL" => "confidential", _ => "normal" },
        "isReminderOn": e.alarm_minutes.is_some(),
        "reminderMinutesBeforeStart": e.alarm_minutes.unwrap_or(15),
    });
    if e.recurrence_id.is_none() {
        match &e.rrule {
            Some(r) => {
                if let Some(rec) = recurrence_of(r, e.start, tz.unwrap_or(Tz::UTC), e.all_day) {
                    v["recurrence"] = rec;
                }
            }
            None if !new => v["recurrence"] = Value::Null,
            None => {}
        }
        let organizer = e.organizer.as_ref().map(|o| o.email.to_lowercase()).unwrap_or_default();
        let attendees: Vec<Value> = e
            .attendees
            .iter()
            .filter(|a| a.email.to_lowercase() != organizer)
            .map(|a| {
                json!({
                    "emailAddress": {"address": a.email, "name": a.name},
                    "type": if a.cutype == "RESOURCE" || a.cutype == "ROOM" { "resource" } else if a.role == "OPT-PARTICIPANT" { "optional" } else { "required" },
                })
            })
            .collect();
        if new || !attendees.is_empty() {
            v["attendees"] = Value::Array(attendees);
        }
    }
    v
}

// ── calendar sync ───────────────────────────────────────────────────────────

impl MailEngine {
    /// The account's calendars in Microsoft 365 (own, and colleagues' calendars added in Outlook).
    pub(crate) async fn graph_discover_calendars(&self, account_id: &str) -> Result<usize> {
        let g = self.graph(account_id).await?;
        let me = self.db(|s| s.account(account_id))?.map(|a| a.email.to_lowercase()).unwrap_or_default();
        let cals = g.list("/me/calendars?$select=id,name,hexColor,canEdit,owner&$top=100").await?;
        for c in &cals {
            let Some(id) = c["id"].as_str() else { continue };
            let owner_addr = c["owner"]["address"].as_str().unwrap_or("").to_lowercase();
            let shared = !owner_addr.is_empty() && owner_addr != me;
            let owner = if shared { c["owner"]["name"].as_str().filter(|n| !n.is_empty()).unwrap_or(&owner_addr).to_string() } else { String::new() };
            let permission = match (c["canEdit"].as_bool().unwrap_or(false), shared) {
                (true, false) => "owner",
                (true, true) => "edit",
                _ => "read",
            };
            let color = c["hexColor"].as_str().filter(|h| h.len() == 7 && h.starts_with('#'));
            let name = c["name"].as_str().unwrap_or("Calendar");
            self.db(|s| s.upsert_remote_calendar_kind(account_id, id, name, color, &owner, permission, shared, "graph"))?;
        }
        (self.notify)("calendar", account_id);
        Ok(cals.len())
    }

    /// The server id of a series' occurrence that starts (originally) at `at`.
    async fn graph_instance_at(&self, g: &Graph, master: &str, at: i64, all_day: bool, zone: Option<&str>) -> Result<Option<String>> {
        let list = g
            .list(&format!("/me/events/{master}/instances?startDateTime={}&endDateTime={}&$select=id,originalStart&$top=50", iso(at - 2 * 86400), iso(at + 2 * 86400)))
            .await?;
        Ok(list.iter().find(|i| original_start(i, all_day, zone) == Some(at)).and_then(|i| i["id"].as_str().map(String::from)))
    }

    /// Two-way sync of one Microsoft 365 calendar.
    pub(crate) async fn sync_graph_calendar(&self, cal: &CalendarInfo) -> Result<()> {
        let account_id = cal.account_id.clone().ok_or_else(|| MailError::Other("calendar without account".into()))?;
        let g = self.graph(&account_id).await?;
        let cid = enc(&cal.url);
        let zone_of = |e: &Event| e.tzid.as_deref().and_then(ical::resolve_tz).and_then(|z| ical::windows_tz_name(z.name())).map(String::from);

        // 1. Push local changes.
        for d in self.db(|s| s.dirty_events(cal.id))? {
            if d.deleted {
                if let Some(h) = d.href.as_deref().filter(|h| !h.is_empty()) {
                    if let Err(e) = g.call(Method::DELETE, &format!("/me/events/{}", enc(h)), None).await {
                        if !is_not_found(&e) {
                            return Err(e);
                        }
                    }
                }
                self.db(|s| s.purge_event(d.id))?;
                continue;
            }
            let e = &d.event;
            if let Some(rid) = e.recurrence_id {
                // A changed occurrence: update the series' instance on the server.
                let href = match d.href.clone().filter(|h| !h.is_empty()) {
                    Some(h) => Some(h),
                    None => {
                        let master = self.db(|s| s.events_by_uid(&e.uid))?.into_iter().find(|x| x.calendar_id == cal.id && x.event.recurrence_id.is_none()).and_then(|x| x.href);
                        match master {
                            Some(m) => self.graph_instance_at(&g, &enc(&m), rid, e.all_day, zone_of(e).as_deref()).await?,
                            None => None, // the series isn't on the server yet: next sync
                        }
                    }
                };
                if let Some(h) = href {
                    let r = g.call(Method::PATCH, &format!("/me/events/{}", enc(&h)), Some(event_to_graph(e, false))).await?;
                    self.db(|s| s.set_event_synced(d.id, &h, r["changeKey"].as_str()))?;
                }
                continue;
            }
            match d.href.clone().filter(|h| !h.is_empty()) {
                Some(h) => {
                    let r = g.call(Method::PATCH, &format!("/me/events/{}", enc(&h)), Some(event_to_graph(e, false))).await?;
                    if e.rrule.is_some() {
                        self.graph_remove_occurrences(&g, &h, e).await?;
                    }
                    self.db(|s| s.set_event_synced(d.id, &h, r["changeKey"].as_str()))?;
                }
                None => {
                    let r = g.call(Method::POST, &format!("/me/calendars/{cid}/events"), Some(event_to_graph(e, true))).await?;
                    let id = r["id"].as_str().unwrap_or("").to_string();
                    let mut created = event_from_graph(&r);
                    // Keep what the server doesn't echo the way Clear Mail stores it.
                    created.exdates = e.exdates.clone();
                    if !e.exdates.is_empty() {
                        self.graph_remove_occurrences(&g, &id, &created).await?;
                    }
                    self.db(|s| {
                        s.purge_event(d.id)?;
                        s.put_event(cal.id, &created, Some(&id), r["changeKey"].as_str(), false)?;
                        Ok(())
                    })?;
                }
            }
        }

        // 2. Pull: series masters and single events (occurrences come from the series).
        let remote = g.list(&format!("/me/calendars/{cid}/events?{SELECT}&$top=100")).await?;
        let local = self.db(|s| s.calendar_events(cal.id))?;
        let by_href: HashMap<String, &StoredEvent> = local.iter().filter(|e| e.event.recurrence_id.is_none()).filter_map(|e| e.href.clone().map(|h| (h, e))).collect();
        let mut seen: HashSet<String> = HashSet::new();
        let t = now();
        let (from, to) = (t - 400 * 86400, t + 800 * 86400);
        for v in &remote {
            let Some(id) = v["id"].as_str() else { continue };
            seen.insert(id.to_string());
            let ck = v["changeKey"].as_str();
            if let Some(l) = by_href.get(id) {
                if l.dirty || (ck.is_some() && l.etag.as_deref() == ck) {
                    continue;
                }
            }
            let mut e = event_from_graph(v);
            let mut exceptions: Vec<(Event, String, Option<String>)> = vec![];
            if v["type"].as_str() == Some("seriesMaster") {
                let zone = v["originalStartTimeZone"].as_str();
                let inst = g.list(&format!("/me/events/{}/instances?startDateTime={}&endDateTime={}&{SELECT}&$top=200", enc(id), iso(from), iso(to))).await.unwrap_or_default();
                let starts: HashSet<i64> = inst.iter().filter_map(|i| original_start(i, e.all_day, zone)).collect();
                for i in inst.iter().filter(|i| i["type"].as_str() == Some("exception")) {
                    let mut x = event_from_graph(i);
                    x.uid = e.uid.clone();
                    x.rrule = None;
                    if x.recurrence_id.is_some() {
                        exceptions.push((x, i["id"].as_str().unwrap_or("").to_string(), i["changeKey"].as_str().map(String::from)));
                    }
                }
                // Removed occurrences = expected occurrences the server no longer has. Only trusted
                // when Clear Mail's expansion lines up with the server's (otherwise the series stays whole).
                let expected = ical::occurrences(&e, from.max(e.start), to);
                let matched = starts.iter().filter(|s| expected.contains(s)).count();
                if !starts.is_empty() && matched * 10 >= starts.len() * 9 {
                    let last = starts.iter().max().copied().unwrap_or(to);
                    e.exdates = expected.into_iter().filter(|x| !starts.contains(x) && *x <= last).collect();
                }
            }
            self.db(|s| {
                for old in s.calendar_events(cal.id)?.into_iter().filter(|o| o.event.uid == e.uid && o.event.recurrence_id.is_some() && !o.dirty) {
                    s.purge_event(old.id)?;
                }
                s.put_event(cal.id, &e, Some(id), ck, false)?;
                for (x, xid, xck) in &exceptions {
                    s.put_event(cal.id, x, Some(xid), xck.as_deref(), false)?;
                }
                Ok(())
            })?;
        }
        // Removed on the server (or in Outlook).
        for l in local.iter().filter(|l| l.event.recurrence_id.is_none() && !l.dirty) {
            if let Some(h) = &l.href {
                if !seen.contains(h) {
                    let uid = l.event.uid.clone();
                    self.db(|s| {
                        for x in s.calendar_events(cal.id)?.into_iter().filter(|x| x.event.uid == uid && !x.dirty) {
                            s.purge_event(x.id)?;
                        }
                        Ok(())
                    })?;
                }
            }
        }
        Ok(())
    }

    /// Occurrences removed in Clear Mail (EXDATE) are deleted from the server's series.
    async fn graph_remove_occurrences(&self, g: &Graph, master: &str, e: &Event) -> Result<()> {
        let zone = e.tzid.as_deref().and_then(ical::resolve_tz).and_then(|z| ical::windows_tz_name(z.name()));
        let t = now();
        let mut recent: Vec<i64> = e.exdates.iter().copied().filter(|x| *x > t - 400 * 86400).collect();
        recent.sort_unstable();
        for x in recent.iter().rev().take(50) {
            if let Some(id) = self.graph_instance_at(g, &enc(master), *x, e.all_day, zone).await? {
                if let Err(err) = g.call(Method::DELETE, &format!("/me/events/{}", enc(&id)), None).await {
                    if !is_not_found(&err) {
                        return Err(err);
                    }
                }
            }
        }
        Ok(())
    }

    /// Answer an invitation on the server. Ok(false) when there is nothing to answer there.
    pub(crate) async fn graph_respond(&self, cal: &CalendarInfo, uid: &str, partstat: &str, send: bool, comment: Option<&str>) -> Result<bool> {
        let Some(account_id) = &cal.account_id else { return Ok(false) };
        let g = self.graph(account_id).await?;
        let filter = enc(&format!("iCalUId eq '{}'", uid.replace('\'', "''")));
        let found = g.list(&format!("/me/events?$filter={filter}&$select=id,type&$top=5")).await?;
        let Some(id) = found.iter().find_map(|v| v["id"].as_str()) else {
            if partstat == "DECLINED" {
                return Ok(true);
            }
            return Err(MailError::Other("Microsoft 365 hasn't put this invitation in your calendar yet; try again in a minute".into()));
        };
        let action = match partstat {
            "ACCEPTED" => "accept",
            "TENTATIVE" => "tentativelyAccept",
            _ => "decline",
        };
        g.call(Method::POST, &format!("/me/events/{}/{action}", enc(id)), Some(json!({"comment": comment.unwrap_or(""), "sendResponse": send}))).await?;
        Ok(true)
    }
}

// ── contacts ────────────────────────────────────────────────────────────────

fn format_address(a: &Value) -> String {
    ["street", "city", "state", "postalCode", "countryOrRegion"].iter().filter_map(|k| a[*k].as_str().map(str::trim).filter(|s| !s.is_empty())).collect::<Vec<_>>().join(", ")
}

/// A Graph contact → Clear Mail's contact card (uid = the Graph id).
pub fn contact_from_graph(v: &Value) -> crate::vcard::ContactCard {
    use crate::vcard::{ContactCard, Typed};
    let typed = |kind: &str, vals: &Value| -> Vec<Typed> { strings(vals).into_iter().filter(|s| !s.trim().is_empty()).map(|value| Typed { kind: kind.into(), value }).collect() };
    let mut phones = typed("work", &v["businessPhones"]);
    phones.extend(typed("home", &v["homePhones"]));
    if let Some(m) = v["mobilePhone"].as_str().filter(|m| !m.trim().is_empty()) {
        phones.push(Typed { kind: "mobile".into(), value: m.into() });
    }
    let address = [format_address(&v["businessAddress"]), format_address(&v["homeAddress"]), format_address(&v["otherAddress"])].into_iter().find(|a| !a.is_empty()).unwrap_or_default();
    ContactCard {
        uid: v["id"].as_str().unwrap_or("").to_string(),
        display_name: v["displayName"].as_str().unwrap_or("").to_string(),
        first_name: v["givenName"].as_str().unwrap_or("").to_string(),
        last_name: v["surname"].as_str().unwrap_or("").to_string(),
        emails: v["emailAddresses"]
            .as_array()
            .map(|a| a.iter().filter_map(|e| e["address"].as_str().filter(|s| !s.is_empty())).map(|s| Typed { kind: "work".into(), value: s.into() }).collect())
            .unwrap_or_default(),
        phones,
        company: v["companyName"].as_str().unwrap_or("").to_string(),
        department: v["department"].as_str().unwrap_or("").to_string(),
        title: v["jobTitle"].as_str().unwrap_or("").to_string(),
        address,
        birthday: v["birthday"].as_str().map(|b| b.chars().take(10).collect()).unwrap_or_default(),
        notes: v["personalNotes"].as_str().unwrap_or("").to_string(),
        website: v["businessHomePage"].as_str().unwrap_or("").to_string(),
        groups: strings(&v["categories"]),
        members: vec![],
        is_group: false,
    }
}

/// Clear Mail's contact card → Graph JSON. `current`: the server's copy, so an unchanged address keeps
/// its separate street / city / country fields.
pub fn contact_to_graph(c: &crate::vcard::ContactCard, current: Option<&Value>) -> Value {
    let phones = |k: &str| c.phones.iter().filter(|p| p.kind == k || (k == "work" && !["home", "mobile"].contains(&p.kind.as_str()))).map(|p| p.value.clone()).collect::<Vec<_>>();
    let mut v = json!({
        "displayName": c.name(),
        "givenName": c.first_name,
        "surname": c.last_name,
        "emailAddresses": c.emails.iter().take(3).map(|e| json!({"address": e.value, "name": c.name()})).collect::<Vec<_>>(),
        "businessPhones": phones("work"),
        "homePhones": phones("home"),
        "mobilePhone": c.phones.iter().find(|p| p.kind == "mobile").map(|p| p.value.clone()),
        "companyName": c.company,
        "department": c.department,
        "jobTitle": c.title,
        "personalNotes": c.notes,
        "businessHomePage": c.website,
        "categories": c.groups,
        "birthday": if c.birthday.len() == 10 { Value::String(format!("{}T00:00:00Z", c.birthday)) } else { Value::Null },
    });
    let unchanged = current.is_some_and(|cur| contact_from_graph(cur).address == c.address);
    if !unchanged {
        v["businessAddress"] = json!({"street": c.address, "city": "", "state": "", "postalCode": "", "countryOrRegion": ""});
    }
    v
}

impl MailEngine {
    /// Microsoft 365 address books: the default "Contacts" folder and any other contact folders.
    pub(crate) async fn graph_discover_address_books(&self, account_id: &str) -> Result<()> {
        let g = self.graph(account_id).await?;
        self.db(|s| s.add_address_book(Some(account_id), "Contacts (Microsoft 365)", "default", "graph", false, false))?;
        for f in g.list("/me/contactFolders?$select=id,displayName&$top=100").await? {
            if let (Some(id), Some(name)) = (f["id"].as_str(), f["displayName"].as_str()) {
                self.db(|s| s.add_address_book(Some(account_id), name, id, "graph", false, false))?;
            }
        }
        Ok(())
    }

    /// Two-way sync of one Microsoft 365 address book.
    pub(crate) async fn sync_graph_contacts(&self, book_id: i64, account_id: &str, folder: &str) -> Result<()> {
        use rusqlite::params;
        let g = self.graph(account_id).await?;
        let coll = if folder == "default" { "/me/contacts".to_string() } else { format!("/me/contactFolders/{}/contacts", enc(folder)) };
        // Push.
        let dirty: Vec<(i64, crate::vcard::ContactCard, Option<String>, bool)> = self.db(|s| {
            let mut st = s.conn.prepare("SELECT id, json, href, deleted FROM contacts WHERE book_id=?1 AND dirty=1")?;
            let rows = st.query_map(params![book_id], |r| {
                let json: String = r.get(1)?;
                Ok((r.get(0)?, serde_json::from_str(&json).unwrap_or_default(), r.get(2)?, r.get(3)?))
            })?;
            Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
        })?;
        for (id, card, href, deleted) in dirty {
            let href = href.filter(|h| !h.is_empty());
            if deleted {
                if let Some(h) = &href {
                    if let Err(e) = g.call(Method::DELETE, &format!("/me/contacts/{}", enc(h)), None).await {
                        if !is_not_found(&e) {
                            return Err(e);
                        }
                    }
                }
                self.db(|s| s.delete_contact(id, false))?;
                continue;
            }
            if card.is_group {
                // Contact groups aren't in Microsoft Graph: the list stays on this computer.
                self.db(|s| {
                    s.conn.execute("UPDATE contacts SET dirty=0 WHERE id=?1", params![id])?;
                    Ok(())
                })?;
                continue;
            }
            let saved = match &href {
                Some(h) => {
                    let cur = g.call(Method::GET, &format!("/me/contacts/{}", enc(h)), None).await.ok();
                    g.call(Method::PATCH, &format!("/me/contacts/{}", enc(h)), Some(contact_to_graph(&card, cur.as_ref()))).await?
                }
                None => g.call(Method::POST, &coll, Some(contact_to_graph(&card, None))).await?,
            };
            let server = contact_from_graph(&saved);
            let favorite: bool = self.db(|s| Ok(s.conn.query_row("SELECT favorite FROM contacts WHERE id=?1", params![id], |r| r.get(0))?))?;
            self.db(|s| {
                s.delete_contact(id, false)?;
                let nid = s.put_contact(book_id, &server, Some(&server.uid), saved["changeKey"].as_str(), false)?;
                s.set_favorite(nid, favorite)
            })?;
        }
        // Pull.
        let remote = g
            .list(&format!("{coll}?$top=200&$select=id,changeKey,displayName,givenName,surname,emailAddresses,businessPhones,homePhones,mobilePhone,companyName,department,jobTitle,businessAddress,homeAddress,otherAddress,birthday,personalNotes,businessHomePage,categories"))
            .await?;
        let local: HashMap<String, (i64, Option<String>, bool)> = self.db(|s| {
            let mut st = s.conn.prepare("SELECT id, href, etag, dirty FROM contacts WHERE book_id=?1 AND href IS NOT NULL")?;
            let rows = st.query_map(params![book_id], |r| Ok((r.get::<_, String>(1)?, (r.get(0)?, r.get(2)?, r.get(3)?))))?;
            Ok(rows.collect::<std::result::Result<HashMap<_, _>, _>>()?)
        })?;
        let mut seen = HashSet::new();
        for v in &remote {
            let Some(id) = v["id"].as_str() else { continue };
            seen.insert(id.to_string());
            let ck = v["changeKey"].as_str();
            if let Some((_, etag, dirty)) = local.get(id) {
                if *dirty || (ck.is_some() && etag.as_deref() == ck) {
                    continue;
                }
            }
            let card = contact_from_graph(v);
            self.db(|s| s.put_contact(book_id, &card, Some(id), ck, false))?;
        }
        for (h, (id, _, dirty)) in &local {
            if !dirty && !seen.contains(h) {
                self.db(|s| s.delete_contact(*id, false))?;
            }
        }
        (self.notify)("contacts", "");
        Ok(())
    }
}

// ── Microsoft To Do ─────────────────────────────────────────────────────────

/// A To Do date (`dueDateTime`, `reminderDateTime`…) → unix seconds.
fn todo_time(v: &Value) -> Option<i64> {
    parse_dt(v)
}

/// A To Do task → Clear Mail's task (uid = the Graph id; steps from `checklistItems`).
pub fn task_from_graph(v: &Value) -> crate::tasks::Task {
    use crate::tasks::{Step, Task};
    let tz = ical::system_tz();
    let mut notes = v["body"]["content"].as_str().unwrap_or("").to_string();
    if v["body"]["contentType"].as_str() == Some("html") {
        notes = crate::parse::html_to_text(&notes);
    }
    let created = v["createdDateTime"].as_str().and_then(|s| DateTime::parse_from_rfc3339(s).ok()).map(|d| d.timestamp()).unwrap_or(0);
    Task {
        uid: v["id"].as_str().unwrap_or("").to_string(),
        title: v["title"].as_str().unwrap_or("").to_string(),
        notes: notes.trim_end().to_string(),
        due: when(&v["dueDateTime"], true, Some(tz.name())),
        reminder: if v["isReminderOn"].as_bool().unwrap_or(false) { todo_time(&v["reminderDateTime"]) } else { None },
        important: v["importance"].as_str() == Some("high"),
        completed: if v["status"].as_str() == Some("completed") { todo_time(&v["completedDateTime"]).or(Some(created.max(1))) } else { None },
        steps: v["checklistItems"]
            .as_array()
            .map(|a| a.iter().map(|c| Step { title: c["displayName"].as_str().unwrap_or("").to_string(), done: c["isChecked"].as_bool().unwrap_or(false) }).collect())
            .unwrap_or_default(),
        created,
        ..Default::default()
    }
}

/// Clear Mail's task → To Do JSON (without steps, which are checklist items of their own).
pub fn task_to_graph(t: &crate::tasks::Task) -> Value {
    let tz = ical::system_tz();
    let zone = ical::windows_tz_name(tz.name()).unwrap_or("UTC");
    let utc = |x: i64| json!({"dateTime": Utc.timestamp_opt(x, 0).single().unwrap_or_default().format("%Y-%m-%dT%H:%M:%S").to_string(), "timeZone": "UTC"});
    json!({
        "title": t.title,
        "body": {"contentType": "text", "content": t.notes},
        "importance": if t.important { "high" } else { "normal" },
        "status": if t.completed.is_some() { "completed" } else { "notStarted" },
        "completedDateTime": t.completed.map(utc),
        // A due day is midnight in the user's zone, as To Do stores it.
        "dueDateTime": t.due.map(|d| json!({"dateTime": Utc.timestamp_opt(d, 0).single().unwrap_or_default().format("%Y-%m-%dT00:00:00").to_string(), "timeZone": zone})),
        "isReminderOn": t.reminder.is_some(),
        "reminderDateTime": t.reminder.map(utc),
    })
}

impl MailEngine {
    pub(crate) async fn graph_discover_task_lists(&self, account_id: &str) -> Result<usize> {
        let g = self.graph(account_id).await?;
        let lists = g.list("/me/todo/lists").await?;
        for l in &lists {
            if let (Some(id), Some(name)) = (l["id"].as_str(), l["displayName"].as_str()) {
                self.db(|s| s.upsert_task_list(account_id, id, name, "graph", false))?;
            }
        }
        (self.notify)("tasks", "");
        Ok(lists.len())
    }

    /// Two-way sync of one Microsoft To Do list.
    pub(crate) async fn sync_graph_tasks(&self, list: &crate::tasks::TaskList, account_id: &str, list_url: &str) -> Result<()> {
        use rusqlite::params;
        let g = self.graph(account_id).await?;
        let base = format!("/me/todo/lists/{}", enc(list_url));
        let renamed: bool = self.db(|s| Ok(s.conn.query_row("SELECT renamed FROM task_lists WHERE id=?1", params![list.id], |r| r.get(0))?))?;
        if renamed {
            g.call(Method::PATCH, &base, Some(json!({"displayName": list.name}))).await?;
            self.db(|s| {
                s.conn.execute("UPDATE task_lists SET renamed=0 WHERE id=?1", params![list.id])?;
                Ok(())
            })?;
        }
        for (href, _) in self.db(|s| s.tombstones(list.id))? {
            if let Err(e) = g.call(Method::DELETE, &format!("{base}/tasks/{}", enc(&href)), None).await {
                if !is_not_found(&e) {
                    return Err(e);
                }
            }
            self.db(|s| s.drop_tombstone(list.id, &href))?;
        }
        for d in self.db(|s| s.dirty_tasks(list.id))? {
            let body = task_to_graph(&d.task);
            let saved = match d.href.as_deref().filter(|h| !h.is_empty()) {
                Some(h) => g.call(Method::PATCH, &format!("{base}/tasks/{}", enc(h)), Some(body)).await?,
                None => g.call(Method::POST, &format!("{base}/tasks"), Some(body)).await?,
            };
            let Some(id) = saved["id"].as_str().map(String::from) else { continue };
            // Steps: replace the checklist when it differs.
            let items_url = format!("{base}/tasks/{}/checklistItems", enc(&id));
            let items = g.list(&items_url).await.unwrap_or_default();
            let current: Vec<crate::tasks::Step> =
                items.iter().map(|c| crate::tasks::Step { title: c["displayName"].as_str().unwrap_or("").into(), done: c["isChecked"].as_bool().unwrap_or(false) }).collect();
            if current != d.task.steps {
                for c in &items {
                    if let Some(cid) = c["id"].as_str() {
                        let _ = g.call(Method::DELETE, &format!("{items_url}/{}", enc(cid)), None).await;
                    }
                }
                for s in &d.task.steps {
                    g.call(Method::POST, &items_url, Some(json!({"displayName": s.title, "isChecked": s.done}))).await?;
                }
            }
            // The server's id becomes the uid; the etag is refreshed by the pull below.
            self.db(|s| {
                s.conn.execute("UPDATE tasks SET uid=?2, href=?2, etag='', dirty=0 WHERE id=?1", params![d.task.id, id])?;
                Ok(())
            })?;
        }
        let remote = g.list(&format!("{base}/tasks?$expand=checklistItems&$top=100")).await?;
        let local = self.db(|s| s.task_hrefs(list.id))?;
        let mut seen = HashSet::new();
        for v in &remote {
            let Some(id) = v["id"].as_str() else { continue };
            seen.insert(id.to_string());
            let etag = v["@odata.etag"].as_str();
            if let Some((_, le, dirty)) = local.get(id) {
                if *dirty || (etag.is_some() && le.as_deref() == etag) {
                    continue;
                }
            }
            let t = task_from_graph(v);
            self.db(|s| s.put_remote_task(list.id, &t, id, etag, ""))?;
        }
        for (h, (id, _, dirty)) in &local {
            if !dirty && !seen.contains(h) {
                self.db(|s| {
                    s.conn.execute("DELETE FROM tasks WHERE id=?1", params![id])?;
                    Ok(())
                })?;
            }
        }
        Ok(())
    }
}

// ── inbox rules ─────────────────────────────────────────────────────────────

/// Mail folders: Graph id ↔ the account's folder path in Clear Mail.
#[derive(Debug, Default, Clone)]
pub struct Folders {
    /// Clear Mail path (lower case, "/" separated) → Graph id.
    pub by_path: HashMap<String, String>,
    /// Graph id → Clear Mail path.
    pub by_id: HashMap<String, String>,
    pub junk: String,
}

fn path_key(p: &str) -> String {
    decode_utf7(p).replace('.', "/").to_lowercase()
}

impl Folders {
    fn id_of(&self, path: &str) -> Option<String> {
        self.by_path.get(&path_key(path)).cloned()
    }

    fn path_of(&self, id: &str) -> Option<String> {
        self.by_id.get(id).cloned()
    }

    /// Offline stand-in used to compare rules in the form Graph will hold them.
    fn identity() -> Self {
        Folders { junk: "\u{1}junk".into(), ..Default::default() }
    }

    fn id_or_identity(&self, path: &str) -> Option<String> {
        if self.junk == "\u{1}junk" {
            Some(format!("\u{1}{path}"))
        } else {
            self.id_of(path)
        }
    }

    fn path_or_identity(&self, id: &str) -> Option<String> {
        if self.junk == "\u{1}junk" {
            id.strip_prefix('\u{1}').map(String::from)
        } else {
            self.path_of(id)
        }
    }
}

fn raw_rule(v: &Value) -> Rule {
    let keep = json!({"conditions": v["conditions"], "exceptions": v["exceptions"], "actions": v["actions"]});
    Rule {
        id: String::new(),
        name: v["displayName"].as_str().unwrap_or("Outlook rule").to_string(),
        enabled: v["isEnabled"].as_bool().unwrap_or(true),
        match_mode: "all".into(),
        conditions: vec![],
        actions: vec![Action { kind: "graph".into(), value: keep.to_string() }],
        exceptions: vec![],
        stop: false,
        accounts: vec![],
    }
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default()
}

fn addresses(v: &Value) -> Vec<String> {
    v.as_array().map(|a| a.iter().filter_map(|x| x["emailAddress"]["address"].as_str().map(String::from)).collect()).unwrap_or_default()
}

fn is_set(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Array(a) => !a.is_empty(),
        Value::String(s) => !s.is_empty(),
        Value::Object(o) => !o.is_empty(),
        Value::Number(_) => true,
    }
}

/// Graph predicates → Clear Mail conditions; None when something has no Clear Mail counterpart.
fn conditions_from(p: &Value) -> Option<Vec<Condition>> {
    let mut out = vec![];
    let Some(obj) = p.as_object() else { return Some(out) };
    let c = |field: &str, op: &str, vals: Vec<String>| {
        // "contains @eon.ro" is how a "domain" condition is written for Outlook.
        if op == "contains" && !vals.is_empty() && vals.iter().all(|v| v.starts_with('@') && !v[1..].contains('@')) {
            return Condition { field: field.into(), op: "domain".into(), value: vals.iter().map(|v| v[1..].to_string()).collect::<Vec<_>>().join(", ") };
        }
        Condition { field: field.into(), op: op.into(), value: vals.join(", ") }
    };
    for (k, v) in obj {
        if !is_set(v) {
            continue;
        }
        match k.as_str() {
            "senderContains" => out.push(c("from", "contains", strings(v))),
            "fromAddresses" => out.push(c("from", "is", addresses(v))),
            "recipientContains" => out.push(c("to", "contains", strings(v))),
            "sentToAddresses" => out.push(c("to", "is", addresses(v))),
            "subjectContains" => out.push(c("subject", "contains", strings(v))),
            "bodyContains" => out.push(c("body", "contains", strings(v))),
            "withinSizeRange" => {
                let min = v["minimumSize"].as_i64().unwrap_or(0);
                let max = v["maximumSize"].as_i64().unwrap_or(0);
                if min > 0 {
                    out.push(Condition { field: "size".into(), op: "over".into(), value: min.to_string() });
                }
                if max > 0 && max < i32::MAX as i64 {
                    out.push(Condition { field: "size".into(), op: "under".into(), value: max.to_string() });
                }
            }
            _ => return None,
        }
    }
    Some(out)
}

/// A Graph message rule → Clear Mail rule (raw "graph" action when Clear Mail can't express it).
pub fn rule_from_graph(v: &Value, folders: &Folders) -> Rule {
    let (Some(conditions), Some(exceptions)) = (conditions_from(&v["conditions"]), conditions_from(&v["exceptions"])) else { return raw_rule(v) };
    let mut actions = vec![];
    let mut stop = false;
    if let Some(obj) = v["actions"].as_object() {
        for (k, a) in obj {
            if !is_set(a) {
                continue;
            }
            match k.as_str() {
                "moveToFolder" | "copyToFolder" => {
                    let id = a.as_str().unwrap_or("");
                    if id == folders.junk && k == "moveToFolder" {
                        actions.push(Action { kind: "junk".into(), value: String::new() });
                        continue;
                    }
                    let Some(path) = folders.path_or_identity(id) else { return raw_rule(v) };
                    actions.push(Action { kind: if k == "moveToFolder" { "move" } else { "copy" }.into(), value: path });
                }
                "delete" => actions.push(Action { kind: "delete".into(), value: String::new() }),
                "markAsRead" => actions.push(Action { kind: "read".into(), value: String::new() }),
                "forwardTo" => actions.push(Action { kind: "forward".into(), value: addresses(a).join(", ") }),
                "assignCategories" => {
                    for c in strings(a) {
                        actions.push(Action { kind: "keyword".into(), value: c });
                    }
                }
                "stopProcessingRules" => stop = true,
                _ => return raw_rule(v),
            }
        }
    }
    if conditions.is_empty() || actions.is_empty() {
        return raw_rule(v);
    }
    // Graph lists actions by name; show them in the order Outlook's rule wizard does.
    let rank = |k: &str| ["move", "copy", "junk", "delete", "read", "keyword", "forward"].iter().position(|x| *x == k).unwrap_or(9);
    actions.sort_by_key(|a| rank(&a.kind));
    Rule {
        id: String::new(),
        name: v["displayName"].as_str().unwrap_or("Outlook rule").to_string(),
        enabled: v["isEnabled"].as_bool().unwrap_or(true),
        match_mode: "all".into(),
        conditions,
        actions,
        exceptions,
        stop,
        accounts: vec![],
    }
}

fn predicates(cs: &[Condition], any: bool) -> std::result::Result<Value, String> {
    let mut p = serde_json::Map::new();
    if any && cs.len() > 1 && !cs.iter().all(|c| c.field == cs[0].field && c.op == cs[0].op) {
        return Err("Outlook rules can't match \"any\" of different conditions".into());
    }
    for c in cs {
        let vals = split_values(&c.value);
        let (key, value) = match (c.field.as_str(), c.op.as_str()) {
            ("from", "contains") => ("senderContains", json!(vals)),
            ("from", "domain") => ("senderContains", json!(vals.iter().map(|v| format!("@{}", v.trim_start_matches('@'))).collect::<Vec<_>>())),
            ("from", "is") => ("fromAddresses", json!(vals.iter().map(|v| json!({"emailAddress": {"address": v}})).collect::<Vec<_>>())),
            ("to", "contains") => ("recipientContains", json!(vals)),
            ("to", "domain") => ("recipientContains", json!(vals.iter().map(|v| format!("@{}", v.trim_start_matches('@'))).collect::<Vec<_>>())),
            ("to", "is") => ("sentToAddresses", json!(vals.iter().map(|v| json!({"emailAddress": {"address": v}})).collect::<Vec<_>>())),
            ("subject", "contains") => ("subjectContains", json!(vals)),
            ("body", "contains") => ("bodyContains", json!(vals)),
            ("size", op @ ("over" | "under")) => {
                let kb: i64 = c.value.trim().parse().unwrap_or(0);
                let mut r = p.get("withinSizeRange").cloned().unwrap_or(json!({"minimumSize": 0, "maximumSize": i32::MAX}));
                r[if op == "over" { "minimumSize" } else { "maximumSize" }] = json!(kb);
                p.insert("withinSizeRange".into(), r);
                continue;
            }
            (f, op) => return Err(format!("Outlook rules can't test \"{f} {op}\"")),
        };
        if let Some(prev) = p.get_mut(key) {
            // Several values of one kind: Outlook matches any of them, which is right only for "any".
            if !any {
                return Err("Outlook rules match any of the values in one condition, not all of them".into());
            }
            if let (Some(a), Some(b)) = (prev.as_array_mut(), value.as_array()) {
                a.extend(b.iter().cloned());
            }
            continue;
        }
        p.insert(key.into(), value);
    }
    Ok(Value::Object(p))
}

/// Clear Mail rule → Graph message rule (without sequence). Err explains why Outlook can't hold it.
pub fn rule_to_graph(r: &Rule, folders: &Folders) -> std::result::Result<Value, String> {
    if let Some(raw) = r.actions.iter().find(|a| a.kind == "graph") {
        let mut v: Value = serde_json::from_str(&raw.value).map_err(|e| e.to_string())?;
        v["displayName"] = json!(r.name);
        v["isEnabled"] = json!(r.enabled);
        return Ok(v);
    }
    if r.actions.iter().any(|a| a.kind == "sieve" || a.kind == "gmail") {
        return Err("a rule of another server".into());
    }
    if r.conditions.is_empty() {
        return Err("no conditions".into());
    }
    let conditions = predicates(&r.conditions, r.match_mode == "any")?;
    let exceptions = predicates(&r.exceptions, true)?;
    let mut a = serde_json::Map::new();
    for x in &r.actions {
        match x.kind.as_str() {
            "move" | "copy" => {
                let key = if x.kind == "move" { "moveToFolder" } else { "copyToFolder" };
                if a.contains_key(key) {
                    return Err(format!("Outlook rules can {} to one folder only", x.kind));
                }
                let id = folders.id_or_identity(&x.value).ok_or_else(|| format!("the folder \"{}\" isn't on the server", decode_utf7(&x.value)))?;
                a.insert(key.into(), json!(id));
            }
            "junk" => {
                a.insert("moveToFolder".into(), json!(folders.junk));
            }
            "delete" => {
                a.insert("delete".into(), json!(true));
            }
            "read" => {
                a.insert("markAsRead".into(), json!(true));
            }
            "forward" => {
                let to: Vec<Value> = split_values(&x.value).iter().map(|v| json!({"emailAddress": {"address": v}})).collect();
                a.insert("forwardTo".into(), json!(to));
            }
            "keyword" => {
                let e = a.entry("assignCategories").or_insert(json!([]));
                if let Some(list) = e.as_array_mut() {
                    list.push(json!(x.value));
                }
            }
            k => return Err(format!("Outlook rules can't \"{k}\"")),
        }
    }
    if r.stop {
        a.insert("stopProcessingRules".into(), json!(true));
    }
    Ok(json!({"displayName": r.name, "isEnabled": r.enabled, "conditions": conditions, "exceptions": exceptions, "actions": Value::Object(a)}))
}

/// A rule as Outlook will hold it (written and read back), for the three-way merge.
pub fn graph_form(r: &Rule) -> Option<Rule> {
    let f = Folders::identity();
    Some(rule_from_graph(&rule_to_graph(r, &f).ok()?, &f))
}

impl MailEngine {
    /// The account's mail folders on the server, matched to Clear Mail's folder paths.
    async fn graph_folders(&self, g: &Graph, account_id: &str) -> Result<Folders> {
        let mine = self.folders(Some(account_id))?;
        let local: HashMap<String, String> = mine.iter().map(|f| (path_key(&f.path), f.path.clone())).collect();
        let mut out = Folders::default();
        let mut queue: Vec<(String, String)> = vec![("/me/mailFolders?$select=id,displayName,childFolderCount&$top=250".into(), String::new())];
        while let Some((url, parent)) = queue.pop() {
            for f in g.list(&url).await? {
                let (Some(id), Some(name)) = (f["id"].as_str(), f["displayName"].as_str()) else { continue };
                let display = if parent.is_empty() { name.to_string() } else { format!("{parent}/{name}") };
                let key = display.to_lowercase();
                let path = local.get(&key).cloned().unwrap_or_else(|| encode_utf7(&display));
                out.by_path.insert(key, id.to_string());
                out.by_id.insert(id.to_string(), path);
                if f["childFolderCount"].as_i64().unwrap_or(0) > 0 {
                    queue.push((format!("/me/mailFolders/{}/childFolders?$select=id,displayName,childFolderCount&$top=250", enc(id)), display));
                }
            }
        }
        out.junk = g.call(Method::GET, "/me/mailFolders/junkemail?$select=id", None).await?["id"].as_str().unwrap_or("").to_string();
        Ok(out)
    }

    /// Two-way sync of Clear Mail's rules with the account's Outlook inbox rules. Returns the number of
    /// Clear Mail rules Outlook can't hold (Clear Mail runs those itself while it is open).
    pub(crate) async fn sync_graph_rules(&self, account: &crate::model::Account) -> Result<usize> {
        let g = self.graph(&account.id).await?;
        let folders = self.graph_folders(&g, &account.id).await?;
        let mut server = g.list("/me/mailFolders/inbox/messageRules").await?;
        server.sort_by_key(|v| v["sequence"].as_i64().unwrap_or(0));

        let map_key = format!("graph-map:{}", account.id);
        let base_key = format!("graph-base:{}", account.id);
        // server rule id → Clear Mail rule id
        let map: HashMap<String, String> = self.db(|s| s.setting(&map_key))?.and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default();
        let base: Vec<Rule> = self.db(|s| s.setting(&base_key))?.and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default();
        let remote: Vec<Rule> = server
            .iter()
            .map(|v| {
                let rid = v["id"].as_str().and_then(|i| map.get(i)).cloned().unwrap_or_default();
                Rule { id: rid, ..rule_from_graph(v, &folders) }
            })
            .collect();
        let others: Vec<String> = self.accounts()?.into_iter().map(|a| a.id).filter(|i| *i != account.id).collect();
        let norm = |r: &Rule| graph_form(r).unwrap_or_else(|| r.clone());
        let m = crate::serverrules::merge(&base, &remote, &self.rules()?, &account.id, &others, &norm);
        if m.changed {
            self.db(|s| s.replace_rules(&m.rules))?;
            (self.notify)("rules", &account.id);
        }
        // Clear Mail rule id → (server id, server rule, sequence)
        let mut by_rule: HashMap<String, (String, Rule, i64)> = HashMap::new();
        for (v, rid) in server.iter().zip(&m.remote_ids) {
            if let Some(sid) = v["id"].as_str() {
                by_rule.insert(rid.clone(), (sid.to_string(), rule_from_graph(v, &folders), v["sequence"].as_i64().unwrap_or(0)));
            }
        }

        let mut new_map: HashMap<String, String> = HashMap::new();
        let mut snapshot = vec![];
        let mut not_held = 0;
        let mut desktop_ids = vec![];
        let wanted: Vec<Rule> = m.rules.iter().filter(|r| r.accounts.is_empty() || r.accounts.contains(&account.id)).cloned().collect();
        let mut seq = 0;
        for r in &wanted {
            let Ok(mut body) = rule_to_graph(r, &folders) else {
                not_held += 1;
                desktop_ids.push(r.id.clone());
                continue;
            };
            seq += 1;
            body["sequence"] = json!(seq);
            let target = Rule { id: String::new(), accounts: vec![], ..rule_from_graph(&body, &folders) };
            let sid = match by_rule.remove(&r.id) {
                Some((sid, cur, cur_seq)) if cur == target && cur_seq == seq => Some(sid),
                Some((sid, _, _)) => g.call(Method::PATCH, &format!("/me/mailFolders/inbox/messageRules/{}", enc(&sid)), Some(body.clone())).await.ok().map(|_| sid),
                None => g.call(Method::POST, "/me/mailFolders/inbox/messageRules", Some(body.clone())).await.ok().and_then(|v| v["id"].as_str().map(String::from)),
            };
            let Some(sid) = sid else {
                // e.g. a forward Outlook refuses: Clear Mail runs the rule itself.
                not_held += 1;
                desktop_ids.push(r.id.clone());
                seq -= 1;
                continue;
            };
            new_map.insert(sid, r.id.clone());
            snapshot.push(Rule { id: r.id.clone(), ..target });
        }
        // Server rules whose Clear Mail rule is gone (or no longer applies to this account).
        for (_, (sid, _, _)) in by_rule {
            if let Err(e) = g.call(Method::DELETE, &format!("/me/mailFolders/inbox/messageRules/{}", enc(&sid)), None).await {
                if !is_not_found(&e) {
                    return Err(e);
                }
            }
        }
        self.db(|s| s.set_setting(&map_key, &serde_json::to_string(&new_map).unwrap_or_default()))?;
        self.db(|s| s.set_setting(&base_key, &serde_json::to_string(&snapshot).unwrap_or_default()))?;
        self.db(|s| s.set_setting(&format!("desktop-rules:{}", account.id), &serde_json::to_string(&desktop_ids).unwrap_or_default()))?;
        Ok(not_held)
    }

    /// Automatic replies on the Microsoft 365 server (inside / outside the organisation, scheduled).
    /// Ok(true) when the server answers for this account.
    pub(crate) async fn graph_ooo(&self, account_id: &str) -> Result<bool> {
        let o = self.ooo()?;
        let applies = o.accounts.is_empty() || o.accounts.iter().any(|a| a == account_id);
        let on = o.enabled && applies;
        let status = if !on {
            "disabled"
        } else if o.from.is_some() || o.until.is_some() {
            "scheduled"
        } else {
            "alwaysEnabled"
        };
        let t = now();
        let at = |x: i64| json!({"dateTime": Utc.timestamp_opt(x, 0).single().unwrap_or_default().format("%Y-%m-%dT%H:%M:%S").to_string(), "timeZone": "UTC"});
        let mut setting = json!({
            "status": status,
            "externalAudience": match o.external.as_str() { "everyone" => "all", "contacts" => "contactsOnly", _ => "none" },
            "internalReplyMessage": o.internal_html,
            "externalReplyMessage": if o.external_html.trim().is_empty() { &o.internal_html } else { &o.external_html },
        });
        if status == "scheduled" {
            setting["scheduledStartDateTime"] = at(o.from.unwrap_or(t));
            setting["scheduledEndDateTime"] = at(o.until.unwrap_or(t + 10 * 365 * 86400));
        }
        let g = self.graph(account_id).await?;
        g.call(Method::PATCH, "/me/mailboxSettings", Some(json!({"automaticRepliesSetting": setting}))).await?;
        Ok(on)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn ts(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> i64 {
        Utc.with_ymd_and_hms(y, mo, d, h, mi, 0).unwrap().timestamp()
    }

    #[test]
    fn recurrence_both_ways() {
        let cases = [
            (json!({"pattern": {"type": "daily", "interval": 1}, "range": {"type": "noEnd", "startDate": "2026-12-01"}}), "FREQ=DAILY"),
            (
                json!({"pattern": {"type": "weekly", "interval": 2, "daysOfWeek": ["monday", "wednesday"], "firstDayOfWeek": "monday"}, "range": {"type": "numbered", "startDate": "2026-12-07", "numberOfOccurrences": 10}}),
                "FREQ=WEEKLY;BYDAY=MO,WE;WKST=MO;INTERVAL=2;COUNT=10",
            ),
            (json!({"pattern": {"type": "absoluteMonthly", "interval": 1, "dayOfMonth": 15}, "range": {"type": "endDate", "startDate": "2026-12-15", "endDate": "2027-06-15"}}), "FREQ=MONTHLY;BYMONTHDAY=15;UNTIL=20270615T235959Z"),
            (json!({"pattern": {"type": "relativeMonthly", "interval": 1, "daysOfWeek": ["friday"], "index": "last"}, "range": {"type": "noEnd"}}), "FREQ=MONTHLY;BYDAY=FR;BYSETPOS=-1"),
            (json!({"pattern": {"type": "absoluteYearly", "interval": 1, "month": 3, "dayOfMonth": 1}, "range": {"type": "noEnd"}}), "FREQ=YEARLY;BYMONTH=3;BYMONTHDAY=1"),
        ];
        for (rec, rule) in &cases {
            assert_eq!(rrule_of(rec).as_deref(), Some(*rule));
        }
        // Back: the pattern Clear Mail writes reads back as the same rule.
        let tz: Tz = "Europe/Bucharest".parse().unwrap();
        for (_, rule) in &cases {
            let rec = recurrence_of(rule, ts(2026, 12, 7, 8, 0), tz, false).unwrap();
            let back = rrule_of(&rec).unwrap();
            // UNTIL is written as the end date (23:59:59Z of that day).
            assert_eq!(&back, rule, "{rec}");
        }
        // An ordinal BYDAY ("2TU") becomes index "second".
        let rec = recurrence_of("FREQ=MONTHLY;BYDAY=2TU", ts(2026, 12, 8, 8, 0), tz, false).unwrap();
        assert_eq!(rec["pattern"]["index"], "second");
        assert_eq!(rec["range"]["recurrenceTimeZone"], "GTB Standard Time");
    }

    #[test]
    fn graph_event_to_clear_and_back() {
        let v = json!({
            "id": "AAMk1", "iCalUId": "040000008200E001", "changeKey": "ck1", "type": "seriesMaster",
            "subject": "Weekly sync", "body": {"contentType": "text", "content": "Agenda\n"},
            "start": {"dateTime": "2026-12-07T08:00:00.0000000", "timeZone": "UTC"},
            "end": {"dateTime": "2026-12-07T08:30:00.0000000", "timeZone": "UTC"},
            "originalStartTimeZone": "GTB Standard Time", "isAllDay": false,
            "location": {"displayName": "Room 2"}, "showAs": "busy", "sensitivity": "normal",
            "isReminderOn": true, "reminderMinutesBeforeStart": 10, "isCancelled": false,
            "onlineMeeting": {"joinUrl": "https://teams.microsoft.com/l/meetup-join/abc"}, "onlineMeetingProvider": "teamsForBusiness",
            "recurrence": {"pattern": {"type": "weekly", "interval": 1, "daysOfWeek": ["monday"], "firstDayOfWeek": "sunday"}, "range": {"type": "noEnd", "startDate": "2026-12-07"}},
            "organizer": {"emailAddress": {"name": "Ana Pop", "address": "ana@firma.ro"}},
            "attendees": [
                {"type": "required", "status": {"response": "accepted"}, "emailAddress": {"name": "Ion", "address": "ion@firma.ro"}},
                {"type": "optional", "status": {"response": "none"}, "emailAddress": {"name": "Dan", "address": "dan@firma.ro"}},
                {"type": "resource", "status": {"response": "accepted"}, "emailAddress": {"name": "Room 2", "address": "room2@firma.ro"}}
            ]
        });
        let e = event_from_graph(&v);
        assert_eq!(e.uid, "040000008200E001");
        assert_eq!(e.start, ts(2026, 12, 7, 8, 0));
        assert_eq!(e.end - e.start, 1800);
        assert_eq!(e.tzid.as_deref(), Some("Europe/Bucharest"));
        assert_eq!(e.rrule.as_deref(), Some("FREQ=WEEKLY;BYDAY=MO"));
        assert_eq!(e.alarm_minutes, Some(10));
        assert_eq!(e.platform.as_deref(), Some("Teams"));
        assert_eq!(e.organizer.as_ref().unwrap().email, "ana@firma.ro");
        assert_eq!(e.attendees[1].role, "OPT-PARTICIPANT");
        assert_eq!(e.attendees[1].partstat, "NEEDS-ACTION");
        assert_eq!(e.attendees[2].cutype, "RESOURCE");
        // Weekly on Mondays at 10:00 Bucharest time, also after a DST change.
        let occ = ical::occurrences(&e, ts(2027, 3, 29, 0, 0), ts(2027, 4, 5, 0, 0));
        assert_eq!(occ, vec![ts(2027, 3, 29, 7, 0)]);

        let out = event_to_graph(&e, true);
        assert_eq!(out["start"]["timeZone"], "GTB Standard Time");
        assert_eq!(out["start"]["dateTime"], "2026-12-07T10:00:00");
        assert_eq!(out["recurrence"]["pattern"]["daysOfWeek"][0], "monday");
        assert_eq!(out["attendees"].as_array().unwrap().len(), 3);
        assert_eq!(out["attendees"][2]["type"], "resource");
        assert_eq!(out["isReminderOn"], true);
        let back = event_from_graph(&json!({
            "type": "seriesMaster", "iCalUId": "x", "start": {"dateTime": "2026-12-07T08:00:00", "timeZone": "UTC"},
            "end": {"dateTime": "2026-12-07T08:30:00", "timeZone": "UTC"}, "originalStartTimeZone": "GTB Standard Time",
            "recurrence": out["recurrence"]
        }));
        assert_eq!(back.rrule, e.rrule);
    }

    #[test]
    fn all_day_and_exceptions() {
        // All-day in the event's zone, given in UTC (shifted) or as a midnight.
        let shifted = json!({"isAllDay": true, "originalStartTimeZone": "GTB Standard Time", "iCalUId": "a",
            "start": {"dateTime": "2026-12-24T22:00:00", "timeZone": "UTC"}, "end": {"dateTime": "2026-12-25T22:00:00", "timeZone": "UTC"}});
        let e = event_from_graph(&shifted);
        assert!(e.all_day);
        assert_eq!((e.start, e.end), (ts(2026, 12, 25, 0, 0), ts(2026, 12, 26, 0, 0)));
        let plain = json!({"isAllDay": true, "iCalUId": "b", "start": {"dateTime": "2026-12-25T00:00:00.0000000", "timeZone": "UTC"}, "end": {"dateTime": "2026-12-26T00:00:00.0000000", "timeZone": "UTC"}});
        assert_eq!(event_from_graph(&plain).start, ts(2026, 12, 25, 0, 0));
        let w = event_to_graph(&e, true);
        assert_eq!(w["start"]["dateTime"], "2026-12-25T00:00:00");
        assert_eq!(w["end"]["dateTime"], "2026-12-26T00:00:00");

        let ex = json!({"type": "exception", "iCalUId": "s", "originalStart": "2026-12-14T08:00:00Z", "originalStartTimeZone": "GTB Standard Time",
            "start": {"dateTime": "2026-12-14T09:00:00", "timeZone": "UTC"}, "end": {"dateTime": "2026-12-14T09:30:00", "timeZone": "UTC"}, "showAs": "tentative"});
        let x = event_from_graph(&ex);
        assert_eq!(x.recurrence_id, Some(ts(2026, 12, 14, 8, 0)));
        assert_eq!(x.start, ts(2026, 12, 14, 9, 0));
        assert_eq!(x.busy_status.as_deref(), Some("TENTATIVE"));
        assert!(event_to_graph(&x, false).get("recurrence").is_none());
    }

    fn rule(name: &str, conditions: Vec<(&str, &str, &str)>, actions: Vec<(&str, &str)>) -> Rule {
        Rule {
            id: String::new(),
            name: name.into(),
            enabled: true,
            match_mode: "all".into(),
            conditions: conditions.into_iter().map(|(f, o, v)| Condition { field: f.into(), op: o.into(), value: v.into() }).collect(),
            actions: actions.into_iter().map(|(k, v)| Action { kind: k.into(), value: v.into() }).collect(),
            exceptions: vec![],
            stop: false,
            accounts: vec![],
        }
    }

    #[test]
    fn rules_both_ways() {
        let mut folders = Folders { junk: "JUNK".into(), ..Default::default() };
        folders.by_path.insert("inbox/facturi".into(), "F1".into());
        folders.by_id.insert("F1".into(), "INBOX/Facturi".into());

        let r = rule("Facturi", vec![("from", "domain", "eon.ro, enel.ro"), ("subject", "contains", "factura")], vec![("move", "INBOX/Facturi"), ("read", "")]);
        let g = rule_to_graph(&r, &folders).unwrap();
        assert_eq!(g["conditions"]["senderContains"], json!(["@eon.ro", "@enel.ro"]));
        assert_eq!(g["conditions"]["subjectContains"], json!(["factura"]));
        assert_eq!(g["actions"]["moveToFolder"], "F1");
        assert_eq!(g["actions"]["markAsRead"], true);
        let back = rule_from_graph(&g, &folders);
        assert_eq!(back.actions, r.actions);
        assert_eq!(back.conditions[1], r.conditions[1]);

        // Junk, forward, size and categories.
        let r2 = rule("Big", vec![("size", "over", "5000")], vec![("junk", ""), ("keyword", "Mare"), ("forward", "arhiva@firma.ro")]);
        let g2 = rule_to_graph(&r2, &folders).unwrap();
        assert_eq!(g2["conditions"]["withinSizeRange"]["minimumSize"], 5000);
        assert_eq!(rule_from_graph(&g2, &folders), Rule { name: "Big".into(), ..r2.clone() });

        // What Outlook can't hold stays in Clear Mail.
        assert!(rule_to_graph(&rule("x", vec![("header:List-Id", "contains", "a")], vec![("read", "")]), &folders).is_err());
        assert!(rule_to_graph(&rule("x", vec![("from", "contains", "a")], vec![("flag", "")]), &folders).is_err());
        assert!(rule_to_graph(&rule("x", vec![("from", "contains", "a"), ("from", "contains", "b")], vec![("read", "")]), &folders).is_err());

        // An Outlook rule Clear Mail can't express is kept as it is and written back unchanged.
        let odd = json!({"displayName": "Important", "isEnabled": true, "conditions": {"importance": "high"}, "actions": {"markImportance": "high"}});
        let kept = rule_from_graph(&odd, &folders);
        assert_eq!(kept.actions[0].kind, "graph");
        let again = rule_to_graph(&kept, &folders).unwrap();
        assert_eq!(again["conditions"], odd["conditions"]);
        assert_eq!(again["actions"], odd["actions"]);

        // The offline form used by the merge equals what the server returns.
        assert_eq!(graph_form(&r).unwrap().conditions, r.conditions);
    }

    // ── a small Graph stand-in for the sync tests ──────────────────────────

    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

    pub(crate) type Log = Arc<Mutex<Vec<(String, String, Value)>>>;
    pub(crate) type Handler = Arc<dyn Fn(&str, &str, &Value) -> (u16, Value) + Send + Sync>;
    /// Raw bodies (CalDAV XML / iCalendar): (method, path, body) → (status, body, headers).
    pub(crate) type RawHandler = Arc<dyn Fn(&str, &str, &str) -> (u16, String, Vec<(String, String)>) + Send + Sync>;

    pub(crate) async fn mock(handler: Handler) -> (String, Log) {
        let raw: RawHandler = Arc::new(move |m, p, b| {
            let v: Value = serde_json::from_str(b).unwrap_or(Value::Null);
            let (s, out) = handler(m, p, &v);
            (s, if out.is_null() { String::new() } else { out.to_string() }, vec![("Content-Type".into(), "application/json".into())])
        });
        let (base, log) = mock_raw(raw).await;
        (format!("{base}/v1.0"), log)
    }

    /// A tiny HTTP/1.1 server; paths are passed without the "/v1.0" prefix.
    pub(crate) async fn mock_raw(handler: RawHandler) -> (String, Log) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let log: Log = Arc::default();
        let l2 = log.clone();
        tokio::spawn(async move {
            loop {
                let Ok((sock, _)) = listener.accept().await else { return };
                let (handler, log) = (handler.clone(), l2.clone());
                tokio::spawn(async move {
                    let mut r = BufReader::new(sock);
                    loop {
                        let mut line = String::new();
                        if r.read_line(&mut line).await.unwrap_or(0) == 0 {
                            return;
                        }
                        let mut parts = line.split_whitespace();
                        let (method, path) = (parts.next().unwrap_or("").to_string(), parts.next().unwrap_or("").to_string());
                        let mut len = 0;
                        loop {
                            let mut h = String::new();
                            r.read_line(&mut h).await.unwrap();
                            if h.trim().is_empty() {
                                break;
                            }
                            if let Some((k, v)) = h.split_once(':') {
                                if k.eq_ignore_ascii_case("content-length") {
                                    len = v.trim().parse().unwrap_or(0);
                                }
                            }
                        }
                        let mut body = vec![0; len];
                        r.read_exact(&mut body).await.unwrap();
                        let body = String::from_utf8_lossy(&body).to_string();
                        let path = path.trim_start_matches("/v1.0").to_string();
                        let (status, text, headers) = handler(&method, &path, &body);
                        let logged: Value = serde_json::from_str(&body).unwrap_or(if body.is_empty() { Value::Null } else { Value::String(body.clone()) });
                        log.lock().unwrap().push((method, path, logged));
                        let extra: String = headers.iter().map(|(k, v)| format!("{k}: {v}\r\n")).collect();
                        let resp = format!("HTTP/1.1 {status} X\r\n{extra}Content-Length: {}\r\n\r\n{text}", text.len());
                        r.get_mut().write_all(resp.as_bytes()).await.unwrap();
                    }
                });
            }
        });
        (base, log)
    }

    pub(crate) fn engine() -> (MailEngine, tempfile::TempDir, crate::model::Account) {
        let dir = tempfile::tempdir().unwrap();
        let e = MailEngine::open(dir.path(), Arc::new(|_: &str, _: &str| {}), Arc::new(|_: &crate::NewMailAlert| {})).unwrap();
        let srv = |host: &str, port| crate::model::ServerConfig { host: host.into(), port, security: crate::model::Security::Tls };
        let cfg = crate::model::AccountConfig {
            email: "ana@firma.ro".into(),
            display_name: "Ana Pop".into(),
            provider: "microsoft".into(),
            username: "ana@firma.ro".into(),
            imap: srv("outlook.office365.com", 993),
            smtp: srv("smtp.office365.com", 587),
            dav_url: String::new(),
            protocol: "imap".into(),
        };
        let far = now() + 3600;
        let tokens = |t: &str| serde_json::to_string(&Tokens { provider: "microsoft".into(), access_token: t.into(), refresh_token: "r".into(), expires_at: far }).unwrap();
        let a = e.add_account(&cfg, &tokens("mail")).unwrap();
        secrets::set_password(&format!("{}#graph", a.id), &tokens("graph")).unwrap();
        (e, dir, a)
    }

    #[tokio::test]
    async fn calendar_sync_with_graph() {
        let created = Arc::new(Mutex::new(false));
        let c2 = created.clone();
        let handler: Handler = Arc::new(move |m, p, b| {
            let single = json!({"id": "E1", "iCalUId": "u1", "changeKey": "k1", "type": "singleInstance", "subject": "Dentist",
                "start": {"dateTime": "2027-01-05T08:00:00", "timeZone": "UTC"}, "end": {"dateTime": "2027-01-05T09:00:00", "timeZone": "UTC"}});
            let master = json!({"id": "M1", "iCalUId": "s1", "changeKey": "k2", "type": "seriesMaster", "subject": "Standup",
                "originalStartTimeZone": "UTC",
                "start": {"dateTime": "2027-01-04T09:00:00", "timeZone": "UTC"}, "end": {"dateTime": "2027-01-04T09:15:00", "timeZone": "UTC"},
                "recurrence": {"pattern": {"type": "daily", "interval": 1}, "range": {"type": "numbered", "startDate": "2027-01-04", "numberOfOccurrences": 5}}});
            match (m, p.split('?').next().unwrap()) {
                ("GET", "/me/calendars") => (200, json!({"value": [{"id": "C1", "name": "Calendar", "hexColor": "#3366ff", "canEdit": true, "owner": {"name": "Ana", "address": "ana@firma.ro"}},
                                                                     {"id": "C2", "name": "Ion's calendar", "canEdit": false, "owner": {"name": "Ion", "address": "ion@firma.ro"}}]})),
                ("GET", "/me/calendars/C1/events") => {
                    let mut v = vec![single, master];
                    if *c2.lock().unwrap() {
                        v.push(json!({"id": "N1", "iCalUId": "srv-uid", "changeKey": "k9", "type": "singleInstance", "subject": "Lunch",
                            "start": {"dateTime": "2027-01-06T10:00:00", "timeZone": "UTC"}, "end": {"dateTime": "2027-01-06T11:00:00", "timeZone": "UTC"}}));
                    }
                    (200, json!({"value": v}))
                }
                ("GET", "/me/events/M1/instances") => {
                    // Day 3 removed, day 4 moved an hour later.
                    let inst = |d: u32, h: u32, kind: &str| json!({"id": format!("I{d}"), "type": kind, "changeKey": "ki",
                        "originalStart": format!("2027-01-0{d}T09:00:00Z"), "originalStartTimeZone": "UTC", "subject": "Standup",
                        "start": {"dateTime": format!("2027-01-0{d}T{h:02}:00:00"), "timeZone": "UTC"}, "end": {"dateTime": format!("2027-01-0{d}T{h:02}:15:00"), "timeZone": "UTC"}});
                    (200, json!({"value": [inst(4, 9, "occurrence"), inst(5, 9, "occurrence"), inst(7, 10, "exception"), inst(8, 9, "occurrence")]}))
                }
                ("POST", "/me/calendars/C1/events") => {
                    assert_eq!(b["subject"], "Lunch");
                    *c2.lock().unwrap() = true;
                    (201, json!({"id": "N1", "iCalUId": "srv-uid", "changeKey": "k9", "type": "singleInstance", "subject": "Lunch",
                        "start": {"dateTime": "2027-01-06T10:00:00", "timeZone": "UTC"}, "end": {"dateTime": "2027-01-06T11:00:00", "timeZone": "UTC"}}))
                }
                ("PATCH", "/me/events/E1") => (200, json!({"id": "E1", "changeKey": "k3"})),
                ("GET", "/me/calendars/C2/events") => (200, json!({"value": []})),
                _ => (404, json!({"error": {"message": format!("no route {m} {p}")}})),
            }
        });
        let (base, log) = mock(handler).await;
        let (e, _dir, a) = engine();
        e.set_setting("graph-test-base", &base).unwrap();

        assert_eq!(e.discover_calendars(&a.id).await.unwrap(), 2);
        let cals = e.calendars().unwrap();
        let own = cals.iter().find(|c| c.url == "C1").unwrap().clone();
        let theirs = cals.iter().find(|c| c.url == "C2").unwrap();
        assert_eq!((own.kind.as_str(), own.permission.as_str(), own.color.as_str()), ("graph", "owner", "#3366ff"));
        assert!(theirs.shared && theirs.permission == "read" && theirs.owner == "Ion");

        e.sync_calendar(own.id).await.unwrap();
        let evs = e.db(|s| s.calendar_events(own.id)).unwrap();
        assert_eq!(evs.len(), 3, "single + series + one changed occurrence");
        let series = evs.iter().find(|x| x.event.uid == "s1" && x.event.recurrence_id.is_none()).unwrap();
        assert_eq!(series.event.exdates, vec![ts(2027, 1, 6, 9, 0)]);
        let moved = evs.iter().find(|x| x.event.recurrence_id.is_some()).unwrap();
        assert_eq!((moved.event.recurrence_id, moved.event.start, moved.href.as_deref()), (Some(ts(2027, 1, 7, 9, 0)), ts(2027, 1, 7, 10, 0), Some("I7")));
        // What the calendar shows: 4 standups (one at 10:00) and the dentist.
        let occ = e.occurrences(ts(2027, 1, 1, 0, 0), ts(2027, 1, 10, 0, 0)).unwrap();
        assert_eq!(occ.len(), 5, "{occ:?}");

        // A new event made in Clear Mail goes up; an edit is sent as PATCH.
        let mut lunch = Event { uid: "local-1".into(), summary: "Lunch".into(), start: ts(2027, 1, 6, 10, 0), end: ts(2027, 1, 6, 11, 0), ..Default::default() };
        lunch.status = "CONFIRMED".into();
        e.db(|s| s.put_event(own.id, &lunch, None, None, true)).unwrap();
        let dentist = evs.iter().find(|x| x.event.uid == "u1").unwrap();
        let mut d2 = dentist.event.clone();
        d2.summary = "Dentist (moved)".into();
        e.db(|s| s.put_event(own.id, &d2, dentist.href.as_deref(), dentist.etag.as_deref(), true)).unwrap();
        e.sync_calendar(own.id).await.unwrap();
        let after = e.db(|s| s.calendar_events(own.id)).unwrap();
        assert!(after.iter().all(|x| !x.dirty));
        assert!(after.iter().any(|x| x.event.uid == "srv-uid" && x.href.as_deref() == Some("N1")), "the server's id and UID replace the local ones");
        assert!(!after.iter().any(|x| x.event.uid == "local-1"));
        let calls = log.lock().unwrap().clone();
        let patch = calls.iter().find(|(m, p, _)| m == "PATCH" && p == "/me/events/E1").unwrap();
        assert_eq!(patch.2["subject"], "Dentist (moved)");
        assert_eq!(calls.iter().filter(|(m, _, _)| m == "POST").count(), 1);
    }

    #[tokio::test]
    async fn rules_and_automatic_replies_with_graph() {
        let state: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(vec![
            json!({"id": "R1", "sequence": 1, "displayName": "From boss", "isEnabled": true, "conditions": {"senderContains": ["boss@firma.ro"]}, "actions": {"assignCategories": ["Boss"]}}),
            json!({"id": "R2", "sequence": 2, "displayName": "High importance", "isEnabled": true, "conditions": {"importance": "high"}, "actions": {"markImportance": "high"}}),
        ]));
        let s2 = state.clone();
        let handler: Handler = Arc::new(move |m, p, b| {
            let path = p.split('?').next().unwrap();
            let mut rules = s2.lock().unwrap();
            match (m, path) {
                ("GET", "/me/mailFolders") => (200, json!({"value": [{"id": "INB", "displayName": "Inbox", "childFolderCount": 1}, {"id": "J", "displayName": "Junk Email", "childFolderCount": 0}]})),
                ("GET", "/me/mailFolders/INB/childFolders") => (200, json!({"value": [{"id": "F1", "displayName": "Facturi", "childFolderCount": 0}]})),
                ("GET", "/me/mailFolders/junkemail") => (200, json!({"id": "J"})),
                ("GET", "/me/mailFolders/inbox/messageRules") => (200, json!({"value": rules.clone()})),
                ("POST", "/me/mailFolders/inbox/messageRules") => {
                    let mut v = b.clone();
                    v["id"] = json!(format!("R{}", rules.len() + 10));
                    rules.push(v.clone());
                    (201, v)
                }
                ("PATCH", x) if x.starts_with("/me/mailFolders/inbox/messageRules/") => {
                    let id = x.rsplit('/').next().unwrap();
                    let r = rules.iter_mut().find(|r| r["id"] == id).unwrap();
                    for (k, v) in b.as_object().unwrap() {
                        r[k] = v.clone();
                    }
                    (200, r.clone())
                }
                ("DELETE", x) if x.starts_with("/me/mailFolders/inbox/messageRules/") => {
                    let id = x.rsplit('/').next().unwrap().to_string();
                    rules.retain(|r| r["id"] != json!(id));
                    (204, Value::Null)
                }
                ("PATCH", "/me/mailboxSettings") => (200, b.clone()),
                _ => (404, json!({"error": {"message": format!("no route {m} {p}")}})),
            }
        });
        let (base, log) = mock(handler).await;
        let (e, _dir, a) = engine();
        e.set_setting("graph-test-base", &base).unwrap();
        e.db(|s| {
            s.conn.execute("INSERT INTO folders (account_id,path,name,role,depth) VALUES (?1,'INBOX','Inbox','inbox',0),(?1,'INBOX/Facturi','Facturi','',1)", rusqlite::params![a.id])?;
            Ok(())
        })
        .unwrap();

        // First sync: Outlook's two rules come into Clear Mail (one kept as Outlook wrote it).
        let st = e.publish_rules().await;
        assert_eq!(st[0].mode, "server", "{}", st[0].detail);
        let rs = e.rules().unwrap();
        assert_eq!(rs.len(), 2);
        assert_eq!(rs[0].actions[0], Action { kind: "keyword".into(), value: "Boss".into() });
        assert_eq!(rs[1].actions[0].kind, "graph");

        // A rule made in Clear Mail goes to Outlook with the server's folder id; one Outlook can't hold stays here.
        e.save_rule(rule("Facturi", vec![("from", "domain", "eon.ro")], vec![("move", "INBOX/Facturi")])).await.unwrap();
        let st = e.save_rule(rule("Flag", vec![("from", "contains", "x@y.ro")], vec![("flag", "")])).await.unwrap();
        assert!(st[0].detail.contains("1 rule(s) Outlook can't hold"), "{}", st[0].detail);
        {
            let rules = state.lock().unwrap();
            assert_eq!(rules.len(), 3);
            let f = rules.iter().find(|r| r["displayName"] == "Facturi").unwrap();
            assert_eq!(f["actions"]["moveToFolder"], "F1");
            assert_eq!(f["conditions"]["senderContains"], json!(["@eon.ro"]));
            assert_eq!(f["sequence"], 3);
            // The rule Clear Mail can't express went back untouched.
            assert_eq!(rules[1]["conditions"]["importance"], "high");
        }

        // Deleted in Outlook → deleted in Clear Mail; renamed in Clear Mail → PATCH.
        state.lock().unwrap().retain(|r| r["id"] != "R1");
        let mut f = e.rules().unwrap().into_iter().find(|r| r.name == "Facturi").unwrap();
        f.name = "Facturi energie".into();
        e.save_rule(f).await.unwrap();
        let names: Vec<String> = e.rules().unwrap().into_iter().map(|r| r.name).collect();
        assert!(!names.contains(&"From boss".to_string()), "{names:?}");
        assert!(state.lock().unwrap().iter().any(|r| r["displayName"] == "Facturi energie"));
        assert!(log.lock().unwrap().iter().any(|(m, p, _)| m == "PATCH" && p.contains("messageRules")));

        // Automatic replies: different inside / outside, scheduled.
        let mut o = e.ooo().unwrap();
        o.enabled = true;
        o.from = Some(ts(2027, 1, 10, 0, 0));
        o.until = Some(ts(2027, 1, 20, 0, 0));
        o.internal_html = "<p>Back on the 20th.</p>".into();
        o.external = "contacts".into();
        o.external_html = "<p>I'm away.</p>".into();
        let st = e.set_ooo(&o).await.unwrap();
        assert!(st[0].detail.contains("automatic replies are on the server"), "{}", st[0].detail);
        let calls = log.lock().unwrap().clone();
        let (_, _, body) = calls.iter().rev().find(|(m, p, _)| m == "PATCH" && p == "/me/mailboxSettings").unwrap();
        let s = &body["automaticRepliesSetting"];
        assert_eq!((s["status"].as_str(), s["externalAudience"].as_str()), (Some("scheduled"), Some("contactsOnly")));
        assert_eq!(s["scheduledStartDateTime"]["dateTime"], "2027-01-10T00:00:00");
        assert_eq!(s["externalReplyMessage"], "<p>I'm away.</p>");
    }

    #[tokio::test]
    async fn todo_sync_with_graph() {
        use crate::tasks::{Step, Task};
        #[derive(Default)]
        struct Srv {
            tasks: Vec<Value>,
            items: HashMap<String, Vec<Value>>,
            list_name: String,
        }
        let state = Arc::new(Mutex::new(Srv {
            tasks: vec![json!({"id": "T1", "@odata.etag": "W/\"e1\"", "title": "Pay ENEL", "importance": "high", "status": "notStarted",
                "body": {"contentType": "text", "content": "RO12 BTRL"}, "dueDateTime": {"dateTime": "2026-12-25T00:00:00.0000000", "timeZone": "UTC"},
                "isReminderOn": true, "reminderDateTime": {"dateTime": "2026-12-25T07:00:00.0000000", "timeZone": "UTC"},
                "createdDateTime": "2026-12-01T08:00:00Z",
                "checklistItems": [{"id": "c1", "displayName": "Download invoice", "isChecked": true}, {"id": "c2", "displayName": "Pay", "isChecked": false}]})],
            list_name: "Tasks".into(),
            ..Default::default()
        }));
        let s2 = state.clone();
        let handler: Handler = Arc::new(move |m, p, b| {
            let path = p.split('?').next().unwrap().to_string();
            let mut st = s2.lock().unwrap();
            let parts: Vec<&str> = path.trim_start_matches("/me/todo/lists").split('/').filter(|x| !x.is_empty()).collect();
            match (m, parts.as_slice()) {
                ("GET", []) => (200, json!({"value": [{"id": "L1", "displayName": st.list_name, "wellknownListName": "defaultList"}]})),
                ("PATCH", ["L1"]) => {
                    st.list_name = b["displayName"].as_str().unwrap().into();
                    (200, json!({}))
                }
                ("GET", ["L1", "tasks"]) => {
                    let v: Vec<Value> = st
                        .tasks
                        .iter()
                        .map(|t| {
                            let mut t = t.clone();
                            let id = t["id"].as_str().unwrap().to_string();
                            if let Some(i) = st.items.get(&id) {
                                t["checklistItems"] = json!(i);
                            }
                            t
                        })
                        .collect();
                    (200, json!({"value": v}))
                }
                ("POST", ["L1", "tasks"]) => {
                    let mut v = b.clone();
                    v["id"] = json!(format!("T{}", st.tasks.len() + 1));
                    v["@odata.etag"] = json!("W/\"n\"");
                    st.tasks.push(v.clone());
                    (201, v)
                }
                ("PATCH", ["L1", "tasks", id]) => {
                    let id = id.to_string();
                    let t = st.tasks.iter_mut().find(|t| t["id"] == json!(id)).unwrap();
                    for (k, v) in b.as_object().unwrap() {
                        t[k] = v.clone();
                    }
                    t["@odata.etag"] = json!("W/\"p\"");
                    (200, t.clone())
                }
                ("DELETE", ["L1", "tasks", id]) => {
                    let id = id.to_string();
                    st.tasks.retain(|t| t["id"] != json!(id));
                    (204, Value::Null)
                }
                ("GET", ["L1", "tasks", id, "checklistItems"]) => (200, json!({"value": st.items.get(*id).cloned().unwrap_or_default()})),
                ("POST", ["L1", "tasks", id, "checklistItems"]) => {
                    let id = id.to_string();
                    st.items.entry(id).or_default().push(b.clone());
                    (201, b.clone())
                }
                _ => (404, json!({"error": {"message": format!("no route {m} {p}")}})),
            }
        });
        let (base, log) = mock(handler).await;
        let (e, _dir, _a) = engine();
        e.set_setting("graph-test-base", &base).unwrap();
        e.sync_tasks().await;
        let list = e.task_lists().unwrap().into_iter().find(|l| l.kind == "graph").unwrap();
        let view = format!("list:{}", list.id);
        let got = e.tasks(&view).unwrap();
        assert_eq!(got.len(), 1);
        let pay = &got[0];
        assert_eq!((pay.title.as_str(), pay.notes.as_str(), pay.important), ("Pay ENEL", "RO12 BTRL", true));
        assert_eq!(pay.due, Some(ts(2026, 12, 25, 0, 0)));
        assert_eq!(pay.reminder, Some(ts(2026, 12, 25, 7, 0)));
        assert_eq!(pay.steps, vec![Step { title: "Download invoice".into(), done: true }, Step { title: "Pay".into(), done: false }]);

        // Done in Clear Mail, a new task with a step, the list renamed (stored as the app stores them).
        let mut done = pay.clone();
        done.completed = Some(ts(2026, 12, 20, 10, 0));
        e.db(|s| s.save_task(&done)).unwrap();
        let new = Task { list_id: list.id, uid: "local-1".into(), title: "Call the bank".into(), due: Some(ts(2027, 1, 8, 0, 0)), steps: vec![Step { title: "Find IBAN".into(), done: false }], ..Default::default() };
        e.db(|s| s.save_task(&new)).unwrap();
        e.db(|s| {
            s.conn.execute("UPDATE task_lists SET name='Work', renamed=1 WHERE id=?1", rusqlite::params![list.id])?;
            Ok(())
        })
        .unwrap();
        e.sync_task_list(list.id).await.unwrap();
        {
            let st = state.lock().unwrap();
            assert_eq!(st.list_name, "Work");
            assert_eq!(st.tasks[0]["status"], "completed");
            let call = &st.tasks[1];
            assert_eq!(call["title"], "Call the bank");
            assert_eq!(call["dueDateTime"]["dateTime"], "2027-01-08T00:00:00");
            assert_eq!(st.items["T2"][0]["displayName"], "Find IBAN");
        }
        let got = e.tasks(&view).unwrap();
        assert!(got.iter().any(|t| t.uid == "T2" && t.title == "Call the bank"), "the server id replaces the local uid");
        assert_eq!(e.db(|s| s.dirty_tasks(list.id)).unwrap().len(), 0);
        assert_eq!(e.task_lists().unwrap().into_iter().find(|l| l.id == list.id).unwrap().name, "Work");

        // Deleted in Clear Mail → deleted in To Do; deleted in To Do → gone from Clear Mail.
        let t1 = got.iter().find(|t| t.uid == "T1").unwrap().id;
        e.db(|s| s.remove_task(t1)).unwrap();
        state.lock().unwrap().tasks.retain(|t| t["id"] != "T2");
        e.sync_task_list(list.id).await.unwrap();
        assert!(log.lock().unwrap().iter().any(|(m, p, _)| m == "DELETE" && p == "/me/todo/lists/L1/tasks/T1"));
        assert!(state.lock().unwrap().tasks.is_empty());
        assert!(e.tasks(&view).unwrap().is_empty());
    }

    #[tokio::test]
    async fn contacts_sync_with_graph() {
        let state: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(vec![json!({
            "id": "P1", "changeKey": "c1", "displayName": "Ion Popescu", "givenName": "Ion", "surname": "Popescu",
            "emailAddresses": [{"name": "Ion", "address": "ion@delta.ro"}], "businessPhones": ["+40 21 000 0000"], "mobilePhone": "+40 722 000 000",
            "companyName": "Delta SRL", "jobTitle": "CFO", "businessAddress": {"street": "Str. Lungă 1", "city": "București", "countryOrRegion": "România"},
            "birthday": "1980-05-14T00:00:00Z", "categories": ["Clients"]
        })]));
        let s2 = state.clone();
        let handler: Handler = Arc::new(move |m, p, b| {
            let path = p.split('?').next().unwrap();
            let mut list = s2.lock().unwrap();
            match (m, path) {
                ("GET", "/me/contactFolders") => (200, json!({"value": []})),
                ("GET", "/me/contacts") => (200, json!({"value": list.clone()})),
                ("POST", "/me/contacts") => {
                    let mut v = b.clone();
                    v["id"] = json!("P2");
                    v["changeKey"] = json!("c2");
                    list.push(v.clone());
                    (201, v)
                }
                ("GET", x) if x.starts_with("/me/contacts/") => {
                    let id = x.rsplit('/').next().unwrap();
                    (200, list.iter().find(|c| c["id"] == id).cloned().unwrap_or(Value::Null))
                }
                ("PATCH", x) if x.starts_with("/me/contacts/") => {
                    let id = x.rsplit('/').next().unwrap();
                    let c = list.iter_mut().find(|c| c["id"] == id).unwrap();
                    for (k, v) in b.as_object().unwrap() {
                        c[k] = v.clone();
                    }
                    c["changeKey"] = json!("c3");
                    (200, c.clone())
                }
                _ => (404, json!({"error": {"message": format!("no route {m} {p}")}})),
            }
        });
        let (base, log) = mock(handler).await;
        let (e, _dir, a) = engine();
        e.set_setting("graph-test-base", &base).unwrap();
        e.discover_address_books(&a.id).await.unwrap();
        let book = e.address_books().unwrap().into_iter().find(|b| b.kind == "graph").unwrap();
        e.sync_address_book(book.id).await.unwrap();
        let list = e.contacts_list(Some(book.id), "", false).unwrap();
        assert_eq!(list.len(), 1);
        let ion = &list[0].card;
        assert_eq!((ion.company.as_str(), ion.title.as_str(), ion.birthday.as_str()), ("Delta SRL", "CFO", "1980-05-14"));
        assert_eq!(ion.address, "Str. Lungă 1, București, România");
        assert_eq!(ion.phones.len(), 2);
        assert_eq!(ion.groups, vec!["Clients".to_string()]);

        // Edit in Clear Mail: the address stays in its fields when unchanged; a new contact is created.
        // (Stored as save_contact stores them, without its background sync, so the test controls when.)
        let mut c = ion.clone();
        c.title = "CEO".into();
        e.db(|s| s.put_contact(book.id, &c, None, None, true)).unwrap();
        let new = crate::vcard::ContactCard {
            uid: "local-uid".into(),
            first_name: "Maria".into(),
            last_name: "Ionescu".into(),
            emails: vec![crate::vcard::Typed { kind: "work".into(), value: "maria@delta.ro".into() }],
            ..Default::default()
        };
        e.db(|s| s.put_contact(book.id, &new, None, None, true)).unwrap();
        e.sync_address_book(book.id).await.unwrap();
        {
            let srv = state.lock().unwrap();
            assert_eq!(srv[0]["jobTitle"], "CEO");
            assert_eq!(srv[0]["businessAddress"]["city"], "București", "address untouched");
            assert_eq!(srv[1]["emailAddresses"][0]["address"], "maria@delta.ro");
        }
        let list = e.contacts_list(Some(book.id), "", false).unwrap();
        assert_eq!(list.len(), 2);
        assert!(list.iter().any(|c| c.card.uid == "P2"), "the server's id replaces the local uid");
        assert!(log.lock().unwrap().iter().any(|(m, p, _)| m == "PATCH" && p == "/me/contacts/P1"));

        // Deleted in Outlook → gone from Clear Mail.
        state.lock().unwrap().retain(|c| c["id"] != "P2");
        e.sync_address_book(book.id).await.unwrap();
        assert_eq!(e.contacts_list(Some(book.id), "", false).unwrap().len(), 1);
    }
}
