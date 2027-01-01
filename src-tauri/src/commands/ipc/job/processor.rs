use futures::stream::{self, StreamExt};
use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::sync::Mutex;
use tauri::{AppHandle, Emitter, Manager};
use tokio::sync::Semaphore;

use super::state::{cancellation, finish_spoofer_job, mark_progress, wait_if_paused};
use super::types::{AssetDetails, SpooferActionRequest};
use crate::commands::ipc::{
    append_log_entry, append_redacted_log_entry, logging, redact_log_message,
};
use crate::commands::spoofer::permissions::PermissionSession;
use crate::commands::spoofer::upload::UploadJob;

type ParsedAsset = (String, String, Option<String>, Option<String>);

#[derive(serde::Serialize)]
struct QueuedAsset {
    id: String,
    #[serde(rename = "type")]
    kind: String,
    name: Option<String>,
}

#[derive(Default)]
struct AssetResults {
    pending_ids: HashSet<String>,
    entries: Vec<serde_json::Value>,
    success: usize,
    skipped: usize,
    failed: usize,
    cancelled: usize,
}

fn prepare_asset_queue(
    assets: &mut Vec<ParsedAsset>,
    permission_ids: &[String],
) -> (Vec<QueuedAsset>, AssetResults) {
    let mut pending_ids = HashSet::with_capacity(assets.len() + permission_ids.len());
    let mut queue = Vec::with_capacity(assets.len() + permission_ids.len());
    assets.retain(|(id, kind, _, name)| {
        if id == "0" || id.parse::<u64>().is_err() || !pending_ids.insert(id.clone()) {
            return false;
        }
        queue.push(QueuedAsset { id: id.clone(), kind: kind.clone(), name: name.clone() });
        true
    });
    for id in permission_ids {
        if pending_ids.insert(id.clone()) {
            queue.push(QueuedAsset {
                id: id.clone(),
                kind: "permission".into(),
                name: Some(format!("Asset {id}")),
            });
        }
    }
    let results = AssetResults {
        entries: Vec::with_capacity(queue.len()),
        pending_ids,
        ..AssetResults::default()
    };
    (queue, results)
}

impl AssetResults {
    fn record(
        &mut self,
        result: serde_json::Value,
    ) -> Option<(String, &'static str, &serde_json::Value)> {
        // Only the first terminal result for each queued ID advances progress.
        let id = self.pending_ids.take(result.get("id")?.as_str()?)?;
        let stage = result_stage(&result);
        match stage {
            "done" => self.success += 1,
            "skipped" => self.skipped += 1,
            "cancelled" => self.cancelled += 1,
            _ => self.failed += 1,
        }
        self.entries.push(result);
        Some((id, stage, self.entries.last()?))
    }
}

struct JobContext {
    job_id: String,
    cookie: String,
    fallback_cookies: Option<Vec<String>>,
    api_key: String,
    group_id: Option<String>,
    upload_types: Vec<String>,
    account_id: Option<String>,
    forced_place_ids: Vec<String>,
    safe_place_name: String,
    place_name_raw: String,
    base_downloads_dir: std::path::PathBuf,
    universe_id: Option<String>,
    csrf_token: String,
    upload_job: Arc<UploadJob>,
    downloads_root: String,
    excluded_users: HashSet<String>,
    excluded_groups: HashSet<String>,
    proxy_url: Option<String>,
    batch_urls: HashMap<String, String>,
    batch_metadata: HashMap<String, AssetDetails>,
    enable_archive_recovery: bool,
    operation_poll_interval_ms: Option<u32>,

    total_assets: usize,
    interrupted: AtomicBool,

    creator_place_ids_cache: dashmap::DashMap<String, Vec<String>>,
    replacements: dashmap::DashMap<String, serde_json::Value>,
    asset_results: Mutex<AssetResults>,
    log_file: Mutex<Option<File>>,

    discoveries: Mutex<Vec<(String, String)>>,

    /// Post-upload universe permission grants, run concurrently (bounded by
    /// `permission_semaphore`) and awaited before the job result is emitted.
    permission_tasks: Mutex<tokio::task::JoinSet<()>>,
    permission_semaphore: Arc<Semaphore>,
    permission_results: Arc<dashmap::DashMap<String, serde_json::Value>>,

    client: reqwest::Client,
    app: AppHandle,
}

/// Concurrent universe permission grants per job.
const PERMISSION_GRANT_CONCURRENCY: usize = 8;
/// Upper bound on waiting for outstanding permission grants at job end.
const PERMISSION_DRAIN_TIMEOUT_SECS: u64 = 180;

impl JobContext {
    fn spawn_permission_grant(&self, asset_id: String, universe_id: String) {
        let semaphore = Arc::clone(&self.permission_semaphore);
        let cookie = self.cookie.clone();
        let csrf_token = self.upload_job.current_csrf(&self.csrf_token);
        let permission_results = Arc::clone(&self.permission_results);
        permission_results.insert(asset_id.clone(), serde_json::json!({"status":"failed","reason":"Permission grant did not finish before the job deadline"}));
        if let Ok(mut tasks) = self.permission_tasks.lock() {
            tasks.spawn(async move {
                let _permit = semaphore.acquire_owned().await.ok();
                let status = match crate::commands::spoofer::patch_asset_permissions(
                    asset_id.clone(),
                    universe_id,
                    cookie,
                    csrf_token,
                )
                .await {
                    Ok(true) => serde_json::json!({"status":"granted"}),
                    Ok(false) => serde_json::json!({"status":"failed","reason":"Roblox did not confirm permission"}),
                    Err(error) => serde_json::json!({"status":"failed","reason":error.to_string()}),
                };
                permission_results.insert(asset_id, status);
            });
        }
    }

    async fn drain_permission_grants(&self) {
        let mut tasks = match self.permission_tasks.lock() {
            Ok(mut guard) => std::mem::take(&mut *guard),
            Err(_) => return,
        };
        if tasks.is_empty() {
            return;
        }
        self.log(&format!("Finishing {} universe permission grant(s)...", tasks.len()), "info");
        let drain = async { while tasks.join_next().await.is_some() {} };
        let finished = tokio::select! {
            result = tokio::time::timeout(
                std::time::Duration::from_secs(PERMISSION_DRAIN_TIMEOUT_SECS),
                drain,
            ) => result.is_ok(),
            () = cancellation(&self.job_id) => false,
        };
        if !finished {
            tasks.abort_all();
            self.log("Some universe permission grants did not finish in time.", "warn");
        }
    }

    fn log(&self, msg: &str, level: &str) {
        let redacted = redact_log_message(msg);
        let _ = append_redacted_log_entry(&self.app, level, "spoofer", &redacted);
        let timestamp = chrono::Local::now().format("%Y-%m-%d %H:%M:%S");
        let formatted = format!("[{}] [{}] {}", timestamp, level.to_uppercase(), redacted);

        if let Ok(mut lock) = self.log_file.lock() {
            if let Some(file) = lock.as_mut() {
                let _ = writeln!(file, "{formatted}");
            }
        }

        let _ = self.app.emit(
            "spoofer-log",
            serde_json::json!({
                "message": redacted,
                "level": level,
                "jobId": self.job_id,
            }),
        );

        match level {
            "error" => log::error!("[Spoofer] {redacted}"),
            "warn" => log::warn!("[Spoofer] {redacted}"),
            _ => log::info!("[Spoofer] {redacted}"),
        }
    }

    fn transition(&self, asset_id: &str, stage: &str, message: &str) {
        mark_progress(&self.job_id);
        let _ = self.app.emit(
            "spoofer-asset-status",
            serde_json::json!({
                "jobId": self.job_id, "id": asset_id, "stage": stage, "message": message,
            }),
        );
    }

    fn record_result(&self, result: serde_json::Value) {
        if let Ok(mut results) = self.asset_results.lock() {
            let Some((id, stage, result)) = results.record(result) else {
                return;
            };
            self.transition(
                &id,
                stage,
                result
                    .get("errorReason")
                    .or_else(|| result.get("reason"))
                    .and_then(|value| value.as_str())
                    .unwrap_or_default(),
            );
            let _ = self.app.emit(
                "spoofer-asset-result",
                serde_json::json!({"jobId": self.job_id, "result": result}),
            );
            let _ = self.app.emit(
                "spoofer-progress",
                serde_json::json!({
                    "jobId": self.job_id, "current": results.entries.len(), "total": self.total_assets,
                }),
            );
        }
    }
}

/// Resolves candidate place IDs from the asset's creator (cached per creator
/// for the job). Only awaited when the fast download path fails.
async fn resolve_creator_place_ids(ctx: Arc<JobContext>, asset_id: String) -> Vec<String> {
    let Ok((creator_type, creator_id)) = crate::commands::spoofer::get_asset_creator_for_asset(
        ctx.app.clone(),
        asset_id,
        ctx.cookie.clone(),
    )
    .await
    else {
        return Vec::new();
    };

    let cache_key = format!("{creator_type}:{creator_id}");
    if let Some(ids) = ctx.creator_place_ids_cache.get(&cache_key).map(|v| v.value().clone()) {
        return ids;
    }

    if let Ok(ids) = crate::commands::spoofer::get_place_id_from_creator(
        ctx.app.clone(),
        creator_type.clone(),
        creator_id.clone(),
        ctx.cookie.clone(),
        Some(100),
        Some(ctx.place_name_raw.clone()),
    )
    .await
    {
        if !ids.is_empty() {
            ctx.log(
                &format!(
                    "Found {} candidate Place ID(s) for {} {}.",
                    ids.len(),
                    creator_type,
                    creator_id
                ),
                "info",
            );
        }
        ctx.creator_place_ids_cache.insert(cache_key, ids.clone());
        return ids;
    }

    let mut fallback_ids = Vec::new();
    if let Some(uid) = ctx.account_id.clone() {
        if uid != creator_id {
            if let Ok(ids) = crate::commands::spoofer::get_place_id_from_creator(
                ctx.app.clone(),
                "user".to_string(),
                uid,
                ctx.cookie.clone(),
                Some(100),
                Some(ctx.place_name_raw.clone()),
            )
            .await
            {
                fallback_ids = ids;
            }
        }
    }
    if !fallback_ids.is_empty() {
        ctx.log(
            &format!(
                "Asset creator has no valid places. Fell back to {} candidate Place ID(s) from your account.",
                fallback_ids.len()
            ),
            "info",
        );
    }
    ctx.creator_place_ids_cache.insert(cache_key, fallback_ids.clone());
    fallback_ids
}

/// Per-asset cap for end-of-job permission checks, so a slow Roblox endpoint
/// cannot keep a finished job "running" for minutes per asset.
const PERMISSION_STATUS_TIMEOUT_SECS: u64 = 30;

/// Run checks through the global permission limiter and return results in
/// input order. A cancelled check has no status, so its caller can account
/// for each unfinished permission-only task without starting another request.
fn permission_statuses<'a>(
    ctx: &'a JobContext,
    permissions: &'a PermissionSession<'a>,
    grant: &'a super::publish::GrantPermissions,
    ids: &'a [String],
) -> impl futures::Stream<Item = (usize, Option<serde_json::Value>)> + 'a {
    stream::iter(ids.iter().enumerate())
        .map(move |(position, id)| async move {
            if wait_if_paused(&ctx.job_id).await.is_err() {
                return (position, None);
            }
            // Automatic grants use the job cookie. An explicit API-key grant
            // remains independent even when the target universe matches.
            let granted_universe = ctx.universe_id.as_deref().filter(|_| {
                ctx.api_key.trim().is_empty()
                    && ctx
                        .permission_results
                        .get(id)
                        .is_some_and(|permission| permission["status"] == "granted")
            });
            let check = permissions.status(&ctx.app, id, grant, granted_universe);
            let status = tokio::select! {
                () = cancellation(&ctx.job_id) => None,
                result = tokio::time::timeout(
                    std::time::Duration::from_secs(PERMISSION_STATUS_TIMEOUT_SECS),
                    check,
                ) => Some(result.unwrap_or_else(|_| serde_json::json!({
                    "status": "failed", "reason": "Permission check timed out"
                }))),
            };
            (position, status)
        })
        .buffered(crate::commands::spoofer::permissions::request_concurrency())
}

fn result_stage(result: &serde_json::Value) -> &'static str {
    if result.get("cancelled").and_then(serde_json::Value::as_bool) == Some(true) {
        "cancelled"
    } else if result.get("skipped").and_then(serde_json::Value::as_bool) == Some(true) {
        "skipped"
    } else if result.get("success").and_then(serde_json::Value::as_bool) == Some(true) {
        "done"
    } else {
        "error"
    }
}

fn cached_owner_matches(asset_id: &str, user_id: Option<&str>, group_id: Option<&str>) -> bool {
    let Some(owner) = crate::domain::asset_owners::get(asset_id) else {
        return false;
    };
    let Some(owner_id) = owner.creator_id.as_deref() else {
        return false;
    };
    let owner_type = owner.creator_type.as_deref().unwrap_or_default();
    if let Some(group_id) = group_id.filter(|id| !id.is_empty()) {
        owner_type.eq_ignore_ascii_case("group") && owner_id == group_id
    } else {
        owner_type.eq_ignore_ascii_case("user") && user_id == Some(owner_id)
    }
}

fn valid_place_ids(raw: Option<&str>) -> Vec<String> {
    let Some(raw_str) = raw else { return vec![] };
    let mut ids = Vec::new();
    for candidate in raw_str.split(|c: char| c == ',' || c.is_whitespace()).map(str::trim) {
        if !candidate.is_empty() && candidate.chars().all(|c| c.is_ascii_digit()) {
            let cand_str = candidate.to_string();
            if !ids.contains(&cand_str) {
                ids.push(cand_str);
            }
        }
    }
    ids
}

fn first_valid_place_id(raw: Option<&str>) -> Option<String> {
    valid_place_ids(raw).into_iter().next()
}

const fn should_fast_fail_on_empty_batches(
    preserve_metadata: bool,
    total_assets: usize,
    forced_place_present: bool,
    batch_metadata_empty: bool,
    batch_urls_empty: bool,
    discovery_found_places: bool,
    enable_archive_recovery: bool,
) -> bool {
    !enable_archive_recovery
        && preserve_metadata
        && total_assets >= 5
        && !forced_place_present
        && batch_metadata_empty
        && batch_urls_empty
        && !discovery_found_places
}

async fn sample_discovery_reachable(app: &AppHandle, cookie: &str, sample_asset_id: &str) -> bool {
    match crate::commands::spoofer::get_asset_creator_for_asset(
        app.clone(),
        sample_asset_id.to_string(),
        cookie.to_string(),
    )
    .await
    {
        Ok((creator_type, creator_id)) => crate::commands::spoofer::get_place_id_from_creator(
            app.clone(),
            creator_type,
            creator_id,
            cookie.to_string(),
            Some(3),
            None,
        )
        .await
        .map(|places| !places.is_empty())
        .unwrap_or(false),
        Err(_) => false,
    }
}

fn numeric_value_to_string(value: &serde_json::Value) -> Option<String> {
    value
        .as_u64()
        .map(|number| number.to_string())
        .or_else(|| value.as_str().map(std::string::ToString::to_string))
        .filter(|id| !id.is_empty() && id.chars().all(|character| character.is_ascii_digit()))
}

fn selected_account_id(account: &serde_json::Value) -> Option<String> {
    account.get("id").and_then(numeric_value_to_string)
}

async fn fetch_asset_details(
    asset_id: &str,
    cookie: &str,
    client: &reqwest::Client,
) -> Option<AssetDetails> {
    let url = format!("https://economy.roblox.com/v2/assets/{asset_id}/details");
    let req = client.get(&url).header("Cookie", format!(".ROBLOSECURITY={cookie}"));
    let res = req.send().await.ok()?;
    let json: serde_json::Value = res.json().await.ok()?;

    let name = json.get("Name").and_then(|v| v.as_str()).unwrap_or("Spoofed Asset").to_string();
    let description = json
        .get("Description")
        .and_then(|v| v.as_str())
        .unwrap_or("Uploaded by TrapSpoofer.")
        .to_string();

    Some(AssetDetails { name, description })
}

type BatchCreatorInfo = HashMap<String, (String, u64)>;

/// Number of metadata chunk requests in flight at once.
const METADATA_CHUNK_CONCURRENCY: usize = 6;

fn string_field<'a>(item: &'a serde_json::Value, key: &str, fallback: &'a str) -> &'a str {
    item.get(key).and_then(|v| v.as_str()).unwrap_or(fallback)
}

/// Parses a catalog `items/details` response into details + creator info.
fn parse_catalog_details(
    json: &serde_json::Value,
    details: &mut HashMap<String, AssetDetails>,
    creators: &mut BatchCreatorInfo,
) {
    let Some(data) = json.get("data").and_then(|v| v.as_array()) else {
        return;
    };
    for item in data {
        let Some(id) = item.get("id").and_then(serde_json::Value::as_u64) else {
            continue;
        };
        let name = string_field(item, "name", "Spoofed Asset").to_string();
        let description = string_field(item, "description", "Uploaded by TrapSpoofer.").to_string();
        details.insert(id.to_string(), AssetDetails { name, description });

        let creator_type = item.get("creatorType").and_then(|v| v.as_str()).map(str::to_string);
        let creator_id = item.get("creatorTargetId").and_then(serde_json::Value::as_u64);
        if let (Some(t), Some(cid)) = (creator_type, creator_id) {
            if cid != 0 && !t.is_empty() {
                creators.insert(id.to_string(), (t, cid));
            }
        }
    }
}

/// Parses a develop `v1/assets` response into details + creator info.
fn parse_develop_details(
    json: &serde_json::Value,
    details: &mut HashMap<String, AssetDetails>,
    creators: &mut BatchCreatorInfo,
) {
    let Some(data) = json.get("data").and_then(|v| v.as_array()) else {
        return;
    };
    for item in data {
        let Some(id) = item.get("id").and_then(serde_json::Value::as_u64) else {
            continue;
        };
        let name = string_field(item, "name", "Spoofed Asset").to_string();
        let description = string_field(item, "description", "Uploaded by TrapSpoofer.").to_string();
        details.insert(id.to_string(), AssetDetails { name, description });

        let creator_type = item
            .get("creator")
            .and_then(|c| c.get("type"))
            .and_then(|v| v.as_str())
            .map(str::to_string);
        let creator_id =
            item.get("creator").and_then(|c| c.get("targetId")).and_then(serde_json::Value::as_u64);
        if let (Some(t), Some(cid)) = (creator_type, creator_id) {
            if cid != 0 && !t.is_empty() {
                creators.insert(id.to_string(), (t, cid));
            }
        }
    }
}

async fn batch_fetch_asset_details(
    asset_ids: &[String],
    cookie: &str,
    csrf_token: &str,
    client: &reqwest::Client,
) -> (HashMap<String, AssetDetails>, BatchCreatorInfo) {
    let mut details = HashMap::new();
    let mut creators: BatchCreatorInfo = HashMap::new();

    let mut catalog_requests = Vec::new();
    for chunk in asset_ids.chunks(30) {
        let items: Vec<serde_json::Value> = chunk
            .iter()
            .filter_map(|id| id.parse::<u64>().ok())
            .map(|id_num| serde_json::json!({ "itemType": "Asset", "id": id_num }))
            .collect();

        if items.is_empty() {
            continue;
        }

        let payload = serde_json::json!({ "items": items });
        let req = client
            .post("https://catalog.roblox.com/v1/catalog/items/details")
            .header("Cookie", format!(".ROBLOSECURITY={cookie}"))
            .header("X-CSRF-Token", csrf_token)
            .header("Content-Type", "application/json")
            .header("Accept", "application/json")
            .json(&payload);
        catalog_requests.push(async move {
            let res = req.send().await.ok()?;
            res.json::<serde_json::Value>().await.ok()
        });
    }

    let catalog_responses: Vec<Option<serde_json::Value>> =
        stream::iter(catalog_requests).buffer_unordered(METADATA_CHUNK_CONCURRENCY).collect().await;
    for json in catalog_responses.iter().flatten() {
        parse_catalog_details(json, &mut details, &mut creators);
    }

    let missing_ids: Vec<String> =
        asset_ids.iter().filter(|id| !details.contains_key(*id)).cloned().collect();

    let mut develop_requests = Vec::new();
    for chunk in missing_ids.chunks(50) {
        let id_str = chunk.join(",");
        let url = format!("https://develop.roblox.com/v1/assets?assetIds={id_str}");
        let req = client
            .get(&url)
            .header("Cookie", format!(".ROBLOSECURITY={cookie}"))
            .header("Accept", "application/json");
        develop_requests.push(async move {
            let res = req.send().await.ok()?;
            res.json::<serde_json::Value>().await.ok()
        });
    }

    let develop_responses: Vec<Option<serde_json::Value>> =
        stream::iter(develop_requests).buffer_unordered(METADATA_CHUNK_CONCURRENCY).collect().await;
    for json in develop_responses.iter().flatten() {
        parse_develop_details(json, &mut details, &mut creators);
    }

    (details, creators)
}

fn transfer_limits(data: &SpooferActionRequest) -> (usize, usize) {
    let assets = if data.concurrent == Some(false) {
        1
    } else {
        data.max_concurrency.unwrap_or(100).clamp(1, 100)
    };
    let downloads = if data.concurrent_downloading == Some(false) {
        1
    } else {
        data.max_download_concurrency.unwrap_or(assets).clamp(1, assets)
    };
    (assets as usize, downloads as usize)
}

#[allow(clippy::too_many_lines)]
pub async fn process_spoofer_action(
    app: AppHandle,
    data: SpooferActionRequest,
) -> crate::error::Result<()> {
    if data.is_download_only() {
        return super::download::process_download_action(app, data).await;
    }
    let started = std::time::Instant::now();
    let start_time = chrono::Utc::now();
    let job_id = data
        .job_id
        .as_deref()
        .and_then(|id| uuid::Uuid::parse_str(id).ok())
        .unwrap_or_else(uuid::Uuid::new_v4)
        .to_string();
    let app_data_dir = app.path().app_data_dir()?;
    let logs_dir = app_data_dir.join("trapspoofer_logs");
    std::fs::create_dir_all(&logs_dir)?;
    logging::cleanup_logs_dir(&logs_dir);

    let base_downloads_dir =
        if let Some(dp) = data.download_path.as_deref().filter(|s| !s.trim().is_empty()) {
            std::path::PathBuf::from(dp)
        } else {
            app_data_dir.join("downloads")
        };
    tokio::fs::create_dir_all(&base_downloads_dir).await?;

    let place_name_raw = data.place_name.clone().unwrap_or_else(|| "UnknownPlace".to_string());
    let safe_place_name =
        place_name_raw.replace(|c: char| !c.is_alphanumeric() && c != ' ' && c != '-', "_");

    let job_log_path = logs_dir.join(format!("job-{job_id}.txt")).to_string_lossy().to_string();
    let _ = app.emit(
        "spoofer-started",
        serde_json::json!({ "jobId": job_id, "logFilePath": job_log_path }),
    );

    let log_file = OpenOptions::new().create(true).append(true).open(&job_log_path).ok();

    let proxy_url = data.proxy_url.clone();
    let temp_log_file = Mutex::new(log_file);
    let temp_log = |msg: &str, level: &str| {
        let redacted = redact_log_message(msg);
        let _ = append_redacted_log_entry(&app, level, "spoofer", &redacted);
        let timestamp = chrono::Local::now().format("%Y-%m-%d %H:%M:%S");
        let formatted = format!("[{}] [{}] {}", timestamp, level.to_uppercase(), redacted);
        if let Ok(mut lock) = temp_log_file.lock() {
            if let Some(file) = lock.as_mut() {
                let _ = writeln!(file, "{formatted}");
            }
        }
        let _ = app.emit("spoofer-log", serde_json::json!({ "message": redacted, "level": level }));
        match level {
            "error" => log::error!("[Spoofer] {redacted}"),
            "warn" => log::warn!("[Spoofer] {redacted}"),
            _ => log::info!("[Spoofer] {redacted}"),
        }
    };

    temp_log("Starting spoofer job...", "info");

    if let Some(url) = proxy_url.as_deref().filter(|s| !s.trim().is_empty()) {
        temp_log(&format!("Using HTTP proxy: {url}"), "info");
    }
    let client = crate::utils::get_http_client_with_proxy(proxy_url.as_deref());

    let cookie = data.cookie.clone().unwrap_or_default();
    let api_key = data.api_key.clone().unwrap_or_default();

    if cookie.trim().len() < 50 {
        temp_log("A valid Roblox cookie is required before spoofing.", "error");
        let _ = app.emit("spoofer-result", serde_json::json!({"success": false, "output": "Missing Roblox cookie", "jobId": job_id, "logFilePath": job_log_path}));
        finish_spoofer_job(&job_id);
        return Ok(());
    }

    let assets_str = data.assets.clone().unwrap_or_default();
    let mut parsed_assets: Vec<ParsedAsset> = Vec::new();
    if let Ok(arr) = serde_json::from_str::<Vec<serde_json::Value>>(&assets_str) {
        for val in arr {
            if let (Some(id), Some(t)) =
                (val.get("id").and_then(|v| v.as_str()), val.get("type").and_then(|v| v.as_str()))
            {
                let raw_value =
                    val.get("rawValue").and_then(|v| v.as_str()).map(ToString::to_string);
                let name = val.get("name").and_then(|v| v.as_str()).map(ToString::to_string);
                parsed_assets.push((id.to_string(), t.to_string(), raw_value, name));
            }
        }
    } else {
        let parts: Vec<&str> = assets_str
            .split(|c: char| c.is_whitespace() || c == ',' || c == '[' || c == ']')
            .filter(|s| !s.is_empty())
            .collect();
        for p in parts {
            if let Ok(id) = p.parse::<u64>() {
                parsed_assets.push((
                    id.to_string(),
                    if data.spoof_sounds.unwrap_or(false) {
                        "audio".to_string()
                    } else {
                        "animation".to_string()
                    },
                    None,
                    Some(format!("Asset {id}")),
                ));
            }
        }
    }

    if parsed_assets.is_empty() {
        temp_log("No valid numeric asset IDs found in input.", "error");
        let _ = app.emit("spoofer-result", serde_json::json!({"success": false, "output": "No valid IDs", "jobId": job_id, "logFilePath": job_log_path}));
        finish_spoofer_job(&job_id);
        return Ok(());
    }

    let skip_existing_replacements = data.skip_existing_replacements.unwrap_or(true);
    let existing_replacements: HashMap<String, String> = data
        .existing_replacements
        .as_ref()
        .and_then(|value| value.0.as_object().cloned())
        .map(|entries| {
            entries
                .into_iter()
                .filter_map(|(key, value)| {
                    value.as_str().map(|replacement| (key, replacement.to_string()))
                })
                .collect()
        })
        .unwrap_or_default();

    let permission_ids = data
        .permission_asset_ids
        .as_deref()
        .filter(|_| data.grant_permissions.is_some())
        .unwrap_or_default();
    let (mut queued_assets, asset_results) =
        prepare_asset_queue(&mut parsed_assets, permission_ids);

    if parsed_assets.is_empty() {
        temp_log("No assets left to process after deduplication and replacement filters.", "warn");
        let _ = app.emit("spoofer-result", serde_json::json!({"success": true, "output": "Nothing to process", "jobId": job_id, "logFilePath": job_log_path, "replacements": {}, "assetResults": []}));
        finish_spoofer_job(&job_id);
        return Ok(());
    }

    let total = queued_assets.len();
    let account_id = data.account.as_ref().and_then(|account| selected_account_id(&account.0));
    let mut cached_outcomes = HashMap::new();
    for (id, asset_type, _, name) in &parsed_assets {
        let reused = existing_replacements.get(id).filter(|new_id| {
            skip_existing_replacements
                && cached_owner_matches(new_id, account_id.as_deref(), data.group_id.as_deref())
        });
        if let Some(new_id) = reused {
            cached_outcomes.insert(
                id.clone(),
                serde_json::json!({
                    "id": id, "name": name, "type": asset_type, "success": true, "skipped": true,
                    "reason": "already_uploaded", "newId": new_id,
                }),
            );
        } else if data.skip_owned.unwrap_or(false)
            && cached_owner_matches(id, account_id.as_deref(), data.group_id.as_deref())
        {
            cached_outcomes.insert(id.clone(), serde_json::json!({
                "id": id, "name": name, "type": asset_type, "success": true, "skipped": true, "reason": "owned",
            }));
        }
    }
    let _ = app.emit(
        "spoofer-queued",
        serde_json::json!({
            "jobId": job_id, "total": total,
            "assets": queued_assets,
        }),
    );
    // Permission-only IDs are handled after uploads, outside the cancellation sweep.
    queued_assets.truncate(parsed_assets.len());
    temp_log(&format!("Found {total} asset(s) to process."), "info");

    let forced_place_ids = valid_place_ids(data.force_place_ids.as_deref());
    let forced_place_id = first_valid_place_id(data.force_place_ids.as_deref());
    if let Some(place_id) = forced_place_id.as_deref() {
        temp_log(&format!("Using forced Place ID {place_id} for asset delivery."), "info");
    } else {
        temp_log("No forced Place ID specified; candidate Place IDs will be automatically resolved from asset creators.", "info");
    }

    let batch_assets: Vec<_> = parsed_assets
        .iter()
        .filter(|(id, _, _, _)| !cached_outcomes.contains_key(id))
        .map(|(id, t, _, _)| (id.clone(), t.clone()))
        .collect();
    let asset_ids: Vec<_> = batch_assets.iter().map(|(id, _)| id.clone()).collect();
    let total_assets = asset_ids.len();
    let preserve_metadata = data.preserve_metadata.unwrap_or(true);
    let mut batch_urls = HashMap::new();

    // Neither asset delivery nor universe resolution depends on the metadata
    // CSRF token. Start all three together, skipping setup on fully cached jobs.
    let resolve_universe = async {
        if total_assets == 0 {
            return None;
        }
        let place = forced_place_id.clone()?;
        crate::commands::spoofer::get_universe_id_from_place_id(place, cookie.clone()).await.ok()
    };
    let resolve_urls = async {
        if total_assets == 0 {
            return Ok(HashMap::new());
        }
        crate::commands::spoofer::batch_get_download_urls_for_assets(
            app.clone(),
            batch_assets,
            cookie.clone(),
            forced_place_id.clone(),
            data.asset_force_place_ids.as_ref(),
        )
        .await
    };
    let metadata = async {
        if total_assets == 0 {
            return (String::new(), (HashMap::new(), BatchCreatorInfo::new()));
        }
        let csrf = crate::commands::auth::get_csrf_token(app.clone(), cookie.clone())
            .await
            .unwrap_or_default();
        let details = if preserve_metadata {
            temp_log("Fetching asset metadata in batch...", "info");
            batch_fetch_asset_details(&asset_ids, &cookie, &csrf, &client).await
        } else {
            (HashMap::new(), BatchCreatorInfo::new())
        };
        (csrf, details)
    };
    let (universe_id, urls, (csrf_token, (batch_metadata, fetched_creators))) = tokio::select! {
        prepared = async { tokio::join!(resolve_universe, resolve_urls, metadata) } => prepared,
        () = cancellation(&job_id) => {
            let _ = app.emit("spoofer-result", serde_json::json!({
                "jobId":job_id, "success":false, "cancelled":true,
                "output":"Job cancelled during preparation", "assetResults":[], "replacements":{}
            }));
            return Ok(());
        }
    };
    if let Some(ref uid) = universe_id {
        temp_log(&format!("Resolved universe {uid} for post-upload asset permissions."), "info");
    }
    if let Ok(urls) = urls {
        if urls.is_empty() && total_assets > 0 {
            temp_log(
                &format!(
                    "Batch download-URL endpoint returned 0 of {total_assets} URLs. Usually means the cookie or forced Place ID can't see these assets on Roblox -- falling back to per-asset resolution, but expect most downloads to fail if the auth issue is real."
                ),
                "warn",
            );
        } else if urls.len() < total_assets {
            temp_log(
                &format!(
                    "Batch endpoint resolved {}/{total_assets} download URLs; the remaining {} will fall back to per-asset resolution.",
                    urls.len(),
                    total_assets - urls.len()
                ),
                "info",
            );
        } else if total_assets > 0 {
            temp_log(&format!("Batch endpoint resolved all {} download URLs.", urls.len()), "info");
        }
        batch_urls = urls;
    } else {
        temp_log("Failed to resolve download URLs via batch endpoint. Falling back to individual resolution.", "warn");
    }

    if preserve_metadata && !asset_ids.is_empty() {
        if !fetched_creators.is_empty() {
            let creator_count = fetched_creators.len();
            if tokio::task::spawn_blocking(move || {
                crate::commands::spoofer::download::resolution::prewarm_creator_info_cache(
                    fetched_creators,
                );
            })
            .await
            .is_ok()
            {
                temp_log(
                    &format!("Cached creator information for {creator_count} assets."),
                    "info",
                );
            }
        }
        if batch_metadata.is_empty() {
            temp_log(
                &format!(
                    "Batch metadata endpoint returned 0 of {} results. This usually means Roblox refused to serve details for these assets to the current cookie -- downloads will still be attempted, but any placeholder-image responses will be skipped rather than uploaded as fake replacements.",
                    asset_ids.len()
                ),
                "warn",
            );
        } else if batch_metadata.len() < asset_ids.len() {
            temp_log(
                &format!(
                    "Resolved metadata for {}/{} assets ({} skipped by Roblox).",
                    batch_metadata.len(),
                    asset_ids.len(),
                    asset_ids.len() - batch_metadata.len()
                ),
                "info",
            );
        } else {
            temp_log(
                &format!("Resolved metadata for all {} assets.", batch_metadata.len()),
                "info",
            );
        }
    }

    let total_pre = asset_ids.len();
    let forced_place_present = !forced_place_ids.is_empty();
    let enable_archive_recovery = data.enable_archive_recovery.unwrap_or(false);
    let cheap_gate = should_fast_fail_on_empty_batches(
        preserve_metadata,
        total_pre,
        forced_place_present,
        batch_metadata.is_empty(),
        batch_urls.is_empty(),
        false,
        enable_archive_recovery,
    );
    let discovery_found_places = if cheap_gate {
        match asset_ids.first() {
            Some(sample) => sample_discovery_reachable(&app, &cookie, sample).await,
            None => false,
        }
    } else {
        false
    };
    if should_fast_fail_on_empty_batches(
        preserve_metadata,
        total_pre,
        forced_place_present,
        batch_metadata.is_empty(),
        batch_urls.is_empty(),
        discovery_found_places,
        enable_archive_recovery,
    ) {
        temp_log(
            "No accessible asset data was returned by Roblox. Check the selected account, asset permissions and place context before retrying.",
            "error",
        );
        let _ = app.emit(
            "spoofer-result",
            serde_json::json!({
                "success": false,
                "output": "No accessible asset data was returned; processing stopped before upload.",
                "jobId": job_id,
                "logFilePath": job_log_path,
                "replacements": {},
                "assetResults": []
            }),
        );
        finish_spoofer_job(&job_id);
        return Ok(());
    }

    let (max_concurrency, max_download_concurrency) = transfer_limits(&data);
    crate::commands::spoofer::configure_adaptive_concurrency(max_download_concurrency);
    crate::commands::spoofer::configure_upload_concurrency(max_concurrency);

    let mut excluded_users =
        crate::commands::spoofer::parse_excluded_id_list(data.excluded_user_ids.as_deref());
    excluded_users.insert("1".to_string());
    let excluded_groups =
        crate::commands::spoofer::parse_excluded_id_list(data.excluded_group_ids.as_deref());

    let account = data.account.clone().unwrap_or_else(|| {
        crate::commands::AnyValue(
            serde_json::json!({"id": "unknown", "name": "Unknown", "avatarUrl": ""}),
        )
    });

    let log_file_extracted = temp_log_file.into_inner().unwrap_or(None);

    let ctx = Arc::new(JobContext {
        job_id: job_id.clone(),
        cookie,
        fallback_cookies: data.fallback_cookies.clone(),
        upload_job: UploadJob::new(
            std::path::Path::new(&job_log_path),
            &api_key,
            account_id.as_deref(),
        ),
        api_key,
        group_id: data.group_id.clone(),
        upload_types: data.upload_types.clone().unwrap_or_else(|| {
            vec![
                "animation".into(),
                "audio".into(),
                "image".into(),
                "mesh".into(),
                "script_ref".into(),
            ]
        }),
        account_id,
        forced_place_ids,
        safe_place_name,
        place_name_raw,
        base_downloads_dir: base_downloads_dir.clone(),
        universe_id,
        csrf_token,
        downloads_root: base_downloads_dir.to_string_lossy().to_string(),
        excluded_users,
        excluded_groups,
        proxy_url,
        batch_urls,
        batch_metadata,
        enable_archive_recovery,
        operation_poll_interval_ms: data.operation_poll_interval_ms,
        total_assets: total,
        interrupted: AtomicBool::new(false),
        creator_place_ids_cache: dashmap::DashMap::new(),
        replacements: dashmap::DashMap::new(),
        asset_results: Mutex::new(asset_results),
        log_file: Mutex::new(log_file_extracted),
        discoveries: Mutex::new(Vec::new()),
        permission_tasks: Mutex::new(tokio::task::JoinSet::new()),
        permission_semaphore: Arc::new(Semaphore::new(PERMISSION_GRANT_CONCURRENCY)),
        permission_results: Arc::new(dashmap::DashMap::new()),
        client,
        app: app.clone(),
    });

    let skip_owned = data.skip_owned.unwrap_or(false);
    let stream = stream::iter(parsed_assets.into_iter().enumerate());

    const PER_ASSET_TIMEOUT_SECS: u64 = 600;

    stream
        .for_each_concurrent(max_concurrency, |(i, (asset_id, asset_type, raw_value, asset_name))| {
            let ctx = Arc::clone(&ctx);
            let cached_outcome = cached_outcomes.get(&asset_id).cloned();

            async move {
                if let Some(result) = cached_outcome {
                    if let Some(new_id) = result.get("newId").and_then(|value| value.as_str()) {
                        ctx.replacements.insert(asset_id.clone(), serde_json::Value::String(new_id.to_string()));
                    }
                    ctx.record_result(result);
                    return;
                }
                let exact_name = ctx.batch_metadata
                    .get(&asset_id)
                    .map(|d| d.name.clone())
                    .or_else(|| asset_name.clone().filter(|n| n != "Unknown" && n != "Animations" && !n.starts_with("Asset ")))
                    .or_else(|| asset_name.clone())
                    .unwrap_or_else(|| format!("Asset {asset_id}"));

                let asset_id_for_timeout = asset_id.clone();
                let exact_name_for_timeout = exact_name.clone();
                let asset_type_for_timeout = asset_type.clone();
                let ctx_for_timeout = Arc::clone(&ctx);

                let task_body = async move {

                // Downloads and POSTs have separate feedback and capacity.
                // Keep the outer stream bounded through processing and cleanup.
                if ctx.interrupted.load(Ordering::Relaxed) {
                    return;
                }
                let download_permit = crate::commands::spoofer::acquire_adaptive_permit().await;
                if ctx.interrupted.load(Ordering::Relaxed) {
                    return;
                }
                if let Err(e) = wait_if_paused(&ctx.job_id).await {
                    let _ = append_log_entry(&ctx.app, "warn", "spoofer", &e.to_string());
                    ctx.interrupted.store(true, Ordering::Relaxed);
                    return;
                }

                ctx.transition(&asset_id, "resolving_location", "Checking asset owner");

                if crate::commands::spoofer::should_skip_asset_for_spoofing(
                    ctx.app.clone(),
                    &asset_id,
                    &ctx.cookie,
                    skip_owned,
                    ctx.account_id.as_deref(),
                    ctx.group_id.as_deref(),
                    &ctx.excluded_users,
                    &ctx.excluded_groups,
                )
                .await
                {

                    ctx.record_result(serde_json::json!({
                        "id": asset_id, "name": exact_name, "type": asset_type, "success": true, "skipped": true, "reason": "filtered"
                    }));
                    return;
                }

                ctx.log(&format!("Processing asset {asset_id} ({}/{})", i + 1, total), "info");

                let mapped_type_name = match asset_type.as_str() {
                    "audio" => "Audio",
                    "mesh" => "Mesh",
                    "image" => "Image",
                    "script_ref" => "Script",
                    "plugin" => "Plugin",
                    _ => "Animation",
                };

                let folder_type_name = match mapped_type_name {
                    "Audio" => "Sounds",
                    "Animation" => "Animations",
                    "Mesh" => "Meshes",
                    "Image" => "Images",
                    "Script" => "Scripts",
                    "Plugin" => "Plugins",
                    _ => "Assets",
                };

                let downloads_dir = ctx.base_downloads_dir.join(&ctx.safe_place_name).join(folder_type_name);
                let _ = tokio::fs::create_dir_all(&downloads_dir).await;

                let file_ext = if mapped_type_name == "Audio" {
                    "ogg"
                } else if mapped_type_name == "Image" {
                    "png"
                } else if asset_type == "raw_keyframe_sequence" {
                    "rbxmx"
                } else {
                    "rbxm"
                };
                let direct_url = if asset_type == "plugin" { None } else { ctx.batch_urls.get(&asset_id).cloned() };

                let is_download_only = asset_type == "script_ref" || asset_type == "video" || !ctx.upload_types.contains(&asset_type) || asset_type == "plugin";
                let file_name = if is_download_only {
                    let safe_name = exact_name.replace(|c: char| !c.is_alphanumeric() && c != ' ' && c != '_' && c != '-', "_");
                    format!("{safe_name}.{file_ext}")
                } else {
                    format!("{asset_id}.{file_ext}")
                };

                let file_path = downloads_dir.join(file_name).to_string_lossy().to_string();

                // Creator place lookup is only needed when the batch-resolved direct
                // URL fails (or there is none), so it is deferred into the download.
                let (place_id_arg, deferred_place_ids): (Option<String>, Option<crate::commands::spoofer::DeferredPlaceIds>) =
                    if ctx.forced_place_ids.is_empty() {
                        (None, Some(Box::pin(resolve_creator_place_ids(Arc::clone(&ctx), asset_id.clone()))))
                    } else {
                        (Some(ctx.forced_place_ids.join(",")), None)
                    };
                let mut remove_download_file = false;

                ctx.transition(&asset_id, "downloading", "Downloading");
                let dl_res = if asset_type == "raw_keyframe_sequence" {
                    if let Some(raw_xml) = &raw_value {
                        let full_xml = format!("<roblox xmlns:xmime=\"http://www.w3.org/2005/05/xmlmime\" xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" xsi:noNamespaceSchemaLocation=\"http://www.roblox.com/roblox.xsd\" version=\"4\">\n{}\n</roblox>", raw_xml);
                        if let Err(e) = tokio::fs::write(&file_path, full_xml).await {
                            Err(crate::error::AppError::Io(e))
                        } else {
                            Ok(crate::commands::spoofer::DownloadResult { success: true, file_path: Some(file_path.clone()), error: None, resolved_place_id: None })
                        }
                    } else {
                        Err(crate::error::AppError::Custom("Cannot spoof KeyframeSequences from binary .rbxl files. Please save the place as .rbxlx or use the Studio Plugin instead.".into()))
                    }
                } else {
                    crate::commands::spoofer::download_asset_with_deferred_places(
                        ctx.app.clone(), direct_url, ctx.cookie.clone(), ctx.fallback_cookies.clone(), file_path.clone(), format!("{}:dl:{asset_id}", ctx.job_id), exact_name.clone(), asset_id.clone(), Some(asset_type.clone()), place_id_arg, deferred_place_ids, ctx.enable_archive_recovery, ctx.proxy_url.clone()
                    ).await
                };

                drop(download_permit);

                match dl_res {
                    Ok(res) if res.success => {
                        let download_only = asset_type == "script_ref" || asset_type == "video" || !ctx.upload_types.contains(&asset_type) || asset_type == "plugin";
                        if download_only {
                            if let Some(place_id) = res.resolved_place_id {
                                if let Ok(mut disc) = ctx.discoveries.lock() {
                                    disc.push((asset_id.clone(), place_id));
                                }
                            }


                            ctx.record_result(serde_json::json!({
                                "id": asset_id,
                                "name": exact_name,
                                "type": asset_type,
                                "success": true,
                                "reason": "downloaded",
                                "localPath": file_path,
                            }));
                            return;
                        }

                        if ctx.interrupted.load(Ordering::Relaxed) {
                            return;
                        }

                        if wait_if_paused(&ctx.job_id).await.is_err() {
                            ctx.interrupted.store(true, Ordering::Relaxed);
                            return;
                        }
                        let upload_user_id = if ctx.group_id.is_none() { ctx.account_id.clone() } else { None };
                        if ctx.group_id.is_none() && upload_user_id.is_none() {

                            ctx.record_result(serde_json::json!({ "id": asset_id, "name": exact_name, "type": asset_type, "success": false, "stage": "upload", "errorReason": "No valid user ID" }));
                            return;
                        }

                        let details = if preserve_metadata {
                            match ctx.batch_metadata.get(&asset_id) {
                                Some(cached) => Some(cached.clone()),
                                None => fetch_asset_details(&asset_id, &ctx.cookie, &ctx.client).await,
                            }
                        } else {
                            None
                        };
                        let AssetDetails { name: final_name, description: final_description } =
                            details.unwrap_or_else(|| AssetDetails {
                                name: if preserve_metadata { exact_name.clone() } else { "Spoofed Asset".into() },
                                description: "Uploaded by TrapSpoofer.".into(),
                            });

                        // Permission grants run concurrently in the job's permission pool.
                        let sink_ctx = Arc::clone(&ctx);
                        let permission_sink: crate::commands::spoofer::PermissionSink =
                            Arc::new(move |new_asset_id, universe_id| sink_ctx.spawn_permission_grant(new_asset_id, universe_id));
                        let cache_clip = async {
                            if mapped_type_name != "Animation" {
                                return;
                            }
                            if let Err(error) = crate::commands::place_file::cache_animation_source(
                                &ctx.app, &file_path, &asset_id,
                            ).await {
                                ctx.log(&format!(
                                    "Could not cache original animation {asset_id} for native file export: {error}. Export will try downloading the clip again."
                                ), "warn");
                            }
                        };
                        ctx.transition(&asset_id, "uploading", "Uploading and processing");
                        let upload = crate::commands::spoofer::publish_asset_with_hooks(
                            ctx.app.clone(), file_path.clone(), final_name, final_description, ctx.cookie.clone(), ctx.csrf_token.clone(), ctx.group_id.clone(), format!("{}:up:{asset_id}", ctx.job_id), Some(mapped_type_name.to_string()), Some(ctx.api_key.clone()), upload_user_id, Some(asset_id.clone()), ctx.universe_id.clone(), Some(ctx.downloads_root.clone()), ctx.proxy_url.clone(), ctx.operation_poll_interval_ms,
                            crate::commands::spoofer::PublishHooks { job_id: Some(ctx.job_id.clone()), upload_job: Some(Arc::clone(&ctx.upload_job)), permission_sink: Some(permission_sink), ..Default::default() },
                        );
                        let (up_res, ()) = tokio::join!(upload, cache_clip);

                        match up_res {
                            Ok(up) if up.success => {
                                let new_id = up.asset_id.unwrap_or_default();
                                ctx.log(&format!("Upload successful! New ID: {new_id}"), "success");
                                ctx.replacements.insert(asset_id.clone(), serde_json::Value::String(new_id.clone()));
                                ctx.record_result(serde_json::json!({ "id": asset_id, "name": exact_name, "type": asset_type, "success": true, "newId": new_id }));

                                if let Some(place_id) = res.resolved_place_id {
                                    if let Ok(mut disc) = ctx.discoveries.lock() {
                                        disc.push((asset_id.clone(), place_id));
                                    }
                                }
                                remove_download_file = true;
                            }
                            Ok(up) if up.error.as_deref() == Some(crate::commands::spoofer::upload::UPLOAD_CANCELLED) => {
                                ctx.interrupted.store(true, Ordering::Relaxed);
                                return;
                            }
                            Ok(up) => {
                                let err_msg = up.error.unwrap_or_default();
                                ctx.log(&format!("Upload failed for {asset_id}: {err_msg}"), "error");
                                ctx.record_result(serde_json::json!({ "id": asset_id, "name": exact_name, "type": asset_type, "success": false, "stage": "upload", "errorReason": err_msg }));
                            }
                            Err(e) => {

                                let e_str = e.to_string();
                                ctx.log(&format!("Upload error for {asset_id}: {e_str}"), "error");
                                ctx.record_result(serde_json::json!({ "id": asset_id, "name": exact_name, "type": asset_type, "success": false, "stage": "upload", "errorReason": e_str }));
                                if matches!(e, crate::error::AppError::UploadAuthorization(_))
                                    && !ctx.interrupted.swap(true, Ordering::Relaxed) {
                                        ctx.log(
                                            "Halting this job because Roblox rejected upload authorization. Check the account or API key and the selected creator permissions before retrying.",
                                            "warn",
                                        );
                                    }
                            }
                        }
                    }
                    Ok(res) => {

                        let err_msg = res.error.unwrap_or_default();
                        let is_upstream_inaccessible = err_msg.contains("Permission Denied") || err_msg.contains("Asset is private") || err_msg.contains("copylocked") || err_msg.contains("Conflict: Asset delivery blocked") || err_msg.contains("Not Found: Asset");
                        let (level, msg) = if is_upstream_inaccessible {
                            let reason = if err_msg.contains("Not Found") {
                                "asset or place is deleted or invalid"
                            } else if err_msg.contains("Conflict") {
                                "your account or forced Place ID doesn't have access"
                            } else {
                                "private, copylocked, or from a deleted place"
                            };
                            ("warn", format!("Skipped {asset_id} ({reason})."))
                        } else {
                            ("error", format!("Download failed for {asset_id}: {err_msg}"))
                        };
                        ctx.log(&msg, level);
                        ctx.record_result(serde_json::json!({ "id": asset_id, "name": exact_name, "type": asset_type, "success": false, "stage": "download", "errorReason": err_msg }));
                    }
                    Err(e) => {

                        let raw = e.to_string();

                        let human = if raw.contains("error decoding response body") {
                            "Roblox cut the connection mid-download (or sent a corrupt/gzipped body). Retries didn't recover -- try again in a moment.".to_string()
                        } else if raw.contains("timed out") || raw.contains("timeout") {
                            "Download timed out. Roblox is likely rate-limiting or slow -- try again shortly.".to_string()
                        } else if raw.contains("ConnectionReset") || raw.contains("connection reset") {
                            "Roblox reset the connection during download. Usually transient.".to_string()
                        } else if raw.contains("dns error") {
                            "DNS lookup failed for a Roblox host. Check your network / VPN.".to_string()
                        } else {
                            raw.clone()
                        };
                        ctx.log(&format!("Download error for {asset_id}: {human}"), "error");
                        ctx.record_result(serde_json::json!({ "id": asset_id, "name": exact_name, "type": asset_type, "success": false, "stage": "download", "errorReason": raw }));
                    }
                }

                if remove_download_file {
                    let _ = tokio::fs::remove_file(&file_path).await;
                }
                };

                // Racing against cancellation drops the in-flight work (and its
                // global concurrency permits) right away; the loop after the
                // stream records the asset as cancelled.
                let timed_out = tokio::select! {
                    result = tokio::time::timeout(
                        std::time::Duration::from_secs(PER_ASSET_TIMEOUT_SECS),
                        task_body,
                    ) => result.is_err(),
                    () = cancellation(&ctx_for_timeout.job_id) => {
                        ctx_for_timeout.interrupted.store(true, Ordering::Relaxed);
                        false
                    }
                };
                if timed_out {

                    if ctx_for_timeout.replacements.contains_key(&asset_id_for_timeout) {
                        ctx_for_timeout.log(
                            &format!(
                                "Asset {asset_id_for_timeout} uploaded successfully but its cleanup hung; abandoning cleanup so the job can finish."
                            ),
                            "warn",
                        );
                    } else {

                        let msg = format!(
                            "Timed out processing asset {asset_id_for_timeout} after {PER_ASSET_TIMEOUT_SECS}s; giving up so the job can finish."
                        );
                        ctx_for_timeout.log(&msg, "warn");
                        ctx_for_timeout.record_result(serde_json::json!({
                            "id": asset_id_for_timeout,
                            "name": exact_name_for_timeout,
                            "type": asset_type_for_timeout,
                            "success": false,
                            "stage": "timeout",
                            "errorReason": "per-asset timeout"
                        }));
                    }
                }
            }
        })
        .await;

    if let Ok(results) = ctx.asset_results.lock() {
        queued_assets.retain(|asset| results.pending_ids.contains(&asset.id));
    }
    for asset in queued_assets {
        ctx.record_result(serde_json::json!({
            "id": asset.id, "name": asset.name, "type": asset.kind, "success": false, "cancelled": true,
            "reason": "cancelled", "errorReason": "Job stopped before this asset finished",
        }));
    }
    ctx.drain_permission_grants().await;
    let permissions = PermissionSession::new(
        &ctx.cookie,
        &ctx.api_key,
        &ctx.upload_job.current_csrf(&ctx.csrf_token),
    );
    if let (Some(ids), Some(grant)) = (&data.permission_asset_ids, &data.grant_permissions) {
        let mut seen = HashSet::with_capacity(ids.len());
        let ids: Vec<_> = ids.iter().filter(|id| seen.insert(*id)).cloned().collect();
        let mut statuses = std::pin::pin!(permission_statuses(&ctx, &permissions, grant, &ids));
        while let Some((position, permission)) = statuses.next().await {
            let Some(id) = ids.get(position) else {
                continue;
            };
            let Some(permission) = permission else {
                ctx.record_result(serde_json::json!({
                    "id":id,"type":"permission","success":false,"cancelled":true
                }));
                continue;
            };
            ctx.record_result(
                serde_json::json!({"id":id,"type":"permission","name":format!("Asset {id}"),
                "assetId":id,"newId":id,"success":permission["status"]=="granted",
                "errorReason":permission.get("reason"),"permission":permission}),
            );
        }
    }

    let AssetResults {
        entries: mut final_asset_results, success, skipped, failed, cancelled, ..
    } = ctx
        .asset_results
        .lock()
        .map(|mut results| std::mem::take(&mut *results))
        .unwrap_or_default();
    let interrupted_flag = ctx.interrupted.load(Ordering::Relaxed) || cancelled > 0;

    let completed_successfully = !interrupted_flag && failed == 0;
    let status = if completed_successfully {
        "successful"
    } else if success == 0 {
        "errored"
    } else {
        "partially_finished"
    };

    for result in &mut final_asset_results {
        if result.get("permission").is_some() {
            continue;
        }
        result["permission"] = result
            .get("newId")
            .and_then(serde_json::Value::as_str)
            .and_then(|id| ctx.permission_results.get(id).map(|status| status.clone()))
            .unwrap_or_else(|| serde_json::json!({"status": "not_requested"}));
    }
    if let Some(grant) = data.grant_permissions.as_ref().filter(|grant| grant.enabled) {
        let (indices, new_ids): (Vec<usize>, Vec<String>) = final_asset_results
            .iter()
            .enumerate()
            .filter(|(_, result)| result["type"] != "permission")
            .filter_map(|(index, result)| {
                result
                    .get("newId")
                    .and_then(serde_json::Value::as_str)
                    .map(|new_id| (index, new_id.to_string()))
            })
            .unzip();
        let mut statuses = std::pin::pin!(permission_statuses(&ctx, &permissions, grant, &new_ids));
        while let Some((position, Some(permission))) = statuses.next().await {
            if let Some(result) =
                indices.get(position).and_then(|index| final_asset_results.get_mut(*index))
            {
                result["permission"] = permission;
            }
        }
    }
    let end_time = chrono::Utc::now();
    let elapsed = started.elapsed();
    let duration_ms = elapsed.as_millis().min(i64::MAX as u128) as i64;
    let confirmed = final_asset_results
        .iter()
        .filter(|result| {
            result["success"] == true
                && result["skipped"] != true
                && result["type"] != "permission"
                && result["newId"].as_str().is_some_and(|id| !id.is_empty() && result["id"] != id)
        })
        .count();
    let uploads_per_second = confirmed as f64 / elapsed.as_secs_f64().max(0.001);
    let final_replacements: serde_json::Map<String, serde_json::Value> =
        ctx.replacements.iter().map(|kv| (kv.key().clone(), kv.value().clone())).collect();

    let report = ctx.upload_job.finish();
    let job = serde_json::json!({
        "id": job_id.clone(),
        "sessionUploadStats": report.stats,
        "uploadAuth": report.auth,
        "uploadLogPath": report.path,
        "status": status,
        "startTime": start_time.to_rfc3339(),
        "endTime": end_time.to_rfc3339(),
        "durationMs": duration_ms,
        "account": account,
        "group": data.group,
        "assetResults": final_asset_results,
        "config": {
            "assets": asset_ids.join(","),
            "groupId": data.group_id,
            "spoofSounds": data.spoof_sounds.unwrap_or(false),
            "uploadTypes": ctx.upload_types,
            "placeName": data.place_name,
            "kind": "spoof",
            "grantPermissions": data.grant_permissions,
            "permissionAssetIds": data.permission_asset_ids
        },
        "logFilePath": job_log_path.clone()
    });
    if let Err(error) = crate::commands::jobs::persist_job(&app, job).await {
        ctx.log(&format!("Could not save spoofing job history: {error}"), "error");
    }

    let summary = format!(
        "Spoofing job finished in {:.2}s ({}ms/asset avg). Confirmed uploads: {confirmed} ({uploads_per_second:.2}/s).\nTotal Assets: {} | Completed: {} | Skipped: {} | Failed: {} | Cancelled: {}",
        (duration_ms as f64) / 1000.0,
        if total > 0 { duration_ms / (total as i64) } else { 0 },
        total,
        success,
        skipped,
        failed,
        cancelled
    );
    ctx.log(&summary, if completed_successfully { "success" } else { "warn" });

    if total > 0 && success == 0 && failed > 0 {
        ctx.log(
            "Every asset failed. This is almost always an auth problem, not a bug -- the cookie or forced Place ID can't access these assets on Roblox. Try: (1) refreshing the ROBLOSECURITY cookie in Accounts, (2) picking a Place you actually own for the forced Place ID, (3) confirming the Open Cloud API key belongs to the same account/group.",
            "warn",
        );
    } else if total > 0 && failed > success && failed > total / 2 {
        ctx.log(
            &format!(
                "Over half the assets failed ({failed}/{total}). If most are 'placeholder image' or 'blocked by Roblox' errors, your cookie or forced Place ID probably doesn't have access to this creator's assets."
            ),
            "warn",
        );
    }

    if !final_replacements.is_empty() {
        ctx.log(
            &format!(
                "{} replacement(s) ready to apply. Save the selected place after applying them.",
                final_replacements.len()
            ),
            "info",
        );
    } else if success > 0 {
        ctx.log("Downloads completed; no uploaded IDs to apply.", "info");
    }

    let _ = app.emit(
        "spoofer-result",
        serde_json::json!({
            "success": completed_successfully,
            "partial": !completed_successfully && success > 0,
            "cancelled": cancelled > 0,
            "replacements": final_replacements,
            "output": format!("Processed {success}/{total} assets."),
            "jobId": job_id,
            "logFilePath": job_log_path,
            "assetResults": final_asset_results,
            "sessionUploadStats": report.stats
        }),
    );
    finish_spoofer_job(&job_id);

    let is_download_only = data.upload_types.as_ref().is_some_and(|types| {
        types.contains(&"download".to_string()) && !types.contains(&"upload".to_string())
    });
    if is_download_only {
        use tauri_plugin_opener::OpenerExt;
        let _ = tokio::fs::create_dir_all(&base_downloads_dir).await;
        let _ = app
            .opener()
            .open_path(base_downloads_dir.to_string_lossy().to_string(), None::<String>);
    }

    if completed_successfully {
        let discoveries = ctx
            .discoveries
            .lock()
            .map(|disc| disc.iter().cloned().collect::<HashMap<_, _>>())
            .unwrap_or_default();
        // Local-only cache; nothing is sent to any third-party server.
        for (asset_id, place_id) in discoveries {
            let _ =
                crate::commands::spoofer::remote_cache::push_discovery(asset_id, place_id).await;
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_concurrency_takes_precedence_over_saved_maximums() {
        let mut data: SpooferActionRequest = serde_json::from_value(serde_json::json!({
            "concurrent": false, "maxConcurrency": 100, "maxDownloadConcurrency": 10
        }))
        .expect("settings");
        assert_eq!(transfer_limits(&data), (1, 1));
        data.concurrent = Some(true);
        assert_eq!(transfer_limits(&data), (100, 10));
        data.max_concurrency = Some(4);
        assert_eq!(transfer_limits(&data), (4, 4));
        data.concurrent_downloading = Some(false);
        assert_eq!(transfer_limits(&data), (4, 1));
    }

    #[test]
    fn queue_counts_each_id_once_and_preserves_upload_metadata() {
        let mut uploads = vec![
            ("2".into(), "animation".into(), None, Some("Jump".into())),
            ("0".into(), "animation".into(), None, None),
            ("bad".into(), "animation".into(), None, None),
            ("2".into(), "audio".into(), None, None),
            ("1".into(), "mesh".into(), None, None),
        ];
        let permissions = ["3".into(), "2".into(), "3".into(), "4".into()];
        let (queue, results) = prepare_asset_queue(&mut uploads, &permissions);

        assert_eq!(uploads.len(), 2);
        assert_eq!(results.pending_ids.len(), queue.len());
        assert_eq!(
            serde_json::json!(queue),
            serde_json::json!([
                {"id": "2", "type": "animation", "name": "Jump"},
                {"id": "1", "type": "mesh", "name": null},
                {"id": "3", "type": "permission", "name": "Asset 3"},
                {"id": "4", "type": "permission", "name": "Asset 4"}
            ])
        );
    }

    #[test]
    fn results_keep_first_outcome_in_completion_order_and_only_count_queued_ids() {
        let mut uploads =
            ["1", "2", "3", "4"].map(|id| (id.to_string(), "audio".into(), None, None)).to_vec();
        let (queue, mut results) = prepare_asset_queue(&mut uploads, &[]);
        assert!(results.record(serde_json::json!({"success": true})).is_none());
        assert!(results.record(serde_json::json!({"id": "5", "success": true})).is_none());
        assert!(results.record(serde_json::json!({"id": "3", "success": true})).is_some());
        assert!(results.record(serde_json::json!({"id": "3", "cancelled": true})).is_none());
        assert!(results.record(serde_json::json!({"id": "2", "success": false})).is_some());
        assert!(results
            .record(serde_json::json!({"id": "4", "success": true, "skipped": true}))
            .is_some());
        assert_eq!(results.pending_ids, HashSet::from(["1".to_string()]));
        assert!(results.record(serde_json::json!({"id": "1", "cancelled": true})).is_some());

        assert!(results.pending_ids.is_empty());
        assert_eq!(results.entries.len(), queue.len());
        assert_eq!(
            (results.success, results.skipped, results.failed, results.cancelled),
            (1, 1, 1, 1)
        );
        let ids: Vec<_> = results.entries.iter().map(|row| &row["id"]).collect();
        assert_eq!(ids, ["3", "2", "4", "1"]);
    }

    #[test]
    fn test_first_valid_place_id() {
        assert_eq!(first_valid_place_id(None), None);
        assert_eq!(first_valid_place_id(Some("")), None);
        assert_eq!(first_valid_place_id(Some("abc, def")), None);
        assert_eq!(first_valid_place_id(Some("123")), Some("123".to_string()));
        assert_eq!(first_valid_place_id(Some("abc, 456, 789")), Some("456".to_string()));
        assert_eq!(first_valid_place_id(Some("  999  , 888 ")), Some("999".to_string()));
        assert_eq!(first_valid_place_id(Some("123a, 456")), Some("456".to_string()));
    }

    #[test]
    fn fast_fail_requires_no_recovery_path() {
        assert!(should_fast_fail_on_empty_batches(true, 10, false, true, true, false, false));

        assert!(!should_fast_fail_on_empty_batches(true, 10, false, true, true, true, false));

        assert!(!should_fast_fail_on_empty_batches(true, 10, true, true, true, false, false));

        assert!(!should_fast_fail_on_empty_batches(true, 10, false, false, true, false, false));
        assert!(!should_fast_fail_on_empty_batches(true, 10, false, true, false, false, false));

        assert!(!should_fast_fail_on_empty_batches(true, 4, false, true, true, false, false));

        assert!(!should_fast_fail_on_empty_batches(false, 10, false, true, true, false, false));
    }

    #[test]
    fn fast_fail_allows_explicit_archive_recovery_only() {
        for enable_archive_recovery in [None, Some(false), Some(true)] {
            assert_eq!(
                should_fast_fail_on_empty_batches(
                    true,
                    5,
                    false,
                    true,
                    true,
                    false,
                    enable_archive_recovery.unwrap_or(false),
                ),
                enable_archive_recovery != Some(true),
            );
        }
    }

    #[test]
    fn test_valid_place_ids() {
        assert!(valid_place_ids(None).is_empty());
        assert!(valid_place_ids(Some("abc, def")).is_empty());

        let ids = valid_place_ids(Some("123, abc, 456, 456,  789  "));
        assert_eq!(ids.len(), 3);
        assert_eq!(ids[0], "123");
        assert_eq!(ids[1], "456");
        assert_eq!(ids[2], "789");
    }

    #[test]
    fn test_numeric_value_to_string() {
        assert_eq!(numeric_value_to_string(&serde_json::json!(123)), Some("123".to_string()));
        assert_eq!(numeric_value_to_string(&serde_json::json!("456")), Some("456".to_string()));
        assert_eq!(numeric_value_to_string(&serde_json::json!("abc")), None);
        assert_eq!(numeric_value_to_string(&serde_json::json!("123a")), None);
        assert_eq!(numeric_value_to_string(&serde_json::json!(null)), None);
    }

    #[test]
    fn test_selected_account_id() {
        assert_eq!(selected_account_id(&serde_json::json!({ "id": 123 })), Some("123".to_string()));
        assert_eq!(
            selected_account_id(&serde_json::json!({ "id": "456" })),
            Some("456".to_string())
        );
        assert_eq!(selected_account_id(&serde_json::json!({ "id": "abc" })), None);
        assert_eq!(selected_account_id(&serde_json::json!({ "name": "cody" })), None);
    }

    #[test]
    fn recorded_results_keep_order_and_reject_duplicates() {
        let mut uploads = ["1", "2"].map(|id| (id.into(), "audio".into(), None, None)).to_vec();
        let (_, mut recorded) = prepare_asset_queue(&mut uploads, &[]);
        assert!(recorded.record(serde_json::json!({ "id": "1", "success": true })).is_some());
        assert!(recorded.record(serde_json::json!({ "id": "2", "success": false })).is_some());
        assert!(recorded.record(serde_json::json!({ "id": "1", "success": false })).is_none());
        assert!(recorded.record(serde_json::json!({ "success": true })).is_none());
        assert!(recorded.pending_ids.is_empty());
        let ids: Vec<_> =
            recorded.entries.iter().filter_map(|result| result["id"].as_str()).collect();
        assert_eq!(ids, ["1", "2"]);
        assert_eq!(recorded.entries[0]["success"], serde_json::json!(true));
    }
}
