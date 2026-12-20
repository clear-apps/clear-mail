//! Clear Mail Calendar engine: local + CalDAV + ICS calendars, recurrence, iTIP invitations over email
//! (works with invitations from Outlook/Exchange, Teams, Zoom, Google, Webex…), free/busy, reminders.
use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::caldav::Dav;
use crate::calstore::{color_for, CalendarInfo, StoredEvent};
use crate::error::{MailError, Result};
use crate::ical::{self, Attendee, Event};
use crate::model::{Address, IcsPart, OutgoingMessage};
use crate::store::now;
use crate::{parse, MailEngine};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Occurrence {
    pub event_id: i64,
    pub calendar_id: i64,
    pub color: String,
    pub start: i64,
    pub end: i64,
    pub all_day: bool,
    pub summary: String,
    pub location: String,
    pub join_url: Option<String>,
    pub platform: Option<String>,
    pub status: String,
    pub transp: String,
    pub busy_status: Option<String>,
    /// My PARTSTAT when I'm an attendee.
    pub my_status: Option<String>,
    pub recurring: bool,
    pub has_attendees: bool,
    pub organizer_is_me: bool,
    pub private: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EventDetail {
    pub id: i64,
    pub calendar: CalendarInfo,
    pub event: Event,
    pub editable: bool,
    pub organizer_is_me: bool,
    pub my_status: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventInput {
    pub calendar_id: i64,
    pub summary: String,
    #[serde(default)]
    pub location: String,
    #[serde(default)]
    pub description: String,
    pub start: i64,
    pub end: i64,
    #[serde(default)]
    pub all_day: bool,
    #[serde(default)]
    pub rrule: Option<String>,
    #[serde(default)]
    pub attendees: Vec<Attendee>,
    #[serde(default)]
    pub alarm_minutes: Option<i64>,
    /// OPAQUE (busy) | TRANSPARENT (free)
    #[serde(default)]
    pub transp: String,
    /// PUBLIC | PRIVATE
    #[serde(default)]
    pub class: String,
    #[serde(default)]
    pub join_url: Option<String>,
    /// FREE | TENTATIVE | BUSY | OOF
    #[serde(default)]
    pub busy_status: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Conflict {
    pub summary: String,
    pub start: i64,
    pub end: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InviteInfo {
    /// REQUEST | REPLY | CANCEL | COUNTER | PUBLISH
    pub method: String,
    pub event: Event,
    pub account_id: String,
    pub existing_event_id: Option<i64>,
    pub my_status: Option<String>,
    pub conflicts: Vec<Conflict>,
    pub organizer_is_me: bool,
    /// For REPLY: who answered and how.
    pub replied: Option<Attendee>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BusyBlock {
    pub start: i64,
    pub end: i64,
    /// busy | tentative | oof
    pub status: String,
    pub label: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FreeBusy {
    pub email: String,
    pub known: bool,
    pub blocks: Vec<BusyBlock>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Reminder {
    pub event_id: i64,
    pub start: i64,
    pub summary: String,
    pub location: String,
    pub join_url: Option<String>,
    pub platform: Option<String>,
    pub minutes: i64,
}

fn new_uid(email: &str) -> String {
    let domain = email.rsplit_once('@').map(|(_, d)| d).unwrap_or("clear.local");
    format!("{}@{}", uuid::Uuid::new_v4(), domain)
}

fn safe_href(uid: &str) -> String {
    uid.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' { c } else { '-' }).collect::<String>() + ".ics"
}

impl MailEngine {
    fn my_emails(&self) -> Vec<String> {
        self.accounts().map(|a| a.into_iter().map(|a| a.email.to_lowercase()).collect()).unwrap_or_default()
    }

    fn my_status(&self, e: &Event, me: &[String]) -> Option<String> {
        e.attendees.iter().find(|a| me.contains(&a.email.to_lowercase())).map(|a| a.partstat.clone())
    }

    fn organizer_is_me(e: &Event, me: &[String]) -> bool {
        match &e.organizer {
            Some(o) => me.contains(&o.email.to_lowercase()),
            None => true,
        }
    }

    // ── calendars ───────────────────────────────────────────────────────────

    /// Make sure there is always somewhere to put events, even with no server.
    pub fn ensure_local_calendar(&self) -> Result<()> {
        self.db(|s| {
            if !s.calendars()?.iter().any(|c| c.kind == "local") {
                s.add_calendar(None, "Calendar", &color_for(0), "", "local", "", "owner", false)?;
            }
            Ok(())
        })
    }

    pub fn calendars(&self) -> Result<Vec<CalendarInfo>> {
        self.ensure_local_calendar()?;
        self.db(|s| s.calendars())
    }

    pub fn update_calendar(&self, id: i64, name: Option<&str>, color: Option<&str>, visible: Option<bool>) -> Result<()> {
        self.db(|s| s.update_calendar(id, name, color, visible))?;
        (self.notify)("calendar", "");
        Ok(())
    }

    pub fn remove_calendar(&self, id: i64) -> Result<()> {
        self.db(|s| s.delete_calendar(id))?;
        (self.notify)("calendar", "");
        Ok(())
    }

    /// Subscribe to a read-only ICS/webcal URL (holidays, a colleague's published calendar…).
    pub async fn add_subscription(&self, url: &str, name: &str) -> Result<i64> {
        let n = self.calendars()?.len();
        let id = self.db(|s| s.add_calendar(None, name, &color_for(n), url, "subscription", "", "read", true))?;
        self.sync_calendar(id).await?;
        Ok(id)
    }

    /// Discover the account's CalDAV calendars (own and shared with me).
    pub async fn discover_calendars(&self, account_id: &str) -> Result<usize> {
        let acc = self.db(|s| s.account(account_id))?.ok_or_else(|| MailError::Other("account not found".into()))?;
        if self.is_microsoft(account_id) {
            return self.graph_discover_calendars(account_id).await;
        }
        if acc.dav_url.trim().is_empty() {
            return Ok(0);
        }
        let pass = self.credential(account_id).await?;
        let found = Dav::new(&acc.username, &pass)?.discover(&acc.dav_url).await?;
        for c in &found {
            self.db(|s| s.upsert_remote_calendar(account_id, &c.url, &c.name, c.color.as_deref(), &c.owner, &c.permission, c.shared))?;
        }
        (self.notify)("calendar", account_id);
        Ok(found.len())
    }

    pub async fn sync_calendars(&self) {
        if let Ok(accounts) = self.all_accounts() {
            for a in accounts {
                let _ = self.discover_calendars(&a.id).await;
            }
        }
        if let Ok(cals) = self.calendars() {
            for c in cals.iter().filter(|c| c.kind != "local") {
                if let Err(e) = self.sync_calendar(c.id).await {
                    eprintln!("calendar sync {}: {e}", c.name);
                }
            }
        }
        self.republish();
        (self.notify)("calendar", "");
        // Task lists live on the same servers (CalDAV VTODO, Microsoft To Do).
        self.sync_tasks().await;
    }

    async fn dav_for(&self, cal: &CalendarInfo) -> Result<Dav> {
        match &cal.account_id {
            Some(acc) => {
                let a = self.db(|s| s.account(acc))?.ok_or_else(|| MailError::Other("account not found".into()))?;
                Dav::new(&a.username, &self.credential(acc).await?)
            }
            None => Dav::new("", ""),
        }
    }

    pub async fn sync_calendar(&self, id: i64) -> Result<()> {
        let cal = self.db(|s| s.calendar(id))?.ok_or_else(|| MailError::Other("calendar not found".into()))?;
        if cal.kind == "graph" {
            self.sync_graph_calendar(&cal).await?;
            (self.notify)("calendar", "");
            return Ok(());
        }
        let dav = self.dav_for(&cal).await?;
        match cal.kind.as_str() {
            "subscription" => {
                let text = dav.get(&cal.url).await?;
                let parsed = ical::parse(&text);
                let keep: HashSet<(String, i64)> = parsed.events.iter().map(|e| (e.uid.clone(), e.recurrence_id.unwrap_or(0))).collect();
                self.db(|s| {
                    for old in s.calendar_events(id)? {
                        if !keep.contains(&(old.event.uid.clone(), old.event.recurrence_id.unwrap_or(0))) {
                            s.purge_event(old.id)?;
                        }
                    }
                    for e in &parsed.events {
                        s.put_event(id, e, None, None, false)?;
                    }
                    Ok(())
                })?;
            }
            "caldav" => {
                // 1. Push local changes first.
                for d in self.db(|s| s.dirty_events(id))? {
                    let href = d.href.clone().unwrap_or_else(|| format!("{}/{}", cal.url.trim_end_matches('/'), safe_href(&d.event.uid)));
                    if d.deleted {
                        dav.delete(&href, d.etag.as_deref()).await?;
                        self.db(|s| s.purge_event(d.id))?;
                    } else {
                        let ics = self.ics_for_uid(id, &d.event.uid)?;
                        let etag = dav.put(&href, &ics, d.etag.as_deref()).await?;
                        self.db(|s| s.set_event_synced(d.id, &href, etag.as_deref()))?;
                    }
                }
                // 2. Pull: skip when the collection tag didn't change.
                let ctag = dav.ctag(&cal.url).await.ok().flatten();
                if ctag.is_some() && ctag == self.db(|s| s.calendar_ctag(id))? {
                    return Ok(());
                }
                let remote = dav.etags(&cal.url).await?;
                let local = self.db(|s| s.calendar_events(id))?;
                let by_href: HashMap<String, &StoredEvent> = local.iter().filter_map(|e| e.href.clone().map(|h| (h, e))).collect();
                let changed: Vec<String> = remote
                    .iter()
                    .filter(|(h, etag)| by_href.get(h).map(|l| l.etag.as_deref() != Some(etag.as_str())).unwrap_or(true))
                    .map(|(h, _)| h.clone())
                    .collect();
                for chunk in changed.chunks(50) {
                    for (href, etag, data) in dav.multiget(&cal.url, chunk).await? {
                        let parsed = ical::parse(&data);
                        self.db(|s| {
                            for e in &parsed.events {
                                s.put_event(id, e, Some(&href), Some(&etag), false)?;
                            }
                            Ok(())
                        })?;
                    }
                }
                let remote_hrefs: HashSet<&String> = remote.iter().map(|(h, _)| h).collect();
                for l in &local {
                    if let Some(h) = &l.href {
                        if !l.dirty && !remote_hrefs.contains(h) {
                            self.db(|s| s.purge_event(l.id))?;
                        }
                    }
                }
                self.db(|s| s.set_calendar_ctag(id, ctag.as_deref()))?;
            }
            _ => {}
        }
        (self.notify)("calendar", "");
        Ok(())
    }

    /// One CalDAV resource = the master and all its exceptions with the same UID.
    fn ics_for_uid(&self, calendar_id: i64, uid: &str) -> Result<String> {
        let all: Vec<Event> =
            self.db(|s| s.calendar_events(calendar_id))?.into_iter().filter(|e| e.event.uid == uid && !e.deleted).map(|e| e.event).collect();
        Ok(ical::write(&all, None))
    }

    // ── reading ─────────────────────────────────────────────────────────────

    /// Everything visible between `from` and `to` (recurrences expanded, exceptions applied).
    pub fn occurrences(&self, from: i64, to: i64) -> Result<Vec<Occurrence>> {
        let cals = self.calendars()?;
        let visible: Vec<&CalendarInfo> = cals.iter().filter(|c| c.visible).collect();
        let ids: Vec<i64> = visible.iter().map(|c| c.id).collect();
        let color: HashMap<i64, String> = cals.iter().map(|c| (c.id, c.color.clone())).collect();
        let me = self.my_emails();
        let stored = self.db(|s| s.events_between(&ids, from, to))?;
        let exceptions: HashSet<(i64, String, i64)> =
            stored.iter().filter_map(|s| s.event.recurrence_id.map(|r| (s.calendar_id, s.event.uid.clone(), r))).collect();
        let mut out = vec![];
        for s in &stored {
            let e = &s.event;
            for start in ical::occurrences(e, from, to) {
                if e.rrule.is_some() && exceptions.contains(&(s.calendar_id, e.uid.clone(), start)) {
                    continue;
                }
                out.push(Occurrence {
                    event_id: s.id,
                    calendar_id: s.calendar_id,
                    color: color.get(&s.calendar_id).cloned().unwrap_or_default(),
                    start,
                    end: start + (e.end - e.start).max(0),
                    all_day: e.all_day,
                    summary: e.summary.clone(),
                    location: e.location.clone(),
                    join_url: e.join_url.clone(),
                    platform: e.platform.clone(),
                    status: e.status.clone(),
                    transp: e.transp.clone(),
                    busy_status: e.busy_status.clone(),
                    my_status: self.my_status(e, &me),
                    recurring: e.rrule.is_some() || e.recurrence_id.is_some(),
                    has_attendees: !e.attendees.is_empty(),
                    organizer_is_me: Self::organizer_is_me(e, &me),
                    private: e.class == "PRIVATE" || e.class == "CONFIDENTIAL",
                });
            }
        }
        out.sort_by_key(|o| (o.start, o.end));
        Ok(out)
    }

    pub fn event_detail(&self, id: i64) -> Result<EventDetail> {
        let s = self.db(|s| s.event(id))?.ok_or_else(|| MailError::Other("event not found".into()))?;
        let cal = self.db(|st| st.calendar(s.calendar_id))?.ok_or_else(|| MailError::Other("calendar not found".into()))?;
        let me = self.my_emails();
        Ok(EventDetail {
            id,
            editable: matches!(cal.permission.as_str(), "owner" | "edit") && cal.kind != "subscription",
            organizer_is_me: Self::organizer_is_me(&s.event, &me),
            my_status: self.my_status(&s.event, &me),
            event: s.event,
            calendar: cal,
        })
    }

    // ── writing ─────────────────────────────────────────────────────────────

    fn account_for_calendar(&self, cal: &CalendarInfo) -> Result<crate::model::Account> {
        let accounts = self.accounts()?;
        cal.account_id
            .as_ref()
            .and_then(|id| accounts.iter().find(|a| &a.id == id).cloned())
            .or_else(|| accounts.into_iter().next())
            .ok_or_else(|| MailError::Other("add a mail account to send invitations".into()))
    }

    /// Create or update an event; sends invitations/updates to attendees when `send` is true.
    pub async fn save_event(&self, input: &EventInput, existing: Option<i64>, send: bool) -> Result<i64> {
        let r = self.save_event_inner(input, existing, send).await;
        if r.is_ok() {
            self.republish();
        }
        r
    }

    async fn save_event_inner(&self, input: &EventInput, existing: Option<i64>, send: bool) -> Result<i64> {
        let cal = self.db(|s| s.calendar(input.calendar_id))?.ok_or_else(|| MailError::Other("calendar not found".into()))?;
        if !matches!(cal.permission.as_str(), "owner" | "edit") || cal.kind == "subscription" {
            return Err(MailError::Other("this calendar is read-only".into()));
        }
        let prev = match existing {
            Some(id) => self.db(|s| s.event(id))?,
            None => None,
        };
        let acc = self.account_for_calendar(&cal).ok();
        let me_addr = acc.as_ref().map(|a| Attendee { email: a.email.clone(), name: a.display_name.clone(), ..Default::default() });
        let mut e = prev.as_ref().map(|p| p.event.clone()).unwrap_or_default();
        if e.uid.is_empty() {
            e.uid = new_uid(acc.as_ref().map(|a| a.email.as_str()).unwrap_or("clear.local"));
            e.status = "CONFIRMED".into();
        } else {
            e.sequence += 1;
        }
        e.summary = input.summary.clone();
        e.location = input.location.clone();
        e.description = input.description.clone();
        e.start = input.start;
        e.end = input.end.max(input.start);
        e.all_day = input.all_day;
        e.rrule = input.rrule.clone().filter(|r| !r.is_empty());
        e.tzid = Some(ical::system_tz().name().to_string());
        e.alarm_minutes = input.alarm_minutes;
        e.transp = if input.transp.is_empty() { "OPAQUE".into() } else { input.transp.clone() };
        e.class = if input.class.is_empty() { "PUBLIC".into() } else { input.class.clone() };
        e.busy_status = input.busy_status.clone();
        e.join_url = input.join_url.clone().filter(|u| !u.is_empty());
        e.platform = e.join_url.as_deref().and_then(|u| ical::detect_meeting(&[u]).map(|x| x.1));
        // Keep attendees' existing answers; new attendees start as NEEDS-ACTION.
        let old: HashMap<String, Attendee> = e.attendees.iter().map(|a| (a.email.to_lowercase(), a.clone())).collect();
        e.attendees = input
            .attendees
            .iter()
            .map(|a| {
                let mut n = a.clone();
                n.partstat = old.get(&a.email.to_lowercase()).map(|o| o.partstat.clone()).unwrap_or_else(|| "NEEDS-ACTION".into());
                if n.role.is_empty() {
                    n.role = "REQ-PARTICIPANT".into();
                }
                n
            })
            .collect();
        if !e.attendees.is_empty() && e.organizer.is_none() {
            e.organizer = me_addr.clone();
        }
        let removed: Vec<Attendee> = old.values().filter(|o| !e.attendees.iter().any(|a| a.email.eq_ignore_ascii_case(&o.email))).cloned().collect();

        // Moved to another calendar: delete from the old one.
        if let Some(p) = &prev {
            if p.calendar_id != input.calendar_id {
                self.db(|s| s.delete_event(p.id, s.calendar(p.calendar_id)?.is_some_and(|c| c.synced())))?;
            }
        }
        let id = self.db(|s| s.put_event(input.calendar_id, &e, prev.as_ref().and_then(|p| p.href.as_deref()), prev.as_ref().and_then(|p| p.etag.as_deref()), cal.synced()))?;
        (self.notify)("calendar", "");

        // Microsoft 365 sends the invitations itself when the meeting reaches the server.
        if send && cal.kind != "graph" && !e.attendees.is_empty() && Self::organizer_is_me(&e, &self.my_emails()) {
            if let Some(acc) = &acc {
                let to: Vec<Address> = e.attendees.iter().filter(|a| !a.email.eq_ignore_ascii_case(&acc.email)).map(|a| Address { name: a.name.clone(), email: a.email.clone() }).collect();
                if !to.is_empty() {
                    self.send_itip(&acc.id, &to, &e, "REQUEST", &e.summary)?;
                }
                if !removed.is_empty() {
                    let mut c = e.clone();
                    c.status = "CANCELLED".into();
                    let to: Vec<Address> = removed.iter().map(|a| Address { name: a.name.clone(), email: a.email.clone() }).collect();
                    self.send_itip(&acc.id, &to, &c, "CANCEL", &format!("Canceled: {}", e.summary))?;
                }
            }
        }
        if cal.synced() {
            let me = self.clone();
            tokio::spawn(async move {
                let _ = me.sync_calendar(cal.id).await;
            });
        }
        Ok(id)
    }

    /// Delete an event (or just one occurrence of a series). Organizers notify attendees.
    pub async fn delete_event(&self, id: i64, occurrence: Option<i64>, notify: bool) -> Result<()> {
        let r = self.delete_event_inner(id, occurrence, notify).await;
        if r.is_ok() {
            self.republish();
        }
        r
    }

    async fn delete_event_inner(&self, id: i64, occurrence: Option<i64>, notify: bool) -> Result<()> {
        let s = self.db(|st| st.event(id))?.ok_or_else(|| MailError::Other("event not found".into()))?;
        let cal = self.db(|st| st.calendar(s.calendar_id))?.ok_or_else(|| MailError::Other("calendar not found".into()))?;
        let caldav = cal.synced();
        // Microsoft 365 sends the cancellations itself when the meeting is deleted on the server.
        let notify = notify && cal.kind != "graph";
        let mut e = s.event.clone();
        let me = self.my_emails();
        match occurrence.filter(|_| e.rrule.is_some()) {
            Some(at) => {
                e.exdates.push(at);
                e.sequence += 1;
                self.db(|st| st.put_event(s.calendar_id, &e, s.href.as_deref(), s.etag.as_deref(), caldav))?;
            }
            None => self.db(|st| st.delete_event(id, caldav && s.href.is_some()))?,
        }
        if notify && !e.attendees.is_empty() {
            if let Ok(acc) = self.account_for_calendar(&cal) {
                if Self::organizer_is_me(&e, &me) {
                    let mut c = e.clone();
                    c.status = "CANCELLED".into();
                    c.sequence += 1;
                    if let Some(at) = occurrence {
                        c.recurrence_id = Some(at);
                        c.rrule = None;
                        c.start = at;
                        c.end = at + (e.end - e.start);
                    }
                    let to: Vec<Address> = e.attendees.iter().filter(|a| !me.contains(&a.email.to_lowercase())).map(|a| Address { name: a.name.clone(), email: a.email.clone() }).collect();
                    if !to.is_empty() {
                        self.send_itip(&acc.id, &to, &c, "CANCEL", &format!("Canceled: {}", e.summary))?;
                    }
                } else if self.my_status(&e, &me).is_some_and(|p| p != "DECLINED") {
                    // Attendee removing an event they hadn't declined: tell the organizer.
                    self.reply_itip(&acc.id, &e, "DECLINED", None)?;
                }
            }
        }
        (self.notify)("calendar", "");
        if caldav {
            let me2 = self.clone();
            tokio::spawn(async move {
                let _ = me2.sync_calendar(cal.id).await;
            });
        }
        Ok(())
    }

    // ── iTIP over email (iMIP, RFC 6047) ────────────────────────────────────

    fn send_itip(&self, account_id: &str, to: &[Address], e: &Event, method: &str, subject: &str) -> Result<()> {
        let when = crate::model::fmt_when(e);
        let mut text = format!("{}\n{}\n", e.summary, when);
        if !e.location.is_empty() {
            text.push_str(&format!("{}\n", e.location));
        }
        if let Some(u) = &e.join_url {
            text.push_str(&format!("\nJoin: {u}\n"));
        }
        if !e.description.is_empty() {
            text.push_str(&format!("\n{}\n", e.description));
        }
        let html = format!(
            "<div style=\"font-family:Inter,Arial,sans-serif;font-size:14px\"><p><b>{}</b><br>{}{}</p>{}{}</div>",
            html_escape(&e.summary),
            html_escape(&when),
            if e.location.is_empty() { String::new() } else { format!("<br>{}", html_escape(&e.location)) },
            e.join_url.as_ref().map(|u| format!("<p><a href=\"{0}\">Join the meeting</a></p>", html_escape(u))).unwrap_or_default(),
            if e.description.is_empty() { String::new() } else { format!("<p>{}</p>", html_escape(&e.description).replace('\n', "<br>")) },
        );
        let msg = OutgoingMessage {
            account_id: account_id.into(),
            to: to.to_vec(),
            cc: vec![],
            bcc: vec![],
            subject: subject.into(),
            html,
            text,
            in_reply_to: None,
            references: vec![],
            attachments: vec![],
            high_importance: false,
            read_receipt: false,
            reply_to_message: None,
            draft_id: None,
            ics: Some(IcsPart { method: method.into(), content: ical::write(&[e.clone()], Some(method)) }),
            security: None,
            voting: vec![],
            recall_of: None,
            extra_headers: vec![],
        };
        self.queue(&msg, now())?;
        Ok(())
    }

    fn reply_itip(&self, account_id: &str, e: &Event, partstat: &str, comment: Option<&str>) -> Result<()> {
        let Some(org) = &e.organizer else { return Ok(()) };
        let acc = self.db(|s| s.account(account_id))?.ok_or_else(|| MailError::Other("account not found".into()))?;
        let mut r = e.clone();
        let mut me = e
            .attendees
            .iter()
            .find(|a| a.email.eq_ignore_ascii_case(&acc.email))
            .cloned()
            .unwrap_or(Attendee { email: acc.email.clone(), name: acc.display_name.clone(), ..Default::default() });
        me.partstat = partstat.into();
        r.attendees = vec![me];
        r.alarm_minutes = None;
        if let Some(c) = comment.filter(|c| !c.trim().is_empty()) {
            r.description = c.to_string();
        } else {
            r.description.clear();
        }
        let verb = match partstat {
            "ACCEPTED" => "Accepted",
            "TENTATIVE" => "Tentative",
            _ => "Declined",
        };
        self.send_itip(account_id, &[Address { name: org.name.clone(), email: org.email.clone() }], &r, "REPLY", &format!("{verb}: {}", e.summary))
    }

    /// The invitation inside a message, with conflicts and what's already in the calendar.
    pub async fn invite_info(&self, message_id: i64) -> Result<Option<InviteInfo>> {
        let raw = self.raw(message_id).await?;
        let Some(text) = parse::calendar_part(&raw) else { return Ok(None) };
        let cal = ical::parse(&text);
        let Some(event) = cal.events.into_iter().next() else { return Ok(None) };
        let summary = self.db(|s| s.summary(message_id))?.ok_or_else(|| MailError::Other("message not found".into()))?;
        let me = self.my_emails();
        let existing = self.db(|s| s.events_by_uid(&event.uid))?.into_iter().find(|e| e.event.recurrence_id == event.recurrence_id);
        let conflicts = self
            .occurrences(event.start, event.end.max(event.start + 1))?
            .into_iter()
            .filter(|o| o.transp != "TRANSPARENT" && !o.all_day && o.status != "CANCELLED")
            .filter(|o| existing.as_ref().map(|x| x.id != o.event_id).unwrap_or(true))
            .map(|o| Conflict { summary: o.summary, start: o.start, end: o.end })
            .collect();
        let method = cal.method.unwrap_or_else(|| "PUBLISH".into());
        let replied = if method == "REPLY" { event.attendees.first().cloned() } else { None };
        Ok(Some(InviteInfo {
            my_status: existing.as_ref().and_then(|x| self.my_status(&x.event, &me)).or_else(|| self.my_status(&event, &me)),
            organizer_is_me: Self::organizer_is_me(&event, &me),
            existing_event_id: existing.map(|x| x.id),
            account_id: summary.account_id,
            conflicts,
            replied,
            method,
            event,
        }))
    }

    fn default_calendar_for(&self, account_id: &str) -> Result<i64> {
        let cals = self.calendars()?;
        Ok(cals
            .iter()
            .find(|c| c.account_id.as_deref() == Some(account_id) && !c.shared && c.permission == "owner")
            .or_else(|| cals.iter().find(|c| c.kind == "local"))
            .map(|c| c.id)
            .unwrap_or(0))
    }

    /// Accept / Tentative / Decline an invitation from a message (design 6a).
    pub async fn respond(&self, message_id: i64, partstat: &str, calendar_id: Option<i64>, send_reply: bool, comment: Option<&str>) -> Result<i64> {
        let info = self.invite_info(message_id).await?.ok_or_else(|| MailError::Other("no invitation in this message".into()))?;
        let me = self.my_emails();
        let mut e = info.event.clone();
        let acc = self.db(|s| s.account(&info.account_id))?.ok_or_else(|| MailError::Other("account not found".into()))?;
        match e.attendees.iter_mut().find(|a| me.contains(&a.email.to_lowercase())) {
            Some(a) => a.partstat = partstat.into(),
            None => e.attendees.push(Attendee { email: acc.email.clone(), name: acc.display_name.clone(), partstat: partstat.into(), role: "REQ-PARTICIPANT".into(), cutype: "INDIVIDUAL".into() }),
        }
        if e.alarm_minutes.is_none() {
            e.alarm_minutes = Some(15);
        }
        let target = match info.existing_event_id.and_then(|id| self.db(|s| s.event(id)).ok().flatten()) {
            Some(x) => x.calendar_id,
            None => calendar_id.unwrap_or(self.default_calendar_for(&info.account_id)?),
        };
        let cal = self.db(|s| s.calendar(target))?.ok_or_else(|| MailError::Other("calendar not found".into()))?;
        // Microsoft 365 already put the meeting in the calendar when the invitation arrived: answer
        // there (the server replies to the organizer), so the meeting isn't added a second time.
        if cal.kind == "graph" {
            if self.graph_respond(&cal, &e.uid, partstat, send_reply, comment).await? {
                self.sync_calendar(target).await?;
                return Ok(self.db(|s| s.events_by_uid(&e.uid))?.into_iter().find(|x| x.calendar_id == target).map(|x| x.id).unwrap_or(0));
            }
        }
        let existing = info.existing_event_id.and_then(|id| self.db(|s| s.event(id)).ok().flatten());
        let id = if partstat == "DECLINED" {
            if let Some(x) = &existing {
                self.db(|s| s.delete_event(x.id, cal.synced() && x.href.is_some()))?;
            }
            0
        } else {
            // Accepted / tentative meetings go in the calendar (Outlook shows tentative ones striped).
            if partstat == "TENTATIVE" {
                e.busy_status = Some("TENTATIVE".into());
            }
            self.db(|s| s.put_event(target, &e, existing.as_ref().and_then(|x| x.href.as_deref()), existing.as_ref().and_then(|x| x.etag.as_deref()), cal.synced()))?
        };
        if send_reply && e.organizer.as_ref().is_some_and(|o| !me.contains(&o.email.to_lowercase())) {
            self.reply_itip(&info.account_id, &e, partstat, comment)?;
        }
        (self.notify)("calendar", "");
        if cal.synced() {
            let me2 = self.clone();
            tokio::spawn(async move {
                let _ = me2.sync_calendar(target).await;
            });
        }
        Ok(id)
    }

    /// Propose a new time to the organizer (iTIP COUNTER), keeping the invitation tentative.
    pub async fn propose_time(&self, message_id: i64, start: i64, end: i64, comment: Option<&str>) -> Result<()> {
        let info = self.invite_info(message_id).await?.ok_or_else(|| MailError::Other("no invitation in this message".into()))?;
        let Some(org) = info.event.organizer.clone() else { return Err(MailError::Other("the invitation has no organizer".into())) };
        let acc = self.db(|s| s.account(&info.account_id))?.ok_or_else(|| MailError::Other("account not found".into()))?;
        let mut e = info.event.clone();
        e.start = start;
        e.end = end;
        e.attendees = vec![Attendee { email: acc.email.clone(), name: acc.display_name.clone(), partstat: "TENTATIVE".into(), role: "REQ-PARTICIPANT".into(), cutype: "INDIVIDUAL".into() }];
        e.description = comment.unwrap_or_default().to_string();
        self.send_itip(&acc.id, &[Address { name: org.name, email: org.email }], &e, "COUNTER", &format!("New time proposed: {}", info.event.summary))?;
        self.respond(message_id, "TENTATIVE", None, false, None).await?;
        Ok(())
    }

    /// Organizer side: record an attendee's answer (REPLY) or remove a cancelled meeting (CANCEL).
    pub async fn apply_itip(&self, message_id: i64) -> Result<()> {
        let Some(info) = self.invite_info(message_id).await? else { return Ok(()) };
        let Some(id) = info.existing_event_id else { return Ok(()) };
        let s = self.db(|st| st.event(id))?.ok_or_else(|| MailError::Other("event not found".into()))?;
        let cal = self.db(|st| st.calendar(s.calendar_id))?.ok_or_else(|| MailError::Other("calendar not found".into()))?;
        let caldav = cal.synced();
        match info.method.as_str() {
            "REPLY" => {
                let mut e = s.event.clone();
                if let Some(r) = &info.replied {
                    if let Some(a) = e.attendees.iter_mut().find(|a| a.email.eq_ignore_ascii_case(&r.email)) {
                        a.partstat = r.partstat.clone();
                    }
                }
                self.db(|st| st.put_event(s.calendar_id, &e, s.href.as_deref(), s.etag.as_deref(), caldav))?;
            }
            "CANCEL" => self.db(|st| st.delete_event(id, caldav && s.href.is_some()))?,
            _ => {}
        }
        (self.notify)("calendar", "");
        Ok(())
    }

    // ── free/busy (scheduling assistant, design 5b) ─────────────────────────

    pub fn free_busy(&self, emails: &[String], from: i64, to: i64) -> Result<Vec<FreeBusy>> {
        let me = self.my_emails();
        let cals = self.calendars()?;
        let mut out = vec![];
        for email in emails {
            let e = email.to_lowercase();
            let local_part = e.split('@').next().unwrap_or("").to_string();
            let ids: Vec<i64> = if me.contains(&e) {
                cals.iter().filter(|c| !c.shared && c.kind != "subscription").map(|c| c.id).collect()
            } else {
                cals.iter()
                    .filter(|c| c.shared && !local_part.is_empty() && (c.owner.to_lowercase().contains(&local_part) || c.name.to_lowercase().contains(&local_part)))
                    .map(|c| c.id)
                    .collect()
            };
            if ids.is_empty() {
                out.push(FreeBusy { email: email.clone(), known: false, blocks: vec![] });
                continue;
            }
            let stored = self.db(|s| s.events_between(&ids, from, to))?;
            let mut blocks = vec![];
            for s in &stored {
                let ev = &s.event;
                if ev.transp == "TRANSPARENT" || ev.status == "CANCELLED" {
                    continue;
                }
                for start in ical::occurrences(ev, from, to) {
                    let status = match ev.busy_status.as_deref() {
                        Some("OOF") => "oof",
                        Some("TENTATIVE") => "tentative",
                        Some("FREE") => continue,
                        _ if ev.status == "TENTATIVE" => "tentative",
                        _ => "busy",
                    };
                    let private = ev.class == "PRIVATE" || ev.class == "CONFIDENTIAL";
                    blocks.push(BusyBlock {
                        start,
                        end: start + (ev.end - ev.start),
                        status: status.into(),
                        label: if private || !me.contains(&e) { None } else { Some(ev.summary.clone()) },
                    });
                }
            }
            blocks.sort_by_key(|b| b.start);
            out.push(FreeBusy { email: email.clone(), known: true, blocks });
        }
        Ok(out)
    }

    /// Free slots of `minutes` length when everyone known is free, within working hours (09–18 local).
    pub fn suggest_times(&self, emails: &[String], day_start: i64, minutes: i64) -> Result<Vec<i64>> {
        let fb = self.free_busy(emails, day_start, day_start + 86_400)?;
        let busy: Vec<(i64, i64)> = fb.iter().flat_map(|f| f.blocks.iter().filter(|b| b.status != "tentative").map(|b| (b.start, b.end))).collect();
        let (from, to) = (day_start + 9 * 3600, day_start + 18 * 3600);
        let step = 30 * 60;
        let mut out = vec![];
        let mut t = from;
        while t + minutes * 60 <= to && out.len() < 3 {
            let end = t + minutes * 60;
            if t > now() && !busy.iter().any(|(s, e)| *s < end && *e > t) {
                out.push(t);
                t = end;
            } else {
                t += step;
            }
        }
        Ok(out)
    }

    // ── reminders (design 6b: notification, Join a minute before) ───────────

    pub fn due_reminders(&self) -> Result<Vec<Reminder>> {
        let t = now();
        let occ = self.occurrences(t - 60, t + 26 * 3600)?;
        let mut out = vec![];
        let mut fired = self.fired.lock().unwrap();
        for o in occ {
            if o.all_day || o.status == "CANCELLED" || o.my_status.as_deref() == Some("DECLINED") {
                continue;
            }
            let Some(detail) = self.db(|s| s.event(o.event_id)).ok().flatten() else { continue };
            let mut alarms = vec![];
            if let Some(m) = detail.event.alarm_minutes {
                alarms.push(m);
            }
            if o.join_url.is_some() {
                alarms.push(1); // online meetings: "Starting in 1 min · Join now"
            }
            for m in alarms {
                let at = o.start - m * 60;
                if at <= t && t < o.start + 300 && fired.insert((o.event_id, o.start, m)) {
                    out.push(Reminder {
                        event_id: o.event_id,
                        start: o.start,
                        summary: o.summary.clone(),
                        location: o.location.clone(),
                        join_url: o.join_url.clone(),
                        platform: o.platform.clone(),
                        minutes: m,
                    });
                }
            }
        }
        Ok(out)
    }
}

pub(crate) fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}
