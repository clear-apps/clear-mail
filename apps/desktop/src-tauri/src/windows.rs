//! Clear as three programs (owner 2026-12-18: "Word, Excel and Outlook, not a jumble"): Clear Mail
//! (mail, calendar, contacts, tasks) keeps one main window, like Outlook; Clear Docs and Clear Sheets
//! open every file in a window of its own, like Word and Excel, so any of them can sit side by side.
//! One process serves all windows (tauri-plugin-single-instance hands a second start — a desktop
//! icon, a double-clicked file — to the running Clear), so accounts and settings are shared.
use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;

use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder};

static NEXT: AtomicU32 = AtomicU32::new(1);

/// Which program each window belongs to ("mail", "docs", "sheets"), by window label.
#[derive(Default)]
pub struct Suites(pub Mutex<HashMap<String, String>>);

fn title(suite: &str) -> &'static str {
    match suite {
        "docs" => "Clear Docs",
        "sheets" => "Clear Sheets",
        _ => "Clear Mail",
    }
}

/// Windows groups taskbar buttons by AppUserModelID: one per program, so Mail, Docs and Sheets
/// windows show as three programs (each with its own windows), not one "Clear".
pub fn app_id(suite: &str) -> &'static str {
    match suite {
        "docs" => "CLEAR.Clear.Docs",
        "sheets" => "CLEAR.Clear.Sheets",
        _ => "CLEAR.Clear.Mail",
    }
}

#[cfg(windows)]
pub fn set_app_id(w: &tauri::WebviewWindow, suite: &str) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Storage::EnhancedStorage::PKEY_AppUserModel_ID;
    use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
    use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow};
    let Ok(h) = w.hwnd() else { return };
    unsafe {
        if let Ok(store) = SHGetPropertyStoreForWindow::<IPropertyStore>(HWND(h.0 as _)) {
            let v = PROPVARIANT::from(app_id(suite));
            let _ = store.SetValue(&PKEY_AppUserModel_ID, &v);
            let _ = store.Commit();
        }
    }
}

#[cfg(not(windows))]
pub fn set_app_id(_: &tauri::WebviewWindow, _: &str) {}

/// Each program's own icon (title bar, taskbar, Alt+Tab).
#[cfg(desktop)]
pub fn icon(suite: &str) -> Option<tauri::image::Image<'static>> {
    let bytes: &'static [u8] = match suite {
        _ => include_bytes!("../icons/icon.png"),
    };
    tauri::image::Image::from_bytes(bytes).ok()
}

/// The program for an app id or a file.
pub fn suite_for(app: Option<&str>, file: Option<&str>) -> String {
    if let Some(f) = file {
        let ext = f.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
        if ext == "docx" {
            return "docs".into();
        }
        if ["xlsx", "xlsm", "csv", "txt"].contains(&ext.as_str()) {
            return "sheets".into();
        }
    }
    match app {
        Some("docs") => "docs".into(),
        Some("sheets") => "sheets".into(),
        _ => "mail".into(),
    }
}

fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") })
        .collect()
}

/// Open `app` ("mail", "calendar", …, "docs", "sheets") or a file in a window: Mail's own window is
/// brought to the front when it exists; documents and workbooks always get a new window.
#[cfg(mobile)]
pub fn open(_app: &AppHandle, _kind: &str, _file: Option<&str>) -> Result<(), String> {
    Err("phones show one window".into())
}

#[cfg(desktop)]
pub fn open(app: &AppHandle, kind: &str, file: Option<&str>) -> Result<(), String> {
    let suite = suite_for(Some(kind), file);
    if suite == "mail" {
        let existing = app.state::<Suites>().0.lock().unwrap().iter().find(|(_, s)| s.as_str() == "mail").map(|(l, _)| l.clone());
        if let Some(w) = existing.and_then(|l| app.get_webview_window(&l)) {
            let _ = w.unminimize();
            let _ = w.show();
            let _ = w.set_focus();
            return Ok(());
        }
    }
    let label = format!("w-{}", NEXT.fetch_add(1, Ordering::Relaxed));
    let mut url = format!("index.html?app={}", enc(kind));
    if let Some(f) = file {
        url.push_str(&format!("&file={}", enc(f)));
    }
    let mut builder = WebviewWindowBuilder::new(app, &label, WebviewUrl::App(url.into())).title(title(&suite));
    if let Some(i) = icon(&suite) {
        builder = builder.icon(i).map_err(|e| e.to_string())?;
    }
    let w = builder
        .inner_size(1280.0, 800.0)
        .min_inner_size(960.0, 600.0)
        .background_color(tauri::window::Color(0x16, 0x18, 0x26, 0xff))
        .build()
        .map_err(|e| e.to_string())?;
    set_app_id(&w, &suite);
    app.state::<Suites>().0.lock().unwrap().insert(label, suite);
    Ok(())
}

/// A second start of Clear: `--app=docs|sheets|mail` and / or a file, opened in this process.
#[cfg(desktop)]
pub fn second_start(app: &AppHandle, argv: Vec<String>) {
    let kind = argv.iter().skip(1).find_map(|a| a.strip_prefix("--app=").map(str::to_owned));
    let file = argv.iter().skip(1).filter(|a| !a.starts_with("--")).find_map(|a| {
        let p = std::path::PathBuf::from(a);
        p.is_file().then(|| std::fs::canonicalize(&p).unwrap_or(p).to_string_lossy().into_owned())
    });
    let kind = kind.unwrap_or_else(|| suite_for(None, file.as_deref()));
    let _ = open(app, &kind, file.as_deref());
}

#[tauri::command]
pub fn open_window(app: AppHandle, kind: String, file: Option<String>) -> Result<(), String> {
    open(&app, &kind, file.as_deref())
}
