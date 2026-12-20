//! Outlook items for PST export: contacts (IPM.Contact), appointments (IPM.Appointment) and tasks
//! (IPM.Task). Outlook keeps key fields in *named* properties (MS-OXPROPS PidLid…), resolved to
//! property ids through the PST name-to-ID map by `pstwrite`.
use crate::ical::{self, Event};
use crate::pstwrite::{PstMessage, PV};
use crate::tasks::Task;
use crate::vcard::ContactCard;

/// Property sets as stored in the PST GUID stream (little-endian GUID layout).
pub const PSETID_ADDRESS: [u8; 16] = guid(0x0006_2004);
pub const PSETID_APPOINTMENT: [u8; 16] = guid(0x0006_2002);
pub const PSETID_TASK: [u8; 16] = guid(0x0006_2003);
pub const PSETID_COMMON: [u8; 16] = guid(0x0006_2008);

/// {0006xxxx-0000-0000-C000-000000000046}
const fn guid(d1: u32) -> [u8; 16] {
    let b = d1.to_le_bytes();
    [b[0], b[1], b[2], b[3], 0, 0, 0, 0, 0xC0, 0, 0, 0, 0, 0, 0, 0x46]
}

fn base(class: &str, subject: &str) -> PstMessage {
    PstMessage { class: class.into(), subject: subject.into(), read: true, ..Default::default() }
}

/// A contact. Up to three e-mail addresses (Outlook's Email1–3 slots).
pub fn contact(c: &ContactCard) -> PstMessage {
    let name = c.name();
    let mut m = base("IPM.Contact", &name);
    let mut put = |id: u16, v: &str| {
        if !v.trim().is_empty() {
            m.extra.push((id, PV::Str(v.trim().into())));
        }
    };
    put(0x3001, &name); // PidTagDisplayName
    put(0x3A06, &c.first_name); // PidTagGivenName
    put(0x3A11, &c.last_name); // PidTagSurname
    put(0x3A16, &c.company); // PidTagCompanyName
    put(0x3A17, &c.title); // PidTagTitle
    put(0x3A18, &c.department); // PidTagDepartmentName
    put(0x3A51, &c.website); // PidTagBusinessHomePage
    for p in &c.phones {
        let id = match p.kind.as_str() {
            "mobile" | "cell" => 0x3A1C, // PidTagMobileTelephoneNumber
            "home" => 0x3A09,            // PidTagHomeTelephoneNumber
            "fax" => 0x3A24,             // PidTagBusinessFaxNumber
            _ => 0x3A08,                 // PidTagBusinessTelephoneNumber
        };
        if !m.extra.iter().any(|(i, _)| *i == id) {
            m.extra.push((id, PV::Str(p.value.clone())));
        }
    }
    if !c.notes.is_empty() {
        m.text = Some(c.notes.clone());
    }
    if let Ok(d) = chrono::NaiveDate::parse_from_str(&c.birthday.replace('-', ""), "%Y%m%d") {
        m.extra.push((0x3A42, PV::Time(d.and_hms_opt(0, 0, 0).unwrap().and_utc().timestamp()))); // PidTagBirthday
    }
    m.named.push((PSETID_ADDRESS, 0x8005, PV::Str(name.clone()))); // PidLidFileUnder
    let mut mask = 0;
    for (i, e) in c.emails.iter().take(3).enumerate() {
        let base = 0x8080 + 0x10 * i as u32; // Email1 0x8080…, Email2 0x8090…, Email3 0x80A0…
        let shown = format!("{name} ({})", e.value);
        m.named.push((PSETID_ADDRESS, base, PV::Str(shown.clone()))); // EmailNDisplayName
        m.named.push((PSETID_ADDRESS, base + 2, PV::Str("SMTP".into()))); // EmailNAddressType
        m.named.push((PSETID_ADDRESS, base + 3, PV::Str(e.value.clone()))); // EmailNEmailAddress
        m.named.push((PSETID_ADDRESS, base + 4, PV::Str(shown))); // EmailNOriginalDisplayName
        mask |= 1 << i;
    }
    if mask != 0 {
        m.named.push((PSETID_ADDRESS, 0x8029, PV::I32(mask))); // PidLidAddressBookProviderArrayType
    }
    m
}

/// One appointment (a single occurrence; `pstrecur` turns a series into an Outlook recurrence).
pub fn appointment(e: &Event, start: i64) -> PstMessage {
    let len = (e.end - e.start).max(if e.all_day { 86_400 } else { 0 });
    let end = start + len;
    let mut m = base("IPM.Appointment", &e.summary);
    if !e.description.is_empty() {
        m.text = Some(e.description.clone());
    }
    m.date = start;
    m.extra.push((0x0060, PV::Time(start))); // PidTagStartDate
    m.extra.push((0x0061, PV::Time(end))); // PidTagEndDate
    let busy = match (e.transp.as_str(), e.status.as_str()) {
        ("TRANSPARENT", _) => 0,
        (_, "TENTATIVE") => 1,
        _ => 2,
    };
    m.named.push((PSETID_APPOINTMENT, 0x820D, PV::Time(start))); // PidLidAppointmentStartWhole
    m.named.push((PSETID_APPOINTMENT, 0x820E, PV::Time(end))); // PidLidAppointmentEndWhole
    m.named.push((PSETID_APPOINTMENT, 0x8213, PV::I32((len / 60) as i32))); // PidLidAppointmentDuration
    m.named.push((PSETID_APPOINTMENT, 0x8215, PV::Bool(e.all_day))); // PidLidAppointmentSubType (all day)
    m.named.push((PSETID_APPOINTMENT, 0x8205, PV::I32(busy))); // PidLidBusyStatus
    m.named.push((PSETID_APPOINTMENT, 0x8223, PV::Bool(false))); // PidLidRecurring
    if !e.location.is_empty() {
        m.named.push((PSETID_APPOINTMENT, 0x8208, PV::Str(e.location.clone()))); // PidLidLocation
    }
    m.named.push((PSETID_COMMON, 0x8516, PV::Time(start))); // PidLidCommonStart
    m.named.push((PSETID_COMMON, 0x8517, PV::Time(end))); // PidLidCommonEnd
    match e.alarm_minutes {
        Some(min) => {
            m.named.push((PSETID_COMMON, 0x8503, PV::Bool(true))); // PidLidReminderSet
            m.named.push((PSETID_COMMON, 0x8501, PV::I32(min as i32))); // PidLidReminderDelta
        }
        None => m.named.push((PSETID_COMMON, 0x8503, PV::Bool(false))),
    }
    if !e.attendees.is_empty() {
        m.named.push((PSETID_APPOINTMENT, 0x8217, PV::I32(1))); // PidLidAppointmentStateFlags: meeting
        for a in &e.attendees {
            let kind = if a.role == "OPT-PARTICIPANT" { 2 } else { 1 };
            let entry = (a.name.clone(), a.email.clone());
            if kind == 1 { m.to.push(entry) } else { m.cc.push(entry) }
        }
    }
    if let Some(o) = &e.organizer {
        m.from = (o.name.clone(), o.email.clone());
    }
    m
}

/// Every occurrence of `e` inside [from, to) (single events: the event itself when it overlaps).
pub fn appointments(e: &Event, from: i64, to: i64, limit: usize) -> Vec<PstMessage> {
    if e.rrule.is_some() {
        ical::occurrences(e, from, to).into_iter().take(limit).map(|s| appointment(e, s)).collect()
    } else {
        vec![appointment(e, e.start)]
    }
}

pub fn task(t: &Task) -> PstMessage {
    let mut m = base("IPM.Task", &t.title);
    let mut notes = t.notes.clone();
    for s in &t.steps {
        notes.push_str(&format!("\n[{}] {}", if s.done { "x" } else { " " }, s.title));
    }
    if !notes.trim().is_empty() {
        m.text = Some(notes.trim().to_string());
    }
    m.date = t.created;
    let done = t.completed.is_some();
    if let Some(due) = t.due {
        m.named.push((PSETID_TASK, 0x8104, PV::Time(due))); // PidLidTaskStartDate
        m.named.push((PSETID_TASK, 0x8105, PV::Time(due))); // PidLidTaskDueDate
    }
    m.named.push((PSETID_TASK, 0x811C, PV::Bool(done))); // PidLidTaskComplete
    m.named.push((PSETID_TASK, 0x8101, PV::I32(if done { 2 } else { 0 }))); // PidLidTaskStatus
    if let Some(at) = t.completed {
        m.named.push((PSETID_TASK, 0x810F, PV::Time(at))); // PidLidTaskDateCompleted
    }
    if let Some(r) = t.reminder {
        m.named.push((PSETID_COMMON, 0x8503, PV::Bool(true))); // PidLidReminderSet
        m.named.push((PSETID_COMMON, 0x8502, PV::Time(r))); // PidLidReminderTime
    }
    if t.important {
        m.extra.push((0x0017, PV::I32(2))); // PidTagImportance: high
    }
    m
}

/// Exported window for recurring series Outlook can't express (written as single appointments).
const PAST: i64 = 365 * 86_400;
const FUTURE: i64 = 2 * 365 * 86_400;
const PER_SERIES: usize = 400;

impl crate::MailEngine {
    /// Calendar, contacts and tasks as an Outlook data file: one folder per calendar, address
    /// book and task list. Returns the number of items written.
    pub fn export_items_pst(&self, dest: &std::path::Path) -> crate::error::Result<usize> {
        let mut w = crate::pstwrite::PstWriter::create(dest, "Clear Mail — calendar, contacts, tasks")?;
        let now = chrono::Utc::now().timestamp();
        let (from, to) = (now - PAST, now + FUTURE);
        for cal in self.db(|s| s.calendars())? {
            let f = w.folder_of(None, &cal.name, "IPF.Appointment");
            let events: Vec<Event> = self.db(|s| s.calendar_events(cal.id))?.into_iter().filter(|e| !e.deleted).map(|e| e.event).collect();
            for e in &events {
                if e.status == "CANCELLED" {
                    continue;
                }
                if e.recurrence_id.is_some() {
                    w.add_message(f, &appointment(e, e.start))?; // a moved / changed occurrence
                    continue;
                }
                // Occurrences replaced by an exception are written from the exception instead.
                let replaced: Vec<i64> = events.iter().filter(|x| x.uid == e.uid).filter_map(|x| x.recurrence_id).collect();
                // A real Outlook series when the rule fits Outlook's patterns; single appointments otherwise.
                if let Some(m) = e.rrule.as_ref().and_then(|_| crate::pstrecur::recurring_appointment(e, &replaced)) {
                    w.add_message(f, &m)?;
                    continue;
                }
                for m in appointments(e, from, to, PER_SERIES) {
                    if !replaced.contains(&m.date) {
                        w.add_message(f, &m)?;
                    }
                }
            }
        }
        for book in self.address_books()? {
            let f = w.folder_of(None, &book.name, "IPF.Contact");
            for c in self.contacts_list(Some(book.id), "", false)? {
                if !c.card.is_group {
                    w.add_message(f, &contact(&c.card))?;
                }
            }
        }
        for list in self.task_lists()? {
            let f = w.folder_of(None, &list.name, "IPF.Task");
            for t in self.tasks(&format!("list:{}", list.id))? {
                w.add_message(f, &task(&t))?;
            }
        }
        Ok(w.finish()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pff::{Pff, Val};

    /// Property id the written map assigns to (set, lid), read back with Clear Mail's PST reader.
    fn npid(p: &mut Pff, set: [u8; 16], lid: u32) -> Option<u16> {
        let (d, s, _) = p.nodes[&0x61];
        let props = p.props(d, s).unwrap();
        let bin = |id: u16| match props.get(&id) {
            Some(Val::Bin(b)) => b.clone(),
            _ => vec![],
        };
        let gi = bin(0x0002).chunks(16).position(|c| c == set)? as u16 + 3;
        bin(0x0003).chunks(8).find_map(|e| {
            let id = u32::from_le_bytes(e[0..4].try_into().unwrap());
            let k = u16::from_le_bytes(e[4..6].try_into().unwrap());
            (id == lid && k == gi << 1).then(|| 0x8000 + u16::from_le_bytes(e[6..8].try_into().unwrap()))
        })
    }

    #[test]
    fn contacts_appointments_tasks_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("items.pst");
        let mut w = crate::pstwrite::PstWriter::create(&path, "Test").unwrap();
        let card = ContactCard {
            display_name: "Ioana Marin".into(),
            first_name: "Ioana".into(),
            last_name: "Marin".into(),
            company: "Firma SRL".into(),
            emails: vec![crate::vcard::Typed { kind: "work".into(), value: "ioana@firma.ro".into() }],
            phones: vec![crate::vcard::Typed { kind: "mobile".into(), value: "+40 721 000 001".into() }],
            ..Default::default()
        };
        let fc = w.folder_of(None, "Contacts", "IPF.Contact");
        w.add_message(fc, &contact(&card)).unwrap();
        let ev = Event { summary: "Ședință buget".into(), location: "Sala 2".into(), start: 1_800_000_000, end: 1_800_003_600, alarm_minutes: Some(15), ..Default::default() };
        let fa = w.folder_of(None, "Calendar", "IPF.Appointment");
        w.add_message(fa, &appointment(&ev, ev.start)).unwrap();
        let ft = w.folder_of(None, "Tasks", "IPF.Task");
        let t = Task { title: "Trimite oferta".into(), due: Some(1_800_000_000), ..Default::default() };
        w.add_message(ft, &task(&t)).unwrap();
        assert_eq!(w.finish().unwrap(), 3);

        let data: &'static [u8] = Box::leak(std::fs::read(&path).unwrap().into_boxed_slice());
        let mut p = Pff::from_bytes(data).unwrap();
        let email = npid(&mut p, PSETID_ADDRESS, 0x8083).expect("Email1EmailAddress is in the map");
        let start = npid(&mut p, PSETID_APPOINTMENT, 0x820D).expect("AppointmentStartWhole");
        let loc = npid(&mut p, PSETID_APPOINTMENT, 0x8208).expect("Location");
        let due = npid(&mut p, PSETID_TASK, 0x8105).expect("TaskDueDate");
        // Names already in Outlook's template keep their ids; new ones are appended after them.
        assert_eq!(start, 0x8004);
        assert!(email > 0x8022 && loc > 0x8022);
        let mut seen = std::collections::HashMap::new();
        p.each_message(&mut |m| {
            seen.insert(m.props.get(&0x001A).and_then(Val::str).unwrap_or_default(), m.props.clone());
            true
        })
        .unwrap_or(0);
        // each_message walks mail folders; read the items' property bags directly as a fallback.
        if seen.is_empty() {
            let nids: Vec<u32> = p.nodes.keys().copied().filter(|n| n & 0x1F == 0x04).collect();
            for n in nids {
                let m = p.message(n, "").unwrap();
                seen.insert(m.props.get(&0x001A).and_then(Val::str).unwrap_or_default(), m.props.clone());
            }
        }
        let c = &seen["IPM.Contact"];
        assert_eq!(c.get(&email).and_then(Val::str).as_deref(), Some("ioana@firma.ro"));
        assert_eq!(c.get(&0x3A16).and_then(Val::str).as_deref(), Some("Firma SRL"));
        let a = &seen["IPM.Appointment"];
        assert_eq!(a.get(&start), Some(&Val::Time(1_800_000_000)));
        assert_eq!(a.get(&loc).and_then(Val::str).as_deref(), Some("Sala 2"));
        let tk = &seen["IPM.Task"];
        assert_eq!(tk.get(&due), Some(&Val::Time(1_800_000_000)));
    }
}

#[cfg(test)]
mod outlook_tests {
    use super::*;

    /// Writes a sample for tests/outlook/pst_items_check.ps1: CLEAR_PST_ITEMS=<file.pst> cargo test pst_items_sample -- --ignored
    #[test]
    #[ignore]
    fn pst_items_sample() {
        let path = std::path::PathBuf::from(std::env::var("CLEAR_PST_ITEMS").unwrap());
        let _ = std::fs::remove_file(&path);
        let only = std::env::var("CLEAR_PST_ONLY").unwrap_or_default();
        let want = |k: &str| only.is_empty() || only == k;
        let mut w = crate::pstwrite::PstWriter::create(&path, "Clear Mail test items").unwrap();
        let fc = w.folder_of(None, "Contacte Clear Mail", "IPF.Contact");
        let t = |k: &str, v: &str| crate::vcard::Typed { kind: k.into(), value: v.into() };
        for card in [
            ContactCard { display_name: "Ioana Marin".into(), first_name: "Ioana".into(), last_name: "Marin".into(), company: "Firma SRL".into(), title: "Contabil șef".into(), emails: vec![t("work", "ioana@firma.ro"), t("home", "ioana.marin@gmail.com")], phones: vec![t("mobile", "+40 721 000 001"), t("work", "+40 21 000 0001")], ..Default::default() },
            ContactCard { display_name: "Radu Popa".into(), first_name: "Radu".into(), last_name: "Popa".into(), emails: vec![t("work", "radu@firma.ro")], birthday: "19850412".into(), ..Default::default() },
        ] {
            if want("contacts") {
                w.add_message(fc, &contact(&card)).unwrap();
            }
        }
        let fa = w.folder_of(None, "Calendar Clear Mail", "IPF.Appointment");
        let base = chrono::NaiveDate::from_ymd_opt(2026, 11, 20).unwrap().and_hms_opt(9, 0, 0).unwrap().and_utc().timestamp();
        let att = |e: &str| crate::ical::Attendee { email: e.into(), name: String::new(), partstat: "NEEDS-ACTION".into(), role: "REQ-PARTICIPANT".into(), cutype: "INDIVIDUAL".into(), ..Default::default() };
        let events = [
            Event { summary: "Ședință buget Q4".into(), location: "Sala 2".into(), start: base, end: base + 3600, alarm_minutes: Some(15), attendees: vec![att("ioana@firma.ro"), att("radu@firma.ro")], ..Default::default() },
            Event { summary: "Zi liberă".into(), start: base - 9 * 3600 + 86_400, end: base - 9 * 3600 + 2 * 86_400, all_day: true, transp: "TRANSPARENT".into(), ..Default::default() },
        ];
        for e in events.iter().filter(|_| want("appts")) {
            w.add_message(fa, &appointment(e, e.start)).unwrap();
        }
        let weekly = Event { summary: "Stand-up".into(), start: base, end: base + 900, rrule: Some("FREQ=WEEKLY;COUNT=3".into()), ..Default::default() };
        let weekly = Event { tzid: Some("Europe/Bucharest".into()), exdates: vec![base + 7 * 86_400], ..weekly };
        let monthly = Event { summary: "Raport lunar".into(), start: base, end: base + 3600, tzid: Some("Europe/Bucharest".into()), rrule: Some("FREQ=MONTHLY;BYDAY=3FR".into()), ..Default::default() };
        let daily_allday = Event { summary: "Concediu".into(), start: base - 9 * 3600 + 3 * 86_400, end: base - 9 * 3600 + 4 * 86_400, all_day: true, transp: "TRANSPARENT".into(), rrule: Some("FREQ=DAILY;COUNT=3".into()), ..Default::default() };
        if want("appts") {
            w.add_message(fa, &crate::pstrecur::recurring_appointment(&weekly, &[]).unwrap()).unwrap();
            w.add_message(fa, &crate::pstrecur::recurring_appointment(&monthly, &[]).unwrap()).unwrap();
            w.add_message(fa, &crate::pstrecur::recurring_appointment(&daily_allday, &[]).unwrap()).unwrap();
        }
        let ft = w.folder_of(None, "Task-uri Clear Mail", "IPF.Task");
        if want("tasks") {
            w.add_message(ft, &task(&Task { title: "Trimite oferta către Delta SRL".into(), due: Some(base), important: true, ..Default::default() })).unwrap();
            w.add_message(ft, &task(&Task { title: "Plătește factura".into(), due: Some(base - 86_400), completed: Some(base - 3600), ..Default::default() })).unwrap();
        }
        eprintln!("items: {}", w.finish().unwrap());
    }
}
