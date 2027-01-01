use super::upload_auth::UploadAuth;
use super::{
    emit_transfer_update, is_valid_numeric_id, patch_asset_permissions, sanitize_filename,
    AppHandle, Manager, PublishResult, TransferUpdate, Value,
};
use crate::commands::ipc::job::state::update_spoofer_control;
use serde::Serialize;
use std::time::Duration;
use tauri::Emitter;

mod admission;
mod quota;
mod report;
mod session;
mod session_budget;
mod session_cache;
pub(crate) use admission::acquire_create;
pub(crate) use report::UploadJob;

pub(crate) const UPLOAD_CANCELLED: &str = "Job cancelled by user";
const MAX_RATE_RETRIES: u32 = 4;
const POST_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum FinalModeration {
    Approved,
    Rejected(String),
}

impl FinalModeration {
    pub(crate) fn from_asset(value: &Value) -> Option<Self> {
        let result = value.get("moderationResult")?;
        match result.get("moderationState")?.as_str()? {
            "MODERATION_STATE_APPROVED" | "Approved" => Some(Self::Approved),
            "MODERATION_STATE_REJECTED" | "MODERATION_STATE_DENIED" | "Rejected" => {
                Some(Self::Rejected(result.to_string()))
            }
            _ => None,
        }
    }
}

#[derive(Debug, PartialEq)]
pub(crate) struct CreatedAsset {
    pub(crate) id: String,
    pub(crate) moderation: Option<FinalModeration>,
}

impl CreatedAsset {
    // Only trust a decision carried by the same response object as the
    // confirmed asset ID, never the outer operation or a pending response.
    fn from_response(value: &Value) -> Option<Self> {
        Some(Self {
            id: extract_asset_id_from_value(value)?,
            moderation: FinalModeration::from_asset(value),
        })
    }
}

#[derive(Debug, PartialEq)]
enum CreateReceipt {
    Asset(CreatedAsset),
    Operation(String),
}

fn parse_receipt(body: &str, auth: &UploadAuth) -> Result<CreateReceipt, String> {
    let invalid =
        "Roblox did not return a valid upload receipt. Check Creator Hub before retrying.";
    let response: Value = serde_json::from_str(body).map_err(|_| invalid)?;
    if let Some(error) = response
        .get("error")
        .filter(|error| !error.is_null())
        .or_else(|| response.pointer("/response/error").filter(|error| !error.is_null()))
    {
        return Err(format!(
            "Roblox asset processing failed: {}",
            crate::utils::extract_human_error(error, None)
        ));
    }
    let done = response.get("done").and_then(Value::as_bool);
    if done != Some(false) {
        if let Some(asset) = response.get("response").and_then(CreatedAsset::from_response) {
            return Ok(CreateReceipt::Asset(asset));
        }
    }
    if done != Some(true) {
        let path = response
            .get("path")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| {
                response
                    .get("operationId")
                    .and_then(Value::as_str)
                    .map(|id| format!("operations/{id}"))
            })
            .ok_or(invalid)?;
        auth.operation_url(&path)?;
        return Ok(CreateReceipt::Operation(path));
    }
    Err(invalid.into())
}

fn extract_asset_id_from_value(resp_obj: &serde_json::Value) -> Option<String> {
    if resp_obj.get("error").is_some_and(|error| !error.is_null()) {
        return None;
    }
    resp_obj
        .get("assetId")
        .or(resp_obj.get("Id"))
        .and_then(|id| {
            id.as_str()
                .map(std::string::ToString::to_string)
                .or_else(|| id.as_u64().map(|n| n.to_string()))
        })
        .filter(|id| is_valid_numeric_id(id) && id.parse::<u64>().is_ok_and(|value| value > 0))
}

fn format_wait_seconds(milliseconds: u64) -> String {
    format!("{:.1}s", milliseconds as f64 / 1000.0)
}

fn emit_spoofer_log(app: &AppHandle, level: &str, message: &str) {
    let message = crate::commands::ipc::redact_log_message(message);
    let _ = crate::commands::ipc::append_redacted_log_entry(app, level, "spoofer", &message);
    let _ = app.emit(
        "spoofer-log",
        serde_json::json!({
            "message": message,
            "level": level,
        }),
    );
}

const fn asset_type_id_is_image(type_id: i64) -> bool {
    matches!(type_id, 1 | 2 | 11 | 13 | 21 | 22 | 38)
}

async fn fetch_real_asset_type_id(asset_id: &str, cookie: &str) -> Option<i64> {
    let cookie_header = crate::utils::build_roblox_cookie_header(cookie);
    let client = crate::utils::get_http_client();
    let url = format!("https://economy.roblox.com/v2/assets/{asset_id}/details");
    let resp = client
        .get(&url)
        .header(reqwest::header::COOKIE, &cookie_header)
        .header(reqwest::header::USER_AGENT, "RobloxStudio/WinInet")
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let data = resp.json::<crate::domain::roblox_api::EconomyAssetDetails>().await.ok()?;
    data.asset_type_id
}

#[derive(Serialize, specta::Type)]
struct UploadMetadataCreator {
    #[serde(skip_serializing_if = "Option::is_none", rename = "userId")]
    pub user_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", rename = "groupId")]
    pub group_id: Option<String>,
}

#[derive(Serialize, specta::Type)]
struct UploadMetadataCreationContext {
    pub creator: UploadMetadataCreator,
    #[serde(skip_serializing_if = "Option::is_none", rename = "expectedPrice")]
    pub expected_price: Option<i64>,
}

#[derive(Serialize, specta::Type)]
struct UploadMetadata {
    #[serde(skip_serializing_if = "Option::is_none", rename = "assetType")]
    pub asset_type: Option<String>,
    #[serde(rename = "displayName")]
    pub display_name: String,
    pub description: String,
    #[serde(skip_serializing_if = "Option::is_none", rename = "creationContext")]
    pub creation_context: Option<UploadMetadataCreationContext>,
    #[serde(skip_serializing_if = "Option::is_none", rename = "assetId")]
    pub asset_id: Option<String>,
}

mod polling;
pub(crate) use polling::poll_roblox_operation;

struct UploadKind {
    asset_type: String,
    file_type: String,
    extension: String,
    needs_universe_permissions: bool,
}

fn upload_kind_for_type(asset_type_name: Option<&str>) -> UploadKind {
    match asset_type_name {
        Some("Model") => UploadKind {
            asset_type: "Model".into(),
            file_type: "model/gltf-binary".into(),
            extension: "glb".into(),
            needs_universe_permissions: false,
        },
        Some("Mesh") => UploadKind {
            asset_type: "Mesh".into(),
            file_type: "model/x-file-mesh-data".into(),
            extension: "mesh".into(),
            needs_universe_permissions: true,
        },
        Some("Audio") => UploadKind {
            asset_type: "Audio".into(),
            file_type: "audio/ogg".into(),
            extension: "ogg".into(),
            needs_universe_permissions: false,
        },
        Some("Image") => UploadKind {
            asset_type: "Image".into(),
            file_type: "image/png".into(),
            extension: "png".into(),
            needs_universe_permissions: true,
        },
        Some("Plugin") => UploadKind {
            asset_type: "Plugin".into(),
            file_type: "model/x-rbxm".into(),
            extension: "rbxm".into(),
            needs_universe_permissions: false,
        },
        Some("Video") => UploadKind {
            asset_type: "Video".into(),
            file_type: "video/mp4".into(),
            extension: "mp4".into(),
            needs_universe_permissions: false,
        },
        Some("Font") => UploadKind {
            asset_type: "Font".into(),
            file_type: "font/ttf".into(),
            extension: "ttf".into(),
            needs_universe_permissions: false,
        },
        _ => UploadKind {
            asset_type: "Animation".into(),
            file_type: "model/x-rbxm".into(),
            extension: "rbxm".into(),
            needs_universe_permissions: false,
        },
    }
}

async fn upload_path_allowed(
    app: &AppHandle,
    file_path: &std::path::Path,
    downloads_root: Option<&str>,
) -> crate::error::Result<std::path::PathBuf> {
    let canonical_file_path = tokio::fs::canonicalize(file_path)
        .await
        .map_err(|_| "The requested file could not be found or accessed on your local disk.")?;

    let mut allowed_roots = vec![app.path().app_data_dir()?.join("downloads")];
    if let Some(root) = downloads_root.filter(|value| !value.trim().is_empty()) {
        allowed_roots.push(std::path::PathBuf::from(root));
    }

    for root in allowed_roots {
        if let Ok(canonical_root) = tokio::fs::canonicalize(&root).await {
            if canonical_file_path.ancestors().any(|a| a == canonical_root) {
                return Ok(canonical_file_path);
            }
        }
    }

    Err("For security, asset uploads must originate from within the downloads folder.".into())
}

/// Only a definite rejection can clear an in-flight reservation without
/// a receipt. Network errors and unknown responses keep the reservation.
pub enum UploadReceipt {
    Sending,
    Rejected,
    Operation(String),
    Asset(String),
}

impl PublishHooks {
    fn record(&self, receipt: UploadReceipt) -> Result<(), String> {
        match &self.receipt_sink {
            Some(sink) => sink(receipt),
            None => Ok(()),
        }
    }
}

pub type UploadReceiptSink =
    std::sync::Arc<dyn Fn(UploadReceipt) -> Result<(), String> + Send + Sync>;

/// Callback receiving (asset ID, universe ID) for a post-upload permission grant.
pub type PermissionSink = std::sync::Arc<dyn Fn(String, String) + Send + Sync>;

/// Optional behaviour tweaks used by the spoofer job pipeline.
#[derive(Default)]
pub struct PublishHooks {
    /// Standalone publishes have no job. Queued requests must still belong to
    /// the active job after waiting for a slot or a rate limit.
    pub job_id: Option<String>,
    pub(crate) upload_job: Option<std::sync::Arc<UploadJob>>,
    /// When set, universe permission grants are handed to the sink (so the
    /// caller can run them concurrently) instead of being awaited inline.
    pub permission_sink: Option<PermissionSink>,
    pub receipt_sink: Option<UploadReceiptSink>,
    /// Return an explicit decision to the local publisher without changing the IPC result.
    pub(crate) moderation: Option<std::sync::Arc<std::sync::OnceLock<FinalModeration>>>,
}

#[tauri::command]
#[specta::specta]
pub async fn publish_asset_with_progress(
    app: AppHandle,
    file_path: String,
    name: String,
    description: String,
    cookie: String,
    csrf_token: String,
    group_id: Option<String>,
    transfer_id: String,
    asset_type_name: Option<String>,
    api_key: Option<String>,
    user_id: Option<String>,
    _replace_existing: bool,
    original_asset_id: Option<String>,
    universe_id: Option<String>,
    downloads_root: Option<String>,
    proxy_url: Option<String>,
    operation_poll_interval_ms: Option<u32>,
) -> crate::error::Result<PublishResult> {
    publish_asset_with_hooks(
        app,
        file_path,
        name,
        description,
        cookie,
        csrf_token,
        group_id,
        transfer_id,
        asset_type_name,
        api_key,
        user_id,
        original_asset_id,
        universe_id,
        downloads_root,
        proxy_url,
        operation_poll_interval_ms,
        PublishHooks::default(),
    )
    .await
}

pub async fn publish_asset_with_hooks(
    app: AppHandle,
    file_path: String,
    name: String,
    description: String,
    cookie: String,
    csrf_token: String,
    group_id: Option<String>,
    transfer_id: String,
    asset_type_name: Option<String>,
    api_key: Option<String>,
    user_id: Option<String>,
    original_asset_id: Option<String>,
    universe_id: Option<String>,
    downloads_root: Option<String>,
    proxy_url: Option<String>,
    operation_poll_interval_ms: Option<u32>,
    hooks: PublishHooks,
) -> crate::error::Result<PublishResult> {
    for id in [group_id.as_deref(), user_id.as_deref(), original_asset_id.as_deref()]
        .into_iter()
        .flatten()
    {
        if !is_valid_numeric_id(id) {
            return Err("Invalid creator or asset ID: IDs must contain only numeric digits.".into());
        }
    }
    let canonical_file_path =
        upload_path_allowed(&app, std::path::Path::new(&file_path), downloads_root.as_deref())
            .await?;

    let file_metadata = match tokio::fs::metadata(&canonical_file_path).await {
        Ok(m) => m,
        Err(e) => {
            let msg = format!("Could not read local file metadata: {e}");
            emit_transfer_update(
                &app,
                TransferUpdate {
                    id: transfer_id.clone(),
                    name: Some(name.clone()),
                    status: Some("error".into()),
                    direction: Some("upload".into()),
                    error: Some(msg.clone()),
                    original_asset_id: None,
                    progress: None,
                    size: None,
                    new_asset_id: None,
                },
            );
            return Ok(PublishResult {
                success: false,
                error: Some(msg),
                asset_id: None,
                replaced_id: None,
            });
        }
    };

    emit_transfer_update(
        &app,
        TransferUpdate {
            id: transfer_id.clone(),
            name: Some(name.clone()),
            size: Some(file_metadata.len()),
            status: Some("processing".into()),
            direction: Some("upload".into()),
            progress: Some(0),
            error: None,
            original_asset_id: None,
            new_asset_id: None,
        },
    );

    let mut upload_kind = upload_kind_for_type(asset_type_name.as_deref());
    let extension = canonical_file_path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if let Some((mime, ext)) = match (asset_type_name.as_deref(), extension.as_str()) {
        (Some("Model"), "fbx") => Some(("model/fbx", "fbx")),
        (Some("Model"), "gltf") => Some(("model/gltf+json", "gltf")),
        (Some("Model"), "glb") => Some(("model/gltf-binary", "glb")),
        (Some("Image"), "bmp") => Some(("image/bmp", "bmp")),
        (Some("Image"), "tga") => Some(("image/tga", "tga")),
        _ => None,
    } {
        upload_kind.file_type = mime.into();
        upload_kind.extension = ext.into();
    }

    match crate::commands::spoofer::inspector::inspect_payload(&canonical_file_path).await {
        Ok(meta) => {
            if meta.extension != "unknown" {
                upload_kind.file_type = meta.file_type.clone();
                upload_kind.extension = meta.extension.clone();

                let is_image_payload =
                    meta.file_type == "image/png" || meta.file_type == "image/jpeg";

                if is_image_payload && asset_type_name.as_deref() == Some("Mesh") {
                    upload_kind.asset_type = "Image".into();
                    upload_kind.needs_universe_permissions = true;
                }

                let mismatch = is_image_payload
                    && !matches!(
                        asset_type_name.as_deref(),
                        Some("Image") | Some("Decal") | Some("Mesh")
                    );
                let confirmed_real_image = if mismatch {
                    match original_asset_id.as_deref() {
                        Some(id) => matches!(
                            fetch_real_asset_type_id(id, &cookie).await,
                            Some(tid) if asset_type_id_is_image(tid)
                        ),
                        None => false,
                    }
                } else {
                    false
                };

                if confirmed_real_image {
                    emit_spoofer_log(
                        &app,
                        "info",
                        &format!(
                            "Asset {} is actually an Image (was typed '{}'); uploading it as an Image instead of discarding it.",
                            original_asset_id.as_deref().unwrap_or("?"),
                            asset_type_name.as_deref().unwrap_or("unknown"),
                        ),
                    );
                    upload_kind.asset_type = "Image".into();
                    upload_kind.needs_universe_permissions = true;
                }

                if mismatch && !confirmed_real_image {
                    let type_label = asset_type_name.as_deref().unwrap_or("unknown");
                    let article = match type_label.chars().next() {
                        Some(c) if "AEIOUaeiou".contains(c) => "an",
                        _ => "a",
                    };
                    let msg = format!(
                        "Download returned a placeholder image for {article} {type_label} asset (Roblox refused access, usually because the cookie or forced Place ID can't see this asset). Skipping upload to avoid pasting an image id into an {type_label} slot in Studio."
                    );
                    emit_transfer_update(
                        &app,
                        TransferUpdate {
                            id: transfer_id.clone(),
                            status: Some("error".into()),
                            error: Some(msg.clone()),
                            progress: Some(0),
                            name: None,
                            original_asset_id: None,
                            direction: None,
                            size: None,
                            new_asset_id: None,
                        },
                    );
                    return Ok(PublishResult {
                        success: false,
                        error: Some(msg),
                        asset_id: None,
                        replaced_id: None,
                    });
                }
            }
        }
        Err(e) => return Err(e),
    }

    let asset_type = upload_kind.asset_type;
    let file_type = upload_kind.file_type;
    let file_name = format!("{}.{}", sanitize_filename(&name), upload_kind.extension);
    let mut final_asset = None;
    let standalone;
    let job = if let Some(job) = hooks.upload_job.as_deref() {
        job
    } else {
        standalone =
            UploadJob::standalone(api_key.as_deref().unwrap_or_default(), user_id.as_deref());
        &standalone
    };

    {
        let mut upload_auth = UploadAuth::new(api_key.as_deref(), &cookie, &csrf_token)?;

        let creator = if let Some(gid) = &group_id {
            UploadMetadataCreator { group_id: Some(gid.clone()), user_id: None }
        } else if let Some(uid) = &user_id {
            UploadMetadataCreator { user_id: Some(uid.clone()), group_id: None }
        } else {
            let msg = "Please select a creator account (user or group) before uploading assets."
                .to_string();
            emit_transfer_update(
                &app,
                TransferUpdate {
                    id: transfer_id.clone(),
                    status: Some("error".into()),
                    error: Some(msg.clone()),
                    progress: Some(0),
                    name: None,
                    original_asset_id: None,
                    direction: None,
                    size: None,
                    new_asset_id: None,
                },
            );
            return Ok(PublishResult {
                success: false,
                error: Some(msg),
                asset_id: None,
                replaced_id: None,
            });
        };

        let expected_price =
            if asset_type == "Audio" || asset_type == "Video" { Some(0) } else { None };

        let mut request_metadata = UploadMetadata {
            asset_type: Some(asset_type.clone()),
            display_name: name.clone(),
            description: description.clone(),
            creation_context: Some(UploadMetadataCreationContext { creator, expected_price }),
            asset_id: None,
        };

        let client = crate::utils::get_http_client_with_proxy(proxy_url.as_deref());
        let url = upload_auth.upload_url();

        let mut meta_json = serde_json::to_string(&request_metadata)?;

        let mut operation_path = None;
        let mut initial_retry_after_ms = None;
        let mut tried_name_fallback = false;
        let mut csrf_retries = 0;
        let mut throttles = 0;
        // A create POST is not idempotent. Only retry an explicit rejection
        // when a fresh CSRF token, corrected metadata or a cooldown can help.
        let upload_error = loop {
            let file = tokio::fs::File::open(&canonical_file_path).await?;
            let file_part = reqwest::multipart::Part::stream_with_length(file, file_metadata.len())
                .file_name(file_name.clone())
                .mime_str(&file_type)?;
            let form = reqwest::multipart::Form::new()
                .text("request", meta_json.clone())
                .part("fileContent", file_part);

            // Reserve immediately before dispatch. File I/O and a pause
            // must not let senders accumulate slots and then fire together.
            let Some(mut permit) = acquire_create(
                Some(&app),
                hooks.job_id.as_deref(),
                Some(job),
                &mut upload_auth,
                &super::publish_limit::PUBLISH,
            )
            .await
            else {
                break Some(UPLOAD_CANCELLED.to_owned());
            };
            hooks.record(UploadReceipt::Sending)?;
            permit.sent();
            let resp = match upload_auth
                .apply(client.post(&url))
                .timeout(POST_TIMEOUT)
                .multipart(form)
                .send()
                .await
            {
                Ok(r) => r,
                Err(e) => {
                    super::record_upload_server_error();
                    break Some(format!(
                        "Could not confirm the upload ({}). Check Creator Hub before retrying.",
                        e.without_url()
                    ));
                }
            };
            let status = resp.status();
            let status_code = status.as_u16();
            let retry_after = permit.observe(&resp, throttles);
            if matches!(&upload_auth, UploadAuth::Cookie { .. }) {
                crate::utils::check_for_roblosecurity_update(&app, &resp, &cookie);
            }
            if status_code == 429 {
                let sleep_duration = retry_after.unwrap_or(2_000);
                hooks.record(UploadReceipt::Rejected)?;
                if throttles >= MAX_RATE_RETRIES || sleep_duration > 120_000 {
                    break Some(format!(
                        "Roblox continued limiting upload requests. Try again in {}.",
                        format_wait_seconds(sleep_duration)
                    ));
                }
                throttles += 1;
                let message = format!(
                    "Roblox upload rate limit hit for {name} using {}; backing off for {} before retry {} of {MAX_RATE_RETRIES}.",
                    upload_auth.label(),
                    format_wait_seconds(sleep_duration),
                    throttles
                );
                if crate::commands::spoofer::should_log_rate_limit_warning("upload") {
                    emit_spoofer_log(&app, "warn", &message);
                }
                emit_transfer_update(
                    &app,
                    TransferUpdate {
                        id: transfer_id.clone(),
                        name: Some(name.clone()),
                        status: Some("rate_limited".into()),
                        direction: Some("upload".into()),
                        progress: None,
                        error: Some(message),
                        original_asset_id: original_asset_id.clone(),
                        size: None,
                        new_asset_id: None,
                    },
                );
                continue;
            }

            if status.is_client_error() && !matches!(status_code, 408 | 409) {
                hooks.record(UploadReceipt::Rejected)?;
            }
            if csrf_retries < 2 && job.refresh_csrf(&mut upload_auth, &resp) {
                csrf_retries += 1;
                continue;
            }
            if matches!(status_code, 401 | 403) {
                if let Some(id) = hooks.job_id.as_deref() {
                    update_spoofer_control(id, |control| control.cancelled = true);
                }
                return Err(crate::error::AppError::UploadAuthorization(
                    upload_auth.authorization_error(status_code),
                ));
            }
            if status.is_server_error() || status_code == 408 {
                super::record_upload_server_error();
                break Some(format!("Roblox returned HTTP {status_code}. Upload outcome is uncertain. Check Creator Hub before retrying."));
            }
            if status_code == 409 {
                break Some("Roblox reported an upload conflict (HTTP 409). Check Creator Hub for an existing asset before retrying.".to_owned());
            }
            if status_code == 400 && request_metadata.asset_type.as_deref() == Some("Plugin") {
                request_metadata.asset_type = Some("Model".to_string());
                meta_json = serde_json::to_string(&request_metadata)?;
                continue;
            }
            if status_code == 400
                && !tried_name_fallback
                && (request_metadata.display_name != "Spoofed Asset"
                    || request_metadata.description != "Uploaded by TrapSpoofer.")
            {
                tried_name_fallback = true;
                request_metadata.display_name = "Spoofed Asset".to_string();
                request_metadata.description = "Uploaded by TrapSpoofer.".to_string();
                meta_json = serde_json::to_string(&request_metadata)?;
                continue;
            }
            let resp_header_retry_after = resp.headers().contains_key("retry-after");
            let resp_text = resp.text().await.unwrap_or_default();

            if !status.is_success() {
                let parsed_err =
                    if let Ok(json_val) = serde_json::from_str::<serde_json::Value>(&resp_text) {
                        crate::utils::extract_human_error(&json_val, Some(status.as_u16()))
                    } else {
                        format!("HTTP {}: {}", status.as_u16(), resp_text)
                    };
                let parsed_err = super::permissions::sanitize_response(
                    &parsed_err,
                    Some(&cookie),
                    api_key.as_deref(),
                );
                break Some(format!("Upload failed: {parsed_err}"));
            }

            match parse_receipt(&resp_text, &upload_auth) {
                Ok(CreateReceipt::Asset(asset)) => final_asset = Some(asset),
                Ok(CreateReceipt::Operation(path)) => {
                    operation_path = Some(path);
                    if resp_header_retry_after {
                        initial_retry_after_ms = retry_after;
                    }
                }
                Err(message) => {
                    break Some(super::permissions::sanitize_response(
                        &message,
                        Some(&cookie),
                        api_key.as_deref(),
                    ))
                }
            }
            permit.accepted();
            break None;
        };

        if let Some(msg) = upload_error {
            emit_transfer_update(
                &app,
                TransferUpdate {
                    id: transfer_id.clone(),
                    status: Some("error".into()),
                    error: Some(msg.clone()),
                    progress: Some(0),
                    name: None,
                    original_asset_id: None,
                    direction: None,
                    size: None,
                    new_asset_id: None,
                },
            );
            return Ok(PublishResult {
                success: false,
                error: Some(msg),
                asset_id: None,
                replaced_id: None,
            });
        }

        if let Some(op_path) = operation_path {
            hooks.record(UploadReceipt::Operation(op_path.clone()))?;
            match poll_roblox_operation(
                &app,
                &client,
                &op_path,
                &upload_auth,
                &transfer_id,
                &name,
                original_asset_id.as_deref(),
                operation_poll_interval_ms,
                initial_retry_after_ms,
            )
            .await
            {
                Ok(asset) => {
                    final_asset = Some(asset);
                }
                Err(e) => {
                    let msg = e;
                    emit_transfer_update(
                        &app,
                        TransferUpdate {
                            id: transfer_id.clone(),
                            status: Some("error".into()),
                            error: Some(msg.clone()),
                            progress: Some(0),
                            name: None,
                            original_asset_id: None,
                            direction: None,
                            size: None,
                            new_asset_id: None,
                        },
                    );
                    return Ok(PublishResult {
                        success: false,
                        error: Some(msg),
                        asset_id: None,
                        replaced_id: None,
                    });
                }
            }
        }
    }

    if let Some(CreatedAsset { id, moderation }) = final_asset {
        job.confirmed();
        hooks.record(UploadReceipt::Asset(id.clone()))?;
        if let (Some(sink), Some(decision)) = (&hooks.moderation, moderation) {
            let _ = sink.set(decision);
        }
        if let Some(group_id) = &group_id {
            crate::domain::asset_owners::remember(&id, "Group", group_id, Some(name.clone()));
        } else if let Some(user_id) = &user_id {
            crate::domain::asset_owners::remember(&id, "User", user_id, Some(name.clone()));
        }
        if upload_kind.needs_universe_permissions {
            if let Some(uid) = universe_id.filter(|value| !value.trim().is_empty()) {
                if let Some(sink) = hooks.permission_sink.as_ref() {
                    sink(id.clone(), uid);
                } else {
                    let _ =
                        patch_asset_permissions(id.clone(), uid.clone(), cookie, csrf_token).await;
                }
            }
        }

        emit_transfer_update(
            &app,
            TransferUpdate {
                id: transfer_id,
                progress: Some(100),
                status: Some("completed".into()),
                new_asset_id: Some(id.clone()),
                name: None,
                original_asset_id,
                direction: Some("upload".into()),
                error: None,
                size: None,
            },
        );
        return Ok(PublishResult {
            success: true,
            asset_id: Some(id),
            replaced_id: None,
            error: None,
        });
    }

    let msg =
        "Roblox accepted the upload, but did not provide an asset ID in the response.".to_string();
    emit_transfer_update(
        &app,
        TransferUpdate {
            id: transfer_id.clone(),
            status: Some("error".into()),
            error: Some(msg.clone()),
            progress: Some(0),
            name: None,
            original_asset_id: None,
            direction: None,
            size: None,
            new_asset_id: None,
        },
    );
    Ok(PublishResult { success: false, error: Some(msg), asset_id: None, replaced_id: None })
}

#[cfg(test)]
mod tests {
    use super::{
        asset_type_id_is_image, parse_receipt, upload_kind_for_type, CreateReceipt, CreatedAsset,
        FinalModeration, UploadAuth,
    };

    #[test]
    fn accepts_only_confirmed_ids_and_valid_pending_paths() {
        let auth = UploadAuth::ApiKey("test".into());
        for body in [r#"{"response":{"assetId":"42"}}"#, r#"{"done":true,"response":{"Id":42}}"#] {
            assert_eq!(
                parse_receipt(body, &auth),
                Ok(CreateReceipt::Asset(CreatedAsset { id: "42".into(), moderation: None }))
            );
        }
        for body in [
            r#"{"path":"operations/test","done":false,"response":{"assetId":1}}"#,
            r#"{"operationId":"test"}"#,
        ] {
            assert_eq!(
                parse_receipt(body, &auth),
                Ok(CreateReceipt::Operation("operations/test".into()))
            );
        }
        for body in [
            r#"{"error":{"message":"failed"},"response":{"assetId":42}}"#,
            r#"{"response":{"error":"failed"},"path":"operations/test"}"#,
            r#"{"done":true,"path":"operations/test"}"#,
            r#"{"path":"https://example.org/operations/test"}"#,
            r#"{"response":{"assetId":"0"}}"#,
            r#"{"response":{"assetId":"12a"}}"#,
            r#"{"done":false,"response":{"assetId":42}}"#,
            "{}",
            "",
        ] {
            assert!(parse_receipt(body, &auth).is_err(), "{body}");
        }
    }

    #[test]
    fn uses_only_final_moderation_attached_to_the_returned_asset() {
        let auth = UploadAuth::new(None, "test-session", "").expect("session");
        let receipt =
            |moderation| Ok(CreateReceipt::Asset(CreatedAsset { id: "42".into(), moderation }));
        assert_eq!(
            parse_receipt(
                r#"{"done":true,"response":{"assetId":42,"moderationResult":{"moderationState":"Approved"}}}"#,
                &auth
            ),
            receipt(Some(FinalModeration::Approved))
        );
        let rejected =
            serde_json::json!({"moderationState":"MODERATION_STATE_DENIED","reason":"test reason"});
        let body = serde_json::json!({"response":{"Id":42,"moderationResult":rejected}});
        assert_eq!(
            parse_receipt(&body.to_string(), &auth),
            receipt(Some(FinalModeration::Rejected(rejected.to_string())))
        );
        for body in [
            r#"{"moderationResult":{"moderationState":"Approved"},"response":{"assetId":42}}"#,
            r#"{"response":{"assetId":42,"moderationResult":{"moderationState":"Pending"}}}"#,
            r#"{"response":{"assetId":42,"moderationResult":{"moderationState":"UNKNOWN"}}}"#,
        ] {
            assert_eq!(parse_receipt(body, &auth), receipt(None));
        }
    }

    #[test]
    fn maps_image_and_mesh_upload_kinds() {
        let image = upload_kind_for_type(Some("Image"));
        assert_eq!(image.asset_type, "Image");
        assert!(image.needs_universe_permissions);

        let mesh = upload_kind_for_type(Some("Mesh"));
        assert_eq!(mesh.asset_type, "Mesh");
        assert_eq!(mesh.extension, "mesh");
    }

    #[test]
    fn image_family_asset_type_ids_are_recognised() {
        for image_id in [1, 2, 11, 13, 21, 22, 38] {
            assert!(asset_type_id_is_image(image_id), "id {image_id} should be image");
        }

        for non_image in [24, 3, 40, 10, 0] {
            assert!(!asset_type_id_is_image(non_image), "id {non_image} should not be image");
        }
    }
}
