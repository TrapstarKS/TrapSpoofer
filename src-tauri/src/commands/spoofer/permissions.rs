use super::{build_roblox_cookie_header, COOKIE};
use reqwest::header::USER_AGENT;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::Duration;
use tauri::Emitter;

#[derive(Clone, Deserialize, specta::Type)]
pub struct BatchGrantPermissionsRequest {
    #[specta(type = Vec<f64>)]
    pub asset_ids: Vec<u64>,
    pub subject_type: String,
    pub subject_ids: Vec<String>,
    pub action: String,
    pub api_key: Option<String>,
    pub cookie: Option<String>,
}

#[derive(Serialize, specta::Type)]
pub struct PermissionAssetResult {
    pub asset_id: String,
    pub success: bool,
    pub reason: Option<String>,
}

#[derive(Serialize, specta::Type)]
pub struct BatchGrantPermissionsResponse {
    #[specta(type = Vec<f64>)]
    pub success_asset_ids: Vec<u64>,
    #[specta(type = Vec<f64>)]
    pub failed_asset_ids: Vec<u64>,
    pub errors: Vec<String>,
    pub results: Vec<PermissionAssetResult>,
}

#[derive(Deserialize, specta::Type)]
pub struct GetAssetPermissionsRequest {
    pub asset_ids: Vec<String>,
    pub api_key: Option<String>,
    pub cookie: Option<String>,
}

#[derive(Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct AssetPermissionsResult {
    pub asset_id: String,
    pub success: bool,
    pub permissions: Vec<AssetPermission>,
    pub reason: Option<String>,
}

#[derive(Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
#[derive(Debug)]
pub struct AssetPermission {
    pub subject_type: String,
    pub subject_id: String,
    pub action: String,
}

pub fn sanitize_response(message: &str, cookie: Option<&str>, api_key: Option<&str>) -> String {
    let mut sanitized = message.to_owned();
    for secret in [cookie, api_key].into_iter().flatten().filter(|value| !value.is_empty()) {
        sanitized = sanitized.replace(secret, "[redacted]");
    }
    crate::commands::ipc::redact_log_message(&sanitized).chars().take(1200).collect()
}

fn emit_perm_log(app: &tauri::AppHandle, level: &str, msg: &str) {
    let _ = crate::commands::ipc::append_log_entry(app, level, "permissions", msg);
    let _ = app.emit("spoofer-log", json!({"message":msg,"level":level}));
}

fn valid_id(value: &str) -> bool {
    value.parse::<u64>().is_ok_and(|id| id > 0) && value.bytes().all(|byte| byte.is_ascii_digit())
}

fn subject_kind(value: &str) -> Result<(&'static str, bool), String> {
    match value.trim().to_ascii_lowercase().as_str() {
        "universe" | "experience" => Ok(("Universe", false)),
        "place" | "placeid" => Ok(("Universe", true)),
        "user" => Ok(("User", false)),
        "group" => Ok(("Group", false)),
        _ => Err("Subject type must be Universe, Place, User, or Group".into()),
    }
}

pub fn validate_permission_targets(subject_type: &str, ids: &[String]) -> Result<(), String> {
    subject_kind(subject_type)?;
    if ids.is_empty() || ids.iter().flat_map(|id| id.split(',')).any(|id| !valid_id(id.trim())) {
        return Err("Provide at least one positive numeric permission subject ID".into());
    }
    Ok(())
}

fn authenticated(
    builder: reqwest::RequestBuilder,
    cookie: Option<&str>,
    api_key: Option<&str>,
    csrf: &str,
) -> reqwest::RequestBuilder {
    if let Some(key) = api_key.filter(|key| !key.trim().is_empty()) {
        return builder.header("x-api-key", key);
    }
    let builder = builder
        .header(COOKIE, build_roblox_cookie_header(cookie.unwrap_or_default()))
        .header("origin", "https://create.roblox.com")
        .header("referer", "https://create.roblox.com/")
        .header(USER_AGENT, "RobloxStudio/WinInet");
    if csrf.is_empty() {
        builder
    } else {
        builder.header("x-csrf-token", csrf)
    }
}

static MAX_ATTEMPTS: AtomicU32 = AtomicU32::new(6);
static CONCURRENCY: AtomicUsize = AtomicUsize::new(2);
static MILLI_RPS: AtomicU32 = AtomicU32::new(3000);
static IN_FLIGHT: AtomicUsize = AtomicUsize::new(0);
static NEXT_SLOT: std::sync::Mutex<Option<tokio::time::Instant>> = std::sync::Mutex::new(None);

/// Process-wide limits for Roblox permission requests (shared by jobs and manual grants).
#[tauri::command]
#[specta::specta]
pub fn set_permission_rate_limit(max_attempts: u32, concurrency: u32, requests_per_second: f64) {
    MAX_ATTEMPTS.store(max_attempts.clamp(1, 10), Ordering::Relaxed);
    CONCURRENCY.store(concurrency.clamp(1, 16) as usize, Ordering::Relaxed);
    MILLI_RPS.store((requests_per_second.clamp(0.2, 20.0) * 1000.0) as u32, Ordering::Relaxed);
}

/// How many permission requests the process-wide limiter runs at once. Callers
/// that check several assets keep this many in flight, so a check never waits
/// out its own timeout behind its siblings.
pub fn request_concurrency() -> usize {
    CONCURRENCY.load(Ordering::Relaxed).max(1)
}

struct Slot;
impl Drop for Slot {
    fn drop(&mut self) {
        IN_FLIGHT.fetch_sub(1, Ordering::AcqRel);
    }
}

async fn acquire_slot() -> Slot {
    // ponytail: spin-wait limiter; replace with a resizable semaphore if contention grows.
    loop {
        if IN_FLIGHT.fetch_add(1, Ordering::AcqRel) < CONCURRENCY.load(Ordering::Relaxed) {
            break;
        }
        IN_FLIGHT.fetch_sub(1, Ordering::AcqRel);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // Own the slot before sleeping so cancellation also releases it.
    let guard = Slot;
    let interval =
        Duration::from_micros(1_000_000_000 / u64::from(MILLI_RPS.load(Ordering::Relaxed).max(1)));
    let wait_until = {
        let mut next = NEXT_SLOT.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let now = tokio::time::Instant::now();
        let slot = next.filter(|at| *at > now).unwrap_or(now);
        *next = Some(slot + interval);
        slot
    };
    tokio::time::sleep_until(wait_until).await;
    guard
}

fn backoff_ms(attempt: u32, retry_after: Option<u64>) -> u64 {
    let base = 1000u64.saturating_mul(2u64.saturating_pow(attempt)).min(30_000);
    retry_after.unwrap_or(base) + rand::random_range(0..=base / 4 + 250)
}

/// Prefix of errors that exhausted 429 retries; callers map it to RATE_LIMITED.
pub const RATE_LIMITED_PREFIX: &str = "RATE_LIMITED";

#[derive(Default)]
struct PermissionCsrf(Mutex<String>);

impl PermissionCsrf {
    fn current(&self) -> String {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    fn refresh(&self, sent: &str, token: &str) -> bool {
        let mut current = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        // A concurrent request may already have refreshed this job's token.
        if current.as_str() == sent && !token.is_empty() && token != sent {
            token.clone_into(&mut current);
        }
        current.as_str() != sent
    }
}

async fn request_with_retry(
    client: &reqwest::Client,
    method: reqwest::Method,
    url: &str,
    body: Option<&Value>,
    cookie: Option<&str>,
    api_key: Option<&str>,
    csrf: &PermissionCsrf,
) -> Result<Value, String> {
    let attempts = MAX_ATTEMPTS.load(Ordering::Relaxed).max(1);
    for attempt in 0..attempts {
        let last = attempt + 1 == attempts;
        let slot = acquire_slot().await;
        let sent_csrf = csrf.current();
        let mut builder =
            authenticated(client.request(method.clone(), url), cookie, api_key, &sent_csrf)
                .timeout(Duration::from_secs(30));
        if let Some(body) = body {
            builder = builder.header("content-type", "application/json-patch+json").json(body);
        }
        let sent = builder.send().await;
        drop(slot);
        let response = match sent {
            Ok(response) => response,
            Err(error) if last => {
                return Err(sanitize_response(
                    &format!("Permission request failed: {error}"),
                    cookie,
                    api_key,
                ))
            }
            Err(_) => {
                tokio::time::sleep(Duration::from_millis(backoff_ms(attempt, None) / 2)).await;
                continue;
            }
        };
        let status = response.status();
        if status == reqwest::StatusCode::FORBIDDEN
            && api_key.filter(|key| !key.is_empty()).is_none()
            && response
                .headers()
                .get("x-csrf-token")
                .and_then(|value| value.to_str().ok())
                .is_some_and(|token| csrf.refresh(&sent_csrf, token))
        {
            continue;
        }
        let retry_after = crate::utils::extract_retry_after(&response, Some(attempt));
        let throttled = status == reqwest::StatusCode::TOO_MANY_REQUESTS;
        if throttled || status.is_server_error() {
            let wait = backoff_ms(attempt, retry_after);
            if last || wait > 120_000 {
                let seconds = wait.div_ceil(1000).max(1);
                return Err(if throttled {
                    format!("{RATE_LIMITED_PREFIX}: Roblox rate-limited permission requests; retryAfterSeconds={seconds}")
                } else {
                    format!(
                        "Roblox permissions service returned HTTP {}; retryAfterSeconds={seconds}",
                        status.as_u16()
                    )
                });
            }
            tokio::time::sleep(Duration::from_millis(wait)).await;
            continue;
        }
        let text = response.text().await.unwrap_or_default();
        if !status.is_success() {
            let reason = serde_json::from_str::<Value>(&text)
                .ok()
                .map(|value| crate::utils::extract_human_error(&value, Some(status.as_u16())))
                .unwrap_or_else(|| format!("Permission request returned HTTP {}", status.as_u16()));
            return Err(sanitize_response(&reason, cookie, api_key));
        }
        if text.trim().is_empty() {
            return Ok(json!({}));
        }
        return serde_json::from_str(&text)
            .map_err(|_| "Roblox returned invalid permission response data".into());
    }
    Err("Permission request exhausted its retry attempts".into())
}

/// Place to universe mappings never change, and a permission job asks for the
/// same place once per asset; later grants reuse the first answer.
fn place_universes() -> &'static dashmap::DashMap<String, String> {
    static PLACE_UNIVERSES: std::sync::OnceLock<dashmap::DashMap<String, String>> =
        std::sync::OnceLock::new();
    PLACE_UNIVERSES.get_or_init(dashmap::DashMap::new)
}

fn parse_grant_response(value: &Value, asset_id: u64) -> Result<(), String> {
    if value.get("successAssetIds").and_then(Value::as_array).is_some_and(|ids| {
        ids.iter()
            .any(|id| id.as_u64() == Some(asset_id) || id.as_str() == Some(&asset_id.to_string()))
    }) {
        return Ok(());
    }
    let code = value
        .get("errors")
        .and_then(Value::as_array)
        .and_then(|errors| {
            errors
                .iter()
                .find(|error| error.get("assetId").and_then(Value::as_u64) == Some(asset_id))
        })
        .and_then(|error| error.get("code"))
        .and_then(Value::as_str)
        .unwrap_or("Roblox did not confirm this asset permission grant");
    Err(code.to_owned())
}

#[tauri::command]
#[specta::specta]
pub async fn batch_grant_asset_permissions(
    app: tauri::AppHandle,
    req: BatchGrantPermissionsRequest,
) -> crate::error::Result<BatchGrantPermissionsResponse> {
    let session = PermissionSession::new(
        req.cookie.as_deref().unwrap_or_default(),
        req.api_key.as_deref().unwrap_or_default(),
        "",
    );
    grant_permissions(
        &app,
        &session,
        &req.asset_ids,
        &req.subject_type,
        &req.subject_ids,
        &req.action,
        None,
    )
    .await
}

/// Shared by concurrent grants with the same job credentials.
pub(crate) struct PermissionSession<'a> {
    cookie: Option<&'a str>,
    api_key: Option<&'a str>,
    csrf: PermissionCsrf,
}

impl<'a> PermissionSession<'a> {
    pub(crate) fn new(cookie: &'a str, api_key: &'a str, csrf: &str) -> Self {
        let cookie = (!cookie.trim().is_empty()).then_some(cookie);
        let api_key = (!api_key.trim().is_empty()).then_some(api_key);
        let token = if cookie.is_some() && api_key.is_none() { csrf } else { "" };
        Self { cookie, api_key, csrf: PermissionCsrf(Mutex::new(token.into())) }
    }

    async fn universe_for_place(
        client: &reqwest::Client,
        place_id: &str,
    ) -> Result<String, String> {
        if let Some(universe_id) = place_universes().get(place_id) {
            return Ok(universe_id.value().clone());
        }
        // Public lookups must neither send nor overwrite the session's PATCH token.
        let value = request_with_retry(
            client,
            reqwest::Method::GET,
            &format!("https://apis.roblox.com/universes/v1/places/{place_id}/universe"),
            None,
            None,
            None,
            &PermissionCsrf::default(),
        )
        .await?;
        let universe_id = value
            .get("universeId")
            .and_then(Value::as_u64)
            .filter(|id| *id > 0)
            .ok_or("Could not resolve Place ID to a Universe ID")?
            .to_string();
        place_universes().insert(place_id.to_owned(), universe_id.clone());
        Ok(universe_id)
    }

    pub(crate) async fn status(
        &self,
        app: &tauri::AppHandle,
        asset_id: &str,
        grant: &crate::commands::ipc::job::publish::GrantPermissions,
        granted_universe: Option<&str>,
    ) -> Value {
        if !grant.enabled {
            return json!({"status":"not_requested"});
        }
        let Ok(asset_id) = asset_id.parse::<u64>() else {
            return json!({"status":"failed","reason":"Invalid asset ID"});
        };
        let result = grant_permissions(
            app,
            self,
            &[asset_id],
            &grant.subject_type,
            &grant.ids,
            "Use",
            granted_universe.map(|universe| (asset_id, universe)),
        )
        .await;
        let reason = match result {
            Ok(response) if response.failed_asset_ids.is_empty() => {
                return json!({"status":"granted"})
            }
            Ok(response) => response.errors.join("; "),
            Err(error) => sanitize_response(&error.to_string(), self.cookie, self.api_key),
        };
        failed_status(&reason)
    }
}

fn automatic_grant_covers(
    granted: Option<(u64, &str)>,
    asset_id: u64,
    kind: &str,
    subjects: &[String],
) -> bool {
    matches!((kind, subjects), ("Universe", [id]) if granted == Some((asset_id, id.as_str())))
}

async fn grant_permissions(
    app: &tauri::AppHandle,
    session: &PermissionSession<'_>,
    asset_ids: &[u64],
    subject_type: &str,
    subject_ids: &[String],
    action: &str,
    granted: Option<(u64, &str)>,
) -> crate::error::Result<BatchGrantPermissionsResponse> {
    validate_permission_targets(subject_type, subject_ids)?;
    if action != "Use" {
        return Err("Only the Use permission is supported".into());
    }
    if asset_ids.contains(&0) {
        return Err("Asset IDs must be positive numeric IDs".into());
    }
    let (kind, places) = subject_kind(subject_type)?;
    let cookie = session.cookie;
    let api_key = session.api_key;
    if cookie.is_none() && api_key.is_none() {
        return Err("Sign in or provide an API key to update asset permissions".into());
    }
    let client = crate::utils::get_http_client();
    let mut subjects = Vec::new();
    for id in subject_ids.iter().flat_map(|id| id.split(',')).map(str::trim) {
        let id = if places {
            PermissionSession::universe_for_place(&client, id).await?
        } else {
            id.to_owned()
        };
        if !subjects.contains(&id) {
            subjects.push(id);
        }
    }
    let mut results = Vec::new();
    let mut seen = HashSet::new();
    for asset_id in asset_ids.iter().copied().filter(|id| seen.insert(*id)) {
        let _ = app.emit("asset-permissions-progress", json!({"current":results.len()+1,"total":asset_ids.len(),"assetId":asset_id.to_string()}));
        let mut reason = None;
        let targets = if automatic_grant_covers(granted, asset_id, kind, &subjects) {
            &[][..]
        } else {
            subjects.as_slice()
        };
        for subject in targets {
            let body = json!({"subjectType":kind,"subjectId":subject,"action":"Use","requests":[{"assetId":asset_id,"grantToDependencies":false}]});
            match request_with_retry(
                &client,
                reqwest::Method::PATCH,
                "https://apis.roblox.com/asset-permissions-api/v1/assets/permissions",
                Some(&body),
                cookie,
                api_key,
                &session.csrf,
            )
            .await
            .and_then(|value| parse_grant_response(&value, asset_id))
            {
                Ok(()) => {}
                Err(error) => {
                    reason = Some(sanitize_response(&error, cookie, api_key));
                    break;
                }
            }
        }
        results.push(PermissionAssetResult {
            asset_id: asset_id.to_string(),
            success: reason.is_none(),
            reason,
        });
    }
    let success_asset_ids = results
        .iter()
        .filter(|result| result.success)
        .filter_map(|result| result.asset_id.parse().ok())
        .collect::<Vec<_>>();
    let failed_asset_ids = results
        .iter()
        .filter(|result| !result.success)
        .filter_map(|result| result.asset_id.parse().ok())
        .collect::<Vec<_>>();
    let errors = results
        .iter()
        .filter_map(|result| {
            result.reason.as_ref().map(|reason| format!("Asset {}: {reason}", result.asset_id))
        })
        .collect();
    emit_perm_log(
        app,
        if failed_asset_ids.is_empty() { "info" } else { "warn" },
        &format!(
            "Permissions finished: {} granted, {} failed",
            success_asset_ids.len(),
            failed_asset_ids.len()
        ),
    );
    Ok(BatchGrantPermissionsResponse { success_asset_ids, failed_asset_ids, errors, results })
}

fn failed_status(reason: &str) -> Value {
    let mut value = json!({"status":"failed","reason":reason});
    if let Some(seconds) = reason
        .split("retryAfterSeconds=")
        .nth(1)
        .and_then(|rest| rest.split(|c: char| !c.is_ascii_digit()).next())
        .and_then(|n| n.parse::<u64>().ok())
    {
        value["retryAfterSeconds"] = json!(seconds);
    }
    if reason.contains(RATE_LIMITED_PREFIX) {
        value["code"] = json!(RATE_LIMITED_PREFIX);
    }
    value
}

fn response_keys(value: &Value) -> String {
    value
        .as_object()
        .map(|object| {
            object
                .keys()
                .take(12)
                .map(|key| {
                    key.chars()
                        .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
                        .take(48)
                        .collect::<String>()
                })
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_else(|| "non-object".into())
}

#[derive(Debug)]
struct PermissionCursor {
    parameter: &'static str,
    value: String,
}

fn parse_permissions_page(
    value: &Value,
) -> Result<(Vec<AssetPermission>, Option<PermissionCursor>), String> {
    // Creator Dashboard's generated GET client uses a results array; it currently has no cursor.
    let entries = if value.is_array() {
        value
    } else {
        ["results", "permissions", "data"].iter().find_map(|key| value.get(*key)).ok_or_else(
            || format!("Unrecognized Roblox permissions response keys: [{}]", response_keys(value)),
        )?
    };
    let mut permissions = Vec::new();
    if !entries.is_null() {
        let entries =
            entries.as_array().ok_or("Roblox permissions response must contain an array")?;
        for entry in entries {
            let subject_type = entry.get("subjectType").and_then(Value::as_str).filter(|value| {
                matches!(*value, "User" | "Group" | "GroupRoleset" | "All" | "Universe")
            });
            let action = entry.get("action").and_then(Value::as_str).filter(|value| {
                matches!(*value, "Edit" | "Use" | "Download" | "CopyFromRcc" | "UpdateFromRcc")
            });
            let subject_id = entry.get("subjectId").and_then(|id| {
                id.as_str().map(str::to_owned).or_else(|| id.as_u64().map(|id| id.to_string()))
            });
            let (Some(subject_type), Some(action), Some(subject_id)) =
                (subject_type, action, subject_id)
            else {
                return Err(format!(
                    "Unrecognized Roblox permission entry keys: [{}]",
                    response_keys(entry)
                ));
            };
            if !(valid_id(&subject_id) || subject_type == "All" && subject_id.is_empty()) {
                return Err("Roblox returned an invalid permission subject ID".into());
            }
            permissions.push(AssetPermission {
                subject_type: subject_type.into(),
                subject_id,
                action: action.into(),
            });
        }
    }
    let mut continuation = None;
    for (field, parameter) in
        [("nextPageCursor", "cursor"), ("nextCursor", "cursor"), ("nextPageToken", "pageToken")]
    {
        let Some(token) = value.get(field).filter(|token| !token.is_null()) else {
            continue;
        };
        let token =
            token.as_str().ok_or("Roblox returned an invalid permission pagination token")?;
        if token.is_empty() {
            continue;
        }
        if token.len() > 4096 || continuation.is_some() {
            return Err("Roblox returned an invalid permission pagination token".into());
        }
        continuation = Some(PermissionCursor { parameter, value: token.into() });
    }
    Ok((permissions, continuation))
}

async fn fetch_asset_permissions(
    client: &reqwest::Client,
    base_url: &str,
    cookie: Option<&str>,
    api_key: Option<&str>,
    csrf: &PermissionCsrf,
) -> Result<Vec<AssetPermission>, String> {
    let mut url = reqwest::Url::parse(base_url).map_err(|_| "Invalid permissions endpoint")?;
    let mut permissions = Vec::new();
    let mut seen = HashSet::new();
    for _ in 0..100 {
        let response = request_with_retry(
            client,
            reqwest::Method::GET,
            url.as_str(),
            None,
            cookie,
            api_key,
            csrf,
        )
        .await?;
        let (page, continuation) = parse_permissions_page(&response)
            .map_err(|reason| sanitize_response(&reason, cookie, api_key))?;
        for permission in page {
            if !permissions.iter().any(|existing: &AssetPermission| {
                existing.subject_type == permission.subject_type
                    && existing.subject_id == permission.subject_id
                    && existing.action == permission.action
            }) {
                permissions.push(permission);
            }
        }
        if permissions.len() > 10_000 {
            return Err("Roblox permissions list exceeded 10000 entries".into());
        }
        let Some(cursor) = continuation else {
            return Ok(permissions);
        };
        if !seen.insert(cursor.value.clone()) {
            return Err("Roblox repeated a permissions pagination token".into());
        }
        url = reqwest::Url::parse(base_url).map_err(|_| "Invalid permissions endpoint")?;
        url.query_pairs_mut().append_pair(cursor.parameter, &cursor.value);
    }
    Err("Roblox permissions list exceeded 100 pages".into())
}

#[tauri::command]
#[specta::specta]
pub async fn get_asset_permissions(
    asset_ids: Vec<String>,
    cookie: Option<String>,
    api_key: Option<String>,
) -> crate::error::Result<Vec<AssetPermissionsResult>> {
    let req = GetAssetPermissionsRequest { asset_ids, cookie, api_key };
    if req.asset_ids.len() > 1000 {
        return Err("Inspect at most 1000 asset IDs per request".into());
    }
    if req.asset_ids.iter().any(|id| !valid_id(id)) {
        return Err("Asset IDs must be positive numeric IDs".into());
    }
    let client = crate::utils::get_http_client();
    let csrf = PermissionCsrf::default();
    let mut results = Vec::new();
    for id in req.asset_ids {
        let response = fetch_asset_permissions(
            &client,
            &format!("https://apis.roblox.com/asset-permissions-api/v1/assets/{id}/permissions"),
            req.cookie.as_deref(),
            req.api_key.as_deref(),
            &csrf,
        )
        .await;
        match response {
            Ok(permissions) => results.push(AssetPermissionsResult {
                asset_id: id,
                success: true,
                permissions,
                reason: None,
            }),
            Err(reason) => results.push(AssetPermissionsResult {
                asset_id: id,
                success: false,
                permissions: vec![],
                reason: Some(reason),
            }),
        }
    }
    Ok(results)
}

#[tauri::command]
#[specta::specta]
pub async fn patch_asset_permissions(
    asset_id: String,
    universe_id: String,
    cookie: String,
    csrf_token: String,
) -> crate::error::Result<bool> {
    if !valid_id(&asset_id) || !valid_id(&universe_id) {
        return Err("Invalid asset or universe ID".into());
    }
    let csrf = PermissionCsrf(Mutex::new(csrf_token));
    let asset_id = asset_id.parse::<u64>().map_err(|_| "Invalid asset ID")?;
    let body = json!({"subjectType":"Universe","subjectId":universe_id,"action":"Use","requests":[{"assetId":asset_id,"grantToDependencies":false}]});
    let response = request_with_retry(
        &crate::utils::get_http_client(),
        reqwest::Method::PATCH,
        "https://apis.roblox.com/asset-permissions-api/v1/assets/permissions",
        Some(&body),
        Some(&cookie),
        None,
        &csrf,
    )
    .await?;
    parse_grant_response(&response, asset_id)?;
    Ok(true)
}

#[tauri::command]
#[specta::specta]
pub async fn set_asset_privacy(
    asset_id: String,
    privacy_status: String,
    cookie: String,
    csrf_token: String,
) -> crate::error::Result<bool> {
    let cookie_header = build_roblox_cookie_header(&cookie);
    let client = crate::utils::get_http_client();
    let url = format!("https://apis.roblox.com/asset-privacy/v1/assets/{asset_id}/privacy");

    let body = serde_json::json!({
        "privacyStatus": privacy_status
    });

    let resp = client
        .post(&url)
        .header(COOKIE, cookie_header)
        .header("x-csrf-token", csrf_token)
        .header("Content-Type", "application/json")
        .json(&body)
        .send()
        .await?;

    if !resp.status().is_success() {
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        let parsed_err = if let Ok(json_val) = serde_json::from_str::<serde_json::Value>(&text) {
            crate::utils::extract_human_error(&json_val, Some(status.as_u16()))
        } else {
            format!("HTTP {}: {}", status.as_u16(), text)
        };
        let parsed_err = sanitize_response(&parsed_err, Some(&cookie), None);
        return Err(format!("Could not update asset privacy: {parsed_err}").into());
    }

    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_confirmed_grant_for_the_same_asset_and_single_universe_is_reusable() {
        let granted = Some((5, "7"));
        let targets = ["7".into()];
        assert!(automatic_grant_covers(granted, 5, "Universe", &targets));
        assert!(!automatic_grant_covers(None, 5, "Universe", &targets));
        assert!(!automatic_grant_covers(granted, 6, "Universe", &targets));
        assert!(!automatic_grant_covers(granted, 5, "Universe", &["8".into()]));
        assert!(!automatic_grant_covers(granted, 5, "Universe", &["7".into(), "8".into()]));
        assert!(!automatic_grant_covers(granted, 5, "Group", &targets));
        assert!(!automatic_grant_covers(granted, 5, "User", &targets));
    }

    #[test]
    fn permission_tokens_are_scoped_to_the_cookie_job() {
        let session = PermissionSession::new("test-cookie", "", "initial");
        assert_eq!(session.csrf.current(), "initial");
        assert!(session.csrf.refresh("initial", "renewed"));
        assert!(session.csrf.refresh("initial", "stale"));
        assert_eq!(session.csrf.current(), "renewed");
        assert!(!session.csrf.refresh("renewed", "renewed"));
        let other = PermissionSession::new("test-cookie", "test-key", "unused");
        assert!(other.csrf.current().is_empty());
        assert!(PermissionSession::new("", "", "unused").csrf.current().is_empty());
    }

    #[tokio::test]
    async fn refreshed_permission_token_is_used_for_the_next_asset() {
        use axum::{http::HeaderMap, http::StatusCode, routing::patch, Router};
        let _lock = TEST_BUDGET.lock().await;
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded = std::sync::Arc::clone(&requests);
        let application = Router::new().route(
            "/grant",
            patch(move |headers: HeaderMap| async move {
                let token = headers.get("x-csrf-token").and_then(|v| v.to_str().ok()).unwrap_or("");
                recorded.lock().expect("requests").push(token.to_owned());
                let status =
                    if token == "renewed" { StatusCode::OK } else { StatusCode::FORBIDDEN };
                (status, [("x-csrf-token", "renewed")], "{}")
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("listener");
        let address = listener.local_addr().expect("address");
        let server =
            tokio::spawn(async move { axum::serve(listener, application).await.expect("server") });
        let client = reqwest::Client::builder().no_proxy().build().expect("local client");
        let session = PermissionSession::new("test-cookie", "", "initial");
        for _ in 0..2 {
            request_with_retry(
                &client,
                reqwest::Method::PATCH,
                &format!("http://{address}/grant"),
                None,
                session.cookie,
                session.api_key,
                &session.csrf,
            )
            .await
            .expect("local permission request");
        }
        server.abort();
        assert_eq!(*requests.lock().expect("requests"), ["initial", "renewed", "renewed"]);
    }

    #[test]
    fn parses_creator_dashboard_results_and_rejects_unknown_envelopes() {
        let value = json!({"results":[{"subjectType":"Group","subjectId":"764544807","action":"Use","permissionLevel":"Granted","permissionSource":"Direct"}]});
        let (permissions, cursor) = parse_permissions_page(&value).expect("permissions");
        assert!(cursor.is_none());
        assert_eq!(permissions.len(), 1);
        assert_eq!(permissions[0].subject_id, "764544807");
        assert_eq!(permissions[0].subject_type, "Group");
        assert_eq!(permissions[0].action, "Use");
        let serialized = serde_json::to_value(&permissions[0]).expect("serialize");
        assert_eq!(serialized["subjectId"], "764544807");
        assert!(parse_permissions_page(&json!({"unexpected":[{"secret":"never echo me"}]}))
            .expect_err("unknown format")
            .contains("[unexpected]"));
        assert!(!parse_permissions_page(&json!({"results":[{"unexpected":"never echo me"}]}))
            .expect_err("entry failure")
            .contains("never echo me"));
        assert!(parse_permissions_page(&json!({"results":[]})).expect("empty list").0.is_empty());
    }
    // These tests exercise the same process-wide permission budget.
    static TEST_BUDGET: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    #[tokio::test]
    async fn cancelling_an_awaited_permission_releases_its_slot() {
        use futures::FutureExt;
        let _lock = TEST_BUDGET.lock().await;
        let next = tokio::time::Instant::now() + Duration::from_secs(10);
        let previous = NEXT_SLOT.lock().expect("budget").replace(next);
        assert!(acquire_slot().now_or_never().is_none());
        *NEXT_SLOT.lock().expect("budget") = previous;
        assert_eq!(IN_FLIGHT.load(Ordering::Acquire), 0);
    }

    #[tokio::test]
    async fn follows_permission_pages_and_rejects_repeated_tokens() {
        let _lock = TEST_BUDGET.lock().await;
        use axum::{extract::Query, routing::get, Json, Router};
        use std::collections::HashMap;
        let application=Router::new().route("/permissions",get(|Query(query):Query<HashMap<String,String>>| async move {
            Json(if query.get("cursor").map(String::as_str)==Some("page 2") {json!({"results":[{"subjectType":"User","subjectId":2,"action":"Use"}],"nextPageCursor":null})} else {json!({"results":[{"subjectType":"Group","subjectId":"764544807","action":"Use"}],"nextPageCursor":"page 2"})})
        })).route("/repeated",get(||async{Json(json!({"results":[],"nextPageCursor":"repeat"}))}));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("listener");
        let address = listener.local_addr().expect("address");
        let server =
            tokio::spawn(async move { axum::serve(listener, application).await.expect("server") });
        let client = reqwest::Client::new();
        let csrf = PermissionCsrf::default();
        let permissions = fetch_asset_permissions(
            &client,
            &format!("http://{address}/permissions"),
            None,
            None,
            &csrf,
        )
        .await
        .expect("both pages");
        assert_eq!(permissions.len(), 2);
        let reason = fetch_asset_permissions(
            &client,
            &format!("http://{address}/repeated"),
            None,
            None,
            &csrf,
        )
        .await
        .expect_err("repeated token");
        assert!(reason.contains("repeated"));
        server.abort();
    }
    #[test]
    fn universe_ids_are_never_interpreted_as_place_ids() {
        assert_eq!(subject_kind("Universe").expect("type"), ("Universe", false));
        assert_eq!(subject_kind("Place").expect("type"), ("Universe", true));
        assert!(validate_permission_targets("Unknown", &["1".into()]).is_err());
        assert!(validate_permission_targets("User", &["0".into()]).is_err());
    }
    #[test]
    fn partial_batch_response_does_not_report_success() {
        let value =
            json!({"successAssetIds":[1],"errors":[{"assetId":2,"code":"CannotManageAsset"}]});
        assert!(parse_grant_response(&value, 1).is_ok());
        assert_eq!(parse_grant_response(&value, 2).expect_err("failure"), "CannotManageAsset");
        assert!(parse_grant_response(&json!({}), 3).is_err());
        assert!(!sanitize_response(
            "secret-cookie secret-key",
            Some("secret-cookie"),
            Some("secret-key")
        )
        .contains("secret"));
    }
}

#[cfg(test)]
mod rate_limit_tests {
    use super::*;

    #[test]
    fn rate_limited_failures_expose_code_and_retry_after() {
        let value = failed_status(&format!(
            "Asset 5: {RATE_LIMITED_PREFIX}: Roblox rate-limited permission requests; retryAfterSeconds=12"
        ));
        assert_eq!(value["code"], "RATE_LIMITED");
        assert_eq!(value["retryAfterSeconds"], 12);
        assert!(failed_status("boom").get("code").is_none());
        assert!(backoff_ms(0, Some(5000)) >= 5000);
    }

    #[tokio::test]
    async fn place_universe_answers_are_reused() {
        place_universes().insert("9900000000001".into(), "42".into());
        let cached =
            PermissionSession::universe_for_place(&reqwest::Client::new(), "9900000000001")
                .await
                .expect("cached universe");
        assert_eq!(cached, "42");
        assert!(place_universes().get("9900000000002").is_none());
    }
}
