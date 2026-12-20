//! Credentials live in the OS keychain (Windows Credential Manager, macOS Keychain, Secret
//! Service on Linux, the Android Keystore, the iOS Keychain), never in the database.
//! Tests use an in-memory map instead.
use crate::error::Result;

#[cfg(not(test))]
const SERVICE: &str = "io.github.clearapps.mail";

#[cfg(all(not(test), not(any(target_os = "android", target_os = "ios"))))]
fn entry(service: &str, id: &str) -> Result<keyring::Entry> {
    Ok(keyring::Entry::new(service, id)?)
}

/// Phones: the platform store, chosen once (keyring's all-in-one mode covers desktops only).
#[cfg(all(not(test), any(target_os = "android", target_os = "ios")))]
fn entry(service: &str, id: &str) -> Result<keyring_core::Entry> {
    static INIT: std::sync::OnceLock<std::result::Result<(), String>> = std::sync::OnceLock::new();
    INIT.get_or_init(|| {
        #[cfg(target_os = "android")]
        let store = android_native_keyring_store::Store::new();
        #[cfg(target_os = "ios")]
        let store = apple_native_keyring_store::protected::Store::new();
        store.map(|s| keyring_core::set_default_store(s)).map_err(|e| e.to_string())
    })
    .clone()
    .map_err(crate::error::MailError::Secret)?;
    Ok(keyring_core::Entry::new(service, id)?)
}

#[cfg(not(test))]
pub fn set_password(account_id: &str, password: &str) -> Result<()> {
    entry(SERVICE, account_id)?.set_password(password)?;
    Ok(())
}

#[cfg(not(test))]
pub fn get_password(account_id: &str) -> Result<String> {
    match entry(SERVICE, account_id)?.get_password() {
        Ok(p) => Ok(p),
        Err(e) => {
            // Saved by a version from before the rename: move it over once.
            for (service, id) in legacy_names(account_id) {
                if let Ok(old) = entry(service, &id) {
                    if let Ok(p) = old.get_password() {
                        if set_password(account_id, &p).is_ok() {
                            let _ = old.delete_credential();
                        }
                        return Ok(p);
                    }
                }
            }
            Err(e.into())
        }
    }
}

#[cfg(not(test))]
fn legacy_names(account_id: &str) -> Vec<(&'static str, String)> {
    let Some(service) = crate::legacy::keychain_service() else { return vec![] };
    let mut v = vec![(service, account_id.to_string())];
    if let Some(old) = crate::legacy::alt(&format!("clear-{account_id}")) {
        v.push((service, old));
    }
    v
}

#[cfg(not(test))]
pub fn delete_password(account_id: &str) {
    if let Ok(e) = entry(SERVICE, account_id) {
        let _ = e.delete_credential();
    }
}

#[cfg(test)]
fn mem() -> &'static std::sync::Mutex<std::collections::HashMap<String, String>> {
    static M: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, String>>> = std::sync::OnceLock::new();
    M.get_or_init(Default::default)
}

#[cfg(test)]
pub fn set_password(account_id: &str, password: &str) -> Result<()> {
    mem().lock().unwrap().insert(account_id.into(), password.into());
    Ok(())
}

#[cfg(test)]
pub fn get_password(account_id: &str) -> Result<String> {
    mem().lock().unwrap().get(account_id).cloned().ok_or_else(|| crate::error::MailError::Secret("no entry".into()))
}

#[cfg(test)]
pub fn delete_password(account_id: &str) {
    mem().lock().unwrap().remove(account_id);
}
