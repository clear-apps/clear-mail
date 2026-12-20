//! Tauri bridge for the Clear Mail engine. The UI calls these commands; the engine emits
//! `mail:changed` events ({ kind, account }) whenever local data changes.
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use clear_mail::autoconfig::Detected;
use clear_mail::error::MailError;
use clear_mail::model::*;
use clear_mail::MailEngine;
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};
use clear_mail::NewMailAlert;
use tauri_plugin_notification::NotificationExt;
use tauri_plugin_opener::OpenerExt;

type R<T> = Result<T, MailError>;

#[derive(Clone, Serialize)]
struct Changed<'a> {
    kind: &'a str,
    account: &'a str,
}

/// The mail store folder. Data left by a version from before the rename is moved here once.
pub fn data_dir(app: &AppHandle) -> tauri::Result<std::path::PathBuf> {
    let base = app.path().app_local_data_dir()?;
    if let (Some(old_id), Some(parent)) = (clear_mail::legacy::app_id(), base.parent()) {
        let old = parent.join(old_id);
        if old.join("mail").is_dir() && !base.join("mail").exists() {
            let _ = std::fs::create_dir_all(&base);
            let _ = std::fs::rename(old.join("mail"), base.join("mail"));
        }
    }
    Ok(base.join("mail"))
}

pub fn init(app: &AppHandle) -> Result<(), Box<dyn std::error::Error>> {
    let dir = data_dir(app)?;
    // Attachments opened last time (decrypted copies for the viewer app) don't outlive a session.
    if let Ok(cache) = app.path().app_cache_dir() {
        let _ = std::fs::remove_dir_all(cache.join("attachments"));
    }
    let handle = app.clone();
    let alerts = app.clone();
    let engine = MailEngine::open(
        &dir,
        Arc::new(move |kind, account| {
            let _ = handle.emit("mail:changed", Changed { kind, account });
        }),
        Arc::new(move |a: &NewMailAlert| {
            // Desktop notification for new mail; the UI also gets an event to show it in-app.
            let _ = alerts.emit("mail:new", a);
            let focused = alerts.get_webview_window("main").and_then(|w| w.is_focused().ok()).unwrap_or(false);
            if !focused {
                let _ = alerts.notification().builder().title(&a.from).body(if a.subject.is_empty() { &a.preview } else { &a.subject }).show();
            }
        }),
    )?;
    app.manage(engine.clone());
    // Encryption without setup for accounts added by earlier versions (one OpenPGP key each, once).
    let crypto = engine.clone();
    std::thread::spawn(move || crypto.crypto_auto_setup_all());

    // Full sync now and every 10 minutes; IDLE push per account delivers new Inbox mail instantly.
    let syncer = engine.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            syncer.sync_all().await;
            syncer.start_watchers();
            syncer.sync_calendars().await;
            syncer.sync_contacts().await;
            tokio::time::sleep(Duration::from_secs(600)).await;
        }
    });
    // Outbox (undo / send later / offline retries) and snooze wake-ups.
    let reminders = app.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            // Calendar reminders (design 6b): desktop notification + in-app toast with Join.
            if let Ok(due) = engine.due_reminders() {
                for r in due {
                    let _ = reminders.emit("calendar:reminder", &r);
                    let when = if r.minutes <= 1 { "Starting now".to_string() } else { format!("In {} min", r.minutes) };
                    let body = if r.location.is_empty() { when } else { format!("{when} · {}", r.location) };
                    let _ = reminders.notification().builder().title(&r.summary).body(&body).show();
                }
            }
            if let Ok(due) = engine.due_task_reminders() {
                for t in due {
                    let _ = reminders.emit("tasks:reminder", &t);
                    let _ = reminders.notification().builder().title(&t.title).body("Task reminder").show();
                }
            }
            let _ = engine.run_auto_archive(false).await; // once a day when enabled
            engine.tick().await;
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
    });
    Ok(())
}

fn temp_dir(app: &AppHandle, kind: &str, id: impl ToString) -> R<PathBuf> {
    let dir = app.path().app_cache_dir().map_err(|e| MailError::Other(e.to_string()))?.join(kind).join(id.to_string());
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// Queue a message. `delay` seconds from now (Undo window), or `send_at` for Send later.
#[tauri::command]
pub async fn mail_queue(engine: State<'_, MailEngine>, message: OutgoingMessage, send_at: Option<i64>, delay: Option<i64>) -> R<i64> {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    engine.queue(&message, send_at.unwrap_or(now + delay.unwrap_or(0)))
}

#[tauri::command]
pub async fn mail_unqueue(engine: State<'_, MailEngine>, id: i64) -> R<Option<OutgoingMessage>> {
    engine.unqueue(id)
}

#[tauri::command]
pub async fn mail_outbox(engine: State<'_, MailEngine>) -> R<Vec<clear_mail::store::OutboxItem>> {
    engine.outbox()
}

#[tauri::command]
pub async fn mail_outbox_retry(engine: State<'_, MailEngine>, id: i64) -> R<()> {
    engine.outbox_retry(id)
}

#[tauri::command]
pub async fn mail_save_draft(engine: State<'_, MailEngine>, draft: DraftData) -> R<()> {
    engine.save_draft(&draft).await
}

#[tauri::command]
pub async fn mail_delete_draft(engine: State<'_, MailEngine>, id: String, account_id: String) -> R<()> {
    engine.delete_draft(&id, &account_id).await
}

#[tauri::command]
pub async fn mail_local_drafts(engine: State<'_, MailEngine>) -> R<Vec<DraftData>> {
    engine.local_drafts()
}

#[tauri::command]
pub async fn mail_draft_from_message(app: AppHandle, engine: State<'_, MailEngine>, id: i64) -> R<DraftData> {
    let dir = temp_dir(&app, "drafts", id)?;
    engine.draft_from_message(id, &dir).await
}

#[tauri::command]
pub async fn mail_signature(engine: State<'_, MailEngine>, account_id: String) -> R<String> {
    engine.signature(&account_id)
}

#[tauri::command]
pub async fn mail_set_signature(engine: State<'_, MailEngine>, account_id: String, html: String) -> R<()> {
    engine.set_signature(&account_id, &html)
}

#[tauri::command]
pub async fn mail_pin(engine: State<'_, MailEngine>, ids: Vec<i64>, pinned: bool) -> R<()> {
    engine.set_pinned(&ids, pinned)
}

#[tauri::command]
pub async fn mail_snooze(engine: State<'_, MailEngine>, ids: Vec<i64>, until: Option<i64>) -> R<()> {
    engine.snooze(&ids, until)
}

#[tauri::command]
pub async fn mail_detect(engine: State<'_, MailEngine>, email: String) -> R<Detected> {
    Ok(engine.detect(&email).await)
}

#[tauri::command]
pub async fn mail_test(engine: State<'_, MailEngine>, config: AccountConfig, password: String) -> R<Vec<Check>> {
    Ok(engine.test(&config, &password).await)
}

#[tauri::command]
pub async fn mail_add_account(engine: State<'_, MailEngine>, config: AccountConfig, password: String) -> R<Account> {
    let acc = engine.add_account(&config, &password)?;
    let e = engine.inner().clone();
    let id = acc.id.clone();
    tauri::async_runtime::spawn(async move {
        let _ = e.sync_account(&id).await;
    });
    Ok(acc)
}

#[tauri::command]
pub async fn mail_update_account(engine: State<'_, MailEngine>, id: String, config: AccountConfig, password: Option<String>) -> R<()> {
    engine.update_account(&id, &config, password.as_deref())?;
    let e = engine.inner().clone();
    tauri::async_runtime::spawn(async move {
        let _ = e.sync_account(&id).await;
    });
    Ok(())
}

#[tauri::command]
pub async fn mail_remove_account(engine: State<'_, MailEngine>, id: String) -> R<()> {
    engine.remove_account(&id)
}

#[tauri::command]
pub async fn mail_accounts(engine: State<'_, MailEngine>) -> R<Vec<Account>> {
    engine.accounts()
}

/// Mail accounts plus calendar & contacts-only (CalDAV / CardDAV) ones — Settings › Accounts.
#[tauri::command]
pub async fn mail_all_accounts(engine: State<'_, MailEngine>) -> R<Vec<Account>> {
    engine.all_accounts()
}

/// Triaged inbox (layout 1b): last two weeks in Needs your reply / Waiting on others / FYI.
#[tauri::command]
pub async fn mail_triage(engine: State<'_, MailEngine>, limit: i64) -> R<Vec<clear_mail::triage::Triaged>> {
    engine.triage(limit)
}

#[tauri::command]
pub async fn mail_folders(engine: State<'_, MailEngine>, account_id: Option<String>) -> R<Vec<Folder>> {
    engine.folders(account_id.as_deref())
}

#[tauri::command]
pub async fn mail_messages(
    engine: State<'_, MailEngine>,
    folder_id: i64,
    focused: Option<bool>,
    filter: String,
    offset: i64,
    limit: i64,
) -> R<Vec<MessageSummary>> {
    engine.messages(folder_id, focused, &filter, offset, limit)
}

#[tauri::command]
pub async fn mail_flagged(engine: State<'_, MailEngine>, account_id: Option<String>, offset: i64, limit: i64) -> R<Vec<MessageSummary>> {
    engine.flagged(account_id.as_deref(), offset, limit)
}

#[tauri::command]
pub async fn mail_search(engine: State<'_, MailEngine>, query: String) -> R<Vec<MessageSummary>> {
    engine.search(&query, 200)
}

#[tauri::command]
pub async fn mail_thread(engine: State<'_, MailEngine>, account_id: String, thread_id: String) -> R<Vec<MessageSummary>> {
    engine.thread(&account_id, &thread_id)
}

#[tauri::command]
pub async fn mail_message(engine: State<'_, MailEngine>, id: i64) -> R<MessageDetail> {
    engine.message(id).await
}

#[tauri::command]
pub async fn mail_set_flags(engine: State<'_, MailEngine>, ids: Vec<i64>, seen: Option<bool>, flagged: Option<bool>) -> R<()> {
    engine.set_flags(&ids, seen, flagged).await
}

#[tauri::command]
pub async fn mail_move(engine: State<'_, MailEngine>, ids: Vec<i64>, role: Option<String>, folder_id: Option<i64>) -> R<()> {
    engine.move_messages(&ids, role.as_deref(), folder_id).await
}


#[tauri::command]
pub async fn mail_sync(engine: State<'_, MailEngine>, account_id: Option<String>) -> R<()> {
    match account_id {
        Some(id) => engine.sync_account(&id).await,
        None => {
            engine.sync_all().await;
            Ok(())
        }
    }
}

#[tauri::command]
pub async fn mail_contacts(engine: State<'_, MailEngine>, prefix: String) -> R<Vec<Contact>> {
    engine.contacts(&prefix)
}

/// Save an attachment to a path the user picked in the save dialog.
#[tauri::command]
pub async fn mail_save_attachment(engine: State<'_, MailEngine>, id: i64, index: usize, path: String) -> R<String> {
    Ok(engine.save_attachment(id, index, &PathBuf::from(path)).await?.to_string_lossy().to_string())
}

/// Copy all attachments of a message to a private temp folder (used when forwarding).
#[tauri::command]
pub async fn mail_attachments_to_temp(app: AppHandle, engine: State<'_, MailEngine>, id: i64, indexes: Vec<usize>) -> R<Vec<String>> {
    let dir = app
        .path()
        .app_cache_dir()
        .map_err(|e| MailError::Other(e.to_string()))?
        .join("forward")
        .join(id.to_string());
    std::fs::create_dir_all(&dir)?;
    let mut out = vec![];
    for i in indexes {
        out.push(engine.save_attachment(id, i, &dir).await?.to_string_lossy().to_string());
    }
    Ok(out)
}

/// File types never opened directly from mail (they could run code or change the system).
/// Outlook's Level-1 list plus macOS/Linux equivalents. The user can still save them.
const BLOCKED: &[&str] = &[
    // Windows programs, scripts and installers
    "exe", "com", "bat", "cmd", "msi", "msp", "mst", "msu", "msc", "msix", "msixbundle", "appx", "appxbundle", "appinstaller",
    "scr", "pif", "cpl", "dll", "ocx", "sys", "drv", "inf", "ins", "isp", "reg", "lnk", "url", "scf", "website", "xnk",
    "ps1", "ps1xml", "ps2", "ps2xml", "psc1", "psc2", "psd1", "psm1", "psdm1", "vb", "vbs", "vbe", "vbp", "js", "jse",
    "ws", "wsc", "wsf", "wsh", "wsb", "hta", "htc", "sct", "shb", "shs", "chm", "hlp", "hpj", "cnt", "gadget", "grp",
    "application", "appref-ms", "xbap", "jnlp", "jar", "diagcab", "diagcfg", "diagpkg", "settingcontent-ms", "library-ms",
    "search-ms", "searchconnector-ms", "theme", "themepack", "printerexport", "xll", "mde", "mda", "mdb", "ade", "adp", "accde",
    "crt", "cer", "der", "p7b", "p7c", "pfx", "p12", "vsmacros", "vsw", "fxp", "prf", "prg", "pcd", "plg", "osd", "ops",
    "py", "pyc", "pyo", "pyw", "pyz", "pyzw", "pl", "rb", "tcl", "csh", "ksh", "mad", "maf", "mag", "mam", "maq", "mar",
    "mas", "mat", "mau", "mav", "maw", "mcf", "mdt", "mdw", "mdz", "webpnp", "one", "onepkg",
    // disk images and archives that mount or auto-run
    "iso", "img", "vhd", "vhdx", "cab",
    // macOS
    "app", "command", "tool", "terminal", "workflow", "action", "scpt", "applescript", "dmg", "pkg", "mpkg", "kext", "prefpane",
    "webloc", "fileloc", "inetloc",
    // Linux
    "sh", "bash", "zsh", "run", "bin", "desktop", "appimage", "deb", "rpm", "snap", "flatpakref",
];

/// Open an attachment with the system's default app (from a private temp folder).
#[tauri::command]
pub async fn mail_open_attachment(app: AppHandle, engine: State<'_, MailEngine>, id: i64, index: usize) -> R<()> {
    let dir = app
        .path()
        .app_cache_dir()
        .map_err(|e| MailError::Other(e.to_string()))?
        .join("attachments")
        .join(id.to_string());
    std::fs::create_dir_all(&dir)?;
    let path = engine.save_attachment(id, index, &dir).await?;
    let ext = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    if BLOCKED.contains(&ext.as_str()) {
        let _ = std::fs::remove_file(&path);
        return Err(MailError::Other("blocked-file-type".into()));
    }
    // Word / Excel files open in Clear Docs / Sheets, in a window of their own (Mail stays as it is).
    let kind = match ext.as_str() {
        "docx" => Some("docs"),
        "xlsx" | "xlsm" | "csv" => Some("sheets"),
        _ => None,
    };
    if let Some(k) = kind {
        return crate::windows::open(&app, k, Some(&path.to_string_lossy())).map_err(MailError::Other);
    }
    app.opener()
        .open_path(path.to_string_lossy(), None::<&str>)
        .map_err(|e| MailError::Other(e.to_string()))
}
