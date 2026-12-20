//! Clear desktop core.
use tauri::Manager;
mod calendar;
mod mail;
mod people;
mod tools;
mod security;
mod updates;
mod steps;
mod windows;

#[tauri::command]
fn app_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// The file Clear was started with (double-click in the file manager, "Open with", or
/// `clear-desktop report.docx`), handed to the UI once.
static LAUNCH_FILE: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

fn launch_file_from_args() -> Option<String> {
    std::env::args_os().skip(1).find_map(|a| {
        let s = a.to_string_lossy().into_owned();
        // file:// URLs from some file managers (%U); plain paths otherwise.
        let path = match s.strip_prefix("file://") {
            Some(_) => tauri::Url::parse(&s).ok()?.to_file_path().ok()?,
            None => std::path::PathBuf::from(&s),
        };
        path.is_file().then(|| std::fs::canonicalize(&path).unwrap_or(path).to_string_lossy().into_owned())
    })
}

#[tauri::command]
fn launch_file() -> Option<String> {
    LAUNCH_FILE.lock().unwrap().take()
}

/// `--app=docs` (or mail, calendar, contacts, tasks, sheets): which app the window opens with, so
/// the system menu can offer Clear Mail, Clear Docs and Clear Sheets as separate entries.
#[tauri::command]
fn launch_app() -> Option<String> {
    std::env::args().skip(1).find_map(|a| a.strip_prefix("--app=").map(str::to_owned))
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    *LAUNCH_FILE.lock().unwrap() = launch_file_from_args();
    let builder = tauri::Builder::default();
    // Desktop: a second start (a Clear icon, a double-clicked file) goes to the running Clear, which
    // opens its window (windows.rs); updates come from Clear's own signed updater.
    #[cfg(desktop)]
    let builder = builder
        .plugin(tauri_plugin_single_instance::init(|app, argv, _cwd| windows::second_start(app, argv)))
        .plugin(tauri_plugin_updater::Builder::new().build());
    builder
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_notification::init())
        .manage(windows::Suites::default())
        .manage(updates::Pending::default())
        .manage(updates::PendingFile::default())
        .setup(|app| {
            // The first window's program, from what Clear was started with.
            let first = windows::suite_for(launch_app().as_deref(), LAUNCH_FILE.lock().unwrap().as_deref());
            #[cfg(desktop)]
            if let Some(w) = app.get_webview_window("main") {
                windows::set_app_id(&w, &first);
                if let Some(i) = windows::icon(&first) {
                    let _ = w.set_icon(i);
                }
                let _ = w.set_title(match first.as_str() { "docs" => "Clear Docs", "sheets" => "Clear Sheets", _ => "Clear Mail" });
            }
            app.state::<windows::Suites>().0.lock().unwrap().insert("main".into(), first);
            mail::init(app.handle())?;
            updates::menu(app.handle())?;
            updates::start_background(app.handle());
            Ok(())
        })
        .on_window_event(|w, e| {
            if let tauri::WindowEvent::Destroyed = e {
                w.app_handle().state::<windows::Suites>().0.lock().unwrap().remove(w.label());
            }
        })
        .invoke_handler(tauri::generate_handler![
            windows::open_window,
            app_version,
            launch_file,
            launch_app,
            mail::mail_detect,
            mail::mail_test,
            mail::mail_add_account,
            mail::mail_update_account,
            mail::mail_remove_account,
            mail::mail_accounts,
            mail::mail_all_accounts,
            mail::mail_folders,
            mail::mail_messages,
            mail::mail_triage,
            mail::mail_flagged,
            mail::mail_search,
            mail::mail_thread,
            mail::mail_message,
            mail::mail_set_flags,
            mail::mail_move,
            mail::mail_sync,
            mail::mail_contacts,
            mail::mail_save_attachment,
            mail::mail_open_attachment,
            mail::mail_attachments_to_temp,
            mail::mail_queue,
            mail::mail_unqueue,
            mail::mail_outbox,
            mail::mail_outbox_retry,
            mail::mail_save_draft,
            mail::mail_delete_draft,
            mail::mail_local_drafts,
            mail::mail_draft_from_message,
            mail::mail_signature,
            mail::mail_set_signature,
            mail::mail_pin,
            mail::mail_snooze,
            calendar::cal_calendars,
            calendar::cal_update_calendar,
            calendar::cal_remove_calendar,
            calendar::cal_add_subscription,
            calendar::cal_sync,
            calendar::cal_occurrences,
            calendar::cal_event,
            calendar::cal_save_event,
            calendar::cal_delete_event,
            calendar::cal_invite,
            calendar::cal_respond,
            calendar::cal_propose,
            calendar::cal_apply_itip,
            calendar::cal_free_busy,
            calendar::cal_suggest,
            people::ppl_books,
            people::ppl_list,
            people::ppl_history,
            people::ppl_save,
            people::ppl_delete,
            people::ppl_favorite,
            people::ppl_import,
            people::ppl_export,
            people::ppl_duplicates,
            people::ppl_merge,
            people::ppl_sync,
            people::task_lists,
            people::task_list_add,
            people::task_list_rename,
            people::task_list_delete,
            people::task_items,
            people::task_quick_add,
            people::task_save,
            people::task_delete,
            people::task_from_message,
            people::task_export,
            tools::rules_list,
            tools::rules_save,
            tools::rules_delete,
            tools::rules_reorder,
            tools::rules_status,
            tools::rules_sync,
            tools::rules_export_gmail,
            tools::rules_import_gmail,
            tools::rules_preview,
            tools::rules_count,
            tools::rules_run,
            tools::ooo_get,
            tools::ooo_set,
            tools::search_all,
            tools::import_start,
            tools::import_jobs,
            tools::import_cancel,
            tools::export_folder,
            tools::storage_info,
            tools::oauth_client_get,
            tools::mail_pop3_options,
            tools::archive_create,
            tools::archive_list,
            tools::folder_create_local,
            tools::mail_copy,
            tools::export_account_pst,
            tools::export_account_rka,
            tools::transfer_start,
            tools::rka_info,
            tools::rka_verify,
            tools::retention_get,
            tools::retention_set,
            tools::rka_search,
            tools::rka_extract,
            tools::rka_open,
            tools::junk_get,
            tools::junk_set,
            tools::cal_publish,
            tools::cal_published,
            tools::assistant_get,
            tools::ooo_clear_meetings,
            tools::assistant_set,
            tools::assistant_run,
            tools::mail_set_pop3_options,
            tools::oauth_available,
            tools::oauth_client_set,
            tools::oauth_begin,
            tools::oauth_finish,
            tools::deleg_info,
            tools::deleg_set,
            tools::cal_export,
            tools::org_categories,
            tools::org_save_categories,
            tools::org_set_category,
            tools::aa_get,
            tools::aa_set,
            tools::aa_run,
            steps::qs_list,
            steps::qs_save,
            steps::qs_run,
            steps::sf_list,
            steps::sf_save,
            steps::sf_messages,
            steps::conv_ignore,
            steps::conv_unignore,
            steps::sweep_preview,
            steps::sweep_run,
            steps::sweep_rules,
            steps::sweep_rules_save,
            steps::tpl_list,
            steps::tpl_save,
            steps::tpl_delete,
            steps::tpl_import,
            steps::tpl_export,
            people::dir_get,
            people::dir_set,
            people::dir_test,
            people::dir_search,
            people::mail_suggest,
            steps::vote_info,
            steps::poll_list,
            steps::poll_create,
            steps::poll_state,
            steps::poll_schedule,
            steps::poll_cancel,
            steps::poll_invite,
            steps::poll_answer,
            steps::vote_send,
            steps::recall_send,
            steps::recall_info,
            tools::export_items_pst,
            updates::app_version_info,
            updates::update_settings,
            updates::update_check,
            updates::update_install,
            security::sec_keys,
            security::sec_generate,
            security::sec_import,
            security::sec_export_name,
            security::sec_export,
            security::sec_delete,
            security::sec_trust,
            security::sec_settings,
            security::sec_save_settings,
            security::sec_recipients,
            security::sec_server_certs,
            security::sec_add_server_cert,
            security::sec_remove_server_cert,
            security::sec_revocation,
            security::sec_revocation_enabled,
            security::sec_set_revocation_enabled,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Clear");
}
