//! End-to-end test against a real mail server (Stalwart on localhost, TLS with a test CA).
//! Set up by tests/live/README.md; run with:
//!   CLEAR_LIVE=<dir with users.txt and ca.crt> cargo test --lib live -- --ignored --nocapture
#![cfg(test)]

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::model::*;
use crate::{MailEngine, NewMailAlert};

struct Live {
    dir: std::path::PathBuf,
    users: Vec<(String, String)>,
}

fn live() -> Live {
    let dir = std::path::PathBuf::from(std::env::var("CLEAR_LIVE").expect("set CLEAR_LIVE"));
    let lines: Vec<String> = std::fs::read_to_string(dir.join("users.txt")).unwrap().lines().map(str::to_string).collect();
    let users = lines.chunks(2).map(|c| (c[0].clone(), c[1].clone())).collect();
    Live { dir, users }
}

fn config(email: &str) -> AccountConfig {
    AccountConfig {
        email: email.into(),
        display_name: email.split('@').next().unwrap().to_string(),
        provider: "generic".into(),
        username: email.into(),
        imap: ServerConfig { host: "localhost".into(), port: 993, security: Security::Tls },
        smtp: ServerConfig { host: "localhost".into(), port: 465, security: Security::Tls },
        dav_url: "https://localhost/".into(),
        protocol: "imap".into(),
    }
}

type Alerts = Arc<Mutex<Vec<NewMailAlert>>>;

fn engine() -> (MailEngine, tempfile::TempDir, Alerts) {
    let dir = tempfile::tempdir().unwrap();
    let alerts: Alerts = Default::default();
    let a = alerts.clone();
    let e = MailEngine::open(dir.path(), Arc::new(|_: &str, _: &str| {}), Arc::new(move |n: &NewMailAlert| a.lock().unwrap().push(n.clone()))).unwrap();
    (e, dir, alerts)
}

fn folder(e: &MailEngine, acc: &str, role: &str) -> Folder {
    e.folders(Some(acc)).unwrap().into_iter().find(|f| f.role == role).unwrap_or_else(|| panic!("no {role} folder"))
}

fn find(e: &MailEngine, acc: &str, role: &str, subject: &str) -> Option<MessageSummary> {
    let f = folder(e, acc, role);
    e.messages(f.id, None, "", 0, 200).unwrap().into_iter().find(|m| m.subject == subject)
}

/// Sync until `subject` shows up in `role` (mail delivery takes a moment).
async fn wait_for(e: &MailEngine, acc: &str, role: &str, subject: &str) -> MessageSummary {
    let t = Instant::now();
    loop {
        e.sync_account(acc).await.unwrap();
        if let Some(m) = find(e, acc, role, subject) {
            return m;
        }
        assert!(t.elapsed() < Duration::from_secs(40), "'{subject}' never arrived in {role}");
        tokio::time::sleep(Duration::from_millis(700)).await;
    }
}

fn mail(acc: &str, to: &str, subject: &str, body: &str) -> OutgoingMessage {
    OutgoingMessage {
        account_id: acc.into(),
        to: vec![Address { name: String::new(), email: to.into() }],
        cc: vec![],
        bcc: vec![],
        subject: subject.into(),
        html: format!("<p>{body}</p>"),
        text: body.into(),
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
        extra_headers: vec![],
    }
}

async fn send(e: &MailEngine, m: &OutgoingMessage) {
    let id = e.queue(m, 0).unwrap();
    e.process_outbox().await;
    assert!(e.outbox().unwrap().iter().all(|o| o.id != id), "still in the outbox: {:?}", e.outbox().unwrap());
}

macro_rules! step {
    ($($t:tt)*) => { eprintln!("  ✔ {}", format!($($t)*)) };
}

#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn live_stalwart() {
    let l = live();
    let (alice_addr, alice_pw) = l.users[0].clone();
    let (bob_addr, bob_pw) = l.users[1].clone();
    let ca = std::fs::read(l.dir.join("ca.crt")).unwrap();
    let (alice, _d1, _) = engine();
    let (bob, _d2, bob_alerts) = engine();

    // ── TLS: an unknown CA is refused; trusting the company CA fixes it ──
    let checks = alice.test(&config(&alice_addr), &alice_pw).await;
    assert!(!checks[0].ok && checks[0].detail.contains("TLS"), "untrusted server must be refused: {checks:?}");
    step!("server with an unknown CA refused ({})", checks[0].detail);
    alice.add_server_cert(&ca).unwrap();
    bob.add_server_cert(&ca).unwrap();
    let checks = alice.test(&config(&alice_addr), &alice_pw).await;
    assert!(checks.iter().all(|c| c.ok), "{checks:?}");
    step!("after trusting the company CA: IMAP login, folders, SMTP auth OK");

    let a = alice.add_account(&config(&alice_addr), &alice_pw).unwrap().id;
    let b = bob.add_account(&config(&bob_addr), &bob_pw).unwrap().id;
    alice.sync_account(&a).await.unwrap();
    bob.sync_account(&b).await.unwrap();
    let roles: Vec<String> = alice.folders(Some(&a)).unwrap().into_iter().map(|f| f.role).filter(|r| !r.is_empty()).collect();
    for r in ["inbox", "sent", "drafts", "trash", "junk"] {
        assert!(roles.iter().any(|x| x == r), "missing {r}: {roles:?}");
    }
    step!("accounts synced, special folders recognised: {roles:?}");

    // ── push (IDLE) ──
    bob.watch(&b);
    tokio::time::sleep(Duration::from_secs(2)).await;

    // ── plain mail with an attachment and Romanian text ──
    let att = l.dir.join("Oferta ședință.txt");
    std::fs::write(&att, "Preț: 1.250 lei\n").unwrap();
    let mut m = mail(&a, &bob_addr, "Întâlnire joi — ofertă", "Bună, Bogdan! Atașez oferta. Mulțumesc, Ana");
    m.attachments = vec![OutgoingAttachment { path: att.to_string_lossy().to_string() }];
    send(&alice, &m).await;
    let t = Instant::now();
    while bob_alerts.lock().unwrap().is_empty() && t.elapsed() < Duration::from_secs(30) {
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    let got = bob_alerts.lock().unwrap().iter().find(|n| n.subject == "Întâlnire joi — ofertă").cloned();
    assert!(got.is_some(), "no push notification within 30 s");
    step!("delivered and pushed to Bob over IMAP IDLE in {:.1}s", t.elapsed().as_secs_f32());
    let msg = wait_for(&bob, &b, "inbox", "Întâlnire joi — ofertă").await;
    let d = bob.message(msg.id).await.unwrap();
    assert!(d.text.unwrap_or_default().contains("Bună, Bogdan"));
    assert_eq!(d.attachments.len(), 1);
    assert_eq!(d.attachments[0].name, "Oferta ședință.txt");
    let saved = bob.save_attachment(msg.id, 0, &l.dir).await.unwrap();
    assert_eq!(std::fs::read_to_string(saved).unwrap(), "Preț: 1.250 lei\n");
    step!("Romanian text, subject and attachment name/content intact");
    wait_for(&alice, &a, "sent", "Întâlnire joi — ofertă").await;
    step!("copy saved to Alice's Sent folder on the server");

    // ── flags and move, checked from a second device ──
    bob.set_flags(&[msg.id], Some(true), Some(true)).await.unwrap();
    bob.move_messages(&[msg.id], Some("trash"), None).await.unwrap();
    let (bob2, _d3, _) = engine();
    bob2.add_server_cert(&ca).unwrap();
    let b2 = bob2.add_account(&config(&bob_addr), &bob_pw).unwrap().id;
    let moved = wait_for(&bob2, &b2, "trash", "Întâlnire joi — ofertă").await;
    assert!(moved.seen && moved.flagged, "{moved:?}");
    assert!(find(&bob2, &b2, "inbox", "Întâlnire joi — ofertă").is_none());
    step!("read + flag + move to Deleted seen identically by a second device");

    // ── drafts on the server ──
    let draft = DraftData {
        id: uuid::Uuid::new_v4().to_string(),
        account_id: a.clone(),
        to: vec![Address { name: String::new(), email: bob_addr.clone() }],
        cc: vec![],
        bcc: vec![],
        subject: "Ciornă raport".into(),
        html: "<p>în lucru</p>".into(),
        in_reply_to: None,
        references: vec![],
        reply_to_message: None,
        attachments: vec![],
    };
    alice.save_draft(&draft).await.unwrap();
    wait_for(&alice, &a, "drafts", "Ciornă raport").await;
    step!("draft uploaded to the server's Drafts folder");

    // ── S/MIME and OpenPGP over the real server ──
    alice.crypto_generate_pgp(&a).unwrap();
    bob.crypto_generate_pgp(&b).unwrap();
    let afp = alice.crypto_settings(&a).unwrap().pgp.unwrap();
    let (n, k) = alice.crypto_export("pgp", &afp).unwrap();
    bob.crypto_import(&k, &n, None).unwrap();
    let bfp = bob.crypto_settings(&b).unwrap().pgp.unwrap();
    let (n, k) = bob.crypto_export("pgp", &bfp).unwrap();
    alice.crypto_import(&k, &n, None).unwrap();
    let mut m = mail(&a, &bob_addr, "Contract confidențial", "Clauza 7 rămâne cum am vorbit.");
    m.security = Some(Protection { sign: true, encrypt: true, method: Some("pgp".into()) });
    send(&alice, &m).await;
    let msg = wait_for(&bob, &b, "inbox", "Contract confidențial").await;
    let raw = bob.raw(msg.id).await.unwrap();
    assert!(!String::from_utf8_lossy(&raw).contains("Clauza 7"), "nothing readable on the server");
    let d = bob.message(msg.id).await.unwrap();
    let s = d.security.clone().unwrap();
    assert!(s.encrypted && s.decrypted && s.signature == "valid" && s.trusted, "{s:?}");
    assert!(d.text.unwrap_or_default().contains("Clauza 7"));
    step!("OpenPGP signed + encrypted through the server: unreadable there, opened and verified by Bob");
    let sent = wait_for(&alice, &a, "sent", "Contract confidențial").await;
    assert!(alice.message(sent.id).await.unwrap().security.unwrap().decrypted);
    step!("Alice can still read her encrypted Sent copy");

    // ── Sieve rules on the server (ManageSieve over STARTTLS) ──
    let rule = crate::rules::Rule {
        id: "r1".into(),
        name: "Facturi".into(),
        enabled: true,
        match_mode: "all".into(),
        conditions: vec![crate::rules::Condition { field: "subject".into(), op: "contains".into(), value: "Factura".into() }],
        actions: vec![crate::rules::Action { kind: "flag".into(), value: String::new() }],
        exceptions: vec![],
        stop: false,
        accounts: vec![],
    };
    let status = bob.save_rule(rule).await.unwrap();
    assert!(status.iter().any(|s| s.mode == "server"), "rules should run on the server: {status:?}");
    step!("rule compiled to Sieve and installed with ManageSieve ({})", status[0].detail);
    send(&alice, &mail(&a, &bob_addr, "Factura 2026-118", "Vă rog plata până vineri.")).await;
    let f = wait_for(&bob2, &b2, "inbox", "Factura 2026-118").await;
    assert!(f.flagged, "the server-side rule should have flagged it: {f:?}");
    step!("the server applied the rule (flagged) before any app saw the message");

    // ── calendar over CalDAV ──
    let n = alice.discover_calendars(&a).await.unwrap();
    assert!(n > 0, "no CalDAV calendars found");
    let cal = alice.calendars().unwrap().into_iter().find(|c| c.kind == "caldav").unwrap();
    let start = chrono::Utc::now().timestamp() / 3600 * 3600 + 86_400;
    let input: crate::calendar::EventInput = serde_json::from_value(serde_json::json!({
        "calendarId": cal.id, "summary": "Ședință buget", "location": "Sala 2", "description": "",
        "start": start, "end": start + 3600, "allDay": false
    }))
    .unwrap();
    alice.save_event(&input, None, false).await.unwrap();
    let (alice2, _d4, _) = engine();
    alice2.add_server_cert(&ca).unwrap();
    let a2 = alice2.add_account(&config(&alice_addr), &alice_pw).unwrap().id;
    alice2.discover_calendars(&a2).await.unwrap();
    alice2.sync_calendars().await;
    let ids: Vec<i64> = alice2.calendars().unwrap().iter().map(|c| c.id).collect();
    let evs = alice2.db(|s| s.events_between(&ids, start - 10, start + 7200)).unwrap();
    assert!(evs.iter().any(|e| e.event.summary == "Ședință buget"), "event not on the server");
    step!("event saved over CalDAV ({n} calendar(s)) and seen from a second device");

    // ── POP3: Bob on a third device downloads instead of syncing ──
    let (bp, _d5, bp_alerts) = engine();
    bp.add_server_cert(&ca).unwrap();
    let mut pcfg = config(&bob_addr);
    pcfg.protocol = "pop3".into();
    pcfg.imap = ServerConfig { host: "localhost".into(), port: 995, security: Security::Tls };
    let checks = bp.test(&pcfg, &bob_pw).await;
    assert!(checks.iter().all(|c| c.ok), "{checks:?}");
    let p = bp.add_account(&pcfg, &bob_pw).unwrap().id;
    bp.sync_account(&p).await.unwrap();
    let roles: Vec<String> = bp.folders(Some(&p)).unwrap().into_iter().map(|f| f.role).collect();
    assert!(["inbox", "sent", "drafts", "trash", "junk", "archive"].iter().all(|r| roles.iter().any(|x| x == r)), "{roles:?}");
    let first = bp.messages(folder(&bp, &p, "inbox").id, None, "", 0, 200).unwrap();
    assert!(first.iter().any(|m| m.subject == "Factura 2026-118"));
    assert!(bp_alerts.lock().unwrap().is_empty(), "the first download is quiet");
    step!("POP3 over TLS: {} message(s) downloaded into local folders {roles:?}", first.len());

    send(&alice, &mail(&a, &bob_addr, "Prin POP3", "Mesaj nou pentru contul POP3.")).await;
    let got = wait_for(&bp, &p, "inbox", "Prin POP3").await;
    assert!(bp_alerts.lock().unwrap().iter().any(|n| n.subject == "Prin POP3"), "new POP3 mail should notify");
    assert!(bp.message(got.id).await.unwrap().text.unwrap_or_default().contains("contul POP3"));
    wait_for(&bob2, &b2, "inbox", "Prin POP3").await;
    step!("new mail downloaded and notified; a copy stays on the server (IMAP device still sees it)");

    bp.set_flags(&[got.id], Some(true), Some(true)).await.unwrap();
    bp.move_messages(&[got.id], Some("archive"), None).await.unwrap();
    bp.sync_account(&p).await.unwrap();
    assert!(find(&bp, &p, "archive", "Prin POP3").is_some_and(|m| m.seen && m.flagged));
    assert!(find(&bp, &p, "inbox", "Prin POP3").is_none(), "not downloaded again after moving it");
    let arch = find(&bp, &p, "archive", "Prin POP3").unwrap();
    bp.move_messages(&[arch.id], Some("trash"), None).await.unwrap();
    let del = find(&bp, &p, "trash", "Prin POP3").unwrap();
    bp.move_messages(&[del.id], Some("trash"), None).await.unwrap();
    bp.sync_account(&p).await.unwrap();
    assert!(find(&bp, &p, "trash", "Prin POP3").is_none() && find(&bp, &p, "inbox", "Prin POP3").is_none());
    step!("local folders: flag, archive, delete twice — and the server copy is never downloaded again");

    send(&bp, &mail(&p, &alice_addr, "Răspuns din POP3", "Trimis din contul POP3.")).await;
    assert!(find(&bp, &p, "sent", "Răspuns din POP3").is_some(), "local Sent copy");
    wait_for(&alice, &a, "inbox", "Răspuns din POP3").await;
    step!("sending from the POP3 account works and keeps a local Sent copy");

    eprintln!("\nLive test passed against a real server.");
}

/// Tasks on a real CalDAV server (VTODO), seen and changed from two devices.
///   CLEAR_LIVE=<dir> cargo test --lib live_tasks -- --ignored --nocapture
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn live_tasks() {
    let l = live();
    let ca = std::fs::read(l.dir.join("ca.crt")).unwrap();
    let (addr, pw) = l.users[0].clone();
    let device = || {
        let (e, d, _) = engine();
        e.add_server_cert(&ca).unwrap();
        let id = e.add_account(&config(&addr), &pw).unwrap().id;
        (e, d, id)
    };
    let (one, _d1, a1) = device();
    let n = one.discover_task_lists(&a1).await.unwrap();
    assert!(n > 0, "no CalDAV collection with VTODO found");
    let list = one.task_lists().unwrap().into_iter().find(|x| x.kind == "caldav").unwrap();
    step!("{n} task list(s) found over CalDAV (\"{}\")", list.name);

    let due = chrono::Utc::now().timestamp() / 86400 * 86400 + 3 * 86400;
    let t = crate::tasks::Task {
        list_id: list.id,
        uid: uuid::Uuid::new_v4().to_string(),
        title: "Depune declarația 300".into(),
        notes: "până la 25, ANAF".into(),
        due: Some(due),
        important: true,
        steps: vec![crate::tasks::Step { title: "Verifică facturile".into(), done: false }],
        ..Default::default()
    };
    one.db(|s| s.save_task(&t)).unwrap();
    one.sync_task_list(list.id).await.unwrap();
    assert!(one.db(|s| s.dirty_tasks(list.id)).unwrap().is_empty());

    let (two, _d2, a2) = device();
    two.discover_task_lists(&a2).await.unwrap();
    let list2 = two.task_lists().unwrap().into_iter().find(|x| x.kind == "caldav" && x.name == list.name).unwrap();
    two.sync_task_list(list2.id).await.unwrap();
    let mut seen = two.tasks(&format!("list:{}", list2.id)).unwrap().into_iter().find(|x| x.title == "Depune declarația 300").expect("task not on the server");
    assert_eq!((seen.due, seen.important, seen.notes.as_str()), (Some(due), true, "până la 25, ANAF"));
    assert_eq!(seen.steps.len(), 1);
    step!("task saved on the server and read back by a second device (due date, importance, notes, steps)");

    seen.completed = Some(chrono::Utc::now().timestamp());
    two.db(|s| s.save_task(&seen)).unwrap();
    two.sync_task_list(list2.id).await.unwrap();
    one.sync_task_list(list.id).await.unwrap();
    let back = one.tasks(&format!("list:{}", list.id)).unwrap().into_iter().find(|x| x.uid == t.uid).unwrap();
    assert!(back.completed.is_some(), "completion didn't come back");
    step!("completed on device 2, seen as completed on device 1");

    // Tasks don't show up as calendar events.
    one.discover_calendars(&a1).await.unwrap();
    for c in one.calendars().unwrap().iter().filter(|c| c.kind == "caldav") {
        one.sync_calendar(c.id).await.unwrap();
    }
    let ids: Vec<i64> = one.calendars().unwrap().iter().map(|c| c.id).collect();
    let evs = one.db(|s| s.events_between(&ids, 0, i64::MAX / 4)).unwrap();
    assert!(!evs.iter().any(|e| e.event.summary.contains("declarația")), "a task was read as an event");
    step!("the calendar ignores tasks in the same collection");

    one.db(|s| s.remove_task(back.id)).unwrap();
    one.sync_task_list(list.id).await.unwrap();
    two.sync_task_list(list2.id).await.unwrap();
    assert!(two.tasks(&format!("list:{}", list2.id)).unwrap().iter().all(|x| x.uid != t.uid), "deletion didn't reach device 2");
    step!("deleted on device 1, gone on device 2");
}

/// Whole-mailbox transfer against a real server: more mail than the first sync caches, original
/// dates, folders, resume, and "move" into a local archive.
///   CLEAR_LIVE=<dir> cargo test --lib live_transfer -- --ignored --nocapture
#[tokio::test]
#[ignore]
async fn live_transfer() {
    use crate::transfer::TransferOptions;
    let l = live();
    let (alice_addr, alice_pw) = l.users[0].clone();
    let (bob_addr, bob_pw) = l.users[1].clone();
    let (e, _d, _) = engine();
    e.add_server_cert(&std::fs::read(l.dir.join("ca.crt")).unwrap()).unwrap();
    let a = e.add_account(&config(&alice_addr), &alice_pw).unwrap().id;
    let b = e.add_account(&config(&bob_addr), &bob_pw).unwrap().id;

    // Ten years of mail on the server: 1,600 in Inbox (first sync caches 1,500), 20 in a client folder.
    let mut s = e.session(&a).await.unwrap();
    let client = crate::imap::encode_utf7("Clienți/Delta SRL");
    let _ = s.create(crate::imap::encode_utf7("Clienți")).await;
    let _ = s.create(&client).await;
    let start = chrono::NaiveDate::from_ymd_opt(2015, 1, 5).unwrap().and_hms_opt(9, 0, 0).unwrap().and_utc().timestamp();
    for n in 0..1620i64 {
        let ts = start + n * 2 * 86_400; // every two days, 2015 → 2023
        let date = chrono::DateTime::from_timestamp(ts, 0).unwrap().to_rfc2822();
        let raw = format!("Message-ID: <old{n}@client.ro>\r\nFrom: Client <c@client.ro>\r\nTo: {alice_addr}\r\nSubject: Dosar {n}\r\nDate: {date}\r\n\r\nText {n}\r\n");
        let folder = if n < 20 { client.as_str() } else { "INBOX" };
        let flags = if n % 2 == 0 { r"(\Seen)" } else { "()" };
        s.append(folder, Some(flags), crate::transfer::internal_date(ts).as_deref(), raw.as_bytes()).await.unwrap();
    }
    let _ = s.logout().await;
    e.sync_account(&a).await.unwrap();
    let cached = e.messages(folder(&e, &a, "inbox").id, None, "", 0, 5000).unwrap().len();
    step!("seeded 1,620 messages (2015–2023); the first sync cached {cached} of the 1,600 in Inbox");
    assert!(cached < 1600);

    let wait = |id: String| {
        let e = e.clone();
        async move {
            loop {
                let j = e.import_jobs().into_iter().find(|j| j.id == id).unwrap();
                if j.status != "running" {
                    return j;
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        }
    };

    // 1. Copy everything into Bob's mailbox under one folder.
    let t = Instant::now();
    let id = e.start_transfer(TransferOptions { source: a.clone(), dest: Some(b.clone()), under: Some("Alice 2015-2023".into()), ..Default::default() }).unwrap();
    let j = wait(id).await;
    assert_eq!((j.status.as_str(), j.done, j.failed), ("done", 1620, 0), "{j:?}");
    assert!(j.folders.iter().any(|f| f.0 == "Alice 2015-2023/Clienți/Delta SRL" && f.1 == 20), "{:?}", j.folders);
    step!("copied 1,620 messages to another mailbox in {:.1}s: {:?}", t.elapsed().as_secs_f32(), j.folders);
    let mut sb = e.session(&b).await.unwrap();
    let mb = sb.select("Alice 2015-2023/Inbox").await.unwrap();
    assert_eq!(mb.exists, 1600);
    let first = crate::imap::fetch(&mut sb, "1", "(UID INTERNALDATE FLAGS)").await.unwrap();
    let got = first[0].internal_date().unwrap().timestamp();
    let seen = crate::imap::flags_of(&first[0]).seen;
    let _ = sb.logout().await;
    assert!(got < start + 60 * 86_400, "INTERNALDATE kept: {got}");
    step!("server-side check: 1,600 in Alice 2015-2023/Inbox, oldest dated {} (seen={seen})", chrono::DateTime::from_timestamp(got, 0).unwrap());

    // 2. Again: nothing copied twice.
    let id = e.start_transfer(TransferOptions { source: a.clone(), dest: Some(b.clone()), under: Some("Alice 2015-2023".into()), ..Default::default() }).unwrap();
    let j = wait(id).await;
    assert_eq!((j.done, j.skipped), (0, 1620), "{j:?}");
    step!("second run: 0 copied, 1,620 skipped");

    // 3. Move mail older than 2020 out of the server into a local archive.
    let cutoff = chrono::NaiveDate::from_ymd_opt(2020, 1, 1).unwrap().and_hms_opt(0, 0, 0).unwrap().and_utc().timestamp();
    let id = e.start_transfer(TransferOptions { source: a.clone(), new_archive: Some("Alice before 2020".into()), before: Some(cutoff), remove: true, ..Default::default() }).unwrap();
    let j = wait(id).await;
    assert_eq!((j.status.as_str(), j.failed), ("done", 0), "{j:?}");
    let mut sa = e.session(&a).await.unwrap();
    let left = sa.select("INBOX").await.unwrap().exists;
    let older = sa.uid_search(format!("BEFORE {}", chrono::DateTime::from_timestamp(cutoff, 0).unwrap().format("%d-%b-%Y"))).await.unwrap().len();
    let _ = sa.logout().await;
    assert_eq!(older, 0);
    step!("moved {} messages before 2020 into a local archive; {left} newer ones stay on the server", j.done);

    // 4. The archive exports to a verified .rka file.
    let arch = e.accounts().unwrap().into_iter().find(|x| x.email == "Alice before 2020").unwrap();
    let file = l.dir.join("alice-before-2020.rka");
    let n = e.export_account_rka(&arch.id, &file).await.unwrap();
    let check = crate::rka::verify_rka(&file).unwrap();
    assert!(check.manifest_ok && check.damaged.is_empty() && check.count == n);
    step!("archive exported to .rka: {n} messages, integrity verified");
}

/// Two-way filter sync with a Sieve server, as if the user also used a webmail (Roundcube).
///   CLEAR_LIVE=<dir> cargo test --lib live_filters -- --ignored --nocapture
#[tokio::test]
#[ignore]
async fn live_filters() {
    use crate::managesieve::{sync_script, Script};
    use crate::rules::{Action, Condition, Rule};
    let l = live();
    let (addr, pw) = l.users[0].clone();
    let (e, _d, _) = engine();
    e.add_server_cert(&std::fs::read(l.dir.join("ca.crt")).unwrap()).unwrap();
    let a = e.add_account(&config(&addr), &pw).unwrap().id;
    let acc = e.accounts().unwrap().into_iter().find(|x| x.id == a).unwrap();
    let put = |name: &'static str, text: String| {
        let acc = acc.clone();
        let pw = pw.clone();
        async move { sync_script(&acc.imap.host, acc.imap.security, &acc.username, &pw, |_| Ok(Some((name.to_string(), text)))).await.unwrap() }
    };
    let read = || {
        let acc = acc.clone();
        let pw = pw.clone();
        async move {
            let mut got: Vec<Script> = vec![];
            sync_script(&acc.imap.host, acc.imap.security, &acc.username, &pw, |s| {
                got = s.to_vec();
                Ok(None)
            })
            .await
            .unwrap();
            got
        }
    };

    // 1. The webmail already has filters.
    put("roundcube", "require [\"fileinto\", \"vacation\"];\n# rule:[Facturi]\nif header :contains \"subject\" \"factura\"\n{\n\tfileinto \"Facturi\";\n}\n# rule:[Concediu]\nif true\n{\n\tvacation :days 1 \"Sunt in concediu\";\n}\n".into()).await;
    let mine = Rule {
        id: String::new(),
        name: "Clienți".into(),
        enabled: true,
        match_mode: "all".into(),
        conditions: vec![Condition { field: "from".into(), op: "domain".into(), value: "client.ro".into() }],
        actions: vec![Action { kind: "move".into(), value: "Clienti".into() }],
        exceptions: vec![],
        stop: false,
        accounts: vec![],
    };
    let status = e.save_rule(mine).await.unwrap();
    assert_eq!(status[0].mode, "server", "{status:?}");
    let names: Vec<String> = e.rules().unwrap().into_iter().map(|r| r.name).collect();
    assert_eq!(names, ["Clienți", "Facturi", "Concediu"]);
    let s = read().await;
    let rc = s.iter().find(|x| x.name == "roundcube").unwrap();
    assert!(rc.active && rc.content.contains("# rule:[Clienți]") && rc.content.contains("vacation :days 1"), "{}", rc.content);
    step!("webmail filters imported into Clear Mail; Clear Mail's rule written into the webmail's own active script ({})", status[0].detail);

    // 2. The user edits a filter in the webmail.
    let edited = rc.content.replace("fileinto \"Facturi\"", "fileinto \"Contabilitate\"");
    put("roundcube", edited).await;
    e.publish_rules().await;
    let f = e.rules().unwrap().into_iter().find(|r| r.name == "Facturi").unwrap();
    assert_eq!(f.actions[0].value, "Contabilitate");
    step!("a change made in the webmail shows up in Clear Mail");

    // 3. Deleted in Clear Mail → gone from the server; the webmail's vacation rule is untouched.
    let id = e.rules().unwrap().into_iter().find(|r| r.name == "Facturi").unwrap().id;
    e.delete_rule(&id).await.unwrap();
    let rc = read().await.into_iter().find(|x| x.name == "roundcube").unwrap();
    assert!(!rc.content.contains("Facturi") && rc.content.contains("vacation :days 1"), "{}", rc.content);
    step!("a rule deleted in Clear Mail is removed from the server; the vacation rule stays as written");

    // 4. An older Clear Mail had switched the webmail's script off: its filters come back.
    let (e2, _d2, _) = engine();
    e2.add_server_cert(&std::fs::read(l.dir.join("ca.crt")).unwrap()).unwrap();
    let (bob, bob_pw) = l.users[1].clone();
    let b = e2.add_account(&config(&bob), &bob_pw).unwrap().id;
    let bacc = e2.accounts().unwrap().into_iter().find(|x| x.id == b).unwrap();
    for (name, text) in [("roundcube", "require [\"fileinto\"];\n# rule:[Bancă]\nif address :domain :is \"from\" \"banca.ro\"\n{\n\tfileinto \"Banca\";\n}\n"), ("clear", "# Generated by Clear Mail.\nkeep;\n")] {
        sync_script(&bacc.imap.host, bacc.imap.security, &bacc.username, &bob_pw, |_| Ok(Some((name.to_string(), text.to_string())))).await.unwrap();
    }
    let st = e2.publish_rules().await;
    assert!(e2.rules().unwrap().iter().any(|r| r.name == "Bancă"), "{st:?}");
    step!("filters switched off by an older Clear Mail are back and active again ({})", st[0].detail);
}

/// Meeting poll by email between two mailboxes: create, answer from Clear Mail and from "any mail app",
/// count, schedule, invitation received.
///   CLEAR_LIVE=<dir> cargo test --lib live_polls -- --ignored --nocapture
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn live_polls() {
    use crate::polls::PollInput;
    let l = live();
    let (alice_addr, alice_pw) = l.users[0].clone();
    let (bob_addr, bob_pw) = l.users[1].clone();
    let ca = std::fs::read(l.dir.join("ca.crt")).unwrap();
    let (alice, _d1, _) = engine();
    let (bob, _d2, _) = engine();
    alice.add_server_cert(&ca).unwrap();
    bob.add_server_cert(&ca).unwrap();
    let a = alice.add_account(&config(&alice_addr), &alice_pw).unwrap().id;
    let b = bob.add_account(&config(&bob_addr), &bob_pw).unwrap().id;
    alice.sync_account(&a).await.unwrap();
    bob.sync_account(&b).await.unwrap();

    let day = (crate::store::now() / 86_400 + 2) * 86_400;
    let options = vec![day + 9 * 3600, day + 13 * 3600, day + 15 * 3600];
    let p = alice
        .create_poll(PollInput {
            account_id: a.clone(),
            title: "Buget Q1".into(),
            location: "Sala Someș".into(),
            note: String::new(),
            minutes: 30,
            options: options.clone(),
            invitees: vec![Address { name: "Bob".into(), email: bob_addr.clone() }],
            hold: true,
        })
        .await
        .unwrap();
    alice.process_outbox().await;
    step!("poll {} sent with {} times, {} held in Alice's calendar", p.code, p.options.len(), p.holds.len());

    let got = wait_for(&bob, &b, "inbox", &format!("Meeting poll: Buget Q1 [Poll {}]", p.code)).await;
    let inv = bob.poll_invite(got.id).await.unwrap().expect("Clear Mail recognises the poll");
    assert_eq!(inv.options, options);
    // Bob answers from Clear Mail…
    bob.answer_poll(got.id, vec!["yes".into(), "no".into(), "maybe".into()]).await.unwrap();
    bob.process_outbox().await;
    // …and changes his mind on time 3 with a one-click link, as from any mail app.
    send(&bob, &mail(&b, &alice_addr, &format!("Re: Meeting poll: Buget Q1 [Poll {}] 3=yes", p.code), "")).await;
    step!("Bob answered from Clear Mail, then changed one answer with a reply link");

    let t = Instant::now();
    let state = loop {
        alice.sync_account(&a).await.unwrap();
        let s = alice.poll_state(&p.id).await.unwrap();
        if s.voters.first().is_some_and(|v| v.answers == ["yes", "no", "yes"]) || t.elapsed() > Duration::from_secs(60) {
            break s;
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    };
    assert_eq!(state.voters.len(), 1, "{state:?}");
    assert_eq!(state.voters[0].answers, ["yes", "no", "yes"]);
    assert_eq!(state.best, Some(0));
    step!("Alice's tally: {:?}, best = time {}", state.counts, state.best.unwrap() + 1);

    alice.schedule_poll(&p.id, 0).await.unwrap();
    alice.process_outbox().await;
    let after = alice.polls().unwrap().into_iter().find(|x| x.id == p.id).unwrap();
    assert_eq!((after.status.as_str(), after.chosen, after.holds.len()), ("scheduled", Some(options[0]), 0));
    let invite = wait_for(&bob, &b, "inbox", "Buget Q1").await;
    let _ = invite;
    let t = Instant::now();
    let info = loop {
        bob.sync_account(&b).await.unwrap();
        let inbox = folder(&bob, &b, "inbox");
        let found = bob.messages(inbox.id, None, "", 0, 50).unwrap().into_iter().find(|m| m.has_invite && m.subject.contains("Buget Q1"));
        if let Some(m) = found {
            break bob.invite_info(m.id).await.unwrap().unwrap();
        }
        assert!(t.elapsed() < Duration::from_secs(60), "invitation not received");
        tokio::time::sleep(Duration::from_secs(2)).await;
    };
    assert_eq!(info.event.start, options[0]);
    step!("scheduled: holds released, Bob received the calendar invitation for time 1");
}

/// A JMAP account (RFC 8620/8621) against Stalwart's JMAP: sync, read, flags, move, delete,
/// Sent copy, drafts, and changes made by another client.
///   CLEAR_LIVE=<dir> cargo test --lib live_jmap -- --ignored --nocapture
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn live_jmap() {
    let l = live();
    let (alice_addr, alice_pw) = l.users[0].clone();
    let (bob_addr, bob_pw) = l.users[1].clone();
    let ca = std::fs::read(l.dir.join("ca.crt")).unwrap();
    let (alice, _d1, _) = engine();
    let (bob, _d2, _) = engine();
    let (alice_imap, _d3, _) = engine(); // "another device" on IMAP
    for e in [&alice, &bob, &alice_imap] {
        e.add_server_cert(&ca).unwrap();
    }
    let jcfg = AccountConfig { protocol: "jmap".into(), imap: ServerConfig { host: "localhost".into(), port: 443, security: Security::Tls }, ..config(&alice_addr) };
    let checks = alice.test(&jcfg, &alice_pw).await;
    assert!(checks.iter().all(|c| c.ok), "{checks:?}");
    step!("JMAP login and mailboxes OK: {:?}", checks.iter().map(|c| format!("{} {}", c.label, c.detail)).collect::<Vec<_>>());
    let a = alice.add_account(&jcfg, &alice_pw).unwrap().id;
    let b = bob.add_account(&config(&bob_addr), &bob_pw).unwrap().id;
    let ai = alice_imap.add_account(&config(&alice_addr), &alice_pw).unwrap().id;
    alice.sync_account(&a).await.unwrap();
    bob.sync_account(&b).await.unwrap();
    let roles: Vec<String> = alice.folders(Some(&a)).unwrap().into_iter().map(|f| f.role).filter(|r| !r.is_empty()).collect();
    for r in ["inbox", "sent", "drafts", "trash"] {
        assert!(roles.iter().any(|x| x == r), "missing {r}: {roles:?}");
    }
    step!("mailboxes synced with roles {roles:?}");

    // Mail arrives (sent by Bob over SMTP) → JMAP changes bring it in.
    send(&bob, &mail(&b, &alice_addr, "JMAP: ofertă Delta", "Bună, Ana! Oferta e atașată.")).await;
    let m = wait_for(&alice, &a, "inbox", "JMAP: ofertă Delta").await;
    let raw = alice.raw(m.id).await.unwrap();
    assert!(String::from_utf8_lossy(&raw).contains("Oferta"));
    step!("new mail arrived through Email/changes and its body downloads");

    // Read + flag from Clear Mail (JMAP) → seen by the IMAP device.
    alice.set_flags(&[m.id], Some(true), Some(true)).await.unwrap();
    alice_imap.sync_account(&ai).await.unwrap();
    let other = find(&alice_imap, &ai, "inbox", "JMAP: ofertă Delta").unwrap();
    assert!(other.seen && other.flagged, "{other:?}");
    step!("read + flag set over JMAP show up on the IMAP device");

    // Moved on the IMAP device → the JMAP account follows.
    alice_imap.move_messages(&[other.id], Some("trash"), None).await.unwrap();
    let t = Instant::now();
    loop {
        alice.sync_account(&a).await.unwrap();
        if find(&alice, &a, "trash", "JMAP: ofertă Delta").is_some() && find(&alice, &a, "inbox", "JMAP: ofertă Delta").is_none() {
            break;
        }
        assert!(t.elapsed() < Duration::from_secs(30), "move not seen over JMAP");
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    step!("a move made on another device reaches the JMAP account");

    // Deleted for good from Trash (JMAP destroy).
    let tm = find(&alice, &a, "trash", "JMAP: ofertă Delta").unwrap();
    alice.move_messages(&[tm.id], Some("trash"), None).await.unwrap();
    alice.sync_account(&a).await.unwrap();
    alice_imap.sync_account(&ai).await.unwrap();
    assert!(find(&alice_imap, &ai, "trash", "JMAP: ofertă Delta").is_none());
    step!("deleting from Deleted removes it on the server");

    // Sending from the JMAP account: SMTP, plus a Sent copy through Email/import.
    send(&alice, &mail(&a, &bob_addr, "JMAP: răspuns", "Mulțumesc!")).await;
    wait_for(&bob, &b, "inbox", "JMAP: răspuns").await;
    wait_for(&alice, &a, "sent", "JMAP: răspuns").await;
    step!("sent from the JMAP account; the Sent copy is there");

    // Drafts: saved, replaced, discarded.
    let mut d = DraftData { id: uuid::Uuid::new_v4().to_string(), account_id: a.clone(), to: vec![], cc: vec![], bcc: vec![], subject: "JMAP ciornă".into(), html: "<p>v1</p>".into(), in_reply_to: None, references: vec![], reply_to_message: None, attachments: vec![] };
    alice.save_draft(&d).await.unwrap();
    d.html = "<p>v2</p>".into();
    alice.save_draft(&d).await.unwrap();
    tokio::time::sleep(Duration::from_secs(2)).await;
    alice.sync_account(&a).await.unwrap();
    let drafts = folder(&alice, &a, "drafts");
    let n = alice.messages(drafts.id, None, "", 0, 50).unwrap().into_iter().filter(|m| m.subject == "JMAP ciornă").count();
    assert_eq!(n, 1, "the second save replaces the first");
    alice.delete_draft(&d.id, &a).await.unwrap();
    let t = Instant::now();
    while find(&alice, &a, "drafts", "JMAP ciornă").is_some() {
        assert!(t.elapsed() < Duration::from_secs(30), "draft not removed");
        tokio::time::sleep(Duration::from_secs(1)).await;
        alice.sync_account(&a).await.unwrap(); // a background sync may still be running
    }
    step!("drafts saved, replaced and discarded over JMAP");

    // Whole-mailbox transfer: IMAP → JMAP, then JMAP → local archive.
    let wait = |id: String| {
        let e = alice.clone();
        async move {
            loop {
                let j = e.import_jobs().into_iter().find(|j| j.id == id).unwrap();
                if j.status != "running" {
                    return j;
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        }
    };
    let b2 = alice.add_account(&config(&bob_addr), &bob_pw).unwrap().id;
    alice.sync_account(&b2).await.unwrap();
    let bob_inbox = alice.messages(folder(&alice, &b2, "inbox").id, None, "", 0, 500).unwrap().len();
    let id = alice.start_transfer(crate::transfer::TransferOptions { source: b2.clone(), dest: Some(a.clone()), under: Some("Bob vechi".into()), ..Default::default() }).unwrap();
    let j = wait(id).await;
    assert_eq!((j.status.as_str(), j.failed), ("done", 0), "{j:?}");
    assert!(j.folders.iter().any(|f| f.0 == "Bob vechi/Inbox" && f.1 == bob_inbox), "{:?}", j.folders);
    alice.sync_account(&a).await.unwrap();
    let copied = alice.folders(Some(&a)).unwrap().into_iter().find(|f| f.name == "Inbox" && f.depth == 1).map(|f| alice.messages(f.id, None, "", 0, 500).unwrap().len()).unwrap_or(0);
    assert_eq!(copied, bob_inbox);
    step!("IMAP mailbox copied into the JMAP account under \"Bob vechi\" ({bob_inbox} in Inbox)");
    let id = alice.start_transfer(crate::transfer::TransferOptions { source: a.clone(), new_archive: Some("Alice JMAP archive".into()), ..Default::default() }).unwrap();
    let j = wait(id).await;
    assert_eq!((j.status.as_str(), j.failed), ("done", 0), "{j:?}");
    assert!(j.done >= bob_inbox + 1, "{j:?}");
    step!("JMAP mailbox copied into a local archive: {} messages, folders {:?}", j.done, j.folders);

    // Automatic replies through JMAP VacationResponse (for JMAP servers without Sieve).
    let ooo = crate::rules::OutOfOffice { enabled: true, subject: "Concediu".into(), internal_html: "<p>Revin luni.</p>".into(), external: "everyone".into(), days: 1, ..Default::default() };
    alice.db(|s| s.set_setting("ooo", &serde_json::to_string(&ooo).unwrap())).unwrap();
    assert!(alice.jmap_vacation(&a).await.unwrap());
    let j = alice.jmap(&a).await.unwrap();
    let v = j.one("VacationResponse/get", serde_json::json!({ "accountId": j.account_id, "ids": null })).await.unwrap();
    assert_eq!(v["list"][0]["isEnabled"], true, "{v}");
    assert_eq!(v["list"][0]["subject"], "Concediu");
    let ooo = crate::rules::OutOfOffice { enabled: false, ..ooo };
    alice.db(|s| s.set_setting("ooo", &serde_json::to_string(&ooo).unwrap())).unwrap();
    assert!(!alice.jmap_vacation(&a).await.unwrap());
    let v = j.one("VacationResponse/get", serde_json::json!({ "accountId": j.account_id, "ids": null })).await.unwrap();
    assert_eq!(v["list"][0]["isEnabled"], false);
    step!("automatic replies switched on and off on the server through JMAP VacationResponse");
}

/// JMAP push: new mail shows up through the server's event stream, without polling.
///   CLEAR_LIVE=<dir> cargo test --lib live_jmap_push -- --ignored --nocapture
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn live_jmap_push() {
    let l = live();
    let (alice_addr, alice_pw) = l.users[0].clone();
    let (bob_addr, bob_pw) = l.users[1].clone();
    let ca = std::fs::read(l.dir.join("ca.crt")).unwrap();
    let (alice, _d1, alerts) = engine();
    let (bob, _d2, _) = engine();
    alice.add_server_cert(&ca).unwrap();
    bob.add_server_cert(&ca).unwrap();
    let jcfg = AccountConfig { protocol: "jmap".into(), imap: ServerConfig { host: "localhost".into(), port: 443, security: Security::Tls }, ..config(&alice_addr) };
    let a = alice.add_account(&jcfg, &alice_pw).unwrap().id;
    let b = bob.add_account(&config(&bob_addr), &bob_pw).unwrap().id;
    alice.sync_account(&a).await.unwrap();
    bob.sync_account(&b).await.unwrap();
    alice.watch(&a);
    tokio::time::sleep(Duration::from_secs(2)).await;
    let t = Instant::now();
    send(&bob, &mail(&b, &alice_addr, "JMAP push", "Salut")).await;
    while alerts.lock().unwrap().is_empty() {
        assert!(t.elapsed() < Duration::from_secs(40), "no push within 40 s (polling would take 60)");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    step!("new mail notified through JMAP push in {:.1}s: {}", t.elapsed().as_secs_f32(), alerts.lock().unwrap()[0].subject);
}
