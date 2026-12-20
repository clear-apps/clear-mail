//! Tauri bridge for Clear Calendar (engine lives in packages/mail/src/calendar.rs).
use clear_mail::calendar::{EventDetail, EventInput, FreeBusy, InviteInfo, Occurrence};
use clear_mail::calstore::CalendarInfo;
use clear_mail::error::MailError;
use clear_mail::MailEngine;
use tauri::State;

type R<T> = Result<T, MailError>;

#[tauri::command]
pub async fn cal_calendars(engine: State<'_, MailEngine>) -> R<Vec<CalendarInfo>> {
    engine.calendars()
}

#[tauri::command]
pub async fn cal_update_calendar(engine: State<'_, MailEngine>, id: i64, name: Option<String>, color: Option<String>, visible: Option<bool>) -> R<()> {
    engine.update_calendar(id, name.as_deref(), color.as_deref(), visible)
}

#[tauri::command]
pub async fn cal_remove_calendar(engine: State<'_, MailEngine>, id: i64) -> R<()> {
    engine.remove_calendar(id)
}

#[tauri::command]
pub async fn cal_add_subscription(engine: State<'_, MailEngine>, url: String, name: String) -> R<i64> {
    engine.add_subscription(&url, &name).await
}

#[tauri::command]
pub async fn cal_sync(engine: State<'_, MailEngine>) -> R<()> {
    engine.sync_calendars().await;
    Ok(())
}

#[tauri::command]
pub async fn cal_occurrences(engine: State<'_, MailEngine>, from: i64, to: i64) -> R<Vec<Occurrence>> {
    engine.occurrences(from, to)
}

#[tauri::command]
pub async fn cal_event(engine: State<'_, MailEngine>, id: i64) -> R<EventDetail> {
    engine.event_detail(id)
}

#[tauri::command]
pub async fn cal_save_event(engine: State<'_, MailEngine>, input: EventInput, id: Option<i64>, send: bool) -> R<i64> {
    engine.save_event(&input, id, send).await
}

#[tauri::command]
pub async fn cal_delete_event(engine: State<'_, MailEngine>, id: i64, occurrence: Option<i64>, notify: bool) -> R<()> {
    engine.delete_event(id, occurrence, notify).await
}

#[tauri::command]
pub async fn cal_invite(engine: State<'_, MailEngine>, message_id: i64) -> R<Option<InviteInfo>> {
    engine.invite_info(message_id).await
}

#[tauri::command]
pub async fn cal_respond(
    engine: State<'_, MailEngine>,
    message_id: i64,
    partstat: String,
    calendar_id: Option<i64>,
    send_reply: bool,
    comment: Option<String>,
) -> R<i64> {
    engine.respond(message_id, &partstat, calendar_id, send_reply, comment.as_deref()).await
}

#[tauri::command]
pub async fn cal_propose(engine: State<'_, MailEngine>, message_id: i64, start: i64, end: i64, comment: Option<String>) -> R<()> {
    engine.propose_time(message_id, start, end, comment.as_deref()).await
}

#[tauri::command]
pub async fn cal_apply_itip(engine: State<'_, MailEngine>, message_id: i64) -> R<()> {
    engine.apply_itip(message_id).await
}

#[tauri::command]
pub async fn cal_free_busy(engine: State<'_, MailEngine>, emails: Vec<String>, from: i64, to: i64) -> R<Vec<FreeBusy>> {
    engine.free_busy(&emails, from, to)
}

#[tauri::command]
pub async fn cal_suggest(engine: State<'_, MailEngine>, emails: Vec<String>, day_start: i64, minutes: i64) -> R<Vec<i64>> {
    engine.suggest_times(&emails, day_start, minutes)
}
