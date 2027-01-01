#![allow(clippy::wildcard_imports, clippy::too_many_lines, clippy::missing_errors_doc)]

pub mod inspector;
pub(crate) mod publish_limit;
mod rate_limit;
pub(crate) mod upload_auth;

use crate::utils::{build_roblox_cookie_header, sanitize_filename};
use reqwest::header::{CONTENT_LENGTH, COOKIE};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager};
use tokio::fs::File;
use tokio::io::AsyncWriteExt;
use uuid::Uuid;

pub use rate_limit::{
    acquire_adaptive_permit, configure_adaptive_concurrency, record_adaptive_rate_limit,
    record_adaptive_server_error, record_adaptive_success, record_explicit_rate_limit,
    set_circuit_breaker, AdaptivePermit,
};
pub(crate) use rate_limit::{
    acquire_upload_permit, configure_upload_concurrency, record_upload_rate_limit,
    record_upload_server_error, record_upload_success, set_rate_limit, wait_rate_limit,
    RateLimitBucket,
};

static RATE_LIMIT_LOG_TIMES: OnceLock<dashmap::DashMap<&'static str, Instant>> = OnceLock::new();

pub fn should_log_rate_limit_warning(channel: &'static str) -> bool {
    let map = RATE_LIMIT_LOG_TIMES.get_or_init(dashmap::DashMap::new);
    let now = Instant::now();
    let cutoff = Duration::from_secs(20);
    let mut allow = true;
    map.entry(channel)
        .and_modify(|last| {
            if now.duration_since(*last) < cutoff {
                allow = false;
            } else {
                *last = now;
            }
        })
        .or_insert(now);
    allow
}

static ASSET_CACHE: std::sync::OnceLock<
    dashmap::DashMap<String, dashmap::DashMap<String, String>>,
> = std::sync::OnceLock::new();
static ROBLOX_GAME_IDS: std::sync::OnceLock<dashmap::DashMap<String, String>> =
    std::sync::OnceLock::new();

fn get_asset_cache() -> &'static dashmap::DashMap<String, dashmap::DashMap<String, String>> {
    ASSET_CACHE.get_or_init(dashmap::DashMap::new)
}

fn is_valid_numeric_id(value: &str) -> bool {
    !value.is_empty() && value.chars().all(|character| character.is_ascii_digit())
}

#[derive(Clone)]
struct RobloxGameContext {
    place_id: String,
    game_id: String,
    session_id: String,
}

fn game_ids_by_place() -> &'static dashmap::DashMap<String, String> {
    ROBLOX_GAME_IDS.get_or_init(dashmap::DashMap::new)
}

fn roblox_game_context(place_id: Option<&str>) -> Option<RobloxGameContext> {
    let place_id =
        place_id.map(str::trim).filter(|value| is_valid_numeric_id(value) && *value != "0")?;
    let game_id = {
        let cache = game_ids_by_place();
        cache
            .entry(place_id.to_string())
            .or_insert_with(|| Uuid::new_v4().to_string())
            .value()
            .clone()
    };
    let session_id = serde_json::json!({
        "SessionId": game_id,
        "GameId": game_id,
        "PlaceId": place_id.parse::<u64>().ok()?,
    })
    .to_string();

    Some(RobloxGameContext { place_id: place_id.to_string(), game_id, session_id })
}

pub fn apply_roblox_game_context(
    mut builder: reqwest::RequestBuilder,
    place_id: Option<&str>,
    universe_id: Option<&str>,
) -> reqwest::RequestBuilder {
    if let Some(context) = roblox_game_context(place_id) {
        builder = builder
            .header("Roblox-Place-Id", context.place_id)
            .header("Roblox-Game-Id", context.game_id)
            .header("Roblox-Session-Id", context.session_id);
    }
    if let Some(uid) = universe_id.filter(|value| is_valid_numeric_id(value)) {
        builder = builder.header("Roblox-Universe-Id", uid);
    }
    builder
}

#[derive(Serialize, Clone)]
pub struct TransferUpdate {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub original_asset_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub direction: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub progress: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub new_asset_id: Option<String>,
}

fn emit_transfer_update(app: &AppHandle, payload: TransferUpdate) {
    let _ = app.emit("transfer-update", payload);
}

#[derive(Serialize)]
pub struct DownloadResult {
    pub success: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolved_place_id: Option<String>,
}

#[derive(Serialize)]
pub struct PublishResult {
    pub success: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asset_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replaced_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct BatchAssetRequest {
    #[serde(rename = "assetName")]
    pub asset_name: String,
    #[serde(rename = "assetType")]
    pub asset_type: String,
    #[serde(rename = "assetId")]
    pub asset_id: i64,
    #[serde(rename = "requestId")]
    pub request_id: String,
    #[serde(skip_serializing_if = "Option::is_none", rename = "placeId")]
    pub place_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none", rename = "serverPlaceId")]
    pub server_place_id: Option<i64>,
    #[serde(rename = "clientInsert")]
    pub client_insert: bool,
    #[serde(rename = "scriptInsert")]
    pub script_insert: bool,
}

#[tauri::command]
#[specta::specta]
pub async fn clear_asset_cache(app: AppHandle) -> bool {
    if let Err(error) = crate::domain::asset_owners::clear() {
        log::warn!("Could not clear asset owner cache: {error}");
        return false;
    }
    get_asset_cache().clear();
    place::clear_place_caches(Some(&app));
    if let Some(data) = crate::studio_bridge::bridge_data() {
        let mut guard = data.write().await;
        guard.studio_records = std::sync::Arc::new(Vec::new());
        if let Ok(mut pending) = guard.pending_studio_records.lock() {
            pending.clear();
        }
        guard.last_sounds = Default::default();
        guard.last_animations = Default::default();
        guard.last_images = Default::default();
        guard.last_meshes = Default::default();
        guard.last_script_refs = Default::default();
        guard.scan_status = None;
    }
    true
}

pub mod diagnostics;
pub mod download;
pub mod memory;
pub mod mesh;
pub mod permissions;
pub mod place;
pub mod remote_cache;
pub mod upload;

pub use download::{
    batch_get_download_urls_for_assets, download_animation_asset_with_progress,
    download_asset_with_deferred_places, DeferredPlaceIds,
};
pub use memory::{find_studio_process, focus_and_save_studio, scan_and_replace_multiple_strings};
pub use permissions::{patch_asset_permissions, set_asset_privacy};
pub use place::{
    clear_downloads_directory_command, find_asset_by_name, get_asset_creator_for_asset,
    get_multiple_place_ids, get_place_id_from_creator, get_place_id_from_universe_id,
    get_universe_id_from_place_id, parse_excluded_id_list, search_global_places,
    should_skip_asset_for_spoofing,
};
pub use remote_cache::initialize_remote_cache;
pub use upload::{
    publish_asset_with_hooks, publish_asset_with_progress, PermissionSink, PublishHooks,
};

#[cfg(test)]
mod tests {
    use super::roblox_game_context;

    #[test]
    fn roblox_game_context_requires_real_place_id() {
        assert!(roblox_game_context(None).is_none());
        assert!(roblox_game_context(Some("0")).is_none());
        assert!(roblox_game_context(Some("not-a-place")).is_none());
    }

    #[test]
    fn roblox_game_context_is_stable_per_place() -> Result<(), String> {
        let first = roblox_game_context(Some("123456789")).ok_or("valid place context")?;
        let second = roblox_game_context(Some("123456789")).ok_or("valid place context")?;
        assert_eq!(first.place_id, "123456789");
        assert_eq!(first.game_id, second.game_id);
        assert!(first.session_id.contains("\"PlaceId\":123456789"));
        assert!(first.session_id.contains("\"GameId\""));
        Ok(())
    }
}
