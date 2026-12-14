use super::sessions::StudioSession;
use axum::extract::{Json, Query};
use serde::Deserialize;
use serde_json::Value;
use std::time::{Duration, Instant};
use tauri::Emitter;

use super::messages::{
    analyze_records, count_keyframe_warnings, plan_patches, AssetStore, StudioRecord,
};
use super::STUDIO_PROTOCOL_VERSION;

#[derive(Deserialize, Default)]
pub struct PollQuery {
    pub place_id: Option<String>,
    pub place_name: Option<String>,
    pub creator_type: Option<String>,
    pub creator_id: Option<String>,
    pub mesh_apply: Option<bool>,
    pub scene_export: Option<bool>,
}

fn update_poll_identity(guard: &mut super::messages::AssetServerStateData, query: &PollQuery) {
    guard.supports_mesh_apply = query.mesh_apply == Some(true);
    guard.supports_scene_export = query.scene_export == Some(true);
    if let Some(name) = query.place_name.as_deref().filter(|name| !name.trim().is_empty()) {
        guard.studio_place_name = Some(name.to_string());
    }
    let place_id = query
        .place_id
        .as_deref()
        .filter(|id| !id.is_empty() && *id != "0" && id.bytes().all(|byte| byte.is_ascii_digit()))
        .map(str::to_string);
    if guard.studio_place_id != place_id {
        guard.studio_creator_type = None;
        guard.studio_creator_id = None;
        guard.studio_creator_resolved_at = None;
    }
    guard.studio_place_id = place_id;
    if query.creator_type.is_some() || query.creator_id.is_some() {
        guard.studio_creator_type = query
            .creator_type
            .as_deref()
            .filter(|kind| matches!(*kind, "User" | "Group"))
            .map(str::to_string);
        guard.studio_creator_id = query
            .creator_id
            .as_deref()
            .filter(|id| {
                !id.is_empty() && *id != "0" && id.bytes().all(|byte| byte.is_ascii_digit())
            })
            .map(str::to_string);
        guard.studio_creator_resolved_at = None;
    }
}

/// Moves each record out of the request body instead of cloning it (a chunk
/// carries up to 500 KB, and script sources up to 8 MB each). Records that do
/// not parse are skipped one by one.
fn take_scan_records(payload: &mut Value) -> Option<Vec<StudioRecord>> {
    let records = payload.get_mut("records").and_then(Value::as_array_mut)?;
    let mut parsed_records = Vec::with_capacity(records.len());
    for record in records.iter_mut() {
        if let Ok(parsed) = serde_json::from_value::<StudioRecord>(record.take()) {
            if parsed.property != "Source" || parsed.value.len() <= super::MAX_SCRIPT_SOURCE_BYTES {
                parsed_records.push(parsed);
            }
        }
    }
    Some(parsed_records)
}

/// Long-poll pacing shared by the plugin poll endpoints.
const POLL_TIMEOUT: Duration = Duration::from_secs(8);
const POLL_HEARTBEAT: Duration = Duration::from_secs(5);

pub async fn handle_studio_health(StudioSession(state): StudioSession) -> Json<Value> {
    let guard = state.data.read().await;

    let synced =
        guard.last_plugin_poll_time.is_some_and(|poll| poll.elapsed() < Duration::from_secs(30));
    Json(serde_json::json!({
        "synced": synced,
        "protocolVersion": STUDIO_PROTOCOL_VERSION,
        "scanStatus": guard.scan_status,
        "studioPlaceId": guard.studio_place_id,
        "studioPlaceName": guard.studio_place_name,
        "studioCreatorType": guard.studio_creator_type,
        "studioCreatorId": guard.studio_creator_id,
        "batchSize": guard.batch_size
    }))
}

pub async fn handle_scan_start(
    StudioSession(state): StudioSession,
    Json(payload): Json<Value>,
) -> Json<Value> {
    let mut guard = state.data.write().await;
    if guard.active_scan_id == state.scan_id && state.scan_id.is_some() {
        return Json(serde_json::json!({"success": true}));
    }
    if guard.active_scan_id.is_some()
        || guard.pending_mesh_apply.is_some()
        || guard.active_scene_export_id.is_some()
        || (guard.requested_scan_id.is_some() && guard.requested_scan_id != state.scan_id)
        || (state.scan_id.is_some() && guard.completed_scan_id == state.scan_id)
    {
        return Json(serde_json::json!({"success": false, "error": "A different scan is active"}));
    }
    guard.active_scan_id = state.scan_id.clone();
    guard.requested_scan_id = None;
    guard.last_plugin_poll_time = Some(Instant::now());
    guard.pending_studio_records = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let incoming_place_id = payload
        .get("placeId")
        .and_then(|value| {
            value
                .as_u64()
                .map(|id| id.to_string())
                .or_else(|| value.as_str().map(std::string::ToString::to_string))
        })
        .filter(|id| id != "0" && id.chars().all(|character| character.is_ascii_digit()));
    if guard.studio_place_id != incoming_place_id {
        guard.studio_creator_type = None;
        guard.studio_creator_id = None;
        guard.studio_creator_resolved_at = None;
    }
    guard.studio_place_id = incoming_place_id;
    let incoming_place_name = payload
        .get("placeName")
        .and_then(|value| value.as_str().map(std::string::ToString::to_string))
        .filter(|name| !name.trim().is_empty());
    if incoming_place_name.is_some() {
        guard.studio_place_name = incoming_place_name;
    }
    guard.last_sounds = AssetStore { scanning: true, ..Default::default() };
    guard.last_animations = AssetStore { scanning: true, ..Default::default() };
    guard.last_images = AssetStore { scanning: true, ..Default::default() };
    guard.last_meshes = AssetStore { scanning: true, ..Default::default() };
    guard.last_script_refs = AssetStore { scanning: true, ..Default::default() };
    guard.scan_records_truncated = false;
    guard.scan_status = Some(serde_json::json!({
        "scanning": true,
        "current_service": "Spoofing...",
        "scanned": 0,
        "total": 0
    }));
    Json(serde_json::json!({"success": true}))
}

pub async fn handle_scan_progress(
    StudioSession(state): StudioSession,
    Json(mut payload): Json<Value>,
) -> Json<Value> {
    let mut guard = state.data.write().await;
    if guard.active_scan_id != state.scan_id || guard.completing_scan {
        return Json(serde_json::json!({"success": false, "error": "Stale scan"}));
    }
    guard.last_plugin_poll_time = Some(Instant::now());
    if let Some(obj) = payload.as_object_mut() {
        obj.insert("scanning".to_string(), Value::Bool(true));
    }
    guard.scan_status = Some(payload);
    Json(serde_json::json!({"success": true}))
}

pub async fn handle_scan_records(
    StudioSession(state): StudioSession,
    Json(mut payload): Json<Value>,
) -> Json<Value> {
    let Some(mut parsed_records) = take_scan_records(&mut payload) else {
        return Json(serde_json::json!({"success": true}));
    };
    drop(payload);

    let mut guard = state.data.write().await;
    if guard.active_scan_id != state.scan_id || guard.completing_scan {
        return Json(serde_json::json!({"success": false, "error": "Stale scan"}));
    }
    guard.last_plugin_poll_time = Some(Instant::now());

    let mut truncated = false;
    {
        let mut pending =
            guard.pending_studio_records.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let current_len = pending.len();
        if current_len < super::MAX_STUDIO_RECORDS {
            let available = super::MAX_STUDIO_RECORDS - current_len;
            if parsed_records.len() > available {
                parsed_records.truncate(available);
                truncated = true;
            }
            pending.extend(parsed_records);
        } else {
            truncated = true;
        }
    }

    if truncated {
        guard.scan_records_truncated = true;
    }
    Json(serde_json::json!({"success": true}))
}

pub async fn handle_scan_complete(StudioSession(state): StudioSession) -> Json<Value> {
    let (records, mappings, operation_id, animation_mode) = {
        let mut guard = state.data.write().await;
        if state.scan_id.is_some() && guard.completed_scan_id == state.scan_id {
            return Json(serde_json::json!({"success": true}));
        }
        if guard.active_scan_id != state.scan_id {
            return Json(serde_json::json!({"success": false, "error": "Stale scan"}));
        }
        if guard.completing_scan {
            return Json(serde_json::json!({"success": true, "pending": true}));
        }
        guard.completing_scan = true;
        guard.last_plugin_poll_time = Some(Instant::now());
        let extracted_records = std::mem::take(
            &mut *guard
                .pending_studio_records
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        guard.studio_records = std::sync::Arc::new(extracted_records);
        (
            std::sync::Arc::clone(&guard.studio_records),
            guard.stored_mappings.clone(),
            guard.pending_patch_id.clone(),
            guard.animation_mode.clone(),
        )
    };
    let record_count = records.len();
    let mapping_count = mappings.len();

    let records_for_analysis = std::sync::Arc::clone(&records);
    let analysis_task = tokio::task::spawn_blocking(move || analyze_records(&records_for_analysis));
    let patch_task = if mappings.is_empty() {
        None
    } else {
        let records_for_patches = std::sync::Arc::clone(&records);
        let plan_mappings = mappings.clone();
        Some(tokio::task::spawn_blocking(move || {
            plan_patches(&records_for_patches, &plan_mappings)
        }))
    };

    let stores = analysis_task.await.unwrap_or_else(|e| {
        log::error!("Failed to analyze records: {}", e);
        (
            AssetStore::completed(),
            AssetStore::completed(),
            AssetStore::completed(),
            AssetStore::completed(),
            AssetStore::completed(),
        )
    });

    let patches = if let Some(task) = patch_task {
        task.await.unwrap_or_else(|e| {
            log::error!("Failed to plan patches after scan: {}", e);
            Vec::new()
        })
    } else {
        Vec::new()
    };

    let patches = super::animation::annotate_patches(
        patches,
        &records,
        operation_id.as_deref(),
        &animation_mode,
    );
    let patch_count = patches.len();
    log::info!(
        "handle_scan_complete: records={record_count} mappings={mapping_count} patches={patch_count}"
    );
    let _ = state.app_handle.emit(
        "spoofer-log",
        serde_json::json!({
            "level": "info",
            "message": format!(
                "Studio scan finished: {record_count} records collected, {mapping_count} pending mappings, {patch_count} patches planned."
            ),
        }),
    );
    if mapping_count > 0 && patch_count == 0 && record_count > 0 {
        let _ = state.app_handle.emit(
            "spoofer-log",
            serde_json::json!({
                "level": "warn",
                "message": format!(
                    "{mapping_count} spoofed mapping(s) had no matching records in the Studio scan -- nothing to replace. The scanned instances don't reference the old asset ids, so either the assets are loaded dynamically from scripts, or the scan didn't reach the container that holds them."
                ),
            }),
        );
    }

    let mut guard = state.data.write().await;
    if guard.active_scan_id != state.scan_id {
        return Json(serde_json::json!({"success": false, "error": "Stale scan"}));
    }
    guard.completing_scan = false;
    guard.completed_scan_id = state.scan_id.clone();
    guard.active_scan_id = None;
    (
        guard.last_animations,
        guard.last_sounds,
        guard.last_images,
        guard.last_meshes,
        guard.last_script_refs,
    ) = stores;
    guard.scan_status = None;
    if !mappings.is_empty() {
        if patches.is_empty() {
            let _ = state.app_handle.emit(
                "patch-results",
                serde_json::json!({
                    "sessionId": state.session_id,
                    "operationId": guard.pending_patch_id,
                    "error": "No matching assets were found in the selected Studio window. Scan it again before applying.",
                    "failedPatches": [],
                    "succeeded": 0,
                    "failed": 0,
                    "total": 0
                }),
            );
            guard.completed_patch_id = guard.pending_patch_id.take();
            guard.stored_mappings.clear();
            guard.stored_patches.clear();
        } else {
            guard.stored_patches = patches;
            guard.notify.notify_waiters();
        }
    }
    let kf_warnings = count_keyframe_warnings(&guard.last_script_refs);
    guard.keyframe_warning_count = kf_warnings;
    Json(serde_json::json!({
        "ok": true,
        "recordsTruncated": guard.scan_records_truncated,
        "keyframeWarningCount": kf_warnings,
        "totals": {
            "animations": guard.last_animations.assets.len(),
            "sounds": guard.last_sounds.assets.len(),
            "images": guard.last_images.assets.len(),
            "meshes": guard.last_meshes.assets.len(),
            "scriptRefs": guard.last_script_refs.assets.len()
        }
    }))
}

pub async fn handle_scan_abort(StudioSession(state): StudioSession) -> Json<Value> {
    let mut guard = state.data.write().await;
    if guard.active_scan_id != state.scan_id {
        return Json(serde_json::json!({"success": false, "error": "Stale scan"}));
    }
    guard.completing_scan = false;
    guard.active_scan_id = None;
    guard.requested_scan_id = None;
    guard.scan_status = None;
    guard.pending_studio_records = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    guard.last_sounds.scanning = false;
    guard.last_animations.scanning = false;
    guard.last_images.scanning = false;
    guard.last_meshes.scanning = false;
    guard.last_script_refs.scanning = false;

    if !guard.stored_mappings.is_empty() {
        let _ = state.app_handle.emit(
            "patch-results",
            serde_json::json!({
                "sessionId": state.session_id,
                "operationId": guard.pending_patch_id,
                "error": "The Studio scan was aborted",
                "failedPatches": [],
                "succeeded": 0,
                "failed": 0,
                "total": 0
            }),
        );
        guard.completed_patch_id = guard.pending_patch_id.take();
        guard.stored_mappings.clear();
        guard.stored_patches.clear();
    }

    Json(serde_json::json!({"success": true}))
}

pub async fn handle_poll(
    StudioSession(state): StudioSession,
    Query(query): Query<PollQuery>,
) -> Json<Value> {
    let start = Instant::now();
    let notify = std::sync::Arc::clone(&state.data.read().await.notify);

    loop {
        // Registered before the state check so a command queued between the
        // check and the wait still wakes this poll immediately.
        let mut notified = std::pin::pin!(notify.notified());
        notified.as_mut().enable();
        {
            let mut guard = state.data.write().await;
            guard.last_plugin_poll_time = Some(Instant::now());
            update_poll_identity(&mut guard, &query);
            if let Some(request) = super::scene_export::poll_request(&mut guard) {
                return Json(request);
            }
            if let Some(pending) = guard.pending_mesh_apply.as_mut() {
                if !pending.delivered {
                    pending.delivered = true;
                    return Json(serde_json::json!({ "meshApply": pending.request }));
                }
            }
            let request_assets = guard.request_sounds
                || guard.request_animations
                || guard.request_images
                || guard.request_meshes
                || guard.request_script_refs;
            if request_assets {
                guard.request_sounds = false;
                guard.request_animations = false;
                guard.request_images = false;
                guard.request_meshes = false;
                guard.request_script_refs = false;
                let scan_types = guard.scan_types.clone();
                let scan_path = guard.scan_path.take();
                let batch_size = guard.batch_size;
                return Json(serde_json::json!({
                    "requestAssets": true,
                    "scanId": guard.requested_scan_id,
                    "scanTypes": scan_types,
                    "scanPath": scan_path,
                    "batchSize": batch_size,
                }));
            }
        }
        if start.elapsed() > POLL_TIMEOUT {
            let batch_size = state.data.read().await.batch_size;
            return Json(serde_json::json!({ "requestAssets": false, "batchSize": batch_size }));
        }

        let remaining = POLL_TIMEOUT.saturating_sub(start.elapsed());
        let _ = tokio::time::timeout(remaining.min(POLL_HEARTBEAT), notified).await;
    }
}

#[derive(Deserialize, Default)]
pub struct ReplacementPollQuery {
    /// `hold=1` (sent by current plugins): keep the poll open while mappings wait
    /// for their scan instead of echoing them back on every poll.
    pub hold: Option<String>,
}

impl ReplacementPollQuery {
    fn holds_for_patches(&self) -> bool {
        matches!(self.hold.as_deref(), Some("1" | "true"))
    }
}

pub async fn handle_poll_replacements(
    StudioSession(state): StudioSession,
    Query(query): Query<ReplacementPollQuery>,
) -> Json<Value> {
    let hold_for_patches = query.holds_for_patches();
    let start = Instant::now();
    let notify = std::sync::Arc::clone(&state.data.read().await.notify);

    loop {
        let mut notified = std::pin::pin!(notify.notified());
        notified.as_mut().enable();
        {
            let mut guard = state.data.write().await;
            guard.last_plugin_poll_time = Some(Instant::now());
            let has_mappings = !guard.stored_mappings.is_empty();
            let has_patches = !guard.stored_patches.is_empty();
            let batch_size = guard.batch_size;
            let cancel = guard.cancel_operation_id.take();

            if has_patches {
                let mappings = std::mem::take(&mut guard.stored_mappings);
                let patches = std::mem::take(&mut guard.stored_patches);
                guard.patch_delivered = true;
                guard.patch_heartbeat = Some(Instant::now());
                return Json(serde_json::json!({
                    "mappings": mappings,
                    "patches": patches,
                    "batchSize": batch_size,
                    "cancelOperationId": cancel
                }));
            } else if has_mappings && !hold_for_patches {
                let mappings = guard.stored_mappings.clone();
                return Json(serde_json::json!({
                    "mappings": mappings,
                    "patches": [],
                    "batchSize": batch_size,
                    "cancelOperationId": cancel
                }));
            } else if cancel.is_some() || start.elapsed() > POLL_TIMEOUT {
                return Json(serde_json::json!({
                    "mappings": [],
                    "patches": [],
                    "batchSize": batch_size,
                    "cancelOperationId": cancel
                }));
            }
        }
        let remaining = POLL_TIMEOUT.saturating_sub(start.elapsed());
        let _ = tokio::time::timeout(remaining.min(POLL_HEARTBEAT), notified).await;
    }
}

pub async fn handle_patch_progress(
    StudioSession(state): StudioSession,
    Json(mut payload): Json<Value>,
) -> Json<Value> {
    let mut guard = state.data.write().await;
    if payload.get("operationId").and_then(Value::as_str) != guard.pending_patch_id.as_deref()
        || guard.pending_patch_id.is_none()
    {
        return Json(serde_json::json!({"success": false, "error": "Stale replacement operation"}));
    }
    guard.patch_delivered = true;
    guard.patch_heartbeat = Some(Instant::now());
    guard.patch_progress =
        serde_json::json!({"current": payload.get("current"), "total": payload.get("total")});
    if payload.get("heartbeat").and_then(Value::as_bool) == Some(true) {
        return Json(serde_json::json!({"success": true}));
    }
    payload["sessionId"] = serde_json::json!(state.session_id);
    let _ = state.app_handle.emit("patch-progress", &payload);
    Json(serde_json::json!({"success": true}))
}

pub async fn handle_set_batch_size(
    StudioSession(state): StudioSession,
    Json(body): Json<Value>,
) -> Json<Value> {
    let size = body.get("batchSize").and_then(Value::as_u64).unwrap_or(50).clamp(1, 1_000);
    state.data.write().await.batch_size = Some(size as u32);
    Json(serde_json::json!({"success": true}))
}

pub async fn handle_replace_ids(
    StudioSession(state): StudioSession,
    Json(payload): Json<Value>,
) -> Json<Value> {
    let mappings = payload.get("mappings").and_then(Value::as_array).cloned().unwrap_or_default();
    let operation_id = payload.get("operationId").and_then(Value::as_str).unwrap_or_default();
    match super::queue_replace_mappings_internal(
        mappings,
        Some(&state.session_id),
        operation_id,
        payload.get("animationMode").and_then(Value::as_str).unwrap_or("animation"),
    )
    .await
    {
        Ok(_) => Json(serde_json::json!({"success": true, "operationId": operation_id})),
        Err(error) => Json(serde_json::json!({"success": false, "error": error})),
    }
}

pub async fn handle_patch_results(
    StudioSession(state): StudioSession,
    Json(mut payload): Json<Value>,
) -> Json<Value> {
    let mut guard = state.data.write().await;
    let operation_id = payload.get("operationId").and_then(Value::as_str);
    if operation_id.is_some() && operation_id == guard.completed_patch_id.as_deref() {
        return Json(serde_json::json!({"success": true}));
    }
    if operation_id.is_none() || operation_id != guard.pending_patch_id.as_deref() {
        return Json(serde_json::json!({"success": false, "error": "Stale replacement operation"}));
    }
    payload["sessionId"] = serde_json::json!(state.session_id);
    guard.completed_patch_id = guard.pending_patch_id.take();
    guard.pending_patch_since = None;
    guard.patch_heartbeat = None;
    guard.patch_delivered = false;
    guard.patch_progress = Value::Null;
    let _ = state.app_handle.emit("patch-results", &payload);
    Json(serde_json::json!({"success": true}))
}

pub async fn request_scan(
    StudioSession(state): StudioSession,
    Json(payload): Json<Value>,
) -> Json<Value> {
    let mut guard = state.data.write().await;
    if state.session_id == "legacy" {
        return Json(
            serde_json::json!({"success": false, "error": "Update the Studio plugin to select windows and scan safely."}),
        );
    }
    super::release_if_stale(&mut guard, &state.session_id);
    if guard.active_scan_id.is_some()
        || guard.requested_scan_id.is_some()
        || guard.pending_patch_id.is_some()
        || guard.pending_mesh_apply.is_some()
        || guard.active_scene_export_id.is_some()
    {
        return Json(
            serde_json::json!({"success": false, "error": "STUDIO_BUSY: The selected Studio window is busy."}),
        );
    }
    let scan_id = uuid::Uuid::new_v4().to_string();
    guard.requested_scan_id = Some(scan_id.clone());
    guard.scan_types = payload
        .get("scanTypes")
        .and_then(Value::as_array)
        .map(|types| types.iter().filter_map(Value::as_str).map(str::to_string).collect())
        .unwrap_or_else(|| {
            vec![
                "sounds".into(),
                "animations".into(),
                "images".into(),
                "meshes".into(),
                "scripts".into(),
            ]
        });
    guard.scan_path = payload
        .get("scanPath")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    guard.request_sounds = true;
    guard.scan_status = Some(
        serde_json::json!({"scanning": true, "current_service": "Pending", "scanned": 0, "total": 0}),
    );
    guard.notify.notify_waiters();
    Json(serde_json::json!({"success": true, "scanId": scan_id, "sessionId": state.session_id}))
}

fn clear_stale(store: &mut AssetStore) {
    let stale_incomplete = store.timestamp.is_some_and(|t| {
        !store.scanning && !store.complete && t.elapsed() > Duration::from_secs(60)
    });
    let stale_complete =
        store.timestamp.is_some_and(|t| store.complete && t.elapsed() > Duration::from_secs(600));
    if stale_incomplete || stale_complete {
        store.assets.clear();
        store.complete = false;
        store.timestamp = None;
    }
}

fn snapshot(store: &mut AssetStore) -> AssetStore {
    clear_stale(store);
    store.clone()
}

macro_rules! snapshot_handler {
    ($name:ident, $field:ident) => {
        pub async fn $name(StudioSession(state): StudioSession) -> Json<AssetStore> {
            Json(snapshot(&mut state.data.write().await.$field))
        }
    };
}

snapshot_handler!(get_last_sounds, last_sounds);
snapshot_handler!(get_last_animations, last_animations);
snapshot_handler!(get_last_images, last_images);
snapshot_handler!(get_last_meshes, last_meshes);
snapshot_handler!(get_last_script_refs, last_script_refs);

macro_rules! request_handler {
    ($name:ident, $flag:ident, $store:ident) => {
        pub async fn $name(StudioSession(state): StudioSession) -> Json<Value> {
            let mut guard = state.data.write().await;
            guard.$flag = true;
            if !guard.$store.scanning {
                guard.$store = AssetStore::default();
            }
            if guard.scan_status.is_none() {
                guard.scan_status = Some(serde_json::json!({
                    "scanning": true,
                    "current_service": "Pending...",
                    "scanned": 0,
                    "total": 0
                }));
            }
            guard.notify.notify_waiters();
            Json(serde_json::json!({"success": true}))
        }
    };
}

request_handler!(request_sounds, request_sounds, last_sounds);
request_handler!(request_animations, request_animations, last_animations);
request_handler!(request_images, request_images, last_images);
request_handler!(request_meshes, request_meshes, last_meshes);
request_handler!(request_script_refs, request_script_refs, last_script_refs);

pub async fn set_scan_options(
    StudioSession(state): StudioSession,
    Json(body): Json<Value>,
) -> Json<Value> {
    let mut guard = state.data.write().await;
    if let Some(types) = body.get("scanTypes").and_then(|v| v.as_array()) {
        guard.scan_types = types.iter().filter_map(|v| v.as_str().map(String::from)).collect();
    }
    if let Some(path) = body.get("scanPath").and_then(|v| v.as_str()) {
        guard.scan_path = if path.trim().is_empty() { None } else { Some(path.trim().to_string()) };
    }
    Json(serde_json::json!({"success": true}))
}

async fn legacy_poll(StudioSession(state): StudioSession, kind: &'static str) -> Json<Value> {
    let start = Instant::now();
    let notify = std::sync::Arc::clone(&state.data.read().await.notify);

    loop {
        let mut notified = std::pin::pin!(notify.notified());
        notified.as_mut().enable();
        {
            let mut guard = state.data.write().await;
            guard.last_plugin_poll_time = Some(Instant::now());
            let request_assets = match kind {
                "sounds" => std::mem::take(&mut guard.request_sounds),
                "animations" => std::mem::take(&mut guard.request_animations),
                "images" => std::mem::take(&mut guard.request_images),
                _ => false,
            };
            if request_assets {
                return Json(
                    serde_json::json!({ "requestAssets": request_assets, "skipOwnedCheck": guard.skip_owned_check }),
                );
            }
        }
        if start.elapsed() > POLL_TIMEOUT {
            let skip_owned = state.data.read().await.skip_owned_check;
            return Json(
                serde_json::json!({ "requestAssets": false, "skipOwnedCheck": skip_owned }),
            );
        }
        let remaining = POLL_TIMEOUT.saturating_sub(start.elapsed());
        let _ = tokio::time::timeout(remaining.min(POLL_HEARTBEAT), notified).await;
    }
}

pub async fn handle_poll_sounds(state: StudioSession) -> Json<Value> {
    legacy_poll(state, "sounds").await
}

pub async fn handle_poll_animations(state: StudioSession) -> Json<Value> {
    legacy_poll(state, "animations").await
}

pub async fn handle_poll_images(state: StudioSession) -> Json<Value> {
    legacy_poll(state, "images").await
}

fn append_legacy_assets(store: &mut AssetStore, payload: &Value) {
    if let Some(assets) = payload.get("assets").and_then(Value::as_array) {
        store.assets.extend(assets.iter().cloned());
    }
}

macro_rules! legacy_assets_handler {
    ($name:ident, $field:ident) => {
        pub async fn $name(
            StudioSession(state): StudioSession,
            Json(payload): Json<Value>,
        ) -> Json<Value> {
            append_legacy_assets(&mut state.data.write().await.$field, &payload);
            Json(serde_json::json!({"success": true}))
        }
    };
}

legacy_assets_handler!(handle_assets_sounds, last_sounds);
legacy_assets_handler!(handle_assets_animations, last_animations);
legacy_assets_handler!(handle_assets_images, last_images);
legacy_assets_handler!(handle_assets_meshes, last_meshes);
legacy_assets_handler!(handle_assets_script_refs, last_script_refs);

macro_rules! legacy_complete_handler {
    ($name:ident, $field:ident) => {
        pub async fn $name(StudioSession(state): StudioSession) -> Json<Value> {
            let mut guard = state.data.write().await;
            guard.$field.scanning = false;
            guard.$field.complete = true;
            guard.$field.timestamp = Some(Instant::now());
            Json(serde_json::json!({"success": true}))
        }
    };
}

legacy_complete_handler!(handle_sounds_complete, last_sounds);
legacy_complete_handler!(handle_animations_complete, last_animations);
legacy_complete_handler!(handle_images_complete, last_images);
legacy_complete_handler!(handle_meshes_complete, last_meshes);
legacy_complete_handler!(handle_script_refs_complete, last_script_refs);

pub async fn handle_api_dump() -> Json<crate::api_dump::ApiDumpProperties> {
    Json(crate::api_dump::get_api_dump_properties().await)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::Instant;

    #[test]
    fn legacy_poll_preserves_fallback_owner_only_for_the_same_place() {
        let mut state = super::super::messages::AssetServerStateData {
            studio_place_id: Some("123".into()),
            studio_creator_type: Some("Group".into()),
            studio_creator_id: Some("456".into()),
            studio_creator_resolved_at: Some(Instant::now()),
            ..Default::default()
        };
        update_poll_identity(
            &mut state,
            &PollQuery { place_id: Some("123".into()), ..Default::default() },
        );
        assert_eq!(state.studio_creator_id.as_deref(), Some("456"));
        assert!(state.studio_creator_resolved_at.is_some());
        update_poll_identity(
            &mut state,
            &PollQuery { place_id: Some("789".into()), ..Default::default() },
        );
        assert!(state.studio_creator_id.is_none());
        assert!(state.studio_creator_resolved_at.is_none());
        update_poll_identity(
            &mut state,
            &PollQuery {
                place_id: Some("789".into()),
                creator_type: Some("User".into()),
                creator_id: Some("987".into()),
                ..Default::default()
            },
        );
        assert_eq!(state.studio_creator_id.as_deref(), Some("987"));
        assert_eq!(state.studio_creator_type.as_deref(), Some("User"));
        assert!(state.studio_creator_resolved_at.is_none());
    }

    #[test]
    fn scan_records_are_moved_out_of_the_body_and_bad_records_are_skipped() {
        let mut payload = json!({"records": [
            {"token": "1:abc:1", "className": "Sound", "name": "S", "fullName": "Workspace.S",
             "property": "SoundId", "value": "rbxassetid://123"},
            {"token": "broken"},
            {"token": "1:abc:2", "className": "Script", "name": "Big", "fullName": "Workspace.Big",
             "property": "Source", "value": "x".repeat(super::super::MAX_SCRIPT_SOURCE_BYTES + 1)},
        ]});
        let records = take_scan_records(&mut payload).expect("records array");
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].value, "rbxassetid://123");
        assert_eq!(records[0].full_name, "Workspace.S");
        assert!(payload["records"][0].is_null());
        assert!(take_scan_records(&mut json!({"success": true})).is_none());
    }

    #[test]
    fn only_plugins_that_ask_hold_replacement_polls_for_patches() {
        assert!(ReplacementPollQuery { hold: Some("1".into()) }.holds_for_patches());
        assert!(ReplacementPollQuery { hold: Some("true".into()) }.holds_for_patches());
        assert!(!ReplacementPollQuery { hold: Some("0".into()) }.holds_for_patches());
        assert!(!ReplacementPollQuery::default().holds_for_patches());
    }

    #[tokio::test]
    async fn an_enabled_poll_wait_sees_a_command_queued_before_it_awaits() {
        let notify = tokio::sync::Notify::new();
        let mut notified = std::pin::pin!(notify.notified());
        notified.as_mut().enable();
        notify.notify_waiters();
        assert!(tokio::time::timeout(Duration::from_millis(200), notified).await.is_ok());
    }

    #[test]
    fn test_clear_stale_incomplete_not_stale() {
        let mut store = AssetStore {
            scanning: false,
            complete: false,
            timestamp: Some(Instant::now() - Duration::from_secs(30)),
            assets: vec![json!("test")],
        };
        clear_stale(&mut store);
        assert!(!store.assets.is_empty());
        assert!(store.timestamp.is_some());
    }

    #[test]
    fn test_clear_stale_incomplete_is_stale() {
        let mut store = AssetStore {
            scanning: false,
            complete: false,
            timestamp: Some(Instant::now() - Duration::from_secs(65)),
            assets: vec![json!("test")],
        };
        clear_stale(&mut store);
        assert!(store.assets.is_empty());
        assert!(store.timestamp.is_none());
        assert!(!store.complete);
    }

    #[test]
    fn test_clear_stale_complete_not_stale() {
        let mut store = AssetStore {
            scanning: false,
            complete: true,
            timestamp: Some(Instant::now() - Duration::from_secs(300)),
            assets: vec![json!("test")],
        };
        clear_stale(&mut store);
        assert!(!store.assets.is_empty());
        assert!(store.timestamp.is_some());
    }

    #[test]
    fn test_clear_stale_complete_is_stale() {
        let mut store = AssetStore {
            scanning: false,
            complete: true,
            timestamp: Some(Instant::now() - Duration::from_secs(605)),
            assets: vec![json!("test")],
        };
        clear_stale(&mut store);
        assert!(store.assets.is_empty());
        assert!(store.timestamp.is_none());
        assert!(!store.complete);
    }

    #[test]
    fn test_clear_stale_scanning() {
        let mut store = AssetStore {
            scanning: true,
            complete: false,
            timestamp: Some(Instant::now() - Duration::from_secs(1000)),
            assets: vec![json!("test")],
        };
        clear_stale(&mut store);
        assert!(!store.assets.is_empty());
        assert!(store.timestamp.is_some());
    }

    #[test]
    fn test_snapshot_returns_clone() {
        let mut store = AssetStore {
            scanning: false,
            complete: false,
            timestamp: Some(Instant::now() - Duration::from_secs(30)),
            assets: vec![json!("test")],
        };
        let snap = snapshot(&mut store);
        assert_eq!(snap.assets.len(), 1);
        assert_eq!(snap.assets[0], json!("test"));
    }
}
