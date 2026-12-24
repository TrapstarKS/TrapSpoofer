#![allow(clippy::needless_pass_by_value)]
use super::{AppHandle, DialogExt, Manager};
use crate::commands::ipc::secrets::clear_profile_secrets;
use crate::commands::AnyValue;

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

#[tauri::command]
#[specta::specta]
pub fn window_minimize(app: AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.minimize();
    }
}

#[tauri::command]
#[specta::specta]
pub fn open_frontend_devtools(app: AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        #[cfg(debug_assertions)]
        win.open_devtools();
        #[cfg(not(debug_assertions))]
        {
            let _ = win.eval(
                "console.warn('[TrapSpoofer] DevTools are not available in this release build.')",
            );
        }
    }
}

#[tauri::command]
#[specta::specta]
pub fn window_close(app: AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.close();
    }
}

#[tauri::command]
#[specta::specta]
pub fn quit_app(app: AppHandle) {
    app.exit(0);
}

#[tauri::command]
#[specta::specta]
#[must_use]
pub fn get_app_version() -> String {
    APP_VERSION.to_string()
}

#[tauri::command]
#[specta::specta]
pub fn set_proxy_url(url: Option<String>) -> bool {
    crate::utils::set_explicit_proxy(url);
    true
}

#[tauri::command]
#[specta::specta]
#[must_use]
pub fn get_release_source() -> String {
    "TrapstarKS/TrapSpoofer".to_string()
}

#[tauri::command]
#[specta::specta]
#[must_use]
pub fn get_runtime_info() -> AnyValue {
    AnyValue(serde_json::json!({
        "appVersion": APP_VERSION,
        "platform": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "runtime": "tauri"
    }))
}

#[tauri::command]
#[specta::specta]
pub fn open_external(app: AppHandle, url: String) -> crate::error::Result<bool> {
    if let Ok(parsed) = reqwest::Url::parse(&url) {
        if parsed.scheme() == "http" || parsed.scheme() == "https" {
            use tauri_plugin_opener::OpenerExt;
            app.opener().open_url(url, None::<String>).map_err(|err| err.to_string())?;
            return Ok(true);
        }
    }
    Ok(false)
}

/// Show a file produced by the app (e.g. a spoofed .rbxl) in the OS file manager.
#[tauri::command]
#[specta::specta]
pub fn reveal_in_folder(path: String) -> crate::error::Result<bool> {
    let target = std::path::PathBuf::from(&path);
    if !target.exists() {
        return Ok(false);
    }
    tauri_plugin_opener::reveal_item_in_dir(&target).map_err(|err| err.to_string())?;
    Ok(true)
}

#[tauri::command]
#[specta::specta]
pub async fn select_folder(app: AppHandle) -> crate::error::Result<Option<String>> {
    let folder = tokio::task::spawn_blocking(move || app.dialog().file().blocking_pick_folder())
        .await
        .map_err(|err| err.to_string())?;
    folder
        .map(|path| {
            path.into_path()
                .map(|path| path.to_string_lossy().to_string())
                .map_err(|err| err.to_string().into())
        })
        .transpose()
}

#[tauri::command]
#[specta::specta]
pub async fn uninstall_app(app: AppHandle) -> crate::error::Result<bool> {
    clear_profile_secrets(app.clone(), None).await?;
    {
        use tauri_plugin_autostart::ManagerExt;
        // Fails when it was never enabled, which is fine here.
        let _ = app.autolaunch().disable();
    }
    let data_dir = app.path().app_data_dir()?;
    match tokio::fs::remove_dir_all(&data_dir).await {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(err.into()),
    }
    crate::commands::startup::uninstall_roblox_plugin();
    app.exit(0);
    Ok(true)
}

#[tauri::command]
#[specta::specta]
pub async fn clear_plugin_cache(app: AppHandle) -> crate::error::Result<bool> {
    crate::commands::spoofer::clear_asset_cache(app).await;
    Ok(true)
}
