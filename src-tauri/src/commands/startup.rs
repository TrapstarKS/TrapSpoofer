use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tauri::{AppHandle, Manager};

const PLUGIN_SYNC_DEADLINE: Duration = Duration::from_secs(6);

/// Argument the login item passes so the app starts straight into the tray.
pub const AUTOSTART_ARG: &str = "--autostart";
/// Marker left in the data folder when an update relaunch must bring the window back.
const SHOW_ON_NEXT_START: &str = "show-window-on-next-start";
static START_HIDDEN: AtomicBool = AtomicBool::new(false);

/// Called from setup: a login start stays in the tray, any other start shows the splash.
pub fn begin_startup(app: &AppHandle) {
    // Updates relaunch with the same arguments, so `--autostart` alone is not enough.
    let relaunch_visible = app
        .path()
        .app_data_dir()
        .is_ok_and(|dir| std::fs::remove_file(dir.join(SHOW_ON_NEXT_START)).is_ok());
    if std::env::args_os().any(|arg| arg == AUTOSTART_ARG) && !relaunch_visible {
        START_HIDDEN.store(true, Ordering::SeqCst);
        #[cfg(target_os = "macos")]
        let _ = app.set_dock_visibility(false);
    } else if let Some(splash) = app.get_webview_window("splashscreen") {
        let _ = splash.show();
    }
}

/// Ends a hidden start: the next main window opens visible and the Dock icon returns.
pub fn leave_hidden_start(app: &AppHandle) {
    let was_hidden = START_HIDDEN.swap(false, Ordering::SeqCst);
    #[cfg(target_os = "macos")]
    if was_hidden {
        let _ = app.set_dock_visibility(true);
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (app, was_hidden);
}

pub fn show_main_window(app: &AppHandle) {
    leave_hidden_start(app);
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.unminimize();
        let _ = win.show();
        let _ = win.set_focus();
    } else if let Some(splash) = app.get_webview_window("splashscreen") {
        // Still syncing the plugin; close_splashscreen opens main visible.
        let _ = splash.show();
    }
}

/// Turns "open with the computer" on or off and returns what the system reports afterwards.
#[tauri::command]
#[specta::specta]
pub fn set_autostart(app: AppHandle, enabled: bool) -> crate::error::Result<bool> {
    use tauri_plugin_autostart::ManagerExt;
    let failed = |e: tauri_plugin_autostart::Error| crate::error::AppError::Custom(e.to_string());

    let autostart = app.autolaunch();
    if enabled {
        autostart.enable().map_err(failed)?;
        #[cfg(target_os = "macos")]
        if let Err(error) = keep_relaunched_copy_alive(&app) {
            log::warn!("Could not adjust the login item: {error}");
        }
    } else {
        autostart.disable().map_err(failed)?;
    }
    autostart.is_enabled().map_err(failed)
}

/// When a login item exits, launchd kills everything it started, including the copy an
/// update has just relaunched, unless the agent opts out. The plugin cannot set that.
#[cfg(target_os = "macos")]
fn keep_relaunched_copy_alive(app: &AppHandle) -> crate::error::Result<()> {
    let agent = format!("Library/LaunchAgents/{}.plist", app.package_info().name);
    let path = app.path().home_dir()?.join(agent);
    let plist = std::fs::read_to_string(&path)?.replacen(
        "<key>RunAtLoad</key>",
        "<key>AbandonProcessGroup</key>\n    <true/>\n    <key>RunAtLoad</key>",
        1,
    );
    Ok(std::fs::write(path, plist)?)
}

/// Called before an update restarts the app, so a visible window comes back visible.
/// `keep: false` clears the marker again when the update fails and the app keeps running.
#[tauri::command]
#[specta::specta]
pub fn keep_window_on_relaunch(app: AppHandle, keep: bool) {
    let Ok(path) = app.path().app_data_dir().map(|dir| dir.join(SHOW_ON_NEXT_START)) else {
        return;
    };
    let visible =
        app.get_webview_window("main").is_some_and(|win| win.is_visible().unwrap_or(false));
    if keep && visible {
        let _ = std::fs::write(path, b"");
    } else {
        let _ = std::fs::remove_file(path);
    }
}

#[tauri::command]
#[specta::specta]
pub async fn close_splashscreen(app: AppHandle) {
    if app.get_webview_window("main").is_none() {
        match tauri::WebviewWindowBuilder::new(
            &app,
            "main",
            tauri::WebviewUrl::App("index.html".into()),
        )
        .title("TrapSpoofer")
        .inner_size(1100.0, 620.0)
        .resizable(true)
        .fullscreen(false)
        .decorations(false)
        .transparent(true)
        .center()
        .visible(!START_HIDDEN.load(Ordering::SeqCst))
        // The MCP server answers through this webview, so it must keep running while hidden.
        .background_throttling(tauri::utils::config::BackgroundThrottlingPolicy::Disabled)
        .build()
        {
            Ok(win) => {
                // Alt+I shows the window from JS; focus is the one place every path meets.
                let handle = app.clone();
                win.on_window_event(move |event| {
                    if let tauri::WindowEvent::Focused(true) = event {
                        leave_hidden_start(&handle);
                    }
                });
                // Read again: a tray click during the build clears the flag.
                if !START_HIDDEN.load(Ordering::SeqCst) {
                    let _ = win.show();
                }
            }
            Err(e) => {
                log::error!("Failed to create main window: {e}");

                if let Some(win) = app.get_webview_window("main") {
                    let _ = win.show();
                }
            }
        }
    }

    if let Some(splashscreen) = app.get_webview_window("splashscreen") {
        // Destroying the splash while it is still drawing its animation crashes WebKit on
        // macOS (null layer tree host). Hidden windows stop drawing, so hide it first.
        let _ = splashscreen.hide();
        tokio::time::sleep(Duration::from_secs(1)).await;
        let _ = splashscreen.close();
    }
}

// Roblox Studio only exists on Windows and macOS; elsewhere the list stays empty.
#[cfg(not(any(windows, target_os = "macos")))]
const fn roblox_plugins_dirs() -> Vec<PathBuf> {
    Vec::new()
}

#[cfg(any(windows, target_os = "macos"))]
fn roblox_plugins_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();

    #[cfg(target_os = "windows")]
    {
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            dirs.push(PathBuf::from(local).join("Roblox").join("Plugins"));
        }
        if let Ok(userprofile) = std::env::var("USERPROFILE") {
            dirs.push(PathBuf::from(userprofile).join("Documents").join("Roblox").join("Plugins"));
        }
    }

    #[cfg(target_os = "macos")]
    {
        if let Ok(home) = std::env::var("HOME") {
            dirs.push(PathBuf::from(home).join("Documents").join("Roblox").join("Plugins"));
        }
    }

    dirs
}

fn is_owned_plugin_file_name(file_name: &str) -> bool {
    if matches!(
        file_name,
        "TrapSpoofer.rbxmx" | ".TrapSpoofer.rbxmx.tmp" | ".TrapSpoofer.rbxmx.backup"
    ) {
        return true;
    }

    file_name
        .strip_prefix("TrapSpoofer (")
        .and_then(|rest| rest.strip_suffix(").rbxmx"))
        .is_some_and(|copy_number| {
            !copy_number.is_empty() && copy_number.chars().all(|ch| ch.is_ascii_digit())
        })
}

#[tauri::command]
#[specta::specta]
pub async fn sync_roblox_plugin(app: AppHandle) -> crate::error::Result<bool> {
    static SYNC_LOCK: OnceLock<Arc<tokio::sync::Mutex<()>>> = OnceLock::new();
    let sync_lock = Arc::clone(SYNC_LOCK.get_or_init(|| Arc::new(tokio::sync::Mutex::new(()))));
    run_bounded_sync(sync_lock, PLUGIN_SYNC_DEADLINE, move || sync_roblox_plugin_inner(app)).await
}

async fn run_bounded_sync<T, F, Fut>(
    sync_lock: Arc<tokio::sync::Mutex<()>>,
    deadline: Duration,
    operation: F,
) -> crate::error::Result<T>
where
    T: Send + 'static,
    F: FnOnce() -> Fut + Send + 'static,
    Fut: std::future::Future<Output = crate::error::Result<T>> + Send + 'static,
{
    let guard = sync_lock.try_lock_owned().map_err(|_| {
        crate::error::AppError::Custom(
            "Roblox plugin synchronization is already running. Wait for it to finish before retrying."
                .to_string(),
        )
    })?;
    let mut task = tokio::spawn(async move {
        let _guard = guard;
        operation().await
    });
    match tokio::time::timeout(deadline, &mut task).await {
        Ok(Ok(result)) => result,
        Ok(Err(error)) => Err(crate::error::AppError::Custom(format!(
            "Roblox plugin synchronization task failed: {error}"
        ))),
        Err(_) => Err(crate::error::AppError::Custom(
            "Roblox plugin synchronization is still running after the startup deadline. The app can continue starting; retry plugin installation after the current sync finishes."
                .to_string(),
        )),
    }
}

/// Whether the installed plugin file already holds exactly `expected`.
async fn installed_plugin_matches(installed: &Path, expected: &[u8]) -> bool {
    match tokio::fs::metadata(installed).await {
        Ok(metadata) if metadata.is_file() && metadata.len() == expected.len() as u64 => {}
        _ => return false,
    }
    tokio::fs::read(installed).await.is_ok_and(|bytes| bytes == expected)
}

/// Removes leftover staging files and numbered duplicates next to `keep`.
async fn remove_stale_plugin_copies(dest_dir: &Path, keep: &Path) {
    if let Ok(mut entries) = tokio::fs::read_dir(dest_dir).await {
        while let Ok(Some(entry)) = entries.next_entry().await {
            let path = entry.path();
            if path == keep {
                continue;
            }
            if let Some(file_name) = entry.file_name().to_str() {
                if is_owned_plugin_file_name(file_name) {
                    let _ = tokio::fs::remove_file(path).await;
                }
            }
        }
    }
}

async fn sync_roblox_plugin_inner(app: AppHandle) -> crate::error::Result<bool> {
    // The launch-time sync leaves an identical installed plugin untouched:
    // rewriting it slows startup on synced Documents folders and makes an open
    // Studio reload the plugin. Later syncs (the reinstall button) always write.
    static LAUNCH_SYNC_DONE: AtomicBool = AtomicBool::new(false);
    let keep_identical = !LAUNCH_SYNC_DONE.swap(true, Ordering::AcqRel);
    log::info!("Starting Roblox plugin sync...");

    let resource_path: Option<PathBuf> = {
        let mut candidates: Vec<PathBuf> = Vec::new();

        if let Ok(p) = app
            .path()
            .resolve("_up_/dist-plugin/TrapSpoofer.rbxmx", tauri::path::BaseDirectory::Resource)
        {
            candidates.push(p);
        }
        if let Ok(p) = app
            .path()
            .resolve("dist-plugin/TrapSpoofer.rbxmx", tauri::path::BaseDirectory::Resource)
        {
            candidates.push(p);
        }

        let local_candidates = [
            PathBuf::from("dist-plugin").join("TrapSpoofer.rbxmx"),
            PathBuf::from("tmp_clone").join("dist-plugin").join("TrapSpoofer.rbxmx"),
            PathBuf::from("../dist-plugin").join("TrapSpoofer.rbxmx"),
            PathBuf::from("../../dist-plugin").join("TrapSpoofer.rbxmx"),
        ];
        for c in local_candidates {
            candidates.push(c);
        }

        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                for depth in 0..5u32 {
                    let mut base = dir.to_path_buf();
                    for _ in 0..depth {
                        base.push("..");
                    }
                    let mut p_tmp = base.clone();
                    p_tmp.push("tmp_clone");
                    p_tmp.push("dist-plugin");
                    p_tmp.push("TrapSpoofer.rbxmx");
                    candidates.push(p_tmp);

                    let mut p_root = base.clone();
                    p_root.push("dist-plugin");
                    p_root.push("TrapSpoofer.rbxmx");
                    candidates.push(p_root);
                }
            }
        }

        candidates.into_iter().find(|p| p.exists())
    };

    let Some(resource_path) = resource_path else {
        log::warn!("Bundled plugin resource not found in any location");
        return Ok(false);
    };

    log::info!("Found plugin resource at {:?}", resource_path);

    let dest_dirs = roblox_plugins_dirs();
    if dest_dirs.is_empty() {
        log::warn!("Could not determine Roblox plugins directory for this OS.");
        return Ok(false);
    }

    let bundled_plugin =
        if keep_identical { tokio::fs::read(&resource_path).await.ok() } else { None };

    let mut any_copied = false;
    for dest_dir in dest_dirs {
        if !dest_dir.exists() {
            let _ = tokio::fs::create_dir_all(&dest_dir).await;
        }

        let dest_path = dest_dir.join("TrapSpoofer.rbxmx");
        if let Some(bundled) = bundled_plugin.as_deref() {
            if installed_plugin_matches(&dest_path, bundled).await {
                remove_stale_plugin_copies(&dest_dir, &dest_path).await;
                log::info!("Roblox plugin at {dest_path:?} is already up to date");
                any_copied = true;
                continue;
            }
        }
        let temp_path = dest_dir.join(".TrapSpoofer.rbxmx.tmp");
        let copied = match tokio::fs::copy(&resource_path, &temp_path).await {
            Ok(bytes) => bytes,
            Err(error) => {
                log::error!("Failed to stage Roblox plugin update in {:?}: {error}", dest_dir);
                continue;
            }
        };

        #[cfg(target_os = "windows")]
        let install_result = {
            let backup_path = dest_dir.join(".TrapSpoofer.rbxmx.backup");
            let _ = tokio::fs::remove_file(&backup_path).await;
            let had_previous = tokio::fs::try_exists(&dest_path).await.unwrap_or(false);

            if had_previous {
                if let Err(error) = tokio::fs::rename(&dest_path, &backup_path).await {
                    log::error!("Failed to stage existing Roblox plugin for replacement: {error}");
                    let _ = tokio::fs::remove_file(&temp_path).await;
                    continue;
                }
            }

            match tokio::fs::rename(&temp_path, &dest_path).await {
                Ok(()) => {
                    if had_previous {
                        let _ = tokio::fs::remove_file(&backup_path).await;
                    }
                    Ok(())
                }
                Err(error) => {
                    if had_previous {
                        if let Err(restore_error) =
                            tokio::fs::rename(&backup_path, &dest_path).await
                        {
                            log::error!(
                                "Failed to restore previous Roblox plugin after update error: {restore_error}"
                            );
                        }
                    }
                    Err(error)
                }
            }
        };

        #[cfg(not(target_os = "windows"))]
        let install_result = tokio::fs::rename(&temp_path, &dest_path).await;

        if let Err(error) = install_result {
            log::error!("Failed to install Roblox plugin at {:?}: {error}", dest_path);
            let _ = tokio::fs::remove_file(&temp_path).await;
            continue;
        }

        remove_stale_plugin_copies(&dest_dir, &dest_path).await;

        log::info!("Copied plugin ({} bytes) to {:?}", copied, dest_path);
        any_copied = true;
    }

    Ok(any_copied)
}

pub fn uninstall_roblox_plugin() {
    for dest_dir in roblox_plugins_dirs() {
        if let Ok(entries) = std::fs::read_dir(&dest_dir) {
            for entry in entries.flatten() {
                if let Some(file_name) = entry.file_name().to_str() {
                    if is_owned_plugin_file_name(file_name) {
                        let _ = std::fs::remove_file(entry.path());
                        log::info!("Auto-uninstalled plugin from {:?}", entry.path());
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        installed_plugin_matches, is_owned_plugin_file_name, remove_stale_plugin_copies,
        run_bounded_sync,
    };
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::sync::{oneshot, Mutex};

    #[tokio::test]
    async fn identical_installed_plugin_is_detected_and_stale_copies_are_removed() {
        let directory = tempfile::tempdir().expect("plugins directory");
        let installed = directory.path().join("TrapSpoofer.rbxmx");
        assert!(!installed_plugin_matches(&installed, b"<roblox/>").await);
        tokio::fs::write(&installed, b"<roblox/>").await.expect("installed plugin");
        assert!(installed_plugin_matches(&installed, b"<roblox/>").await);
        assert!(!installed_plugin_matches(&installed, b"<roblox />").await);
        assert!(!installed_plugin_matches(&installed, b"<roblox>").await);

        let duplicate = directory.path().join("TrapSpoofer (2).rbxmx");
        let unrelated = directory.path().join("Other.rbxmx");
        tokio::fs::write(&duplicate, b"old").await.expect("duplicate plugin");
        tokio::fs::write(&unrelated, b"keep").await.expect("unrelated plugin");
        remove_stale_plugin_copies(directory.path(), &installed).await;
        assert!(installed.exists());
        assert!(!duplicate.exists());
        assert!(unrelated.exists());
    }

    #[test]
    fn plugin_cleanup_only_matches_files_owned_by_the_app() {
        assert!(is_owned_plugin_file_name("TrapSpoofer.rbxmx"));
        assert!(is_owned_plugin_file_name("TrapSpoofer (2).rbxmx"));
        assert!(is_owned_plugin_file_name(".TrapSpoofer.rbxmx.tmp"));
        assert!(!is_owned_plugin_file_name("MyTrapSpooferNotes.rbxmx"));
        assert!(!is_owned_plugin_file_name("TrapSpoofer (backup).rbxmx"));
        assert!(!is_owned_plugin_file_name("TrapSpoofer-helper.lua"));
    }

    #[tokio::test]
    async fn timed_out_sync_keeps_lock_until_late_completion_then_allows_retry() {
        let lock = Arc::new(Mutex::new(()));
        let (release_tx, release_rx) = oneshot::channel::<()>();
        let first =
            run_bounded_sync(Arc::clone(&lock), Duration::from_millis(20), move || async move {
                let _ = release_rx.await;
                Ok::<_, crate::error::AppError>(true)
            })
            .await;
        assert!(first
            .expect_err("the first sync must return after its deadline")
            .to_string()
            .contains("still running after the startup deadline"));

        let busy = run_bounded_sync(Arc::clone(&lock), Duration::from_secs(1), || async {
            Ok::<_, crate::error::AppError>(true)
        })
        .await;
        assert!(busy
            .expect_err("a second sync must fail while the first operation is still running")
            .to_string()
            .contains("already running"));

        let _ = release_tx.send(());
        for _ in 0..50 {
            if let Ok(result) =
                run_bounded_sync(Arc::clone(&lock), Duration::from_secs(1), || async {
                    Ok::<_, crate::error::AppError>(true)
                })
                .await
            {
                assert!(result);
                return;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        panic!("sync lock was not released after the timed-out operation actually completed");
    }
}
