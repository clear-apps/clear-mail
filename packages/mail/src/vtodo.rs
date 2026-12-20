//! Tasks as iCalendar VTODO (RFC 5545 §3.6.2) for CalDAV task lists (Nextcloud Tasks, Synology,
//! Fastmail, Radicale, Stalwart, Thunderbird, DAVx⁵ / jtx / Tasks.org on phones).
//!
//! Writing is lossless for what Clear Mail doesn't edit: the server's text is kept and only the
//! properties Clear Mail owns are replaced (title, notes, due, status / completed, priority when it is
//! "important", the reminder alarm, Clear Mail's steps), so categories, sub-task links, locations,
//! start dates and other apps' X- properties survive.
use chrono::{DateTime, NaiveDate, NaiveDateTime, TimeZone, Utc};
use chrono_tz::Tz;

use crate::tasks::{Step, Task};

/// Unfold content lines (RFC 5545 §3.1).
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

/// "DUE;VALUE=DATE:20261224" → ("DUE", [("VALUE","DATE")], "20261224").
fn split(line: &str) -> (String, Vec<(String, String)>, String) {
    let mut in_quote = false;
    let mut colon = line.len();
    for (i, c) in line.char_indices() {
        match c {
            '"' => in_quote = !in_quote,
            ':' if !in_quote => {
                colon = i;
                break;
            }
            _ => {}
        }
    }
    let (head, value) = (&line[..colon], line.get(colon + 1..).unwrap_or(""));
    let mut parts = head.split(';');
    let name = parts.next().unwrap_or("").to_ascii_uppercase();
    let params = parts.filter_map(|p| p.split_once('=')).map(|(k, v)| (k.to_ascii_uppercase(), v.trim_matches('"').to_string())).collect();
    (name, params, value.to_string())
}

fn name_of(line: &str) -> String {
    line.split([';', ':']).next().unwrap_or("").to_ascii_uppercase()
}

fn unescape(v: &str) -> String {
    let mut out = String::new();
    let mut chars = v.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') | Some('N') => out.push('\n'),
                Some(x) => out.push(x),
                None => {}
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn escape(v: &str) -> String {
    v.replace('\\', "\\\\").replace(';', "\\;").replace(',', "\\,").replace("\r\n", "\n").replace('\n', "\\n")
}

/// Fold at 75 octets without splitting a UTF-8 character.
fn fold(line: &str) -> String {
    let mut out = String::new();
    let mut len = 0;
    for c in line.chars() {
        let n = c.len_utf8();
        if len + n > 75 {
            out.push_str("\r\n ");
            len = 1;
        }
        out.push(c);
        len += n;
    }
    out.push_str("\r\n");
    out
}

/// A DATE or DATE-TIME value → unix seconds (TZID honoured, floating = the computer's zone).
fn time_of(params: &[(String, String)], v: &str, tz: Tz) -> Option<(i64, bool)> {
    let v = v.trim();
    if v.len() == 8 || params.iter().any(|(k, x)| k == "VALUE" && x == "DATE") {
        let d = NaiveDate::parse_from_str(&v[..8.min(v.len())], "%Y%m%d").ok()?;
        return Some((Utc.from_utc_datetime(&d.and_hms_opt(0, 0, 0)?).timestamp(), true));
    }
    let naive = NaiveDateTime::parse_from_str(v.trim_end_matches('Z'), "%Y%m%dT%H%M%S").ok()?;
    if v.ends_with('Z') {
        return Some((Utc.from_utc_datetime(&naive).timestamp(), false));
    }
    let zone = params.iter().find(|(k, _)| k == "TZID").and_then(|(_, z)| crate::ical::resolve_tz(z)).unwrap_or(tz);
    Some((zone.from_local_datetime(&naive).earliest()?.timestamp(), false))
}

/// Clear Mail's due date convention: midnight UTC of the day, the day as seen in `tz`.
fn day_of(t: i64, date_only: bool, tz: Tz) -> i64 {
    if date_only {
        return t;
    }
    let d = Utc.timestamp_opt(t, 0).single().unwrap_or_default().with_timezone(&tz).date_naive();
    Utc.from_utc_datetime(&d.and_hms_opt(0, 0, 0).unwrap_or_default()).timestamp()
}

/// "-PT15M", "P1D", "-P1DT2H" → seconds.
fn duration(v: &str) -> Option<i64> {
    let (sign, rest) = match v.trim().strip_prefix('-') {
        Some(r) => (-1, r),
        None => (1, v.trim().trim_start_matches('+')),
    };
    let rest = rest.strip_prefix('P')?;
    let mut total = 0i64;
    let mut num = String::new();
    for c in rest.chars() {
        match c {
            'T' => {}
            '0'..='9' => num.push(c),
            u => {
                let n: i64 = num.parse().ok()?;
                num.clear();
                total += n * match u {
                    'W' => 604800,
                    'D' => 86400,
                    'H' => 3600,
                    'M' => 60,
                    'S' => 1,
                    _ => return None,
                };
            }
        }
    }
    Some(sign * total)
}

/// Every VTODO in a calendar object, with Clear Mail's fields filled in (ids and list left at 0).
pub fn parse(src: &str, tz: Tz) -> Vec<Task> {
    let lines = unfold(src);
    let mut out = vec![];
    let mut cur: Option<Task> = None;
    let mut in_alarm = false;
    let mut alarm: Option<(Vec<(String, String)>, String)> = None;
    let mut due_date_only = true;
    let mut due_exact: Option<i64> = None;
    for l in &lines {
        let (name, params, value) = split(l);
        match (name.as_str(), value.to_ascii_uppercase().as_str()) {
            ("BEGIN", "VTODO") => {
                cur = Some(Task::default());
                alarm = None;
                due_date_only = true;
                due_exact = None;
                continue;
            }
            ("BEGIN", "VALARM") if cur.is_some() => {
                in_alarm = true;
                continue;
            }
            ("END", "VALARM") => {
                in_alarm = false;
                continue;
            }
            ("END", "VTODO") => {
                if let Some(mut t) = cur.take() {
                    if let Some((p, v)) = alarm.take() {
                        let absolute = p.iter().any(|(k, x)| k == "VALUE" && x == "DATE-TIME") || v.ends_with('Z') && v.len() >= 15;
                        t.reminder = if absolute {
                            time_of(&p, &v, tz).map(|x| x.0)
                        } else {
                            // Relative to the due time (a date: that day's midnight in this zone).
                            let base = due_exact.map(|d| {
                                if due_date_only {
                                    let day = Utc.timestamp_opt(d, 0).single().unwrap_or_default().date_naive();
                                    tz.from_local_datetime(&day.and_hms_opt(0, 0, 0).unwrap_or_default()).earliest().map(|x| x.timestamp()).unwrap_or(d)
                                } else {
                                    d
                                }
                            });
                            base.zip(duration(&v)).map(|(b, d)| b + d)
                        };
                    }
                    out.push(t);
                }
                continue;
            }
            _ => {}
        }
        let Some(t) = cur.as_mut() else { continue };
        if in_alarm {
            if name == "TRIGGER" && alarm.is_none() {
                alarm = Some((params, value));
            }
            continue;
        }
        match name.as_str() {
            "UID" => t.uid = value,
            "SUMMARY" => t.title = unescape(&value),
            "DESCRIPTION" => t.notes = unescape(&value),
            "DUE" => {
                if let Some((x, date_only)) = time_of(&params, &value, tz) {
                    // Clear Mail shows the day; a relative alarm counts from the exact due time.
                    due_date_only = date_only;
                    due_exact = Some(x);
                    t.due = Some(day_of(x, date_only, tz));
                }
            }
            "PRIORITY" => t.important = value.trim().parse::<i64>().is_ok_and(|p| (1..=4).contains(&p)),
            "STATUS" if value.eq_ignore_ascii_case("COMPLETED") => {
                if t.completed.is_none() {
                    t.completed = Some(0);
                }
            }
            "COMPLETED" => t.completed = time_of(&params, &value, tz).map(|x| x.0),
            "CREATED" => t.created = time_of(&params, &value, tz).map(|x| x.0).unwrap_or(0),
            n if n == "X-CLEAR-STEPS" || crate::legacy::alt("X-CLEAR-STEPS").as_deref() == Some(n) => t.steps = serde_json::from_str::<Vec<Step>>(&unescape(&value)).unwrap_or_default(),
            _ => {}
        }
    }
    // STATUS:COMPLETED without a COMPLETED time: "some time ago".
    for t in &mut out {
        if t.completed == Some(0) {
            t.completed = Some(t.created.max(1));
        }
    }
    out
}

/// Properties Clear Mail writes (replaced in the server's text).
const OWNED: [&str; 10] = ["SUMMARY", "DESCRIPTION", "DUE", "STATUS", "COMPLETED", "PERCENT-COMPLETE", "DTSTAMP", "LAST-MODIFIED", "X-CLEAR-STEPS", "SEQUENCE"];

fn stamp(t: i64) -> String {
    DateTime::<Utc>::from_timestamp(t, 0).unwrap_or_default().format("%Y%m%dT%H%M%SZ").to_string()
}

fn own_lines(t: &Task, sequence: i64, now: i64) -> Vec<String> {
    let mut l = vec![format!("DTSTAMP:{}", stamp(now)), format!("LAST-MODIFIED:{}", stamp(now)), format!("SEQUENCE:{sequence}"), format!("SUMMARY:{}", escape(&t.title))];
    if !t.notes.is_empty() {
        l.push(format!("DESCRIPTION:{}", escape(&t.notes)));
    }
    if let Some(d) = t.due {
        l.push(format!("DUE;VALUE=DATE:{}", Utc.timestamp_opt(d, 0).single().unwrap_or_default().format("%Y%m%d")));
    }
    match t.completed {
        Some(c) => {
            l.push("STATUS:COMPLETED".into());
            l.push(format!("COMPLETED:{}", stamp(c)));
            l.push("PERCENT-COMPLETE:100".into());
        }
        None => l.push("STATUS:NEEDS-ACTION".into()),
    }
    if !t.steps.is_empty() {
        l.push(format!("X-CLEAR-STEPS:{}", escape(&serde_json::to_string(&t.steps).unwrap_or_default())));
    }
    l
}

fn alarm_lines(t: &Task) -> Vec<String> {
    match t.reminder {
        Some(r) => vec![
            "BEGIN:VALARM".into(),
            "ACTION:DISPLAY".into(),
            format!("DESCRIPTION:{}", escape(&t.title)),
            format!("TRIGGER;VALUE=DATE-TIME:{}", stamp(r)),
            "END:VALARM".into(),
        ],
        None => vec![],
    }
}

/// The calendar object to PUT for a task. `raw`: the server's text for it ("" for a new task).
pub fn write(t: &Task, raw: &str, now: i64) -> String {
    if raw.trim().is_empty() {
        let mut lines = vec!["BEGIN:VCALENDAR".to_string(), "VERSION:2.0".into(), "PRODID:-//Clear//Clear Mail Mail//EN".into(), "BEGIN:VTODO".into(), format!("UID:{}", t.uid)];
        lines.push(format!("CREATED:{}", stamp(if t.created > 0 { t.created } else { now })));
        lines.extend(own_lines(t, 0, now));
        if t.important {
            lines.push("PRIORITY:1".into());
        }
        lines.extend(alarm_lines(t));
        lines.extend(["END:VTODO".to_string(), "END:VCALENDAR".into()]);
        return lines.iter().map(|l| fold(l)).collect();
    }
    let src = unfold(raw);
    let mut out: Vec<String> = vec![];
    let mut depth_alarm = false;
    let mut in_todo = false;
    let mut done = false;
    let mut sequence = 0;
    let mut priority: Option<i64> = None;
    for l in &src {
        let (name, _, value) = split(l);
        let upper = value.to_ascii_uppercase();
        if name == "BEGIN" && upper == "VTODO" && !done {
            in_todo = true;
            out.push(l.clone());
            continue;
        }
        if in_todo {
            if name == "BEGIN" && upper == "VALARM" {
                depth_alarm = true;
                continue;
            }
            if depth_alarm {
                if name == "END" && upper == "VALARM" {
                    depth_alarm = false;
                }
                continue;
            }
            if name == "END" && upper == "VTODO" {
                out.extend(own_lines(t, sequence + 1, now));
                // "Important" is priority 1; a lower priority set elsewhere is kept when not important.
                match (t.important, priority) {
                    (true, _) => out.push("PRIORITY:1".into()),
                    (false, Some(p)) if p >= 5 => out.push(format!("PRIORITY:{p}")),
                    _ => {}
                }
                out.extend(alarm_lines(t));
                out.push(l.clone());
                in_todo = false;
                done = true;
                continue;
            }
            match name_of(l).as_str() {
                "SEQUENCE" => {
                    sequence = value.trim().parse().unwrap_or(0);
                    continue;
                }
                "PRIORITY" => {
                    priority = value.trim().parse().ok();
                    continue;
                }
                n if OWNED.contains(&n) => continue,
                _ => {}
            }
        }
        out.push(l.clone());
    }
    out.iter().map(|l| fold(l)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tz() -> Tz {
        "Europe/Bucharest".parse().unwrap()
    }

    const NEXTCLOUD: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Nextcloud Tasks v0.16\r\nBEGIN:VTODO\r\nUID:abc-1\r\nCREATED:20261201T080000Z\r\n\
LAST-MODIFIED:20261201T080000Z\r\nDTSTAMP:20261201T080000Z\r\nSUMMARY:Plata facturii\\, ENEL\r\nDESCRIPTION:Cont RO12\\nscadent\r\n\
DUE;TZID=Europe/Bucharest:20261224T090000\r\nPRIORITY:5\r\nCATEGORIES:Facturi\r\nRELATED-TO:parent-1\r\nX-APPLE-SORT-ORDER:12\r\n\
BEGIN:VALARM\r\nACTION:DISPLAY\r\nTRIGGER:-PT1H\r\nEND:VALARM\r\nEND:VTODO\r\nEND:VCALENDAR\r\n";

    #[test]
    fn reads_a_task_from_another_app() {
        let t = &parse(NEXTCLOUD, tz())[0];
        assert_eq!(t.uid, "abc-1");
        assert_eq!(t.title, "Plata facturii, ENEL");
        assert_eq!(t.notes, "Cont RO12\nscadent");
        assert_eq!(t.due, Some(Utc.with_ymd_and_hms(2026, 12, 24, 0, 0, 0).unwrap().timestamp()));
        assert!(!t.important, "priority 5 is medium");
        // One hour before 09:00 Bucharest (07:00 UTC).
        assert_eq!(t.reminder, Some(Utc.with_ymd_and_hms(2026, 12, 24, 6, 0, 0).unwrap().timestamp()));
        assert_eq!(t.completed, None);
    }

    #[test]
    fn writes_back_without_losing_other_properties() {
        let mut t = parse(NEXTCLOUD, tz())[0].clone();
        t.title = "Plata facturii ENEL (urgent)".into();
        t.important = true;
        t.completed = Some(Utc.with_ymd_and_hms(2026, 12, 20, 10, 0, 0).unwrap().timestamp());
        t.steps = vec![Step { title: "Descarcă factura".into(), done: true }];
        t.reminder = None;
        let out = write(&t, NEXTCLOUD, 1_800_000_000);
        for keep in ["CATEGORIES:Facturi", "RELATED-TO:parent-1", "X-APPLE-SORT-ORDER:12", "PRODID:-//Nextcloud Tasks v0.16", "CREATED:20261201T080000Z"] {
            assert!(out.contains(keep), "{keep} lost:\n{out}");
        }
        assert!(out.contains("SEQUENCE:1"));
        assert!(out.contains("PRIORITY:1") && !out.contains("PRIORITY:5"));
        assert!(!out.contains("VALARM"), "reminder removed");
        assert_eq!(out.matches("SUMMARY").count(), 1);
        let back = &parse(&out, tz())[0];
        assert_eq!(back.title, t.title);
        assert!(back.important);
        assert_eq!(back.completed, t.completed);
        assert_eq!(back.steps, t.steps);
        assert_eq!(back.due, t.due);
        assert_eq!(back.notes, t.notes);
    }

    #[test]
    fn new_task_round_trip() {
        let t = Task {
            uid: "clear-1".into(),
            title: "Trimite raportul; azi".into(),
            notes: "linia 1\nlinia 2 cu diacritice: ăîșțâ ".repeat(4),
            due: Some(Utc.with_ymd_and_hms(2027, 1, 5, 0, 0, 0).unwrap().timestamp()),
            reminder: Some(Utc.with_ymd_and_hms(2027, 1, 5, 7, 30, 0).unwrap().timestamp()),
            important: true,
            created: 1_700_000_000,
            ..Default::default()
        };
        let out = write(&t, "", 1_800_000_000);
        assert!(out.lines().all(|l| l.len() <= 76), "folded");
        let back = &parse(&out, tz())[0];
        assert_eq!((back.title.as_str(), back.notes.as_str()), (t.title.as_str(), t.notes.as_str()));
        assert_eq!((back.due, back.reminder, back.important), (t.due, t.reminder, true));
        assert_eq!(duration("-P1DT2H"), Some(-93600));
    }
}
