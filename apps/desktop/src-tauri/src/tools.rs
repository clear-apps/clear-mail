//! Tauri bridge: rules & automatic replies (5d, 4a), global search (5h), import/export (5i).
use clear_mail::error::MailError;
use clear_mail::importer::ImportJob;
use clear_mail::rules::{OutOfOffice, Rule};
use clear_mail::rules_engine::RuleStatus;
use clear_mail::search::SearchResults;
use clear_mail::MailEngine;
use tauri::State;

type R<T> = Result<T, MailError>;

#[tauri::command]
pub async fn rules_list(engine: State<'_, MailEngine>) -> R<Vec<Rule>> {
    engine.rules()
}

#[tauri::command]
pub async fn rules_save(engine: State<'_, MailEngine>, rule: Rule) -> R<Vec<RuleStatus>> {
    engine.save_rule(rule).await
}

#[tauri::command]
pub async fn rules_delete(engine: State<'_, MailEngine>, id: String) -> R<Vec<RuleStatus>> {
    engine.delete_rule(&id).await
}

#[tauri::command]
pub async fn rules_reorder(engine: State<'_, MailEngine>, ids: Vec<String>) -> R<Vec<RuleStatus>> {
    engine.reorder_rules(&ids).await
}

/// Rules as a Gmail mailFilters.xml (for Gmail › Settings › Filters › Import). Returns
/// (filters written, rules Gmail can't hold).
#[tauri::command]
pub async fn rules_export_gmail(engine: State<'_, MailEngine>, account_id: Option<String>, path: String) -> R<(usize, usize)> {
    let (xml, skipped) = engine.export_gmail_xml(account_id.as_deref())?;
    std::fs::write(&path, &xml).map_err(|e| MailError::Other(e.to_string()))?;
    Ok((xml.matches("<entry>").count(), skipped))
}

/// Add the filters of a Gmail mailFilters.xml as rules for an account.
#[tauri::command]
pub async fn rules_import_gmail(engine: State<'_, MailEngine>, path: String, account_id: String) -> R<usize> {
    engine.import_gmail_xml(std::path::Path::new(&path), &account_id).await
}

/// Sync filters with every server now (reads webmail changes first, then writes Clear's).
#[tauri::command]
pub async fn rules_sync(engine: State<'_, MailEngine>) -> R<Vec<RuleStatus>> {
    Ok(engine.publish_rules().await)
}

#[tauri::command]
pub async fn rules_status(engine: State<'_, MailEngine>) -> R<Vec<RuleStatus>> {
    engine.rule_status()
}

#[tauri::command]
pub async fn rules_preview(engine: State<'_, MailEngine>, account_id: String) -> R<String> {
    engine.sieve_script(&account_id)
}

#[tauri::command]
pub async fn rules_count(engine: State<'_, MailEngine>, rule: Rule) -> R<usize> {
    engine.count_matches(&rule)
}

#[tauri::command]
pub async fn rules_run(engine: State<'_, MailEngine>, id: String) -> R<usize> {
    engine.run_rule(&id).await
}

#[tauri::command]
pub async fn ooo_get(engine: State<'_, MailEngine>) -> R<OutOfOffice> {
    engine.ooo()
}

#[tauri::command]
pub async fn ooo_set(engine: State<'_, MailEngine>, ooo: OutOfOffice) -> R<Vec<RuleStatus>> {
    engine.set_ooo(&ooo).await
}

#[tauri::command]
pub async fn search_all(engine: State<'_, MailEngine>, query: String) -> R<SearchResults> {
    engine.search_all(&query, 30)
}

#[tauri::command]
pub async fn import_start(engine: State<'_, MailEngine>, path: String, account_id: Option<String>, skip_duplicates: bool) -> R<String> {
    if path.to_ascii_lowercase().ends_with(".rka") {
        return engine.start_rka_import(&path, account_id.ok_or_else(|| MailError::Other("choose the mailbox to import into".into()))?);
    }
    engine.start_import(&path, account_id, skip_duplicates)
}

#[tauri::command]
pub async fn import_jobs(engine: State<'_, MailEngine>) -> R<Vec<ImportJob>> {
    Ok(engine.import_jobs())
}

#[tauri::command]
pub async fn import_cancel(engine: State<'_, MailEngine>, id: String) -> R<()> {
    engine.cancel_import(&id);
    Ok(())
}

#[tauri::command]
pub async fn export_folder(engine: State<'_, MailEngine>, folder_id: i64, path: String) -> R<usize> {
    engine.export_folder(folder_id, std::path::Path::new(&path)).await
}

/// Local data sizes for Settings › Offline & storage (design 5i).
#[tauri::command]
pub async fn storage_info(app: tauri::AppHandle) -> R<(u64, String)> {
    let dir = crate::mail::data_dir(&app).map_err(|e| MailError::Other(e.to_string()))?;
    fn size(p: &std::path::Path) -> u64 {
        std::fs::read_dir(p)
            .map(|rd| rd.flatten().map(|e| if e.path().is_dir() { size(&e.path()) } else { e.metadata().map(|m| m.len()).unwrap_or(0) }).sum())
            .unwrap_or(0)
    }
    Ok((size(&dir), dir.to_string_lossy().to_string()))
}

#[tauri::command]
pub async fn oauth_client_get(engine: State<'_, MailEngine>, provider: String) -> R<clear_mail::oauth::OAuthClient> {
    engine.oauth_override(&provider)
}

/// Browser sign-in is ready for this provider (built-in or organisation registration).
#[tauri::command]
pub async fn oauth_available(engine: State<'_, MailEngine>, provider: String) -> R<bool> {
    Ok(engine.oauth_available(&provider))
}

#[tauri::command]
pub async fn oauth_client_set(engine: State<'_, MailEngine>, provider: String, client: clear_mail::oauth::OAuthClient) -> R<()> {
    engine.set_oauth_client(&provider, &client)
}

/// Start sign-in and open the provider's page in the system browser.
#[tauri::command]
pub async fn oauth_begin(app: tauri::AppHandle, engine: State<'_, MailEngine>, provider: String, email: String) -> R<String> {
    use tauri_plugin_opener::OpenerExt;
    let start = engine.oauth_begin(&provider, &email).await?;
    app.opener().open_url(&start.url, None::<&str>).map_err(|e| MailError::Other(e.to_string()))?;
    Ok(start.flow_id)
}

/// Wait for the browser to return; gives back the token bundle used as the account secret.
#[tauri::command]
pub async fn oauth_finish(engine: State<'_, MailEngine>, flow_id: String) -> R<String> {
    engine.oauth_finish(&flow_id).await
}

#[tauri::command]
pub async fn deleg_info(engine: State<'_, MailEngine>, account_id: String) -> R<clear_mail::delegation::DelegationInfo> {
    engine.delegation(&account_id).await
}

/// level: "reviewer" | "editor" | "full", or null to remove the delegate.
#[tauri::command]
pub async fn deleg_set(engine: State<'_, MailEngine>, account_id: String, user: String, level: Option<String>) -> R<usize> {
    engine.set_delegate(&account_id, &user, level.as_deref()).await
}

#[tauri::command]
pub async fn cal_export(engine: State<'_, MailEngine>, calendar_id: i64, path: String) -> R<()> {
    std::fs::write(path, engine.export_calendar(calendar_id)?)?;
    Ok(())
}

#[tauri::command]
pub async fn org_categories(engine: State<'_, MailEngine>) -> R<Vec<clear_mail::organize::Category>> {
    engine.categories()
}

#[tauri::command]
pub async fn org_save_categories(engine: State<'_, MailEngine>, list: Vec<clear_mail::organize::Category>) -> R<()> {
    engine.save_categories(&list)
}

#[tauri::command]
pub async fn org_set_category(engine: State<'_, MailEngine>, ids: Vec<i64>, name: String, on: bool) -> R<()> {
    engine.set_category(&ids, &name, on).await
}

#[tauri::command]
pub async fn aa_get(engine: State<'_, MailEngine>) -> R<clear_mail::organize::AutoArchive> {
    engine.auto_archive()
}

#[tauri::command]
pub async fn aa_set(engine: State<'_, MailEngine>, settings: clear_mail::organize::AutoArchive) -> R<i64> {
    engine.set_auto_archive(&settings)?;
    engine.auto_archive_count(&settings)
}

#[tauri::command]
pub async fn aa_run(engine: State<'_, MailEngine>) -> R<usize> {
    engine.run_auto_archive(true).await
}

/// POP3: keep a copy on the server / delete from the server after N days.
#[tauri::command]
pub async fn mail_pop3_options(engine: State<'_, MailEngine>, account_id: String) -> R<clear_mail::pop3::Pop3Options> {
    Ok(engine.pop3_options(&account_id))
}

#[tauri::command]
pub async fn mail_set_pop3_options(engine: State<'_, MailEngine>, account_id: String, options: clear_mail::pop3::Pop3Options) -> R<()> {
    engine.set_pop3_options(&account_id, &options)
}

/// Local archives (Outlook "archive .pst" equivalent).
#[tauri::command]
pub async fn archive_create(engine: State<'_, MailEngine>, name: String) -> R<clear_mail::model::Account> {
    engine.create_archive(&name)
}

#[tauri::command]
pub async fn archive_list(engine: State<'_, MailEngine>) -> R<Vec<(String, String, i64)>> {
    engine.archive_sizes()
}

#[tauri::command]
pub async fn folder_create_local(engine: State<'_, MailEngine>, account_id: String, path: String) -> R<clear_mail::model::Folder> {
    engine.create_local_folder(&account_id, &path)
}

/// Copy messages into a folder of any account (archive, POP3, IMAP incl. Microsoft 365).
#[tauri::command]
pub async fn mail_copy(engine: State<'_, MailEngine>, ids: Vec<i64>, folder_id: i64) -> R<usize> {
    engine.copy_messages(&ids, folder_id, false).await
}

/// Copy or move a whole mailbox (or a .rka file) into an archive or another account.
#[tauri::command]
pub async fn transfer_start(engine: State<'_, MailEngine>, options: clear_mail::transfer::TransferOptions) -> R<String> {
    engine.start_transfer(options)
}

/// What a .rka archive file holds.
#[tauri::command]
pub async fn rka_info(path: String) -> R<clear_mail::rka::RkaInfo> {
    clear_mail::rka::rka_info(std::path::Path::new(&path))
}

/// Check a .rka file: every message against its SHA-256, and the manifest.
#[tauri::command]
pub async fn rka_verify(path: String) -> R<clear_mail::rka::RkaCheck> {
    tauri::async_runtime::spawn_blocking(move || clear_mail::rka::verify_rka(std::path::Path::new(&path)))
        .await
        .map_err(|e| MailError::Other(e.to_string()))?
}

/// Export a whole local archive / POP3 mailbox to a .rka file.
#[tauri::command]
pub async fn export_account_rka(engine: State<'_, MailEngine>, account_id: String, path: String) -> R<i64> {
    engine.export_account_rka(&account_id, std::path::Path::new(&path)).await
}

/// Export a whole account / archive to an Outlook .pst.
#[tauri::command]
pub async fn export_account_pst(engine: State<'_, MailEngine>, account_id: String, path: String) -> R<usize> {
    engine.export_pst(Some(&account_id), None, std::path::Path::new(&path)).await
}

/// Out of office: cancel / decline the meetings in the away period.
#[tauri::command]
pub async fn ooo_clear_meetings(engine: State<'_, MailEngine>, from: i64, until: i64) -> R<usize> {
    engine.ooo_clear_meetings(from, until).await
}

/// Writing assistant settings (Settings › Writing assistant).
#[tauri::command]
pub async fn assistant_get(engine: State<'_, MailEngine>) -> R<clear_mail::assistant::AssistantSettings> {
    engine.assistant_settings()
}

/// `api_key`: None keeps the saved key, "" removes it.
#[tauri::command]
pub async fn assistant_set(engine: State<'_, MailEngine>, settings: clear_mail::assistant::AssistantSettings, api_key: Option<String>) -> R<()> {
    engine.set_assistant_settings(&settings, api_key.as_deref())
}

/// Rewrite · Shorter · Formal · Translate on the compose text.
#[tauri::command]
pub async fn assistant_run(engine: State<'_, MailEngine>, mode: String, text: String, lang: String) -> R<String> {
    engine.assistant_run(&mode, &text, &lang).await
}

/// Calendar, contacts and tasks as an Outlook .pst (Settings › Offline & storage › Export).
#[tauri::command]
pub async fn export_items_pst(engine: State<'_, MailEngine>, path: String) -> R<usize> {
    engine.export_items_pst(std::path::Path::new(&path))
}

// ── legal hold / retention, .rka search, junk filter ──

#[tauri::command]
pub async fn retention_get(engine: State<'_, MailEngine>, account_id: String) -> R<clear_mail::retention::Retention> {
    engine.retention(&account_id)
}

#[tauri::command]
pub async fn retention_set(engine: State<'_, MailEngine>, account_id: String, value: clear_mail::retention::Retention) -> R<()> {
    engine.set_retention(&account_id, value)
}

#[tauri::command]
pub async fn rka_search(path: String, query: String) -> R<Vec<clear_mail::rka::RkaHit>> {
    tauri::async_runtime::spawn_blocking(move || clear_mail::rka::search_rka(std::path::Path::new(&path), &query, 500))
        .await
        .map_err(|e| MailError::Other(e.to_string()))?
}

#[tauri::command]
pub async fn rka_extract(path: String, id: i64, dest: String) -> R<String> {
    Ok(clear_mail::rka::extract_rka(std::path::Path::new(&path), id, std::path::Path::new(&dest))?.to_string_lossy().to_string())
}

/// Open one archived message with the system's mail viewer.
#[tauri::command]
pub async fn rka_open(app: tauri::AppHandle, path: String, id: i64) -> R<()> {
    use tauri::Manager;
    use tauri_plugin_opener::OpenerExt;
    let dir = app.path().app_cache_dir().map_err(|e| MailError::Other(e.to_string()))?.join("rka");
    std::fs::create_dir_all(&dir)?;
    let file = clear_mail::rka::extract_rka(std::path::Path::new(&path), id, &dir)?;
    app.opener().open_path(file.to_string_lossy(), None::<&str>).map_err(|e| MailError::Other(e.to_string()))
}

#[tauri::command]
pub async fn junk_get(engine: State<'_, MailEngine>) -> R<(bool, i64, i64)> {
    let (s, h) = engine.junk_stats()?;
    Ok((engine.junk_filter_on(), s, h))
}

#[tauri::command]
pub async fn junk_set(engine: State<'_, MailEngine>, on: bool) -> R<()> {
    engine.set_junk_filter(on)
}

/// Keep a calendar published as .ics in a folder (null path stops it).
#[tauri::command]
pub async fn cal_publish(engine: State<'_, MailEngine>, calendar_id: i64, path: Option<String>, busy_only: bool) -> R<()> {
    engine.set_publish(calendar_id, path.map(|p| (p, busy_only)))
}

#[tauri::command]
pub async fn cal_published(engine: State<'_, MailEngine>) -> R<Vec<(i64, String, bool)>> {
    engine.published()
}

