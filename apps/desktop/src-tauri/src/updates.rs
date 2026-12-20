//! Version + signed updates (Help › Check for updates). Packages are verified against the public
//! key in tauri.conf.json before installing; the update address can be changed by the admin.
//! The source is either an https:// address or a folder (this computer, a USB stick, or a network
//! share like \\server\clear) holding `latest.json` and the installer: no server is needed.
use std::sync::Mutex;
use std::time::Duration;

use clear_mail::error::MailError;
use clear_mail::MailEngine;
use serde::Serialize;
#[cfg(desktop)]
use tauri::menu::{AboutMetadataBuilder, MenuBuilder, MenuItemBuilder, PredefinedMenuItem, SubmenuBuilder};
use tauri::{AppHandle, Emitter, Manager, State};
#[cfg(desktop)]
use tauri_plugin_updater::{Update, UpdaterExt};
/// Phones get new versions from the store or the release page, not from Clear's own updater.
#[cfg(mobile)]
pub struct Update;

type R<T> = Result<T, MailError>;

/// The update found by the last check, kept for "Install" (+ the installer file for folder sources).
#[derive(Default)]
pub struct Pending(pub Mutex<Option<Update>>);

#[derive(Default)]
pub struct PendingFile(pub Mutex<Option<std::path::PathBuf>>);

/// A folder update source: anything that isn't an https:// address (file:// URLs accepted).
fn folder_source(ep: &str) -> Option<std::path::PathBuf> {
    let ep = ep.trim();
    if ep.is_empty() || ep.starts_with("https://") || ep.starts_with("http://") {
        return None;
    }
    let path = match ep.strip_prefix("file://") {
        Some(rest) => tauri::Url::parse(ep).ok().and_then(|u| u.to_file_path().ok()).unwrap_or_else(|| rest.into()),
        None => ep.into(),
    };
    Some(path)
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VersionInfo {
    /// "0.2" — what people see.
    pub short: String,
    /// "0.2.0" — full semantic version.
    pub full: String,
    pub endpoint: String,
    pub auto: bool,
    pub last_check: Option<i64>,
    /// Updates come with the operating system (see `os_managed`).
    pub managed: bool,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfo {
    pub version: String,
    pub short: String,
    pub notes: String,
    pub date: Option<String>,
}

#[derive(Clone, Serialize)]
struct Progress {
    downloaded: usize,
    total: Option<u64>,
}

pub const DEFAULT_ENDPOINT: &str = "https://github.com/clear-apps/clear-mail/releases/latest/download/latest.json";

/// Installed by the operating system (Linux package under /usr, e.g. shipped with a Linux distribution): updates
/// come with the system, so Clear's own updater stays off (it could not write to /usr anyway).
pub fn os_managed() -> bool {
    cfg!(target_os = "linux")
        && std::env::current_exe().map(|p| p.starts_with("/usr")).unwrap_or(false)
}

fn short(v: &str) -> String {
    v.split('.').take(2).collect::<Vec<_>>().join(".")
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

fn endpoint(engine: &MailEngine) -> String {
    engine.setting("update:endpoint").ok().flatten().filter(|s| !s.trim().is_empty()).unwrap_or_else(|| DEFAULT_ENDPOINT.into())
}

#[tauri::command]
pub async fn app_version_info(app: AppHandle, engine: State<'_, MailEngine>) -> R<VersionInfo> {
    let full = app.package_info().version.to_string();
    Ok(VersionInfo {
        short: short(&full),
        full,
        endpoint: endpoint(&engine),
        auto: engine.setting("update:auto").ok().flatten().map(|v| v != "0").unwrap_or(true),
        last_check: engine.setting("update:last").ok().flatten().and_then(|v| v.parse().ok()),
        managed: os_managed(),
    })
}

#[tauri::command]
pub async fn update_settings(engine: State<'_, MailEngine>, endpoint: String, auto: bool) -> R<()> {
    let e = endpoint.trim();
    if let Some(dir) = folder_source(e) {
        if !dir.is_dir() {
            return Err(MailError::Other(format!("the update folder {} isn't reachable", dir.display())));
        }
    } else if !e.is_empty() && !e.starts_with("https://") {
        return Err(MailError::Other("the update address must start with https://, or be a folder".into()));
    }
    engine.set_setting("update:endpoint", e)?;
    engine.set_setting("update:auto", if auto { "1" } else { "0" })?;
    Ok(())
}

/// Folder source: read latest.json there; the installer it names must sit next to it. The package
/// signature (and the version inside it) is checked against Clear's key before installing.
#[cfg(desktop)]
fn check_folder(app: &AppHandle, dir: &std::path::Path) -> R<Option<Update>> {
    let manifest = dir.join("latest.json");
    let text = std::fs::read_to_string(&manifest).map_err(|e| MailError::Other(format!("no latest.json in {}: {e}", dir.display())))?;
    let json: serde_json::Value = serde_json::from_str(&text).map_err(|e| MailError::Other(format!("latest.json: {e}")))?;
    let updater = app
        .updater_builder()
        .endpoints(vec![DEFAULT_ENDPOINT.parse().expect("default endpoint")])
        .map_err(|e| MailError::Other(e.to_string()))?
        .build()
        .map_err(|e| MailError::Other(e.to_string()))?;
    let found = updater.restore_update(json).map_err(|e| MailError::Other(format!("update check: {e}")))?;
    let file = found.as_ref().and_then(|u| u.download_url.path_segments().and_then(|mut s| s.next_back().map(String::from)));
    let installer = file.map(|f| dir.join(f));
    if let Some(p) = &installer {
        if !p.is_file() {
            return Err(MailError::Other(format!("the installer {} is missing next to latest.json", p.display())));
        }
    }
    *app.state::<PendingFile>().0.lock().unwrap() = installer;
    Ok(found)
}

#[cfg(mobile)]
async fn check_now(_app: &AppHandle, _engine: &MailEngine) -> R<Option<UpdateInfo>> {
    Err(MailError::Other("on phones, new versions of Clear come from the app store or the release page".into()))
}

#[cfg(desktop)]
async fn check_now(app: &AppHandle, engine: &MailEngine) -> R<Option<UpdateInfo>> {
    if os_managed() {
        return Err(MailError::Other("Clear updates come with your operating system's updates".into()));
    }
    if let Some(dir) = folder_source(&endpoint(engine)) {
        let found = check_folder(app, &dir)?;
        engine.set_setting("update:last", &now().to_string())?;
        let info = found.as_ref().map(|u| UpdateInfo {
            short: short(&u.version),
            version: u.version.clone(),
            notes: u.body.clone().unwrap_or_default(),
            date: u.date.map(|d| d.to_string()),
        });
        *app.state::<Pending>().0.lock().unwrap() = found;
        return Ok(info);
    }
    *app.state::<PendingFile>().0.lock().unwrap() = None;
    let url = endpoint(engine).parse().map_err(|e| MailError::Other(format!("update address: {e}")))?;
    let updater = app
        .updater_builder()
        .endpoints(vec![url])
        .map_err(|e| MailError::Other(e.to_string()))?
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| MailError::Other(e.to_string()))?;
    let found = updater.check().await.map_err(|e| MailError::Net(format!("update check: {e}")))?;
    engine.set_setting("update:last", &now().to_string())?;
    let info = found.as_ref().map(|u| UpdateInfo {
        short: short(&u.version),
        version: u.version.clone(),
        notes: u.body.clone().unwrap_or_default(),
        date: u.date.map(|d| d.to_string()),
    });
    *app.state::<Pending>().0.lock().unwrap() = found;
    Ok(info)
}

#[tauri::command]
pub async fn update_check(app: AppHandle, engine: State<'_, MailEngine>) -> R<Option<UpdateInfo>> {
    check_now(&app, &engine).await
}

/// Download (with progress events), verify the signature, install, restart.
#[cfg(mobile)]
#[tauri::command]
pub async fn update_install(_app: AppHandle) -> R<()> {
    Err(MailError::Other("on phones, new versions of Clear come from the app store or the release page".into()))
}

#[cfg(desktop)]
#[tauri::command]
pub async fn update_install(app: AppHandle) -> R<()> {
    let update = app.state::<Pending>().0.lock().unwrap().take().ok_or_else(|| MailError::Other("check for updates first".into()))?;
    let file = app.state::<PendingFile>().0.lock().unwrap().take();
    if let Some(path) = file {
        // Folder source: read the installer, verify its signature + version, install.
        let bytes = std::fs::read(&path).map_err(|e| MailError::Other(format!("can't read {}: {e}", path.display())))?;
        let _ = app.emit("update:progress", Progress { downloaded: bytes.len(), total: Some(bytes.len() as u64) });
        update.install(bytes).map_err(|e| MailError::Other(format!("update failed: {e}")))?;
        app.restart();
    }
    let mut done = 0usize;
    let a = app.clone();
    update
        .download_and_install(
            |chunk, total| {
                done += chunk;
                let _ = a.emit("update:progress", Progress { downloaded: done, total });
            },
            || {},
        )
        .await
        .map_err(|e| MailError::Other(format!("update failed: {e}")))?;
    app.restart();
}

/// Daily background check; tells the UI when a new version is ready.
pub fn start_background(app: &AppHandle) {
    if os_managed() || cfg!(mobile) {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_secs(20)).await;
        loop {
            let engine = app.state::<MailEngine>().inner().clone();
            let auto = engine.setting("update:auto").ok().flatten().map(|v| v != "0").unwrap_or(true);
            if auto {
                if let Ok(Some(info)) = check_now(&app, &engine).await {
                    let _ = app.emit("update:available", &info);
                }
            }
            tokio::time::sleep(Duration::from_secs(24 * 3600)).await;
        }
    });
}

/// Native menu: Help › Check for updates…, About Clear (plus standard Edit for copy/paste).
#[cfg(mobile)]
pub fn menu(_app: &AppHandle) -> tauri::Result<()> {
    Ok(())
}

#[cfg(desktop)]
pub fn menu(app: &AppHandle) -> tauri::Result<()> {
    let version = app.package_info().version.to_string();
    let about = AboutMetadataBuilder::new()
        .name(Some("Clear"))
        .version(Some(short(&version)))
        .copyright(Some("© 2026 the Clear contributors"))
        .build();
    let help = SubmenuBuilder::new(app, "Help")
        .item(&MenuItemBuilder::with_id("check_updates", "Check for updates…").build(app)?)
        .item(&MenuItemBuilder::with_id("about", format!("About Clear {}", short(&version))).build(app)?)
        .separator()
        .item(&PredefinedMenuItem::about(app, Some("Version"), Some(about))?)
        .build()?;
    let edit = SubmenuBuilder::new(app, "Edit").undo().redo().separator().cut().copy().paste().select_all().build()?;
    let file = SubmenuBuilder::new(app, "File")
        .item(&MenuItemBuilder::with_id("import", "Import mail, calendar, contacts…").build(app)?)
        .item(&MenuItemBuilder::with_id("export", "Export / back up mail…").build(app)?)
        .item(&MenuItemBuilder::with_id("archives", "Archives…").build(app)?)
        .separator()
        .item(&MenuItemBuilder::with_id("settings", "Settings").accelerator("CmdOrCtrl+,").build(app)?)
        .separator()
        .quit()
        .build()?;
    let menu = MenuBuilder::new(app).items(&[&file, &edit, &help]).build()?;
    app.set_menu(menu)?;
    app.on_menu_event(|app, e| {
        let id = e.id().as_ref();
        if matches!(id, "check_updates" | "about" | "settings" | "import" | "export" | "archives") {
            let _ = app.emit("menu", id);
        }
    });
    Ok(())
}
