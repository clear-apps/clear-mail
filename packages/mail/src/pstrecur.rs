//! Recurring appointments for PST export as real Outlook series: the PidLidAppointmentRecur blob
//! (MS-OXOCAL 2.2.1.44) plus the time zone properties Outlook reads with it (PidLidTimeZoneStruct,
//! PidLidTimeZoneDescription, PidLidAppointmentTimeZoneDefinitionRecur).
//!
//! Rules Outlook can't express (BYHOUR, several months, day 29–31 of the month…) return `None`, and
//! the caller falls back to single appointments. Changed occurrences are written as their own
//! appointments and listed as deleted instances of the series, so Outlook shows each exactly once.
use crate::ical::{self, Event};
use crate::pstitems::{appointment, PSETID_APPOINTMENT};
use crate::pstwrite::{PstMessage, PV};
use chrono::{Datelike, NaiveDate, NaiveDateTime, Offset, TimeZone, Timelike};
use chrono_tz::Tz;

/// {6ED8DA90-450B-101B-98DA-00AA003F1305}
pub const PSETID_MEETING: [u8; 16] = [0x90, 0xDA, 0xD8, 0x6E, 0x0B, 0x45, 0x1B, 0x10, 0x98, 0xDA, 0x00, 0xAA, 0x00, 0x3F, 0x13, 0x05];

#[derive(Debug, Clone, Copy, PartialEq)]
enum Freq {
    Daily,
    Weekly,
    Monthly,
    Yearly,
}

#[derive(Debug, Default)]
struct Rule {
    freq: Option<Freq>,
    interval: u32,
    count: Option<u32>,
    until: bool,
    /// (ordinal, 0 = none; weekday, 0 = Sunday)
    byday: Vec<(i32, u32)>,
    bymonthday: Vec<i32>,
    bymonth: Vec<u32>,
    bysetpos: Vec<i32>,
    /// First day of the week, 0 = Sunday (RFC 5545 default: Monday).
    wkst: u32,
}

fn weekday(s: &str) -> Option<u32> {
    ["SU", "MO", "TU", "WE", "TH", "FR", "SA"].iter().position(|d| *d == s).map(|p| p as u32)
}

fn parse_rule(s: &str) -> Option<Rule> {
    let mut r = Rule { interval: 1, wkst: 1, ..Default::default() };
    for part in s.split(';').filter(|p| !p.is_empty()) {
        let (k, v) = part.split_once('=')?;
        let ints = |v: &str| v.split(',').map(|x| x.trim().parse::<i32>().ok()).collect::<Option<Vec<_>>>();
        match k.to_ascii_uppercase().as_str() {
            "FREQ" => {
                r.freq = Some(match v.to_ascii_uppercase().as_str() {
                    "DAILY" => Freq::Daily,
                    "WEEKLY" => Freq::Weekly,
                    "MONTHLY" => Freq::Monthly,
                    "YEARLY" => Freq::Yearly,
                    _ => return None,
                })
            }
            "INTERVAL" => r.interval = v.parse().ok().filter(|i| *i >= 1)?,
            "COUNT" => r.count = Some(v.parse().ok().filter(|c| *c >= 1)?),
            "UNTIL" => r.until = true,
            "WKST" => r.wkst = weekday(&v.to_ascii_uppercase())?,
            "BYDAY" => {
                for d in v.split(',') {
                    let d = d.trim().to_ascii_uppercase();
                    let (n, day) = d.split_at(d.len().checked_sub(2)?);
                    let n = if n.is_empty() { 0 } else { n.trim_start_matches('+').parse().ok()? };
                    r.byday.push((n, weekday(day)?));
                }
            }
            "BYMONTHDAY" => r.bymonthday = ints(v)?,
            "BYMONTH" => r.bymonth = ints(v)?.into_iter().map(|m| m as u32).collect(),
            "BYSETPOS" => r.bysetpos = ints(v)?,
            _ => return None, // BYHOUR, BYMINUTE, BYYEARDAY, BYWEEKNO…: not expressible in Outlook
        }
    }
    r.freq?;
    Some(r)
}

#[derive(Debug, PartialEq)]
enum Pattern {
    Day,
    /// Weekday mask (Sunday = 0x01 … Saturday = 0x40).
    Week(u32),
    /// Day of the month.
    Month(u32),
    /// Weekday mask and which one in the month (1–4, 5 = last).
    MonthNth(u32, u32),
}

/// (RecurFrequency, pattern, Period, PidLidRecurrenceType)
fn map(r: &Rule, first: NaiveDateTime) -> Option<(u16, Pattern, u32, i32)> {
    let mask = |days: &[(i32, u32)]| days.iter().fold(0u32, |m, (_, d)| m | 1 << d);
    let nth = |n: i32| match n {
        1..=4 => Some(n as u32),
        -1 => Some(5),
        _ => None,
    };
    let plain_days = r.byday.iter().all(|(n, _)| *n == 0);
    match r.freq? {
        Freq::Daily => {
            if !r.bymonth.is_empty() || !r.bymonthday.is_empty() || !r.bysetpos.is_empty() {
                return None;
            }
            if r.byday.is_empty() {
                Some((0x200A, Pattern::Day, r.interval * 1440, 1))
            } else if r.interval == 1 && plain_days {
                Some((0x200B, Pattern::Week(mask(&r.byday)), 1, 2))
            } else {
                None
            }
        }
        Freq::Weekly => {
            if !r.bymonth.is_empty() || !r.bymonthday.is_empty() || !r.bysetpos.is_empty() || !plain_days {
                return None;
            }
            let m = if r.byday.is_empty() { 1 << first.weekday().num_days_from_sunday() } else { mask(&r.byday) };
            Some((0x200B, Pattern::Week(m), r.interval, 2))
        }
        f @ (Freq::Monthly | Freq::Yearly) => {
            let (freq, period, kind) = if f == Freq::Monthly {
                if !r.bymonth.is_empty() {
                    return None;
                }
                (0x200C, r.interval, 3)
            } else {
                if !(r.bymonth.is_empty() || r.bymonth == [first.month()]) {
                    return None;
                }
                (0x200D, r.interval * 12, 4)
            };
            let day_ok = |d: u32| (1..=28).contains(&d); // Outlook moves day 29–31 to the month's end; RFC skips the month
            let pattern = match (r.byday.as_slice(), r.bymonthday.as_slice(), r.bysetpos.as_slice()) {
                ([], [], []) => Pattern::Month(Some(first.day()).filter(|d| day_ok(*d))?),
                ([], [-1], []) => Pattern::MonthNth(0x7F, 5),
                ([], [d], []) if *d > 0 => Pattern::Month(Some(*d as u32).filter(|d| day_ok(*d))?),
                ([(n, d)], [], []) if *n != 0 => Pattern::MonthNth(1 << d, nth(*n)?),
                (days, [], [p]) if !days.is_empty() && plain_days => Pattern::MonthNth(mask(days), nth(*p)?),
                _ => return None,
            };
            Some((freq, pattern, period, kind))
        }
    }
}

fn epoch_1601() -> NaiveDate {
    NaiveDate::from_ymd_opt(1601, 1, 1).unwrap()
}

/// Minutes from 1601-01-01 to midnight of `d`.
fn mins(d: NaiveDate) -> u32 {
    ((d - epoch_1601()).num_days() * 1440) as u32
}

/// FirstDateTime (MS-OXOCAL 2.2.1.44.1.2).
fn first_date_time(p: &Pattern, period: u32, start: NaiveDate, wkst: u32) -> u32 {
    match p {
        Pattern::Day => mins(start) % period,
        Pattern::Week(_) => {
            let back = (start.weekday().num_days_from_sunday() + 7 - wkst) % 7;
            mins(start - chrono::Duration::days(back as i64)) % (period * 7 * 1440)
        }
        Pattern::Month(_) | Pattern::MonthNth(..) => {
            let m = ((start.year() - 1601) as u32 * 12 + start.month0()) % period;
            mins(NaiveDate::from_ymd_opt(1601 + (m / 12) as i32, m % 12 + 1, 1).unwrap())
        }
    }
}

/// Windows SYSTEMTIME of a yearly transition rule: month, weekday, week (5 = last), hour, minute.
fn systemtime(local: NaiveDateTime) -> [u16; 8] {
    let d = local.date();
    let next_month = if d.month() == 12 { NaiveDate::from_ymd_opt(d.year() + 1, 1, 1) } else { NaiveDate::from_ymd_opt(d.year(), d.month() + 1, 1) };
    let days_in_month = (next_month.unwrap() - NaiveDate::from_ymd_opt(d.year(), d.month(), 1).unwrap()).num_days() as u32;
    let week = if d.day() + 7 > days_in_month { 5 } else { (d.day() - 1) / 7 + 1 };
    [0, d.month() as u16, d.weekday().num_days_from_sunday() as u16, week as u16, local.hour() as u16, local.minute() as u16, 0, 0]
}

/// One year's rule of a zone, in Windows terms.
#[derive(Debug, PartialEq)]
pub struct TzRule {
    /// UTC = local + bias (minutes): Bucharest is -120.
    pub bias: i32,
    pub daylight_bias: i32,
    pub standard_date: [u16; 8],
    pub daylight_date: [u16; 8],
}

pub fn tz_rule(tz: Tz, year: i32) -> TzRule {
    let off = |t: i64| tz.offset_from_utc_datetime(&chrono::DateTime::from_timestamp(t, 0).unwrap().naive_utc()).fix().local_minus_utc() / 60;
    let begin = NaiveDate::from_ymd_opt(year, 1, 1).unwrap().and_hms_opt(0, 0, 0).unwrap().and_utc().timestamp();
    let end = NaiveDate::from_ymd_opt(year + 1, 1, 1).unwrap().and_hms_opt(0, 0, 0).unwrap().and_utc().timestamp();
    let mut changes = vec![]; // (instant, old offset, new offset)
    let mut t = begin;
    while t < end {
        let (a, b) = (off(t), off(t + 3600));
        if a != b {
            let (mut lo, mut hi) = (t, t + 3600); // off(lo) == a, off(hi) == b
            while hi - lo > 60 {
                let mid = lo + (hi - lo) / 120 * 60;
                if off(mid) == a { lo = mid } else { hi = mid }
            }
            changes.push((hi, a, b));
        }
        t += 3600;
    }
    let all: Vec<i32> = std::iter::once(off(begin)).chain(changes.iter().map(|c| c.2)).collect();
    let (std, dst) = (*all.iter().min().unwrap(), *all.iter().max().unwrap());
    let mut r = TzRule { bias: -std, daylight_bias: 0, standard_date: [0; 8], daylight_date: [0; 8] };
    if std != dst && changes.len() == 2 {
        r.daylight_bias = -(dst - std);
        for (at, old, new) in changes {
            let local = chrono::DateTime::from_timestamp(at + old as i64 * 60, 0).unwrap().naive_utc();
            if new == dst { r.daylight_date = systemtime(local) } else { r.standard_date = systemtime(local) }
        }
    }
    r
}

fn put_systemtime(out: &mut Vec<u8>, s: &[u16; 8]) {
    s.iter().for_each(|v| out.extend(v.to_le_bytes()));
}

/// PidLidTimeZoneStruct (MS-OXOCAL 2.2.1.39).
pub fn tz_struct(r: &TzRule) -> Vec<u8> {
    let mut o = vec![];
    o.extend(r.bias.to_le_bytes());
    o.extend(0i32.to_le_bytes());
    o.extend(r.daylight_bias.to_le_bytes());
    o.extend(0u16.to_le_bytes());
    put_systemtime(&mut o, &r.standard_date);
    o.extend(0u16.to_le_bytes());
    put_systemtime(&mut o, &r.daylight_date);
    o
}

/// TZDEFINITION with one rule (MS-OXOCAL 2.2.1.41).
pub fn tz_definition(key: &str, year: i32, r: &TzRule) -> Vec<u8> {
    let name: Vec<u16> = key.encode_utf16().collect();
    let mut o = vec![0x02, 0x01];
    o.extend((6 + 2 * name.len() as u16).to_le_bytes()); // cbHeader: reserved, cchKeyName, KeyName, cRules
    o.extend(0x0002u16.to_le_bytes());
    o.extend((name.len() as u16).to_le_bytes());
    name.iter().for_each(|c| o.extend(c.to_le_bytes()));
    o.extend(1u16.to_le_bytes());
    o.extend([0x02, 0x01]);
    o.extend(0x003Eu16.to_le_bytes());
    o.extend(0x0003u16.to_le_bytes()); // TZRULE_FLAG_RECUR_CURRENT_TZREG | TZRULE_FLAG_EFFECTIVE_TZREG
    o.extend((year as u16).to_le_bytes());
    o.extend([0u8; 14]);
    o.extend(r.bias.to_le_bytes());
    o.extend(0i32.to_le_bytes());
    o.extend(r.daylight_bias.to_le_bytes());
    put_systemtime(&mut o, &r.standard_date);
    put_systemtime(&mut o, &r.daylight_date);
    o
}

/// "No end" ClipEnd: 31 August 4500, 23:59 (MS-OXOCAL 2.2.1.15).
const CLIP_END_NEVER: i64 = 79_365_542_340;
const END_DATE_NEVER: u32 = 0x5AE9_80DF;
const ROOM: usize = 500; // occurrences ical::occurrences returns at most

/// The series `e` (with an RRULE) as one Outlook recurring appointment. `replaced` lists original
/// starts of changed or cancelled occurrences: they become deleted instances. `None` when Outlook
/// can't express the rule exactly.
pub fn recurring_appointment(e: &Event, replaced: &[i64]) -> Option<PstMessage> {
    let rule = parse_rule(e.rrule.as_deref()?)?;
    // Timed series recur in their own zone. All-day dates are stored as UTC midnights: their dates
    // are read in UTC, while Outlook gets them as midnights of the computer's zone.
    let tz: Tz = if e.all_day { ical::system_tz() } else { e.tzid.as_deref().and_then(ical::resolve_tz).unwrap_or(Tz::UTC) };
    let date_tz = if e.all_day { Tz::UTC } else { tz };
    let local = |t: i64| date_tz.timestamp_opt(t, 0).single().map(|d| d.naive_local());
    let first = local(e.start)?;
    let (freq, pattern, period, kind) = map(&rule, first)?;

    // Every occurrence of the bare rule (no EXDATEs): checks the first one and finds the last.
    let bare = Event { exdates: vec![], ..e.clone() };
    let bounded = rule.count.is_some() || rule.until;
    let horizon = if bounded { e.start + 200 * 366 * 86_400 } else { replaced.iter().chain(&e.exdates).copied().max().unwrap_or(e.start) + 86_400 };
    let all = ical::occurrences(&bare, e.start, horizon);
    if all.first() != Some(&e.start) || (bounded && (all.len() >= ROOM || rule.count.is_some_and(|c| c as usize != all.len()))) {
        return None;
    }
    let last = local(*all.last()?)?;
    let mut deleted: Vec<u32> =
        e.exdates.iter().chain(replaced).filter(|t| all.contains(t)).filter_map(|t| local(*t)).map(|d| mins(d.date())).collect();
    deleted.sort_unstable();
    deleted.dedup();

    let dur = ((e.end - e.start).max(if e.all_day { 86_400 } else { 0 }) / 60) as u32;
    let start_offset = first.hour() * 60 + first.minute();
    let mut b: Vec<u8> = vec![];
    let u16s = |b: &mut Vec<u8>, v: u16| b.extend(v.to_le_bytes());
    let u32s = |b: &mut Vec<u8>, v: u32| b.extend(v.to_le_bytes());
    u16s(&mut b, 0x3004); // ReaderVersion
    u16s(&mut b, 0x3004); // WriterVersion
    u16s(&mut b, freq);
    u16s(&mut b, match pattern { Pattern::Day => 0, Pattern::Week(_) => 1, Pattern::Month(_) => 2, Pattern::MonthNth(..) => 3 });
    u16s(&mut b, 0); // CalendarType: Gregorian
    u32s(&mut b, first_date_time(&pattern, period, first.date(), rule.wkst));
    u32s(&mut b, period);
    u32s(&mut b, 0); // SlidingFlag
    match pattern {
        Pattern::Day => {}
        Pattern::Week(m) => u32s(&mut b, m),
        Pattern::Month(d) => u32s(&mut b, d),
        Pattern::MonthNth(m, n) => {
            u32s(&mut b, m);
            u32s(&mut b, n);
        }
    }
    let (end_type, count, end_date) = match (rule.count, rule.until) {
        (Some(_), _) => (0x2022, all.len() as u32, mins(last.date())),
        (None, true) => (0x2021, all.len() as u32, mins(last.date())),
        (None, false) => (0x2023, 10, END_DATE_NEVER),
    };
    u32s(&mut b, end_type);
    u32s(&mut b, count);
    u32s(&mut b, rule.wkst); // FirstDOW
    u32s(&mut b, deleted.len() as u32);
    deleted.iter().for_each(|d| u32s(&mut b, *d));
    u32s(&mut b, 0); // ModifiedInstanceCount: changed occurrences are separate appointments
    u32s(&mut b, mins(first.date())); // StartDate
    u32s(&mut b, end_date);
    u32s(&mut b, 0x3006); // ReaderVersion2
    u32s(&mut b, 0x3009); // WriterVersion2
    u32s(&mut b, start_offset);
    u32s(&mut b, start_offset + dur);
    u16s(&mut b, 0); // ExceptionCount
    u32s(&mut b, 0); // ReservedBlock1Size
    u32s(&mut b, 0); // ReservedBlock2Size

    let year = first.year();
    let tzr = tz_rule(tz, year);
    let key = ical::windows_tz_name(tz.name()).unwrap_or(tz.name());
    let off = -tzr.bias;
    let desc = format!("(UTC{}{:02}:{:02}) {}", if off < 0 { '-' } else { '+' }, off.abs() / 60, off.abs() % 60, tz.name());
    let midnight_utc = |d: NaiveDate| tz.from_local_datetime(&d.and_hms_opt(0, 0, 0).unwrap()).earliest().map(|x| x.timestamp()).unwrap_or(0);

    let mut m = if e.all_day {
        let shift = midnight_utc(first.date()) - e.start;
        appointment(&Event { start: e.start + shift, end: e.end + shift, ..e.clone() }, e.start + shift)
    } else {
        appointment(e, e.start)
    };
    m.named.retain(|(s, l, _)| !(*s == PSETID_APPOINTMENT && *l == 0x8223));
    let a = |m: &mut PstMessage, lid: u32, v: PV| m.named.push((PSETID_APPOINTMENT, lid, v));
    a(&mut m, 0x8223, PV::Bool(true)); // PidLidRecurring
    a(&mut m, 0x8216, PV::Bin(b)); // PidLidAppointmentRecur
    a(&mut m, 0x8231, PV::I32(kind)); // PidLidRecurrenceType
    a(&mut m, 0x8232, PV::Str(describe(&rule, &pattern, period, first, dur))); // PidLidRecurrencePattern
    a(&mut m, 0x8233, PV::Bin(tz_struct(&tzr))); // PidLidTimeZoneStruct
    a(&mut m, 0x8234, PV::Str(desc)); // PidLidTimeZoneDescription
    a(&mut m, 0x8260, PV::Bin(tz_definition(key, year, &tzr))); // PidLidAppointmentTimeZoneDefinitionRecur
    a(&mut m, 0x8235, PV::Time(midnight_utc(first.date()))); // PidLidClipStart
    a(&mut m, 0x8236, PV::Time(if bounded { midnight_utc(last.date()) } else { CLIP_END_NEVER })); // PidLidClipEnd
    m.named.push((PSETID_MEETING, 0x0005, PV::Bool(true))); // PidLidIsRecurring
    Some(m)
}

/// Human-readable pattern (PidLidRecurrencePattern), shown by Outlook in the item's header.
fn describe(r: &Rule, p: &Pattern, period: u32, first: NaiveDateTime, dur: u32) -> String {
    const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
    let days = |m: u32| (0..7).filter(|d| m & 1 << d != 0).map(|d| DAYS[d as usize]).collect::<Vec<_>>().join(", ");
    let nth = |n: u32| ["first", "second", "third", "fourth", "last"][(n - 1) as usize];
    let every = |n: u32, unit: &str| if n == 1 { format!("every {unit}") } else { format!("every {n} {unit}s") };
    let yearly = r.freq == Some(Freq::Yearly);
    let what = match p {
        Pattern::Day => every(period / 1440, "day"),
        Pattern::Week(m) => format!("{} on {}", every(period, "week"), days(*m)),
        Pattern::Month(d) if yearly => format!("{} on {}", every(period / 12, "year"), first.format(&format!("%B {d}"))),
        Pattern::Month(d) => format!("day {d} of {}", every(period, "month")),
        Pattern::MonthNth(0x7F, 5) => format!("the last day of {}", every(period, "month")),
        Pattern::MonthNth(m, n) if yearly => format!("the {} {} of {} {}", nth(*n), days(*m), first.format("%B"), every(period / 12, "year")),
        Pattern::MonthNth(m, n) => format!("the {} {} of {}", nth(*n), days(*m), every(period, "month")),
    };
    let end = first + chrono::Duration::minutes(dur as i64);
    format!("Occurs {what} effective {} from {} to {}", first.format("%d/%m/%Y"), first.format("%H:%M"), end.format("%H:%M"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ts(s: &str, tz: Tz) -> i64 {
        tz.from_local_datetime(&NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M").unwrap()).unwrap().timestamp()
    }

    #[test]
    fn bucharest_matches_windows_gtb_rule() {
        let r = tz_rule(chrono_tz::Europe::Bucharest, 2026);
        assert_eq!(r.bias, -120);
        assert_eq!(r.daylight_bias, -60);
        // Last Sunday of March 03:00 → summer time; last Sunday of October 04:00 → winter time.
        assert_eq!(r.daylight_date, [0, 3, 0, 5, 3, 0, 0, 0]);
        assert_eq!(r.standard_date, [0, 10, 0, 5, 4, 0, 0, 0]);
        assert_eq!(tz_struct(&r).len(), 48);
        let d = tz_definition("GTB Standard Time", 2026, &r);
        assert_eq!(d.len(), 2 + 2 + 2 + 2 + 2 * 17 + 2 + 66);
        let utc = tz_rule(Tz::UTC, 2026);
        assert_eq!((utc.bias, utc.daylight_bias, utc.daylight_date), (0, 0, [0; 8]));
    }

    #[test]
    fn maps_rules_outlook_can_express() {
        let first = NaiveDate::from_ymd_opt(2026, 11, 20).unwrap().and_hms_opt(9, 0, 0).unwrap(); // a Friday
        let m = |s: &str| map(&parse_rule(s).unwrap(), first);
        assert_eq!(m("FREQ=DAILY;INTERVAL=2"), Some((0x200A, Pattern::Day, 2880, 1)));
        assert_eq!(m("FREQ=WEEKLY"), Some((0x200B, Pattern::Week(0x20), 1, 2)));
        assert_eq!(m("FREQ=WEEKLY;INTERVAL=2;BYDAY=MO,WE,FR"), Some((0x200B, Pattern::Week(0x2A), 2, 2)));
        assert_eq!(m("FREQ=DAILY;BYDAY=MO,TU,WE,TH,FR"), Some((0x200B, Pattern::Week(0x3E), 1, 2)));
        assert_eq!(m("FREQ=MONTHLY;BYMONTHDAY=20"), Some((0x200C, Pattern::Month(20), 1, 3)));
        assert_eq!(m("FREQ=MONTHLY;BYDAY=-1FR"), Some((0x200C, Pattern::MonthNth(0x20, 5), 1, 3)));
        assert_eq!(m("FREQ=MONTHLY;BYDAY=MO,TU,WE,TH,FR;BYSETPOS=1"), Some((0x200C, Pattern::MonthNth(0x3E, 1), 1, 3)));
        assert_eq!(m("FREQ=MONTHLY;BYMONTHDAY=-1"), Some((0x200C, Pattern::MonthNth(0x7F, 5), 1, 3)));
        assert_eq!(m("FREQ=YEARLY;BYMONTH=11;BYDAY=3FR"), Some((0x200D, Pattern::MonthNth(0x20, 3), 12, 4)));
        assert_eq!(m("FREQ=YEARLY;INTERVAL=2"), Some((0x200D, Pattern::Month(20), 24, 4)));
        // Not expressible: falls back to single appointments.
        assert_eq!(m("FREQ=MONTHLY;BYMONTHDAY=31"), None);
        assert_eq!(m("FREQ=YEARLY;BYMONTH=1,7"), None);
        assert!(parse_rule("FREQ=DAILY;BYHOUR=9,17").is_none());
        assert!(parse_rule("FREQ=HOURLY").is_none());
    }

    #[test]
    fn first_date_time_follows_the_spec_examples() {
        let d = NaiveDate::from_ymd_opt(2026, 11, 20).unwrap();
        assert_eq!(first_date_time(&Pattern::Day, 1440, d, 1), 0);
        // Monthly with period 1: month 0 → 1601-01-01.
        assert_eq!(first_date_time(&Pattern::Month(20), 1, d, 1), 0);
        // Yearly (period 12): November → minutes up to 1601-11-01.
        assert_eq!(first_date_time(&Pattern::Month(20), 12, d, 1), mins(NaiveDate::from_ymd_opt(1601, 11, 1).unwrap()));
        // Weekly: always a multiple of a day, below one period.
        let w = first_date_time(&Pattern::Week(0x20), 2, d, 1);
        assert!(w % 1440 == 0 && w < 2 * 10080);
    }

    #[test]
    fn weekly_series_blob() {
        let tz = chrono_tz::Europe::Bucharest;
        let start = ts("2026-11-20 09:00", tz);
        let e = Event {
            summary: "Stand-up".into(),
            start,
            end: start + 900,
            tzid: Some("Europe/Bucharest".into()),
            rrule: Some("FREQ=WEEKLY;COUNT=5".into()),
            exdates: vec![start + 7 * 86_400],
            ..Default::default()
        };
        let m = recurring_appointment(&e, &[start + 14 * 86_400]).expect("expressible");
        let blob = m.named.iter().find_map(|(s, l, v)| (*s == PSETID_APPOINTMENT && *l == 0x8216).then_some(v)).unwrap();
        let PV::Bin(b) = blob else { panic!() };
        let u32at = |o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
        assert_eq!(&b[0..10], &[0x04, 0x30, 0x04, 0x30, 0x0B, 0x20, 0x01, 0x00, 0x00, 0x00]);
        assert_eq!(u32at(14), 1); // Period
        assert_eq!(u32at(22), 0x20); // Friday
        assert_eq!((u32at(26), u32at(30)), (0x2022, 5)); // ends after 5
        assert_eq!(u32at(38), 2); // two deleted: the EXDATE and the changed occurrence
        let day = |d: u32| mins(NaiveDate::from_ymd_opt(2026, if d > 30 { 12 } else { 11 }, if d > 30 { d - 30 } else { d }).unwrap());
        assert_eq!((u32at(42), u32at(46)), (day(27), day(34)));
        assert_eq!(u32at(50), 0); // modified
        assert_eq!((u32at(54), u32at(58)), (day(20), day(48))); // 20 Nov … 18 Dec
        assert_eq!((u32at(70), u32at(74)), (540, 555)); // 09:00–09:15 local
        assert_eq!(b.len(), 88);
        assert!(m.named.iter().any(|(s, l, v)| *s == PSETID_APPOINTMENT && *l == 0x8223 && *v == PV::Bool(true)));
    }

    #[test]
    fn rejects_series_whose_start_is_not_an_occurrence() {
        let start = ts("2026-11-20 09:00", Tz::UTC); // Friday
        let e = Event { start, end: start + 900, rrule: Some("FREQ=WEEKLY;BYDAY=MO;COUNT=3".into()), ..Default::default() };
        // RFC 5545 counts DTSTART as the first instance; Outlook can't place it outside the pattern.
        assert!(recurring_appointment(&e, &[]).is_none());
    }

    #[test]
    fn all_day_series_stays_on_utc_midnights() {
        let start = ts("2026-11-23 00:00", Tz::UTC);
        let e = Event { start, end: start + 86_400, all_day: true, rrule: Some("FREQ=DAILY;COUNT=3".into()), ..Default::default() };
        assert_eq!(ical::occurrences(&e, start, start + 30 * 86_400), vec![start, start + 86_400, start + 2 * 86_400]);
        assert!(recurring_appointment(&e, &[]).is_some());
    }
}
