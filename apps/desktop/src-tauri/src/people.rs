//! Tauri bridge for Contacts (5e) and Tasks (5f).
use clear_mail::error::MailError;
use clear_mail::model::MessageSummary;
use clear_mail::people::{AddressBook, ContactItem, DuplicateGroup};
use clear_mail::tasks::{Task, TaskList};
use clear_mail::vcard::ContactCard;
use clear_mail::MailEngine;
use tauri::State;

type R<T> = Result<T, MailError>;

#[tauri::command]
pub async fn ppl_books(engine: State<'_, MailEngine>) -> R<Vec<AddressBook>> {
    engine.address_books()
}

#[tauri::command]
pub async fn ppl_list(engine: State<'_, MailEngine>, book: Option<i64>, query: String, favorites: bool) -> R<Vec<ContactItem>> {
    engine.contacts_list(book, &query, favorites)
}

#[tauri::command]
pub async fn ppl_history(engine: State<'_, MailEngine>, id: i64) -> R<Vec<MessageSummary>> {
    engine.contact_history(id)
}

#[tauri::command]
pub async fn ppl_save(engine: State<'_, MailEngine>, book: Option<i64>, id: Option<i64>, card: ContactCard) -> R<i64> {
    engine.save_contact(book, id, card).await
}

#[tauri::command]
pub async fn ppl_delete(engine: State<'_, MailEngine>, id: i64) -> R<()> {
    engine.delete_contact(id).await
}

#[tauri::command]
pub async fn ppl_favorite(engine: State<'_, MailEngine>, id: i64, value: bool) -> R<()> {
    engine.set_favorite(id, value)
}

#[tauri::command]
pub async fn ppl_import(engine: State<'_, MailEngine>, book: Option<i64>, path: String) -> R<usize> {
    let bytes = std::fs::read(&path)?;
    // Outlook CSV exports are often Windows-1250/1252; fall back to a lossy read.
    let text = String::from_utf8(bytes.clone()).unwrap_or_else(|_| bytes.iter().map(|&b| b as char).collect());
    engine.import_contacts(book, &text).await
}

#[tauri::command]
pub async fn ppl_export(engine: State<'_, MailEngine>, book: Option<i64>, path: String) -> R<()> {
    let csv = path.to_ascii_lowercase().ends_with(".csv");
    let text = engine.export_contacts(book, csv)?;
    // BOM so Excel opens Romanian diacritics correctly.
    let out = if csv { format!("\u{feff}{text}") } else { text };
    std::fs::write(path, out)?;
    Ok(())
}

#[tauri::command]
pub async fn ppl_duplicates(engine: State<'_, MailEngine>) -> R<Vec<DuplicateGroup>> {
    engine.duplicates()
}

#[tauri::command]
pub async fn ppl_merge(engine: State<'_, MailEngine>, ids: Vec<i64>) -> R<i64> {
    engine.merge_contacts(&ids).await
}

#[tauri::command]
pub async fn ppl_sync(engine: State<'_, MailEngine>) -> R<()> {
    engine.sync_contacts().await;
    Ok(())
}

#[tauri::command]
pub async fn task_lists(engine: State<'_, MailEngine>) -> R<Vec<TaskList>> {
    engine.task_lists()
}

#[tauri::command]
pub async fn task_list_add(engine: State<'_, MailEngine>, name: String) -> R<i64> {
    engine.add_task_list(&name)
}

#[tauri::command]
pub async fn task_list_rename(engine: State<'_, MailEngine>, id: i64, name: String) -> R<()> {
    engine.rename_task_list(id, &name)
}

#[tauri::command]
pub async fn task_list_delete(engine: State<'_, MailEngine>, id: i64) -> R<()> {
    engine.delete_task_list(id)
}

#[tauri::command]
pub async fn task_items(engine: State<'_, MailEngine>, view: String) -> R<Vec<Task>> {
    engine.tasks(&view)
}

#[tauri::command]
pub async fn task_quick_add(engine: State<'_, MailEngine>, view: String, text: String) -> R<i64> {
    engine.quick_add_task(&view, &text)
}

#[tauri::command]
pub async fn task_save(engine: State<'_, MailEngine>, task: Task) -> R<i64> {
    engine.save_task(&task)
}

#[tauri::command]
pub async fn task_delete(engine: State<'_, MailEngine>, id: i64) -> R<()> {
    engine.delete_task(id)
}

#[tauri::command]
pub async fn task_from_message(engine: State<'_, MailEngine>, message_id: i64) -> R<i64> {
    engine.task_from_message(message_id)
}

#[tauri::command]
pub async fn task_export(engine: State<'_, MailEngine>, view: String, path: String) -> R<()> {
    std::fs::write(path, engine.export_tasks(&view)?)?;
    Ok(())
}

// ── company directory (LDAP) and recipient suggestions (M12) ──

#[tauri::command]
pub async fn dir_get(engine: State<'_, MailEngine>) -> Result<clear_mail::directory::DirectoryConfig, MailError> {
    engine.directory_config()
}

#[tauri::command]
pub async fn dir_set(engine: State<'_, MailEngine>, config: clear_mail::directory::DirectoryConfig, password: Option<String>) -> Result<(), MailError> {
    engine.set_directory_config(&config, password.as_deref())
}

#[tauri::command]
pub async fn dir_test(engine: State<'_, MailEngine>, config: clear_mail::directory::DirectoryConfig, password: Option<String>) -> Result<usize, MailError> {
    engine.directory_test(&config, password.as_deref()).await
}

#[tauri::command]
pub async fn dir_search(engine: State<'_, MailEngine>, query: String) -> Result<Vec<clear_mail::vcard::ContactCard>, MailError> {
    engine.directory_search(&query, 100).await
}

#[tauri::command]
pub async fn mail_suggest(engine: State<'_, MailEngine>, prefix: String) -> Result<Vec<clear_mail::directory::Suggestion>, MailError> {
    engine.suggest_recipients(&prefix).await
}
