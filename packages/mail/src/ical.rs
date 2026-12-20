//! iCalendar (RFC 5545) parsing and writing, plus iTIP methods (RFC 5546) used by invitations
//! from Outlook/Exchange, Teams, Zoom, Google Meet, Webex, GoTo, Jitsi and any CalDAV server.
use chrono::{DateTime, Datelike, LocalResult, NaiveDate, NaiveDateTime, Offset, TimeZone, Utc};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Attendee {
    pub email: String,
    pub name: String,
    /// NEEDS-ACTION | ACCEPTED | DECLINED | TENTATIVE | DELEGATED
    pub partstat: String,
    /// REQ-PARTICIPANT | OPT-PARTICIPANT | CHAIR | NON-PARTICIPANT
    pub role: String,
    /// INDIVIDUAL | ROOM | RESOURCE | GROUP
    pub cutype: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Event {
    pub uid: String,
    pub sequence: i64,
    pub summary: String,
    pub description: String,
    pub location: String,
    /// Unix seconds (UTC). For all-day events: midnight UTC of the start date.
    pub start: i64,
    /// Exclusive end, same convention as `start`.
    pub end: i64,
    pub all_day: bool,
    /// IANA zone the event was written in (for recurrence expansion across DST).
    pub tzid: Option<String>,
    pub rrule: Option<String>,
    /// Excluded occurrences (unix seconds).
    pub exdates: Vec<i64>,
    /// Set on an exception instance of a recurring event (the original start it replaces).
    pub recurrence_id: Option<i64>,
    pub organizer: Option<Attendee>,
    pub attendees: Vec<Attendee>,
    /// CONFIRMED | TENTATIVE | CANCELLED
    pub status: String,
    /// OPAQUE (busy) | TRANSPARENT (free)
    pub transp: String,
    /// PUBLIC | PRIVATE | CONFIDENTIAL
    pub class: String,
    pub url: Option<String>,
    /// Minutes before start for the first display alarm.
    pub alarm_minutes: Option<i64>,
    /// Detected online meeting join link and platform.
    pub join_url: Option<String>,
    pub platform: Option<String>,
    /// Microsoft "show as" (FREE/TENTATIVE/BUSY/OOF) when present.
    pub busy_status: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Calendar {
    pub method: Option<String>,
    pub events: Vec<Event>,
}

// ── low-level content lines ──────────────────────────────────────────────

#[derive(Debug, Clone)]
struct Prop {
    name: String,
    params: Vec<(String, String)>,
    value: String,
}

impl Prop {
    fn param(&self, k: &str) -> Option<&str> {
        self.params.iter().find(|(n, _)| n.eq_ignore_ascii_case(k)).map(|(_, v)| v.as_str())
    }
}

fn unfold(src: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for line in src.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if (line.starts_with(' ') || line.starts_with('\t')) && !out.is_empty() {
            out.last_mut().unwrap().push_str(&line[1..]);
        } else if !line.is_empty() {
            out.push(line.to_string());
        }
    }
    out
}

fn parse_line(line: &str) -> Option<Prop> {
    // NAME;PARAM=VALUE;PARAM="quoted;value":VALUE — colons inside quoted params don't end the name part.
    let mut in_quote = false;
    let mut split = None;
    for (i, c) in line.char_indices() {
        match c {
            '"' => in_quote = !in_quote,
            ':' if !in_quote => {
                split = Some(i);
                break;
            }
            _ => {}
        }
    }
    let i = split?;
    let (head, value) = (&line[..i], &line[i + 1..]);
    let mut parts = vec![];
    let mut cur = String::new();
    in_quote = false;
    for c in head.chars() {
        match c {
            '"' => in_quote = !in_quote,
            ';' if !in_quote => parts.push(std::mem::take(&mut cur)),
            _ => cur.push(c),
        }
    }
    parts.push(cur);
    let name = parts.remove(0).to_ascii_uppercase();
    let params = parts
        .into_iter()
        .filter_map(|p| p.split_once('=').map(|(k, v)| (k.to_ascii_uppercase(), v.to_string())))
        .collect();
    Some(Prop { name, params, value: value.to_string() })
}

fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c == '\\' {
            match it.next() {
                Some('n') | Some('N') => out.push('\n'),
                Some(o) => out.push(o),
                None => {}
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace(';', "\\;").replace(',', "\\,").replace("\r\n", "\\n").replace('\n', "\\n")
}

// ── time zones ───────────────────────────────────────────────────────────

/// Windows time zone names (used by Outlook/Exchange/Teams) → IANA. CLDR windowsZones, common subset.
const WINDOWS_TZ: &[(&str, &str)] = &[
    ("GTB Standard Time", "Europe/Bucharest"),
    ("E. Europe Standard Time", "Europe/Chisinau"),
    ("FLE Standard Time", "Europe/Kiev"),
    ("W. Europe Standard Time", "Europe/Berlin"),
    ("Central Europe Standard Time", "Europe/Budapest"),
    ("Central European Standard Time", "Europe/Warsaw"),
    ("Romance Standard Time", "Europe/Paris"),
    ("GMT Standard Time", "Europe/London"),
    ("Greenwich Standard Time", "Atlantic/Reykjavik"),
    ("UTC", "UTC"),
    ("Coordinated Universal Time", "UTC"),
    ("Russian Standard Time", "Europe/Moscow"),
    ("Turkey Standard Time", "Europe/Istanbul"),
    ("Israel Standard Time", "Asia/Jerusalem"),
    ("Arabian Standard Time", "Asia/Dubai"),
    ("India Standard Time", "Asia/Kolkata"),
    ("China Standard Time", "Asia/Shanghai"),
    ("Singapore Standard Time", "Asia/Singapore"),
    ("Tokyo Standard Time", "Asia/Tokyo"),
    ("Korea Standard Time", "Asia/Seoul"),
    ("AUS Eastern Standard Time", "Australia/Sydney"),
    ("New Zealand Standard Time", "Pacific/Auckland"),
    ("Eastern Standard Time", "America/New_York"),
    ("Central Standard Time", "America/Chicago"),
    ("Mountain Standard Time", "America/Denver"),
    ("US Mountain Standard Time", "America/Phoenix"),
    ("Pacific Standard Time", "America/Los_Angeles"),
    ("Alaskan Standard Time", "America/Anchorage"),
    ("Hawaiian Standard Time", "Pacific/Honolulu"),
    ("Atlantic Standard Time", "America/Halifax"),
    ("SA Eastern Standard Time", "America/Cayenne"),
    ("E. South America Standard Time", "America/Sao_Paulo"),
    ("Argentina Standard Time", "America/Buenos_Aires"),
    ("Mexico Standard Time", "America/Mexico_City"),
    ("Canada Central Standard Time", "America/Regina"),
    ("South Africa Standard Time", "Africa/Johannesburg"),
    ("Egypt Standard Time", "Africa/Cairo"),
    ("W. Central Africa Standard Time", "Africa/Lagos"),
    ("Pakistan Standard Time", "Asia/Karachi"),
    ("SE Asia Standard Time", "Asia/Bangkok"),
    ("Taipei Standard Time", "Asia/Taipei"),
];

/// City names Outlook puts in display-style TZIDs like "(UTC+02:00) Athens, Bucharest".
const CITY_TZ: &[(&str, &str)] = &[
    ("bucharest", "Europe/Bucharest"),
    ("bucuresti", "Europe/Bucharest"),
    ("athens", "Europe/Athens"),
    ("chisinau", "Europe/Chisinau"),
    ("kyiv", "Europe/Kiev"),
    ("helsinki", "Europe/Helsinki"),
    ("amsterdam", "Europe/Amsterdam"),
    ("berlin", "Europe/Berlin"),
    ("vienna", "Europe/Vienna"),
    ("rome", "Europe/Rome"),
    ("paris", "Europe/Paris"),
    ("madrid", "Europe/Madrid"),
    ("brussels", "Europe/Brussels"),
    ("budapest", "Europe/Budapest"),
    ("prague", "Europe/Prague"),
    ("warsaw", "Europe/Warsaw"),
    ("london", "Europe/London"),
    ("dublin", "Europe/Dublin"),
    ("lisbon", "Europe/Lisbon"),
    ("istanbul", "Europe/Istanbul"),
    ("moscow", "Europe/Moscow"),
    ("new york", "America/New_York"),
    ("eastern time", "America/New_York"),
    ("central time", "America/Chicago"),
    ("pacific time", "America/Los_Angeles"),
];

pub fn resolve_tz(tzid: &str) -> Option<Tz> {
    let id = tzid.trim().trim_matches('"').trim_start_matches('/');
    if let Ok(tz) = id.parse::<Tz>() {
        return Some(tz);
    }
    // Some servers prefix IANA ids ("/mozilla.org/20050126_1/Europe/Bucharest").
    if let Some(pos) = id.find(|c: char| c.is_ascii_uppercase()).filter(|&p| p > 0) {
        if let Ok(tz) = id[pos..].parse::<Tz>() {
            return Some(tz);
        }
    }
    if let Some((_, iana)) = WINDOWS_TZ.iter().find(|(w, _)| w.eq_ignore_ascii_case(id)) {
        return iana.parse().ok();
    }
    let lower = id.to_lowercase();
    CITY_TZ.iter().find(|(c, _)| lower.contains(c)).and_then(|(_, iana)| iana.parse().ok())
}

/// Windows time zone name for an IANA zone ("Europe/Bucharest" → "GTB Standard Time"), when known.
pub fn windows_tz_name(iana: &str) -> Option<&'static str> {
    WINDOWS_TZ.iter().find(|(_, i)| *i == iana).map(|(w, _)| *w)
}

/// The computer's own IANA zone (falls back to UTC).
pub fn system_tz() -> Tz {
    iana_time_zone::get_timezone().ok().and_then(|z| z.parse().ok()).unwrap_or(Tz::UTC)
}

fn from_local<T: TimeZone>(tz: &T, naive: NaiveDateTime) -> i64 {
    match tz.from_local_datetime(&naive) {
        LocalResult::Single(d) => d.timestamp(),
        LocalResult::Ambiguous(a, _) => a.timestamp(),
        // In the spring-forward gap: move forward an hour, as calendar apps do.
        LocalResult::None => tz.from_local_datetime(&(naive + chrono::Duration::hours(1))).earliest().map(|d| d.timestamp()).unwrap_or(0),
    }
}

/// Parse a DATE or DATE-TIME property → (unix seconds, all_day, tzid used).
fn parse_time(p: &Prop, vtz_offsets: &[(String, i32)]) -> Option<(i64, bool, Option<String>)> {
    let v = p.value.trim();
    if p.param("VALUE").is_some_and(|x| x.eq_ignore_ascii_case("DATE")) || (v.len() == 8 && v.chars().all(|c| c.is_ascii_digit())) {
        let d = NaiveDate::parse_from_str(&v[..8], "%Y%m%d").ok()?;
        return Some((d.and_hms_opt(0, 0, 0)?.and_utc().timestamp(), true, None));
    }
    if let Some(z) = v.strip_suffix('Z') {
        let n = NaiveDateTime::parse_from_str(z, "%Y%m%dT%H%M%S").ok()?;
        return Some((n.and_utc().timestamp(), false, None));
    }
    let n = NaiveDateTime::parse_from_str(v, "%Y%m%dT%H%M%S").ok()?;
    if let Some(tzid) = p.param("TZID") {
        if let Some(tz) = resolve_tz(tzid) {
            return Some((from_local(&tz, n), false, Some(tz.name().to_string())));
        }
        // Unknown zone name: use the standard offset from its VTIMEZONE block.
        if let Some((_, off)) = vtz_offsets.iter().find(|(id, _)| id == tzid) {
            let fixed = chrono::FixedOffset::east_opt(*off)?;
            return Some((from_local(&fixed, n), false, None));
        }
    }
    // Floating time: the user's own zone.
    let tz = system_tz();
    Some((from_local(&tz, n), false, Some(tz.name().to_string())))
}

fn parse_offset(s: &str) -> Option<i32> {
    let s = s.trim();
    let sign = if s.starts_with('-') { -1 } else { 1 };
    let d = s.trim_start_matches(['+', '-']);
    if d.len() < 4 {
        return None;
    }
    let h: i32 = d[0..2].parse().ok()?;
    let m: i32 = d[2..4].parse().ok()?;
    Some(sign * (h * 3600 + m * 60))
}

fn parse_duration(s: &str) -> Option<i64> {
    // RFC 5545 duration: [+-]P[nW][nD][T[nH][nM][nS]]
    let s = s.trim();
    let (neg, s) = match s.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, s.trim_start_matches('+')),
    };
    let s = s.strip_prefix('P')?;
    let mut total = 0i64;
    let mut num = String::new();
    let mut time = false;
    for c in s.chars() {
        match c {
            'T' => time = true,
            '0'..='9' => num.push(c),
            _ => {
                let n: i64 = num.parse().ok()?;
                num.clear();
                total += n * match (c, time) {
                    ('W', _) => 604_800,
                    ('D', _) => 86_400,
                    ('H', true) => 3600,
                    ('M', true) => 60,
                    ('S', true) => 1,
                    _ => return None,
                };
            }
        }
    }
    Some(if neg { -total } else { total })
}

fn parse_person(p: &Prop) -> Attendee {
    let email = p.value.trim().trim_start_matches("mailto:").trim_start_matches("MAILTO:").to_string();
    Attendee {
        name: p.param("CN").map(|s| s.trim_matches('"').to_string()).unwrap_or_default(),
        partstat: p.param("PARTSTAT").unwrap_or("NEEDS-ACTION").to_ascii_uppercase(),
        role: p.param("ROLE").unwrap_or("REQ-PARTICIPANT").to_ascii_uppercase(),
        cutype: p.param("CUTYPE").unwrap_or("INDIVIDUAL").to_ascii_uppercase(),
        email,
    }
}

// ── online meeting detection (design 6a "Recognised automatically") ──────

const PLATFORMS: &[(&str, &str)] = &[
    ("teams.microsoft.com", "teams"),
    ("teams.live.com", "teams"),
    ("zoom.us", "zoom"),
    ("zoomgov.com", "zoom"),
    ("webex.com", "webex"),
    ("meet.google.com", "meet"),
    ("gotomeeting.com", "goto"),
    ("gotomeet.me", "goto"),
    ("meet.goto.com", "goto"),
    ("app.slack.com/huddle", "slack"),
    ("whereby.com", "whereby"),
    ("meet.jit.si", "jitsi"),
    ("8x8.vc", "jitsi"),
    ("/clear-meet/", "clear"),
];

/// Find the first join link in the text and which platform it belongs to.
pub fn detect_meeting(texts: &[&str]) -> Option<(String, String)> {
    for t in texts {
        for word in t.split(|c: char| c.is_whitespace() || c == '<' || c == '>' || c == '"' || c == '\'' || c == '(' || c == ')') {
            let w = word.trim_end_matches(['.', ',', ';']);
            if !(w.starts_with("https://") || w.starts_with("http://")) {
                continue;
            }
            let l = w.to_ascii_lowercase();
            if let Some((_, p)) = PLATFORMS.iter().find(|(d, _)| l.contains(d)) {
                // Zoom/Teams links in descriptions are sometimes wrapped by safelinks; skip those.
                if l.contains("safelinks.protection.outlook.com") {
                    continue;
                }
                return Some((w.to_string(), p.to_string()));
            }
        }
    }
    None
}

// ── parse ────────────────────────────────────────────────────────────────

pub fn parse(src: &str) -> Calendar {
    let lines = unfold(src);
    let mut cal = Calendar::default();
    // First pass: VTIMEZONE standard offsets for non-standard TZIDs.
    let mut vtz: Vec<(String, i32)> = vec![];
    {
        let mut cur_tz: Option<String> = None;
        let mut in_std = false;
        for l in &lines {
            let Some(p) = parse_line(l) else { continue };
            match (p.name.as_str(), p.value.to_ascii_uppercase().as_str()) {
                ("BEGIN", "VTIMEZONE") => cur_tz = None,
                ("TZID", _) => cur_tz = Some(p.value.clone()),
                ("BEGIN", "STANDARD") => in_std = true,
                ("END", "STANDARD") => in_std = false,
                ("TZOFFSETTO", _) if in_std => {
                    if let (Some(id), Some(off)) = (&cur_tz, parse_offset(&p.value)) {
                        vtz.push((id.clone(), off));
                    }
                }
                _ => {}
            }
        }
    }

    let mut ev: Option<Event> = None;
    let mut depth_alarm = false;
    let mut duration: Option<i64> = None;
    let mut has_end = false;
    let mut x_join: Vec<String> = vec![];
    for l in &lines {
        let Some(p) = parse_line(l) else { continue };
        let upper = p.value.to_ascii_uppercase();
        match (p.name.as_str(), upper.as_str()) {
            ("METHOD", _) if ev.is_none() => cal.method = Some(upper.clone()),
            ("BEGIN", "VEVENT") => {
                ev = Some(Event { status: "CONFIRMED".into(), transp: "OPAQUE".into(), class: "PUBLIC".into(), ..Default::default() });
                duration = None;
                has_end = false;
                x_join.clear();
            }
            ("BEGIN", "VALARM") => depth_alarm = true,
            ("END", "VALARM") => depth_alarm = false,
            ("END", "VEVENT") => {
                if let Some(mut e) = ev.take() {
                    if !has_end {
                        e.end = e.start + duration.unwrap_or(if e.all_day { 86_400 } else { 0 });
                    }
                    let joined = x_join.join(" ");
                    if let Some((url, platform)) =
                        detect_meeting(&[&joined, &e.location, e.url.as_deref().unwrap_or(""), &e.description])
                    {
                        e.join_url = Some(url);
                        e.platform = Some(platform);
                    }
                    cal.events.push(e);
                }
            }
            _ => {
                let Some(e) = ev.as_mut() else { continue };
                if depth_alarm {
                    if p.name == "TRIGGER" && e.alarm_minutes.is_none() {
                        if let Some(d) = parse_duration(&p.value) {
                            e.alarm_minutes = Some((-d / 60).max(0));
                        }
                    }
                    continue;
                }
                match p.name.as_str() {
                    "UID" => e.uid = p.value.clone(),
                    "SEQUENCE" => e.sequence = p.value.trim().parse().unwrap_or(0),
                    "SUMMARY" => e.summary = unescape(&p.value),
                    "DESCRIPTION" => e.description = unescape(&p.value),
                    "LOCATION" => e.location = unescape(&p.value),
                    "URL" => e.url = Some(p.value.clone()),
                    "STATUS" => e.status = upper.clone(),
                    "TRANSP" => e.transp = upper.clone(),
                    "CLASS" => e.class = upper.clone(),
                    "RRULE" => e.rrule = Some(p.value.clone()),
                    "DTSTART" => {
                        if let Some((t, all, tz)) = parse_time(&p, &vtz) {
                            e.start = t;
                            e.all_day = all;
                            e.tzid = tz;
                        }
                    }
                    "DTEND" | "DUE" => {
                        if let Some((t, _, _)) = parse_time(&p, &vtz) {
                            e.end = t;
                            has_end = true;
                        }
                    }
                    "DURATION" => duration = parse_duration(&p.value),
                    "RECURRENCE-ID" => e.recurrence_id = parse_time(&p, &vtz).map(|x| x.0),
                    "EXDATE" => {
                        for v in p.value.split(',') {
                            let one = Prop { value: v.to_string(), ..p.clone() };
                            if let Some((t, _, _)) = parse_time(&one, &vtz) {
                                e.exdates.push(t);
                            }
                        }
                    }
                    "ORGANIZER" => e.organizer = Some(parse_person(&p)),
                    "ATTENDEE" => e.attendees.push(parse_person(&p)),
                    "X-MICROSOFT-CDO-BUSYSTATUS" => e.busy_status = Some(upper.clone()),
                    "X-MICROSOFT-SKYPETEAMSMEETINGURL" | "X-GOOGLE-CONFERENCE" | "CONFERENCE" | "X-ZOOM-JOIN-URL" => {
                        x_join.push(p.value.clone())
                    }
                    _ => {}
                }
            }
        }
    }
    cal
}

// ── write ────────────────────────────────────────────────────────────────

fn fold(line: &str) -> String {
    // Fold at 75 octets without splitting UTF-8 characters.
    let mut out = String::new();
    let mut count = 0;
    for c in line.chars() {
        let n = c.len_utf8();
        if count + n > 75 {
            out.push_str("\r\n ");
            count = 1;
        }
        out.push(c);
        count += n;
    }
    out.push_str("\r\n");
    out
}

fn utc(ts: i64) -> String {
    Utc.timestamp_opt(ts, 0).single().map(|d| d.format("%Y%m%dT%H%M%SZ").to_string()).unwrap_or_default()
}

fn date(ts: i64) -> String {
    Utc.timestamp_opt(ts, 0).single().map(|d| d.format("%Y%m%d").to_string()).unwrap_or_default()
}

fn person(prefix: &str, a: &Attendee, with_status: bool) -> String {
    let mut s = prefix.to_string();
    if !a.name.is_empty() {
        s.push_str(&format!(";CN=\"{}\"", a.name.replace('"', "'")));
    }
    if with_status {
        if !a.cutype.is_empty() && a.cutype != "INDIVIDUAL" {
            s.push_str(&format!(";CUTYPE={}", a.cutype));
        }
        s.push_str(&format!(";ROLE={}", if a.role.is_empty() { "REQ-PARTICIPANT" } else { &a.role }));
        s.push_str(&format!(";PARTSTAT={}", if a.partstat.is_empty() { "NEEDS-ACTION" } else { &a.partstat }));
        if a.partstat.is_empty() || a.partstat == "NEEDS-ACTION" {
            s.push_str(";RSVP=TRUE");
        }
    }
    s.push_str(&format!(":mailto:{}", a.email));
    s
}

/// VTIMEZONE for recurring events (so Outlook and others expand them in the right zone across DST).
/// EU and US rules cover the zones this company uses; other zones get a fixed-offset definition.
fn vtimezone(tz: Tz) -> String {
    let year = Utc::now().year();
    let jan = tz.with_ymd_and_hms(year, 1, 15, 12, 0, 0).single().map(|d| d.offset().fix().local_minus_utc()).unwrap_or(0);
    let jul = tz.with_ymd_and_hms(year, 7, 15, 12, 0, 0).single().map(|d| d.offset().fix().local_minus_utc()).unwrap_or(0);
    let off = |s: i32| format!("{}{:02}{:02}", if s < 0 { '-' } else { '+' }, s.abs() / 3600, (s.abs() % 3600) / 60);
    let name = tz.name();
    let mut v = format!("BEGIN:VTIMEZONE\r\nTZID:{name}\r\n");
    if jan == jul {
        v.push_str(&format!("BEGIN:STANDARD\r\nDTSTART:19700101T000000\r\nTZOFFSETFROM:{}\r\nTZOFFSETTO:{}\r\nEND:STANDARD\r\n", off(jan), off(jan)));
    } else {
        let (std, dst) = if jan < jul { (jan, jul) } else { (jul, jan) };
        // DTSTART = first transition in 1970 (local wall time), plus the yearly rule.
        let (dst_start, dst_rule, std_start, std_rule) = if name.starts_with("America/") {
            // US: 2nd Sunday of March 02:00 → 1st Sunday of November 02:00.
            ("19700308T020000".to_string(), "FREQ=YEARLY;BYMONTH=3;BYDAY=2SU", "19701101T020000".to_string(), "FREQ=YEARLY;BYMONTH=11;BYDAY=1SU")
        } else {
            // EU: last Sunday of March / October, at 01:00 UTC expressed in local time.
            let at = |o: i32| format!("T{:02}0000", (1 + o / 3600).rem_euclid(24));
            (format!("19700329{}", at(std)), "FREQ=YEARLY;BYMONTH=3;BYDAY=-1SU", format!("19701025{}", at(dst)), "FREQ=YEARLY;BYMONTH=10;BYDAY=-1SU")
        };
        v.push_str(&format!(
            "BEGIN:DAYLIGHT\r\nDTSTART:{dst_start}\r\nTZOFFSETFROM:{}\r\nTZOFFSETTO:{}\r\nRRULE:{dst_rule}\r\nEND:DAYLIGHT\r\n",
            off(std),
            off(dst),
        ));
        v.push_str(&format!(
            "BEGIN:STANDARD\r\nDTSTART:{std_start}\r\nTZOFFSETFROM:{}\r\nTZOFFSETTO:{}\r\nRRULE:{std_rule}\r\nEND:STANDARD\r\n",
            off(dst),
            off(std),
        ));
    }
    v.push_str("END:VTIMEZONE\r\n");
    v
}

fn local_stamp(tz: Tz, ts: i64) -> String {
    tz.timestamp_opt(ts, 0).single().map(|d| d.format("%Y%m%dT%H%M%S").to_string()).unwrap_or_default()
}

/// Write one VCALENDAR with the given events. `method`: Some("REQUEST" | "REPLY" | "CANCEL" | "COUNTER").
pub fn write(events: &[Event], method: Option<&str>) -> String {
    let mut out = String::new();
    out.push_str("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Clear//Clear Mail Mail//EN\r\nCALSCALE:GREGORIAN\r\n");
    if let Some(m) = method {
        out.push_str(&format!("METHOD:{m}\r\n"));
    }
    let zones: std::collections::BTreeSet<String> =
        events.iter().filter(|e| e.rrule.is_some() && !e.all_day).filter_map(|e| e.tzid.clone()).collect();
    for z in zones {
        if let Ok(tz) = z.parse::<Tz>() {
            out.push_str(&vtimezone(tz));
        }
    }
    for e in events {
        let mut lines: Vec<String> = vec!["BEGIN:VEVENT".into()];
        lines.push(format!("UID:{}", e.uid));
        lines.push(format!("DTSTAMP:{}", utc(Utc::now().timestamp())));
        lines.push(format!("SEQUENCE:{}", e.sequence));
        let tz = e.tzid.as_deref().and_then(|z| z.parse::<Tz>().ok()).filter(|_| e.rrule.is_some());
        if e.all_day {
            lines.push(format!("DTSTART;VALUE=DATE:{}", date(e.start)));
            lines.push(format!("DTEND;VALUE=DATE:{}", date(e.end.max(e.start + 86_400))));
        } else if let Some(tz) = tz {
            lines.push(format!("DTSTART;TZID={}:{}", tz.name(), local_stamp(tz, e.start)));
            lines.push(format!("DTEND;TZID={}:{}", tz.name(), local_stamp(tz, e.end)));
        } else {
            lines.push(format!("DTSTART:{}", utc(e.start)));
            lines.push(format!("DTEND:{}", utc(e.end)));
        }
        if let Some(r) = &e.recurrence_id {
            lines.push(format!("RECURRENCE-ID:{}", utc(*r)));
        }
        if let Some(r) = &e.rrule {
            lines.push(format!("RRULE:{r}"));
        }
        for x in &e.exdates {
            match tz {
                Some(tz) => lines.push(format!("EXDATE;TZID={}:{}", tz.name(), local_stamp(tz, *x))),
                None => lines.push(format!("EXDATE:{}", utc(*x))),
            }
        }
        lines.push(format!("SUMMARY:{}", escape(&e.summary)));
        if !e.description.is_empty() {
            lines.push(format!("DESCRIPTION:{}", escape(&e.description)));
        }
        if !e.location.is_empty() {
            lines.push(format!("LOCATION:{}", escape(&e.location)));
        }
        if let Some(u) = e.join_url.as_ref().or(e.url.as_ref()) {
            lines.push(format!("URL:{u}"));
        }
        lines.push(format!("STATUS:{}", if e.status.is_empty() { "CONFIRMED" } else { &e.status }));
        lines.push(format!("TRANSP:{}", if e.transp.is_empty() { "OPAQUE" } else { &e.transp }));
        lines.push(format!("CLASS:{}", if e.class.is_empty() { "PUBLIC" } else { &e.class }));
        if let Some(b) = &e.busy_status {
            lines.push(format!("X-MICROSOFT-CDO-BUSYSTATUS:{b}"));
        }
        if let Some(o) = &e.organizer {
            lines.push(person("ORGANIZER", o, false));
        }
        for a in &e.attendees {
            lines.push(person("ATTENDEE", a, true));
        }
        if let Some(m) = e.alarm_minutes {
            lines.push("BEGIN:VALARM".into());
            lines.push("ACTION:DISPLAY".into());
            lines.push(format!("DESCRIPTION:{}", escape(&e.summary)));
            lines.push(format!("TRIGGER:-PT{m}M"));
            lines.push("END:VALARM".into());
        }
        lines.push("END:VEVENT".into());
        for l in lines {
            out.push_str(&fold(&l));
        }
    }
    out.push_str("END:VCALENDAR\r\n");
    out
}

// ── recurrence ───────────────────────────────────────────────────────────

/// Occurrence start times of `e` that overlap [from, to). Non-recurring events return their own start.
pub fn occurrences(e: &Event, from: i64, to: i64) -> Vec<i64> {
    let dur = (e.end - e.start).max(0);
    let Some(rule) = &e.rrule else {
        return if e.start < to && e.start + dur.max(1) > from { vec![e.start] } else { vec![] };
    };
    let tz = e.tzid.as_deref().and_then(|z| z.parse::<Tz>().ok()).unwrap_or(Tz::UTC);
    // All-day dates are UTC midnights; a VALUE=DATE start would be read in the computer's zone.
    let dtstart = if e.all_day || tz == Tz::UTC {
        format!("DTSTART:{}", utc(e.start))
    } else {
        format!("DTSTART;TZID={}:{}", tz.name(), local_stamp(tz, e.start))
    };
    let src = format!("{dtstart}\nRRULE:{rule}");
    let Ok(set) = src.parse::<rrule::RRuleSet>() else { return vec![] };
    let rtz: rrule::Tz = if e.all_day { rrule::Tz::UTC } else { tz.into() };
    let Some(after) = rtz.timestamp_opt(from - dur - 1, 0).single() else { return vec![] };
    let Some(before) = rtz.timestamp_opt(to, 0).single() else { return vec![] };
    let res = set.after(after).before(before).all(500);
    res.dates
        .iter()
        .map(|d: &DateTime<rrule::Tz>| d.timestamp())
        .filter(|t| !e.exdates.contains(t) && *t < to && *t + dur.max(1) > from)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEAMS: &str = "BEGIN:VCALENDAR\r\nMETHOD:REQUEST\r\nPRODID:Microsoft Exchange Server 2010\r\nVERSION:2.0\r\n\
BEGIN:VTIMEZONE\r\nTZID:GTB Standard Time\r\nBEGIN:STANDARD\r\nDTSTART:16010101T040000\r\nTZOFFSETFROM:+0300\r\nTZOFFSETTO:+0200\r\nEND:STANDARD\r\nEND:VTIMEZONE\r\n\
BEGIN:VEVENT\r\nORGANIZER;CN=Sorin Toma:mailto:sorin.toma@deltasrl.ro\r\n\
ATTENDEE;ROLE=REQ-PARTICIPANT;PARTSTAT=NEEDS-ACTION;RSVP=TRUE;CN=Andrei Popescu:mailto:andrei@firma.ro\r\n\
DESCRIPTION;LANGUAGE=en-US:Join the meeting now\\nhttps://teams.microsoft.com/l/meetup-join/19%3ameeting_abc\r\n def/0?context=x\\n\r\n\
UID:040000008200E00074C5B7101A82E008\r\nSUMMARY;LANGUAGE=en-US:Delta SRL · contract clause 7 walkthrough\r\n\
DTSTART;TZID=GTB Standard Time:20261118T140000\r\nDTEND;TZID=GTB Standard Time:20261118T150000\r\n\
SEQUENCE:0\r\nLOCATION;LANGUAGE=en-US:Microsoft Teams Meeting\r\nX-MICROSOFT-CDO-BUSYSTATUS:TENTATIVE\r\n\
BEGIN:VALARM\r\nTRIGGER:-PT15M\r\nACTION:DISPLAY\r\nEND:VALARM\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";

    #[test]
    fn parses_teams_invite_with_windows_zone() {
        let c = parse(TEAMS);
        assert_eq!(c.method.as_deref(), Some("REQUEST"));
        let e = &c.events[0];
        assert_eq!(e.summary, "Delta SRL · contract clause 7 walkthrough");
        // 14:00 in Bucharest (EET, +02:00 in November) = 12:00 UTC.
        assert_eq!(e.start, Utc.with_ymd_and_hms(2026, 11, 18, 12, 0, 0).unwrap().timestamp());
        assert_eq!(e.end - e.start, 3600);
        assert_eq!(e.organizer.as_ref().unwrap().email, "sorin.toma@deltasrl.ro");
        assert_eq!(e.attendees[0].partstat, "NEEDS-ACTION");
        assert_eq!(e.platform.as_deref(), Some("teams"));
        assert!(e.join_url.as_deref().unwrap().starts_with("https://teams.microsoft.com/l/meetup-join/19%3ameeting_abcdef"));
        assert_eq!(e.alarm_minutes, Some(15));
        assert_eq!(e.busy_status.as_deref(), Some("TENTATIVE"));
    }

    #[test]
    fn display_style_tzid_and_platforms() {
        assert_eq!(resolve_tz("(UTC+02:00) Athens, Bucharest").unwrap().name(), "Europe/Bucharest");
        assert_eq!(resolve_tz("/mozilla.org/20050126_1/Europe/Bucharest").unwrap().name(), "Europe/Bucharest");
        assert_eq!(detect_meeting(&["Join: https://us02web.zoom.us/j/123?pwd=x."]).unwrap().1, "zoom");
        assert_eq!(detect_meeting(&["meet.google.com", "https://meet.google.com/abc-defg-hij"]).unwrap().1, "meet");
        assert_eq!(detect_meeting(&["https://meet.jit.si/Clear-x1"]).unwrap().1, "jitsi");
        assert!(detect_meeting(&["https://example.com"]).is_none());
    }

    #[test]
    fn round_trip_and_recurrence_across_dst() {
        let tz: Tz = "Europe/Bucharest".parse().unwrap();
        // Weekly Monday 09:00 Bucharest, starting before the October DST change.
        let start = tz.with_ymd_and_hms(2026, 10, 19, 9, 0, 0).unwrap().timestamp();
        let e = Event {
            uid: "u1@clear".into(),
            summary: "Stand-up, daily; team".into(),
            start,
            end: start + 900,
            tzid: Some("Europe/Bucharest".into()),
            rrule: Some("FREQ=WEEKLY;BYDAY=MO;COUNT=4".into()),
            organizer: Some(Attendee { email: "andrei@firma.ro".into(), name: "Andrei".into(), ..Default::default() }),
            attendees: vec![Attendee { email: "ioana@firma.ro".into(), name: "Ioana Marin".into(), ..Default::default() }],
            alarm_minutes: Some(10),
            ..Default::default()
        };
        let ics = write(&[e.clone()], Some("REQUEST"));
        assert!(ics.contains("BEGIN:VTIMEZONE") && ics.contains("TZID:Europe/Bucharest"));
        assert!(ics.contains("SUMMARY:Stand-up\\, daily\\; team"));
        let back = parse(&ics);
        let b = &back.events[0];
        assert_eq!((b.start, b.end, b.summary.as_str()), (e.start, e.end, "Stand-up, daily; team"));
        assert_eq!(b.attendees[0].partstat, "NEEDS-ACTION");

        let occ = occurrences(b, start, start + 30 * 86_400);
        assert_eq!(occ.len(), 4);
        // Every occurrence stays at 09:00 local time, before and after DST ends on 25 Oct.
        for t in occ {
            let local = tz.timestamp_opt(t, 0).unwrap();
            assert_eq!((local.format("%H:%M").to_string(), local.weekday()), ("09:00".into(), chrono::Weekday::Mon));
        }
    }

    #[test]
    fn all_day_and_duration() {
        let c = parse("BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:a\r\nDTSTART;VALUE=DATE:20261120\r\nSUMMARY:Holiday\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nUID:b\r\nDTSTART:20261120T080000Z\r\nDURATION:PT1H30M\r\nEND:VEVENT\r\nEND:VCALENDAR");
        assert!(c.events[0].all_day);
        assert_eq!(c.events[0].end - c.events[0].start, 86_400);
        assert_eq!(c.events[1].end - c.events[1].start, 5400);
    }
}
