//! Tauri bridge: encryption & signing (S/MIME, OpenPGP).
use clear_mail::error::MailError;
use clear_mail::security::{AccountCrypto, KeyRecord, RecipientKeys};
use clear_mail::MailEngine;
use tauri::State;

type R<T> = Result<T, MailError>;

/// Key files are small; refuse anything big so a wrong pick can't exhaust memory.
const MAX_KEY_FILE: u64 = 1024 * 1024;

#[tauri::command]
pub async fn sec_keys(engine: State<'_, MailEngine>) -> R<Vec<KeyRecord>> {
    engine.crypto_keys()
}

#[tauri::command]
pub async fn sec_generate(engine: State<'_, MailEngine>, account_id: String) -> R<KeyRecord> {
    let e = engine.inner().clone();
    tokio::task::spawn_blocking(move || e.crypto_generate_pgp(&account_id)).await.map_err(|e| MailError::Other(e.to_string()))?
}

#[tauri::command]
pub async fn sec_import(engine: State<'_, MailEngine>, path: String, password: Option<String>) -> R<Vec<KeyRecord>> {
    let p = std::path::Path::new(&path);
    if std::fs::metadata(p)?.len() > MAX_KEY_FILE {
        return Err(MailError::Other("That file is too large to be a key or certificate.".into()));
    }
    let data = std::fs::read(p)?;
    let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let e = engine.inner().clone();
    tokio::task::spawn_blocking(move || e.crypto_import(&data, &name, password.as_deref())).await.map_err(|e| MailError::Other(e.to_string()))?
}

/// Default file name for the public key / certificate, for the save dialog.
#[tauri::command]
pub async fn sec_export_name(engine: State<'_, MailEngine>, kind: String, fingerprint: String) -> R<String> {
    Ok(engine.crypto_export(&kind, &fingerprint)?.0)
}

/// Writes only the public part (never a private key).
#[tauri::command]
pub async fn sec_export(engine: State<'_, MailEngine>, kind: String, fingerprint: String, dest: String) -> R<()> {
    let (_, data) = engine.crypto_export(&kind, &fingerprint)?;
    std::fs::write(dest, data)?;
    Ok(())
}

#[tauri::command]
pub async fn sec_delete(engine: State<'_, MailEngine>, kind: String, fingerprint: String) -> R<()> {
    engine.crypto_delete(&kind, &fingerprint)
}

#[tauri::command]
pub async fn sec_trust(engine: State<'_, MailEngine>, kind: String, fingerprint: String, trusted: bool) -> R<()> {
    engine.crypto_trust(&kind, &fingerprint, trusted)
}

#[tauri::command]
pub async fn sec_settings(engine: State<'_, MailEngine>, account_id: String) -> R<AccountCrypto> {
    engine.crypto_settings(&account_id)
}

#[tauri::command]
pub async fn sec_save_settings(engine: State<'_, MailEngine>, account_id: String, settings: AccountCrypto) -> R<()> {
    engine.crypto_save_settings(&account_id, &settings)
}

#[tauri::command]
pub async fn sec_recipients(engine: State<'_, MailEngine>, emails: Vec<String>, lookup: bool) -> R<Vec<RecipientKeys>> {
    engine.crypto_recipients(&emails, lookup).await
}

/// Certificates trusted for connecting to servers (company CA, self-hosted server).
#[tauri::command]
pub async fn sec_server_certs(engine: State<'_, MailEngine>) -> R<Vec<clear_mail::tls::ServerCert>> {
    Ok(engine.server_certs())
}

#[tauri::command]
pub async fn sec_add_server_cert(engine: State<'_, MailEngine>, path: String) -> R<Vec<clear_mail::tls::ServerCert>> {
    let p = std::path::Path::new(&path);
    if std::fs::metadata(p)?.len() > MAX_KEY_FILE {
        return Err(MailError::Other("That file is too large to be a certificate.".into()));
    }
    engine.add_server_cert(&std::fs::read(p)?)
}

#[tauri::command]
pub async fn sec_remove_server_cert(engine: State<'_, MailEngine>, fingerprint: String) -> R<()> {
    engine.remove_server_cert(&fingerprint)
}

/// S/MIME revocation status of an opened message's signer (asks the CA; cached a day).
#[tauri::command]
pub async fn sec_revocation(engine: State<'_, MailEngine>, id: i64) -> R<Option<clear_mail::model::SecurityInfo>> {
    engine.message_revocation(id).await
}

#[tauri::command]
pub async fn sec_revocation_enabled(engine: State<'_, MailEngine>) -> R<bool> {
    Ok(engine.revocation_enabled())
}

#[tauri::command]
pub async fn sec_set_revocation_enabled(engine: State<'_, MailEngine>, on: bool) -> R<()> {
    engine.set_revocation_enabled(on)
}
