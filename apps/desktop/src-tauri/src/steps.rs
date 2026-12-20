//! Tauri bridge: Quick steps, Sweep, Ignore conversation, Search folders (M3).
use clear_mail::error::MailError;
use clear_mail::model::MessageSummary;
use clear_mail::steps::{QuickStep, SearchFolder, SweepRequest, SweepRule};
use clear_mail::MailEngine;
use tauri::State;

type R<T> = Result<T, MailError>;

#[tauri::command]
pub async fn qs_list(engine: State<'_, MailEngine>) -> R<Vec<QuickStep>> {
    engine.quick_steps()
}

#[tauri::command]
pub async fn qs_save(engine: State<'_, MailEngine>, steps: Vec<QuickStep>) -> R<()> {
    engine.save_quick_steps(&steps)
}

#[tauri::command]
pub async fn qs_run(engine: State<'_, MailEngine>, id: String, ids: Vec<i64>) -> R<()> {
    engine.run_quick_step(&id, &ids).await
}

#[tauri::command]
pub async fn sf_list(engine: State<'_, MailEngine>) -> R<Vec<SearchFolder>> {
    engine.search_folders()
}

#[tauri::command]
pub async fn sf_save(engine: State<'_, MailEngine>, list: Vec<SearchFolder>) -> R<()> {
    engine.save_search_folders(&list)
}

#[tauri::command]
pub async fn sf_messages(engine: State<'_, MailEngine>, id: String) -> R<Vec<MessageSummary>> {
    engine.search_folder_messages(&id, 500)
}

#[tauri::command]
pub async fn conv_ignore(engine: State<'_, MailEngine>, id: i64) -> R<usize> {
    engine.ignore_conversation(id).await
}

#[tauri::command]
pub async fn conv_unignore(engine: State<'_, MailEngine>, id: i64) -> R<()> {
    engine.stop_ignoring(id)
}

#[tauri::command]
pub async fn sweep_preview(engine: State<'_, MailEngine>, req: SweepRequest) -> R<usize> {
    engine.sweep_preview(&req).map(|v| v.len())
}

#[tauri::command]
pub async fn sweep_run(engine: State<'_, MailEngine>, req: SweepRequest) -> R<usize> {
    engine.sweep(&req).await
}

#[tauri::command]
pub async fn sweep_rules(engine: State<'_, MailEngine>) -> R<Vec<SweepRule>> {
    engine.sweep_rules()
}

#[tauri::command]
pub async fn sweep_rules_save(engine: State<'_, MailEngine>, list: Vec<SweepRule>) -> R<()> {
    engine.save_sweep_rules(&list)
}

// ── message templates (M4, .oft) ──

use clear_mail::templates::Template;

#[tauri::command]
pub async fn tpl_list(engine: State<'_, MailEngine>) -> R<Vec<Template>> {
    engine.templates()
}

#[tauri::command]
pub async fn tpl_save(engine: State<'_, MailEngine>, template: Template) -> R<Template> {
    engine.save_template(template)
}

#[tauri::command]
pub async fn tpl_delete(engine: State<'_, MailEngine>, id: String) -> R<()> {
    engine.delete_template(&id)
}

#[tauri::command]
pub async fn tpl_import(engine: State<'_, MailEngine>, path: String) -> R<Template> {
    engine.import_template(std::path::Path::new(&path))
}

#[tauri::command]
pub async fn tpl_export(engine: State<'_, MailEngine>, id: String, dest: String) -> R<()> {
    engine.export_template(&id, std::path::Path::new(&dest))
}

// ── voting buttons and recall (M15) ──

#[tauri::command]
pub async fn vote_info(engine: State<'_, MailEngine>, id: i64) -> R<Option<clear_mail::voting::VotingInfo>> {
    engine.voting_info(id).await
}

#[tauri::command]
pub async fn vote_send(engine: State<'_, MailEngine>, id: i64, choice: String) -> R<i64> {
    engine.vote(id, &choice).await
}

#[tauri::command]
pub async fn recall_send(engine: State<'_, MailEngine>, id: i64) -> R<i64> {
    engine.recall(id).await
}

#[tauri::command]
pub async fn recall_info(engine: State<'_, MailEngine>, id: i64) -> R<Option<clear_mail::voting::RecallInfo>> {
    engine.recall_info(id).await
}

// ── meeting polls by email (M11) ──

#[tauri::command]
pub async fn poll_list(engine: State<'_, MailEngine>) -> R<Vec<clear_mail::polls::Poll>> {
    engine.polls()
}

#[tauri::command]
pub async fn poll_create(engine: State<'_, MailEngine>, input: clear_mail::polls::PollInput) -> R<clear_mail::polls::Poll> {
    engine.create_poll(input).await
}

#[tauri::command]
pub async fn poll_state(engine: State<'_, MailEngine>, id: String) -> R<clear_mail::polls::PollState> {
    engine.poll_state(&id).await
}

#[tauri::command]
pub async fn poll_schedule(engine: State<'_, MailEngine>, id: String, option: usize) -> R<i64> {
    engine.schedule_poll(&id, option).await
}

#[tauri::command]
pub async fn poll_cancel(engine: State<'_, MailEngine>, id: String, notify: bool) -> R<()> {
    engine.cancel_poll(&id, notify).await
}

#[tauri::command]
pub async fn poll_invite(engine: State<'_, MailEngine>, message_id: i64) -> R<Option<clear_mail::polls::PollInvite>> {
    engine.poll_invite(message_id).await
}

#[tauri::command]
pub async fn poll_answer(engine: State<'_, MailEngine>, message_id: i64, answers: Vec<String>) -> R<i64> {
    engine.answer_poll(message_id, answers).await
}
