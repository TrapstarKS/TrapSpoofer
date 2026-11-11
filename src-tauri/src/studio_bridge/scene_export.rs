use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use axum::Json;
use serde_json::{json, Value};

use super::{messages::AssetServerStateData, sessions, sessions::StudioSession};
use crate::commands::AnyValue;

const MAX_CHUNK_BYTES: usize = 768 * 1024;
const MAX_EXPORT_BYTES: usize = 128 * 1024 * 1024;
const MAX_RECORDS: usize = 250_000;
const STALL_TIMEOUT: Duration = Duration::from_secs(90);

#[derive(Debug)]
pub struct SceneExport {
    request: Value,
    delivered: bool,
    pages: Vec<Vec<Value>>,
    next_sequence: u64,
    record_ids: HashSet<String>,
    bytes: usize,
    progress: Value,
    root_ids: Vec<Value>,
    metadata: Value,
    error: Option<String>,
    complete: bool,
    updated: Instant,
}

impl SceneExport {
    fn new(request: Value) -> Self {
        Self {
            request,
            delivered: false,
            pages: Vec::new(),
            next_sequence: 0,
            record_ids: HashSet::new(),
            bytes: 0,
            progress: json!({"phase": "pending", "captured": 0, "total": 0}),
            root_ids: Vec::new(),
            metadata: Value::Null,
            error: None,
            complete: false,
            updated: Instant::now(),
        }
    }

    fn fail(&mut self, error: &str) {
        self.error = Some(error.into());
        self.complete = true;
        self.updated = Instant::now();
    }

    fn append(&mut self, payload: Value) -> Result<(), String> {
        let size = serde_json::to_vec(&payload).map_err(|error| error.to_string())?.len();
        if size > MAX_CHUNK_BYTES {
            return Err("Scene export exceeded its bounded payload limit".into());
        }
        let sequence = payload.get("sequence").and_then(Value::as_u64).ok_or("Missing sequence")?;
        if sequence < self.next_sequence {
            return Ok(());
        }
        if self.bytes + size > MAX_EXPORT_BYTES {
            return Err("Scene export exceeded its bounded payload limit".into());
        }
        if self.complete {
            return Err("Scene export is no longer active".into());
        }
        if sequence != self.next_sequence {
            return Err("Out-of-order scene export chunk".into());
        }
        let records = payload.get("records").and_then(Value::as_array).ok_or("Missing records")?;
        if records.len() > 64 || self.record_ids.len() + records.len() > MAX_RECORDS {
            return Err("Scene export exceeded its record limit".into());
        }
        let mut incoming = HashSet::new();
        for record in records {
            let id = record.get("id").and_then(Value::as_str).ok_or("Record has no ID")?;
            if id.is_empty()
                || id.len() > 100
                || self.record_ids.contains(id)
                || !incoming.insert(id)
            {
                return Err("Duplicate or invalid scene record ID".into());
            }
        }
        self.record_ids.extend(incoming.into_iter().map(str::to_owned));
        if !records.is_empty() {
            self.pages.push(records.clone());
        }
        self.next_sequence += 1;
        self.bytes += size;
        self.updated = Instant::now();
        if let Some(progress) = payload.get("progress") {
            self.progress = progress.clone();
        }
        if let Some(roots) = payload.get("rootIds").and_then(Value::as_array) {
            self.root_ids = roots.clone();
        }
        if let Some(metadata) = payload.get("metadata") {
            self.metadata = metadata.clone();
        }
        if let Some(error) = payload.get("error").and_then(Value::as_str) {
            self.fail(error);
        }
        self.complete |= payload.get("done").and_then(Value::as_bool) == Some(true);
        Ok(())
    }
}

fn validate_roots(paths: &[String], roots: &[AnyValue]) -> Result<(), String> {
    if paths.len() + roots.len() > 128 {
        return Err("Select at most 128 scene roots".into());
    }
    for path in paths {
        if path.is_empty() || path.len() > 2048 || path.chars().any(char::is_control) {
            return Err("Invalid scene root path".into());
        }
    }
    for root in roots {
        let value = &root.0;
        let id = value.get("id").and_then(Value::as_str);
        let path = value.get("path").and_then(Value::as_str);
        if !value.is_object()
            || (id.is_some() == path.is_some())
            || id.is_some_and(|id| id.is_empty() || id.len() > 100)
            || path.is_some_and(|path| {
                path.is_empty() || path.len() > 2048 || path.chars().any(char::is_control)
            })
            || value
                .get("ordinal")
                .is_some_and(|value| !value.as_u64().is_some_and(|n| n > 0 && n <= 250_000))
            || value.get("className").is_some_and(|value| {
                !value.as_str().is_some_and(|s| !s.is_empty() && s.len() < 100)
            })
        {
            return Err(
                "Each scene root needs an instance id or path with optional className/ordinal"
                    .into(),
            );
        }
    }
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub async fn begin_scene_export(
    session_id: String,
    root_paths: Option<Vec<String>>,
    roots: Option<Vec<AnyValue>>,
    include_lighting: Option<bool>,
    include_material_variants: Option<bool>,
) -> Result<AnyValue, String> {
    if session_id.is_empty() || session_id == "legacy" {
        return Err("Select an explicit Studio session for scene export".into());
    }
    let paths = root_paths.unwrap_or_default();
    let roots = roots.unwrap_or_default();
    validate_roots(&paths, &roots)?;
    let (_, data) = sessions::registry().resolve(Some(&session_id), true).await?;
    let mut guard = data.write().await;
    if !guard.supports_scene_export {
        return Err("Update the Studio plugin before exporting a scene".into());
    }
    if guard.active_scene_export_id.is_some()
        || guard.pending_patch_id.is_some()
        || guard.pending_mesh_apply.is_some()
        || guard.active_scan_id.is_some()
        || guard.requested_scan_id.is_some()
    {
        return Err("STUDIO_BUSY: The selected Studio window is busy".into());
    }
    guard.scene_exports.retain(|_, export| {
        !export.complete || export.updated.elapsed() < Duration::from_secs(600)
    });
    if guard.scene_exports.len() >= 4 {
        return Err("Release old scene exports before starting another capture".into());
    }
    let export_id = uuid::Uuid::new_v4().to_string();
    let request = json!({
        "exportId": export_id, "sessionId": session_id, "rootPaths": paths,
        "roots": roots.into_iter().map(|root| root.0).collect::<Vec<_>>(),
        "includeLighting": include_lighting.unwrap_or(true),
        "includeMaterialVariants": include_material_variants.unwrap_or(true),
    });
    guard.scene_exports.insert(export_id.clone(), SceneExport::new(request));
    guard.active_scene_export_id = Some(export_id.clone());
    guard.notify.notify_waiters();
    Ok(AnyValue(json!({"sessionId": session_id, "exportId": export_id})))
}

pub fn poll_request(guard: &mut AssetServerStateData) -> Option<Value> {
    if let Some(cancel) = guard.cancel_scene_export_id.take() {
        return Some(json!({"cancelSceneExportId": cancel}));
    }
    let export_id = guard.active_scene_export_id.clone()?;
    let export = guard.scene_exports.get_mut(&export_id)?;
    if export.updated.elapsed() > STALL_TIMEOUT {
        export.fail("STUDIO_TIMEOUT: Scene export stopped reporting progress");
        guard.active_scene_export_id = None;
        return Some(json!({"cancelSceneExportId": export_id}));
    }
    if export.delivered {
        return None;
    }
    export.delivered = true;
    Some(json!({"sceneExport": export.request}))
}

pub fn cancel_active(guard: &mut AssetServerStateData, reason: &str) -> Option<String> {
    let id = guard.active_scene_export_id.take()?;
    if let Some(export) = guard.scene_exports.get_mut(&id) {
        export.fail(reason);
    }
    guard.cancel_scene_export_id = Some(id.clone());
    guard.notify.notify_waiters();
    Some(id)
}

#[tauri::command]
#[specta::specta]
pub async fn read_scene_export(
    session_id: String,
    export_id: String,
    cursor: Option<String>,
) -> Result<AnyValue, String> {
    if session_id.is_empty() || session_id == "legacy" {
        return Err("An explicit Studio session is required".into());
    }
    let (_, data) = sessions::registry().resolve(Some(&session_id), false).await?;
    let mut guard = data.write().await;
    let disconnected = !sessions::connected(&guard);
    let export =
        guard.scene_exports.get_mut(&export_id).ok_or("Unknown scene export for this session")?;
    if !export.complete && (disconnected || export.updated.elapsed() > STALL_TIMEOUT) {
        export.fail(if disconnected {
            "STUDIO_TARGET_GONE: Studio disconnected"
        } else {
            "STUDIO_TIMEOUT: Scene capture timed out"
        });
    }
    let page = cursor
        .as_deref()
        .unwrap_or("0")
        .parse::<usize>()
        .map_err(|_| "Invalid scene export cursor")?;
    if page > export.pages.len() {
        return Err("Scene export cursor is beyond the captured data".into());
    }
    let records = export.pages.get(page).cloned().unwrap_or_default();
    let next = page + usize::from(!records.is_empty());
    let done = export.complete && next == export.pages.len();
    let response = json!({
        "sessionId": session_id, "exportId": export_id, "records": records,
        "nextCursor": if done { None } else { Some(next.to_string()) },
        "done": done, "progress": export.progress, "rootIds": export.root_ids,
        "metadata": export.metadata, "error": export.error,
    });
    if export.complete && guard.active_scene_export_id.as_deref() == Some(&export_id) {
        guard.active_scene_export_id = None;
        guard.cancel_scene_export_id = Some(export_id);
    }
    Ok(AnyValue(response))
}

#[tauri::command]
#[specta::specta]
pub async fn cancel_scene_export(
    session_id: String,
    export_id: String,
) -> Result<AnyValue, String> {
    if session_id.is_empty() || session_id == "legacy" {
        return Err("An explicit Studio session is required".into());
    }
    let (_, data) = sessions::registry().resolve(Some(&session_id), false).await?;
    let mut guard = data.write().await;
    if !guard.scene_exports.contains_key(&export_id) {
        return Err("Unknown scene export for this session".into());
    }
    if guard.active_scene_export_id.as_deref() == Some(&export_id) {
        cancel_active(&mut guard, "CANCELLED: Scene capture cancelled");
    }
    guard.scene_exports.remove(&export_id);
    Ok(AnyValue(json!({"cancelled": true, "exportId": export_id, "sessionId": session_id})))
}

pub async fn handle_scene_chunk(
    StudioSession(state): StudioSession,
    Json(payload): Json<Value>,
) -> Json<Value> {
    let mut guard = state.data.write().await;
    let Some(id) = payload.get("exportId").and_then(Value::as_str).map(str::to_owned) else {
        return Json(json!({"success": false, "error": "Missing scene export ID"}));
    };
    if payload.get("sessionId").and_then(Value::as_str) != Some(&state.session_id) {
        return Json(json!({"success": false, "error": "Scene export session mismatch"}));
    }
    let Some(export) = guard.scene_exports.get_mut(&id) else {
        return Json(json!({"success": false, "error": "Unknown scene export"}));
    };
    match export.append(payload) {
        Ok(()) => {
            if export.complete && guard.active_scene_export_id.as_deref() == Some(&id) {
                guard.active_scene_export_id = None;
            }
            Json(json!({"success": true}))
        }
        Err(error) => {
            export.fail(&error);
            if guard.active_scene_export_id.as_deref() == Some(&id) {
                guard.active_scene_export_id = None;
                guard.cancel_scene_export_id = Some(id);
            }
            Json(json!({"success": false, "error": error}))
        }
    }
}

fn readable_scene_property(member: &Value) -> bool {
    let security = member["Security"]["Read"]
        .as_str()
        .or_else(|| member["Security"].as_str())
        .unwrap_or("None");
    let restricted_tag = member["Tags"].as_array().is_some_and(|tags| {
        tags.iter().any(|tag| matches!(tag.as_str(), Some("Hidden" | "NotScriptable")))
    });
    member["MemberType"] == "Property"
        && matches!(security, "None" | "PluginSecurity")
        && !restricted_tag
        && !matches!(
            member["Name"].as_str(),
            Some("Source" | "ScriptGuid" | "Capabilities" | "Sandboxed")
        )
}

fn property_map(dump: &Value, requested: &[String]) -> HashMap<String, Vec<String>> {
    let classes: HashMap<&str, &Value> = dump["Classes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|class| Some((class["Name"].as_str()?, class)))
        .collect();
    let mut result = HashMap::new();
    for name in requested {
        let mut properties = HashSet::new();
        let mut visited = HashSet::new();
        let mut current = name.as_str();
        while visited.insert(current) {
            let Some(class) = classes.get(current) else { break };
            for member in class["Members"].as_array().into_iter().flatten() {
                if readable_scene_property(member) {
                    if let Some(property) = member["Name"].as_str() {
                        properties.insert(property.to_string());
                    }
                }
            }
            current = class["Superclass"].as_str().unwrap_or("");
        }
        let mut properties: Vec<_> = properties.into_iter().collect();
        properties.sort();
        result.insert(name.clone(), properties);
    }
    result
}

pub async fn handle_scene_properties(
    StudioSession(_state): StudioSession,
    Json(payload): Json<Value>,
) -> Json<Value> {
    let classes: Vec<String> = payload["classes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .take(64)
        .map(str::to_owned)
        .collect();
    let cache =
        tokio::fs::read_to_string(std::env::temp_dir().join("trapspoofer_api_dump_v2.json"))
            .await
            .ok();
    let (dump, source) = cache
        .as_deref()
        .and_then(|text| serde_json::from_str::<Value>(text).ok())
        .filter(|dump| dump["Classes"].is_array())
        .map(|dump| (dump, "cached-api-dump"))
        .unwrap_or_else(|| {
            (
                serde_json::from_str(include_str!("../../assets/api_dump_fallback.json"))
                    .expect("bundled API dump"),
                "bundled-api-dump",
            )
        });
    Json(json!({"properties": property_map(&dump, &classes), "source": source}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunks_are_bounded_ordered_unique_and_retryable() {
        let mut export = SceneExport::new(json!({}));
        assert!(export.append(json!({"sequence": 1, "records": []})).is_err());
        let chunk = json!({"sequence": 0, "records": [{"id":"a"}], "rootIds":["a"]});
        export.append(chunk.clone()).expect("valid chunk");
        export.append(chunk).expect("valid chunk");
        assert_eq!(export.pages.len(), 1);
        assert!(export.append(json!({"sequence": 1, "records": [{"id":"a"}]})).is_err());
        export.append(json!({"sequence": 1, "records": [], "done":true})).expect("valid chunk");
        export.append(json!({"sequence": 1, "records": [], "done":true})).expect("valid chunk");
        assert!(export.complete);
        assert_eq!(export.root_ids, vec![json!("a")]);
    }

    #[test]
    fn oversized_chunks_and_cancelled_jobs_cannot_add_records() {
        let mut export = SceneExport::new(json!({}));
        let records: Vec<_> = (0..65).map(|id| json!({"id":id.to_string()})).collect();
        assert!(export.append(json!({"sequence": 0, "records": records})).is_err());
        assert!(export
            .append(
                json!({"sequence":0,"records":[{"id":"huge","data":"x".repeat(MAX_CHUNK_BYTES)}]})
            )
            .is_err());
        export.fail("CANCELLED");
        assert!(export.append(json!({"sequence": 0, "records": [{"id":"later"}]})).is_err());
        assert!(export.pages.is_empty());
    }

    #[test]
    fn validates_unambiguous_selector_shape() {
        assert!(validate_roots(
            &[],
            &[AnyValue(json!({"path":"Workspace.Duplicate", "className":"Model", "ordinal":2}))]
        )
        .is_ok());
        assert!(
            validate_roots(&[], &[AnyValue(json!({"id":"known", "path":"Workspace"}))]).is_err()
        );
        assert!(validate_roots(&[], &[AnyValue(json!({"path":"Workspace", "ordinal":0}))]).is_err());
    }

    #[test]
    fn property_schema_includes_readonly_and_inherited_but_never_source() {
        let dump = json!({"Classes":[
            {"Name":"Instance","Superclass":"<<<ROOT>>>","Members":[{"MemberType":"Property","Name":"Name"}]},
            {"Name":"Sky","Superclass":"Instance","Members":[{"MemberType":"Property","Name":"SkyboxBk","Tags":["ReadOnly"]},{"MemberType":"Property","Name":"Source"}]}
        ]});
        let props = property_map(&dump, &["Sky".into()]);
        assert_eq!(props["Sky"], vec!["Name", "SkyboxBk"]);
    }

    #[test]
    fn property_schema_excludes_private_hidden_and_unscriptable_members() {
        let member = |name: &str, security: &str, tags: Vec<&str>| {
            json!({
                "Name":name,"MemberType":"Property","Security":{"Read":security},"Tags":tags,
            })
        };
        let dump = json!({"Classes":[{"Name":"Lighting","Superclass":"", "Members":[
            member("Brightness", "None", vec![]),
            member("PublicReadOnly", "None", vec!["ReadOnly"]),
            member("PluginProperty", "PluginSecurity", vec![]),
            member("Private", "RobloxScriptSecurity", vec![]),
            member("HistoryId", "None", vec!["Hidden"]),
            member("NotScriptable", "None", vec!["NotScriptable"]),
            member("Capabilities", "None", vec![])
        ]}]});
        assert_eq!(
            property_map(&dump, &["Lighting".into()])["Lighting"],
            vec!["Brightness", "PluginProperty", "PublicReadOnly"]
        );
    }
}
