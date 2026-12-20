# Outlook item files (.msg / .oft) — interop with real Outlook

Needs Outlook for Windows. Nothing is sent or saved to the mailbox: items are written to files and
discarded.

1. Put a small `nota.txt` next to the scripts, then run `outlook_make.ps1` (Outlook writes `ol.msg`, `ol.oft`).
2. `CLEAR_MSG_INTEROP=<this folder> cargo test --lib msg_interop -- --ignored` (Clear Mail reads them, writes `rk.oft`).
3. Run `outlook_open.ps1`: Outlook opens `rk.oft` and prints subject, recipients, attachments and whether the HTML body arrived.

Verified 2026-11-18 with Outlook 16 (Microsoft 365): both directions, Romanian diacritics, To/Cc, attachments, HTML body.

## Calendar, contacts and tasks in a .pst

`CLEAR_PST_ITEMS=<file.pst> cargo test --lib pst_items_sample -- --ignored` writes a sample (contacts,
appointments incl. all-day / meeting / weekly series, tasks); `powershell -File pst_items_check.ps1 -Pst <file.pst>`
attaches it in Outlook, prints what Outlook reads, and detaches it.

Verified 2026-11-18 with Outlook 16: contacts (name, Email1/Email2, company, mobile, birthday), appointments
(start/end in local time, all-day, location, busy status, reminder, attendees), tasks (due date, completed, importance).
