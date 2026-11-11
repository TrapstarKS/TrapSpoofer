pub(crate) mod animation;
pub mod local_references;
pub(crate) mod mesh;
pub mod messages;
pub mod middleware;
mod owners;
pub mod scene_export;
pub mod server;
pub mod sessions;

use crate::commands::AnyValue;
use axum::{
    extract::{DefaultBodyLimit, State},
    http::{HeaderValue, Method},
    middleware as axum_middleware,
    routing::{get, post},
    Json, Router,
};
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tauri::AppHandle;
use tokio::sync::RwLock;
use tower_http::{
    cors::{AllowOrigin, CorsLayer},
    limit::RequestBodyLimitLayer,
};

use messages::plan_patches;
use middleware::require_json_for_post;
use server::{
    get_last_animations, get_last_images, get_last_meshes, get_last_script_refs, get_last_sounds,
    handle_animations_complete, handle_api_dump, handle_assets_animations, handle_assets_images,
    handle_assets_meshes, handle_assets_script_refs, handle_assets_sounds, handle_images_complete,
    handle_meshes_complete, handle_patch_progress, handle_patch_results, handle_poll,
    handle_poll_animations, handle_poll_images, handle_poll_replacements, handle_poll_sounds,
    handle_replace_ids, handle_scan_abort, handle_scan_complete, handle_scan_progress,
    handle_scan_records, handle_scan_start, handle_script_refs_complete, handle_set_batch_size,
    handle_sounds_complete, handle_studio_health, request_animations, request_images,
    request_meshes, request_script_refs, request_sounds, set_scan_options,
};

const PLUGIN_PORT_START: u16 = 14285;
const PLUGIN_PORT_END: u16 = 14289;

const PLUGIN_PORT_FALLBACK_END: u16 = 14320;
const STUDIO_PROTOCOL_VERSION: u8 = 4;
const MAX_STUDIO_RECORDS: usize = 2_000_000;
const MAX_SCRIPT_SOURCE_BYTES: usize = 8_000_000;

static ACTIVE_BRIDGE_PORT: OnceLock<RwLock<Option<u16>>> = OnceLock::new();
static BRIDGE_DATA: OnceLock<Arc<RwLock<AssetServerStateData>>> = OnceLock::new();

pub fn bridge_data() -> Option<Arc<RwLock<AssetServerStateData>>> {
    BRIDGE_DATA.get().cloned()
}

pub(crate) fn active_bridge_port() -> &'static RwLock<Option<u16>> {
    ACTIVE_BRIDGE_PORT.get_or_init(|| RwLock::new(None))
}

static PORT_DIAGNOSTIC: OnceLock<RwLock<Value>> = OnceLock::new();

fn port_diagnostic() -> &'static RwLock<Value> {
    PORT_DIAGNOSTIC.get_or_init(|| {
        RwLock::new(json!({
            "boundPort": null,
            "defaultsOccupied": [],
            "extended": false,
            "failed": false
        }))
    })
}

#[tauri::command]
#[specta::specta]
#[must_use]
pub async fn set_bridge_skip_owned_check(skip_owned: bool) -> bool {
    if let Some(data) = bridge_data() {
        data.write().await.skip_owned_check = skip_owned;
    }
    for (_, data) in sessions::registry().snapshots().await {
        data.write().await.skip_owned_check = skip_owned;
    }
    true
}

pub async fn queue_replace_mappings_internal(
    mappings: Vec<Value>,
    session_id: Option<&str>,
    operation_id: &str,
    animation_mode: &str,
) -> Result<String, String> {
    let (session_id, data) = sessions::registry().resolve(session_id, true).await?;
    if session_id == "legacy" {
        return Err("Update the Studio plugin before applying replacements.".into());
    }
    if mappings.is_empty() || mappings.len() > 5_000 {
        return Err("Select between 1 and 5000 valid replacements.".into());
    }
    if uuid::Uuid::parse_str(operation_id).is_err() {
        return Err("Invalid replacement operation ID.".into());
    }
    if !matches!(animation_mode, "animation" | "clip_replace" | "clip_parent" | "clip_parent_id") {
        return Err("Invalid animation replacement mode.".into());
    }
    let mut guard = data.write().await;
    if guard.completed_patch_id.as_deref() == Some(operation_id)
        || guard.pending_patch_id.as_deref() == Some(operation_id)
    {
        return Ok(session_id);
    }
    release_if_stale(&mut guard, &session_id);
    if guard.pending_patch_id.is_some()
        || guard.pending_mesh_apply.is_some()
        || guard.active_scene_export_id.is_some()
        || guard.active_scan_id.is_some()
        || guard.requested_scan_id.is_some()
    {
        return Err(
            "STUDIO_BUSY: The selected Studio window is busy. Wait for its current operation to finish or call cancel_studio_operation.".into(),
        );
    }
    let patches = plan_patches(&guard.studio_records, &mappings);
    if !guard.studio_records.is_empty() && patches.is_empty() {
        return Err(
            "No matching assets were found in this Studio window. Scan it again before applying."
                .into(),
        );
    }
    let patches = animation::annotate_patches(
        patches,
        &guard.studio_records,
        Some(operation_id),
        animation_mode,
    );
    guard.pending_patch_id = Some(operation_id.to_string());
    guard.pending_patch_since = Some(std::time::Instant::now());
    guard.patch_heartbeat = None;
    guard.patch_delivered = false;
    guard.patch_progress = Value::Null;
    guard.animation_mode = animation_mode.to_string();
    guard.stored_mappings = mappings;
    guard.stored_patches = patches;
    if guard.studio_records.is_empty() {
        guard.request_sounds = true;
        guard.requested_scan_id = Some(uuid::Uuid::new_v4().to_string());
        guard.scan_types = vec![
            "sounds".into(),
            "animations".into(),
            "images".into(),
            "meshes".into(),
            "scripts".into(),
        ];
        guard.scan_path = None;
        guard.scan_status =
            Some(json!({"scanning": true, "current_service": "Pending", "scanned": 0, "total": 0}));
    }
    guard.notify.notify_waiters();
    Ok(session_id)
}

use messages::AssetServerStateData;

/// A replacement that never got picked up by the plugin.
const PATCH_UNDELIVERED_LIMIT: Duration = Duration::from_secs(90);
/// A delivered replacement with no progress/heartbeat from the plugin.
const PATCH_STALL_LIMIT: Duration = Duration::from_secs(120);

static APP_HANDLE: OnceLock<AppHandle> = OnceLock::new();

fn stale_patch_reason(guard: &AssetServerStateData) -> Option<(&'static str, &'static str)> {
    guard.pending_patch_id.as_ref()?;
    if !sessions::connected(guard) {
        return Some(("STUDIO_TARGET_GONE", "The Studio plugin stopped responding"));
    }
    let last = guard.patch_heartbeat.or(guard.pending_patch_since)?;
    let scanning = guard.active_scan_id.is_some() || guard.requested_scan_id.is_some();
    if guard.patch_delivered && last.elapsed() > PATCH_STALL_LIMIT {
        return Some(("STUDIO_TIMEOUT", "Studio stopped reporting replacement progress"));
    }
    if !guard.patch_delivered && !scanning && last.elapsed() > PATCH_UNDELIVERED_LIMIT {
        return Some(("STUDIO_TIMEOUT", "Studio never picked up the replacement batch"));
    }
    None
}

/// Release the replacement lock, tell the app what was applied and ask the plugin to stop.
pub(crate) fn release_patch_lock(
    guard: &mut AssetServerStateData,
    session_id: &str,
    code: &str,
    message: &str,
) -> Option<Value> {
    let operation_id = guard.pending_patch_id.take()?;
    let progress = std::mem::take(&mut guard.patch_progress);
    let payload = json!({
        "sessionId": session_id, "operationId": operation_id, "error": message, "code": code,
        "released": true, "failedPatches": [], "failed": 0, "total": progress.get("total"),
        "succeeded": progress.get("current").cloned().unwrap_or(json!(0)),
    });
    if let Some(app) = APP_HANDLE.get() {
        let _ = tauri::Emitter::emit(app, "patch-results", &payload);
    }
    guard.completed_patch_id = Some(operation_id.clone());
    guard.cancel_operation_id = guard.patch_delivered.then_some(operation_id);
    guard.pending_patch_since = None;
    guard.patch_heartbeat = None;
    guard.patch_delivered = false;
    guard.stored_mappings.clear();
    guard.stored_patches.clear();
    guard.notify.notify_waiters();
    Some(payload)
}

pub(crate) fn release_if_stale(guard: &mut AssetServerStateData, session_id: &str) {
    if let Some((code, message)) = stale_patch_reason(guard) {
        log::warn!("Releasing stale Studio replacement lock for {session_id}: {message}");
        release_patch_lock(guard, session_id, code, message);
    }
}

async fn watchdog() {
    loop {
        tokio::time::sleep(Duration::from_secs(5)).await;
        for (id, data) in sessions::registry().snapshots().await {
            release_if_stale(&mut *data.write().await, &id);
        }
    }
}

/// Preview a replacement against the last scan without locking or changing Studio.
#[tauri::command]
#[specta::specta]
pub async fn preview_studio_replacements(
    mappings: std::collections::HashMap<String, String>,
    session_id: Option<String>,
    batch_size: Option<u32>,
) -> Result<AnyValue, String> {
    let (session_id, data) = sessions::registry().resolve(session_id.as_deref(), true).await?;
    let guard = data.read().await;
    if guard.studio_records.is_empty() {
        return Err("Scan this Studio window (scan_studio) before a dry run.".into());
    }
    let mappings: Vec<Value> =
        mappings.into_iter().map(|(from, to)| json!({"originalId": from, "newId": to})).collect();
    let mut preview = messages::preview_patches(
        &guard.studio_records,
        &mappings,
        batch_size.unwrap_or(40) as usize,
    );
    preview["sessionId"] = json!(session_id);
    preview["studioBusy"] = json!(
        guard.pending_patch_id.is_some()
            || guard.pending_mesh_apply.is_some()
            || guard.active_scene_export_id.is_some()
            || guard.active_scan_id.is_some()
            || guard.requested_scan_id.is_some()
    );
    Ok(AnyValue(preview))
}

/// Cancel whatever the Studio window is doing and release its busy lock.
#[tauri::command]
#[specta::specta]
pub async fn cancel_studio_operation(session_id: Option<String>) -> Result<AnyValue, String> {
    let (session_id, data) = sessions::registry().resolve(session_id.as_deref(), false).await?;
    let mut guard = data.write().await;
    let busy_for = guard.pending_patch_since.map(|since| since.elapsed().as_secs());
    let patch = release_patch_lock(&mut guard, &session_id, "CANCELLED", "Cancelled by request");
    let mesh = mesh::cancel_mesh_apply(&mut guard, "Cancelled by request");
    let scene = scene_export::cancel_active(&mut guard, "CANCELLED: Cancelled by request");
    let scan = guard.active_scan_id.take().or(guard.requested_scan_id.take());
    if scan.is_some() {
        let guard = &mut *guard;
        guard.requested_scan_id = None;
        guard.request_sounds = false;
        guard.scan_status = None;
        for store in [
            &mut guard.last_sounds,
            &mut guard.last_animations,
            &mut guard.last_images,
            &mut guard.last_meshes,
            &mut guard.last_script_refs,
        ] {
            store.scanning = false;
        }
    }
    guard.notify.notify_waiters();
    Ok(AnyValue(json!({
        "sessionId": session_id,
        "cancelled": patch.is_some() || mesh.is_some() || scan.is_some() || scene.is_some(),
        "replacement": patch, "sceneExportId": scene, "meshOperationId": mesh, "scanId": scan, "busyForSeconds": busy_for,
    })))
}

#[derive(Clone)]
pub struct AppState {
    pub data: Arc<RwLock<AssetServerStateData>>,
    pub bridge_port: u16,
    pub started_at: u128,
    pub app_handle: AppHandle,
    pub session_id: String,
    pub scan_id: Option<String>,
}

pub async fn start_server(app_handle: AppHandle) {
    let data = Arc::new(RwLock::new(AssetServerStateData::default()));
    let _ = BRIDGE_DATA.set(Arc::clone(&data));
    let _ = APP_HANDLE.set(app_handle.clone());
    tokio::spawn(watchdog());
    let Some((listener, addr, occupied_defaults)) = bind_available_listener().await else {
        log::error!(
            "Could not start plugin HTTP server: all ports {}-{} are occupied. \
             Close other TrapSpoofer instances or programs using these ports.",
            PLUGIN_PORT_START,
            PLUGIN_PORT_FALLBACK_END
        );
        *port_diagnostic().write().await = json!({
            "boundPort": null,
            "defaultsOccupied": [],
            "extended": false,
            "failed": true
        });
        return;
    };
    let bound_port = addr.port();
    let extended = bound_port > PLUGIN_PORT_END;
    let defaults_occupied = detect_occupied_ports(&occupied_defaults).await;
    if extended {
        let names: Vec<String> =
            defaults_occupied.iter().map(|o| format!("{}:{}", o.exe, o.port)).collect();
        log::warn!(
            "Plugin server moved past the default ports to {bound_port}: ports \
             14285-14289 occupied by [{}]. Set the Studio plugin's Daemon Port \
             Scan Range to 14285-{bound_port} so it can find the app.",
            names.join(", ")
        );
    }
    let occupied_value = serde_json::to_value(&defaults_occupied).unwrap_or(Value::Null);
    *port_diagnostic().write().await = json!({
        "boundPort": bound_port,
        "defaultsOccupied": occupied_value,
        "extended": extended,
        "failed": false
    });
    let state = AppState {
        data: Arc::clone(&data),
        bridge_port: bound_port,
        started_at: SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis(),
        app_handle: app_handle.clone(),
        session_id: String::new(),
        scan_id: None,
    };
    *active_bridge_port().write().await = Some(bound_port);

    let cors = CorsLayer::new()
        .allow_origin(AllowOrigin::predicate(
            |origin: &HeaderValue, _req_parts: &axum::http::request::Parts| {
                let bytes = origin.as_bytes();

                if bytes.is_empty() {
                    return true;
                }
                matches!(
                    origin.to_str().unwrap_or(""),
                    "http://localhost:5173"
                        | "http://127.0.0.1:5173"
                        | "http://localhost:3000"
                        | "http://127.0.0.1:3000"
                        | "tauri://localhost"
                        | "http://tauri.localhost"
                        | "https://tauri.localhost"
                )
            },
        ))
        .allow_methods([Method::GET, Method::POST, Method::OPTIONS])
        .allow_headers([
            axum::http::header::CONTENT_TYPE,
            axum::http::header::AUTHORIZATION,
            axum::http::HeaderName::from_static("x-trapspoofer-session"),
            axum::http::HeaderName::from_static("x-trapspoofer-scan"),
        ])
        .allow_private_network(true);

    let app = Router::new()
        .route(
            "/health",
            get(|State(state): State<AppState>| async move {
                let port = *active_bridge_port().read().await;
                Json(json!({
                    "app": "TrapSpoofer",
                    "port": port.unwrap_or(14285),
                    "startedAt": state.started_at,
                    "allowStudioPairing": true
                }))
            }),
        )
        .route("/studio-health", get(handle_studio_health))
        .route("/api-dump", get(handle_api_dump))
        .route("/scene-chunk", post(scene_export::handle_scene_chunk))
        .route("/scene-properties", post(scene_export::handle_scene_properties))
        .route("/poll", get(handle_poll))
        .route("/scan-start", post(handle_scan_start))
        .route("/scan-progress", post(handle_scan_progress))
        .route("/scan-records", post(handle_scan_records))
        .route("/scan-complete", post(handle_scan_complete))
        .route("/scan-abort", post(handle_scan_abort))
        .route("/poll-sounds", get(handle_poll_sounds))
        .route("/assets-sounds", post(handle_assets_sounds))
        .route("/sounds-complete", post(handle_sounds_complete))
        .route("/poll-animations", get(handle_poll_animations))
        .route("/assets-animations", post(handle_assets_animations))
        .route("/animations-complete", post(handle_animations_complete))
        .route("/poll-images", get(handle_poll_images))
        .route("/assets-images", post(handle_assets_images))
        .route("/images-complete", post(handle_images_complete))
        .route("/assets-meshes", post(handle_assets_meshes))
        .route("/meshes-complete", post(handle_meshes_complete))
        .route("/assets-script-refs", post(handle_assets_script_refs))
        .route("/script-refs-complete", post(handle_script_refs_complete))
        .route("/poll-replacements", get(handle_poll_replacements))
        .route("/patch-results", post(handle_patch_results))
        .route("/mesh-apply-result", post(mesh::handle_mesh_apply_result))
        .route("/replace-ids", post(handle_replace_ids))
        .route("/last-sounds", get(get_last_sounds))
        .route("/last-animations", get(get_last_animations))
        .route("/last-images", get(get_last_images))
        .route("/last-meshes", get(get_last_meshes))
        .route("/last-script-refs", get(get_last_script_refs))
        .route("/request-sounds", post(request_sounds))
        .route("/request-animations", post(request_animations))
        .route("/request-images", post(request_images))
        .route("/request-meshes", post(request_meshes))
        .route("/request-script-refs", post(request_script_refs))
        .route("/patch-progress", post(handle_patch_progress))
        .route("/batch-size", post(handle_set_batch_size))
        .route("/scan-options", post(set_scan_options))
        .route("/request-scan", post(server::request_scan))
        .layer(axum_middleware::from_fn(require_json_for_post))
        .layer(RequestBodyLimitLayer::new(64 * 1024 * 1024))
        .layer(DefaultBodyLimit::disable())
        .layer(cors)
        .with_state(state);

    tokio::spawn(async move {
        log::info!("Plugin HTTP server listening on {addr}");
        if let Err(err) = axum::serve(listener, app).await {
            log::error!("Plugin HTTP server stopped with an error on {addr}: {err}");
        }
        let mut active_port = active_bridge_port().write().await;
        if *active_port == Some(addr.port()) {
            *active_port = None;
        }
    });
}

#[tauri::command]
#[specta::specta]
#[must_use]
pub async fn get_plugin_bridge_port() -> Option<u16> {
    *active_bridge_port().read().await
}

#[derive(serde::Serialize, Clone)]
struct OccupiedPort {
    port: u16,
    exe: String,
}

async fn detect_occupied_ports(ports: &[u16]) -> Vec<OccupiedPort> {
    if ports.is_empty() {
        return Vec::new();
    }
    let ports = ports.to_vec();
    tokio::task::spawn_blocking(move || {
        let owners = port_owners(&ports);
        ports
            .iter()
            .map(|&p| {
                let exe = owners.get(&p).cloned().unwrap_or_else(|| "unknown".to_string());
                OccupiedPort { port: p, exe }
            })
            .collect::<Vec<_>>()
    })
    .await
    .unwrap_or_default()
}

#[cfg(windows)]
fn port_owners(ports: &[u16]) -> std::collections::HashMap<u16, String> {
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetExtendedTcpTable, MIB_TCPTABLE_OWNER_PID,
    };

    const AF_INET: u32 = 2;

    const TCP_TABLE_OWNER_PID_ALL: i32 = 5;

    let mut map = std::collections::HashMap::new();
    let mut size: u32 = 0;

    unsafe {
        GetExtendedTcpTable(
            std::ptr::null_mut(),
            &mut size,
            0,
            AF_INET,
            TCP_TABLE_OWNER_PID_ALL,
            0,
        );
    }
    if size == 0 {
        return map;
    }
    let mut buf: Vec<u8> = vec![0u8; size as usize];
    let ret = unsafe {
        GetExtendedTcpTable(
            buf.as_mut_ptr() as *mut std::ffi::c_void,
            &mut size,
            0,
            AF_INET,
            TCP_TABLE_OWNER_PID_ALL,
            0,
        )
    };
    if ret != 0 {
        return map;
    }
    let table = buf.as_ptr() as *const MIB_TCPTABLE_OWNER_PID;
    unsafe {
        let count = (*table).dwNumEntries as usize;
        let rows = std::slice::from_raw_parts((*table).table.as_ptr(), count);
        for row in rows {
            let addr = row.dwLocalAddr.to_ne_bytes();

            if addr != [127, 0, 0, 1] && addr != [0, 0, 0, 0] {
                continue;
            }
            let port = u16::from_be((row.dwLocalPort >> 16) as u16);
            if !ports.contains(&port) {
                continue;
            }
            let pid = row.dwOwningPid;
            map.entry(port).or_insert_with(|| process_image_name(pid));
        }
    }
    map
}

#[cfg(windows)]
fn process_image_name(pid: u32) -> String {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return "unknown".to_string();
        }
        let mut buf = [0u16; 260];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &mut len);
        CloseHandle(handle);
        if ok == 0 {
            return "unknown".to_string();
        }
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        path.rsplit(['\\', '/']).next().unwrap_or(&path).to_string()
    }
}

#[cfg(not(windows))]
fn port_owners(ports: &[u16]) -> std::collections::HashMap<u16, String> {
    use std::process::Command;
    let mut map = std::collections::HashMap::new();
    let (Some(&lo), Some(&hi)) = (ports.iter().min(), ports.iter().max()) else {
        return map;
    };

    let filter = format!("-iTCP:{lo}-{hi}");
    let Ok(out) = Command::new("lsof").args(["-nP", filter.as_str(), "-sTCP:LISTEN"]).output()
    else {
        return map;
    };
    let stdout = String::from_utf8_lossy(&out.stdout);
    for line in stdout.lines().skip(1) {
        let Some(cmd) = line.split_whitespace().next() else {
            continue;
        };
        if let Some(port) = extract_listen_port(line) {
            if ports.contains(&port) {
                map.entry(port).or_insert_with(|| cmd.to_string());
            }
        }
    }
    map
}

#[cfg(not(windows))]
fn extract_listen_port(line: &str) -> Option<u16> {
    let idx = line.find("(LISTEN)")?;
    let before = &line[..idx];
    let colon = before.rfind(':')?;
    let num: String = before[colon + 1..].chars().take_while(char::is_ascii_digit).collect();
    num.parse().ok()
}

async fn bind_available_listener() -> Option<(tokio::net::TcpListener, SocketAddr, Vec<u16>)> {
    let mut occupied_defaults: Vec<u16> = Vec::new();
    for port in PLUGIN_PORT_START..=PLUGIN_PORT_FALLBACK_END {
        let addr = SocketAddr::from(([127, 0, 0, 1], port));
        match tokio::net::TcpListener::bind(addr).await {
            Ok(listener) => return Some((listener, addr, occupied_defaults)),
            Err(_) => {
                if port <= PLUGIN_PORT_END {
                    occupied_defaults.push(port);
                }
            }
        }
    }
    None
}

#[tauri::command]
#[specta::specta]
#[must_use]
pub async fn get_port_diagnostic() -> AnyValue {
    let guard = port_diagnostic().read().await;
    AnyValue((*guard).clone())
}

#[tauri::command]
#[specta::specta]
#[must_use]
pub async fn get_studio_health_status(session_id: Option<String>) -> AnyValue {
    let session_snapshots = sessions::registry().snapshots().await;
    owners::refresh_missing_owners(&session_snapshots).await;
    let mut sessions_list = Vec::new();
    for (id, data) in session_snapshots {
        let guard = data.read().await;
        sessions_list.push(json!({
            "sessionId": id, "synced": sessions::connected(&guard),
            "studioPlaceId": guard.studio_place_id, "studioPlaceName": guard.studio_place_name,
            "studioCreatorType": guard.studio_creator_type, "studioCreatorId": guard.studio_creator_id,
            "scanStatus": guard.scan_status,
            "completedScanId": guard.completed_scan_id,
            "pendingPatchId": guard.pending_patch_id,
            "busyForSeconds": guard.pending_patch_since.map(|since| since.elapsed().as_secs()),
            "meshApplyPending": guard.pending_mesh_apply.is_some(),
            "sceneExportPending": guard.active_scene_export_id,
            "supportsSceneExport": guard.supports_scene_export,
        }));
    }
    sessions_list.sort_by(|a, b| a["sessionId"].as_str().cmp(&b["sessionId"].as_str()));
    let mut response = match sessions::registry().resolve(session_id.as_deref(), false).await {
        Ok((id, data)) => {
            let guard = data.read().await;
            json!({
                "sessionId": id, "synced": sessions::connected(&guard),
                "scanStatus": guard.scan_status, "studioPlaceId": guard.studio_place_id,
                "studioPlaceName": guard.studio_place_name, "completedScanId": guard.completed_scan_id,
                "studioCreatorType": guard.studio_creator_type, "studioCreatorId": guard.studio_creator_id,
                "activeScanId": guard.active_scan_id, "requestedScanId": guard.requested_scan_id,
                "sceneExportPending": guard.active_scene_export_id,
                "supportsSceneExport": guard.supports_scene_export,
                "pendingPatchId": guard.pending_patch_id,
                "busyForSeconds": guard.pending_patch_since.map(|since| since.elapsed().as_secs()),
                "patchProgress": guard.patch_progress,
                "pendingMeshOperationId": guard.pending_mesh_apply.as_ref().map(|pending| &pending.request.operation_id),
                "supportsMeshApply": guard.supports_mesh_apply,
            })
        }
        Err(error) => {
            json!({"synced": false, "scanStatus": null, "studioPlaceId": null, "studioPlaceName": null, "error": error})
        }
    };
    response["sessions"] = json!(sessions_list);
    response["protocolVersion"] = json!(STUDIO_PROTOCOL_VERSION);
    AnyValue(response)
}

#[tauri::command]
#[specta::specta]
pub async fn get_studio_asset_snapshots(session_id: Option<String>) -> Result<AnyValue, String> {
    let (session_id, data) = sessions::registry().resolve(session_id.as_deref(), true).await?;
    let guard = data.read().await;
    Ok(AnyValue(json!({
        "sessionId": session_id, "scanId": guard.completed_scan_id,
        "anims": guard.last_animations,
        "sounds": guard.last_sounds,
        "images": guard.last_images,
        "meshes": guard.last_meshes,
        "scriptRefs": guard.last_script_refs
    })))
}

pub async fn set_batch_size(size: u32) {
    if let Some(data) = bridge_data() {
        data.write().await.batch_size = Some(size.clamp(1, 1_000));
    }
    for (_, data) in sessions::registry().snapshots().await {
        data.write().await.batch_size = Some(size.clamp(1, 1_000));
    }
}

#[cfg(test)]
mod watchdog_tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn stale_locks_are_released_with_a_clear_code() {
        let mut data = AssetServerStateData {
            pending_patch_id: Some("op".into()),
            last_plugin_poll_time: Some(Instant::now()),
            pending_patch_since: Some(Instant::now()),
            ..Default::default()
        };
        assert!(stale_patch_reason(&data).is_none());
        data.patch_delivered = true;
        data.patch_heartbeat =
            Instant::now().checked_sub(PATCH_STALL_LIMIT + Duration::from_secs(1));
        assert_eq!(stale_patch_reason(&data).map(|(code, _)| code), Some("STUDIO_TIMEOUT"));
        data.last_plugin_poll_time = None;
        assert_eq!(stale_patch_reason(&data).map(|(code, _)| code), Some("STUDIO_TARGET_GONE"));
        data.patch_progress = json!({"current": 7, "total": 9});
        let released =
            release_patch_lock(&mut data, "s", "STUDIO_TIMEOUT", "stalled").expect("released");
        assert_eq!(released["succeeded"], 7);
        assert!(data.pending_patch_id.is_none());
        assert_eq!(data.cancel_operation_id.as_deref(), Some("op"));
        assert!(release_patch_lock(&mut data, "s", "X", "again").is_none());
    }
}
