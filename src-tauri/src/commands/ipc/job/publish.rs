mod cache;
mod http;
mod model;
mod pipeline;
#[cfg(test)]
mod server_tests;

use super::animation::{self, AnimationInfo};
use super::state::{begin_spoofer_job, cancellation, finish_spoofer_job, wait_if_paused};

use self::http::Api;
use super::types::{PublishRateLimit, SpooferActionRequest};
use crate::commands::spoofer::mesh::{
    needs_y_rotation, prepare_upload, roblox_version, MeshBounds, PreparedMesh,
};
use crate::commands::spoofer::permissions::{
    request_concurrency, sanitize_response, validate_permission_targets, PermissionSession,
};
use crate::commands::spoofer::publish_limit::{DELIVERY, METADATA, POLL, PUBLISH};
use crate::commands::spoofer::upload::UploadJob;
use crate::commands::spoofer::upload_auth::UploadAuth;
use crate::commands::AnyValue;
use base64::Engine;
#[cfg(test)]
use cache::cache_write;
use cache::{cache_read, CachedUpload};
use futures::stream::{self, StreamExt};
use model::{model_meshes, ModelMesh};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager};

// Bound each processing stage separately. Time queuing for a creation
// permit depends on the user's rate setting and cannot use this deadline.
const PUBLISH_STAGE_TIMEOUT_SECS: u64 = 600;
const MAX_UPLOAD_BYTES: u64 = 20 * 1024 * 1024;

#[tauri::command]
#[specta::specta]
pub fn set_publish_rate_limit(limit: PublishRateLimit) {
    PUBLISH.configure(limit.concurrency.clamp(1, 32), limit.requests_per_minute.clamp(1, 120));
}

#[derive(Clone, Deserialize, Serialize, specta::Type)]
pub struct PublishFile {
    pub path: String,
    #[serde(rename = "type")]
    pub asset_type: Option<String>,
    pub name: Option<String>,
    pub description: Option<String>,
}

#[derive(Clone, Deserialize, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct GrantPermissions {
    pub enabled: bool,
    #[serde(alias = "subjectType")]
    pub subject_type: String,
    pub ids: Vec<String>,
}

#[derive(Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct PublishFileInspection {
    pub path: String,
    pub name: String,
    #[serde(rename = "type")]
    pub asset_type: String,
    #[specta(type = f64)]
    pub size: u64,
    pub sha256: Option<String>,
    pub cache_hit: bool,
    pub cached_asset_id: Option<String>,
    pub error: Option<String>,
    pub warnings: Vec<String>,
    pub bounds: Option<MeshBounds>,
    pub source_bounds: Option<MeshBounds>,
    pub mesh_version: Option<String>,
    pub axis_conversion: Option<String>,
    pub animation: Option<AnimationInfo>,
}

fn cache_key(
    hash: &str,
    profile_id: Option<&str>,
    group_id: Option<&str>,
    kind: &str,
    normalize_center: bool,
    rotate_y: bool,
) -> String {
    hex::encode(Sha256::digest(
        format!(
            "{hash}|profile:{}|group:{}|type:{kind}{}{}",
            profile_id.unwrap_or_default(),
            group_id.unwrap_or_default(),
            if kind == "Mesh" && normalize_center { "|normalizeCenter:true:v1" } else { "" },
            if kind == "Mesh" && rotate_y { "|robloxMeshY180:v1" } else { "" },
        )
        .as_bytes(),
    ))
}

fn kind_from_path(path: &Path, requested: Option<&str>) -> Result<&'static str, String> {
    let extension =
        path.extension().and_then(|value| value.to_str()).unwrap_or_default().to_ascii_lowercase();
    let kind = match extension.as_str() {
        "png" | "jpg" | "jpeg" | "bmp" | "tga" => "Image",
        "ogg" | "mp3" | "wav" | "flac" => "Audio",
        "fbx" | "obj" | "gltf" | "glb" | "mesh" => "Mesh",
        "rbxm" | "rbxmx" => "Animation",
        _ => return Err("Unsupported file extension. Choose an image, audio, FBX, OBJ, glTF, GLB, Roblox .mesh, or animation .rbxm/.rbxmx file".into()),
    };
    if let Some(requested) = requested.filter(|value| !value.is_empty()) {
        if !type_matches(kind, requested) {
            return Err(format!("The requested type does not match this {kind} file"));
        }
    }
    Ok(kind)
}

fn type_matches(kind: &str, requested: &str) -> bool {
    requested.eq_ignore_ascii_case(kind)
        || kind == "Mesh" && requested.eq_ignore_ascii_case("Model")
}

fn account_id(account: Option<&AnyValue>) -> Option<String> {
    account.and_then(|account| account.0.get("id")).and_then(|id| {
        id.as_str().map(str::to_owned).or_else(|| id.as_u64().map(|id| id.to_string()))
    })
}

fn creator_metadata(value: Option<&AnyValue>) -> Value {
    let mut result = serde_json::Map::new();
    if let Some(value) = value {
        for key in ["id", "name", "displayName", "username"] {
            if let Some(field) =
                value.0.get(key).filter(|field| field.is_string() || field.is_number())
            {
                result.insert(key.into(), field.clone());
            }
        }
    }
    Value::Object(result)
}

fn numeric_id(id: &str) -> bool {
    !id.is_empty()
        && id.bytes().all(|byte| byte.is_ascii_digit())
        && id.parse::<u64>().is_ok_and(|id| id > 0)
}

async fn read_local(
    file: &PublishFile,
    normalize_center: bool,
) -> Result<(PathBuf, PreparedLocal, &'static str), String> {
    let path = tokio::fs::canonicalize(&file.path)
        .await
        .map_err(|_| "Local file could not be found or accessed")?;
    let metadata = tokio::fs::metadata(&path).await.map_err(|_| "Could not inspect local file")?;
    if !metadata.is_file() || metadata.len() == 0 || metadata.len() > MAX_UPLOAD_BYTES {
        return Err("Choose a nonempty regular file no larger than 20 MiB".into());
    }
    let kind = kind_from_path(&path, file.asset_type.as_deref())?;
    let extension =
        path.extension().and_then(|value| value.to_str()).unwrap_or_default().to_ascii_lowercase();
    let mut bytes = tokio::fs::read(&path).await.map_err(|_| "Could not read local file")?;
    if extension == "gltf" {
        bytes = bundle_gltf(&path, &bytes).await?;
    }
    let prepared = tokio::task::spawn_blocking(move || {
        validate_signature(&extension, &bytes, kind)?;
        prepare_local(bytes, &extension, kind, normalize_center)
    })
    .await
    .map_err(|_| "Could not prepare local file")??;
    Ok((path, prepared, kind))
}

fn validate_signature(ext: &str, bytes: &[u8], kind: &str) -> Result<(), String> {
    let valid = match ext {
        "png" => bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
        "jpg" | "jpeg" => bytes.starts_with(b"\xff\xd8\xff"),
        "bmp" => bytes.starts_with(b"BM"),
        "tga" => {
            bytes.len() >= 18
                && matches!(bytes[2], 1 | 2 | 3 | 9 | 10 | 11)
                && bytes[12..16] != [0; 4]
        }
        "ogg" => bytes.starts_with(b"OggS"),
        "wav" => bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WAVE"),
        "flac" => bytes.starts_with(b"fLaC"),
        "mp3" => {
            bytes.starts_with(b"ID3")
                || (bytes.len() > 1 && bytes[0] == 255 && bytes[1] & 224 == 224)
        }
        "glb" => {
            bytes.starts_with(b"glTF")
                && bytes.get(4..8) == Some(&2u32.to_le_bytes())
                && bytes.len() >= 20
                && u32::from_le_bytes(bytes[8..12].try_into().map_err(|_| "Invalid GLB")?) as usize
                    == bytes.len()
        }
        "fbx" => {
            bytes.starts_with(b"Kaydara FBX Binary")
                || String::from_utf8_lossy(&bytes[..bytes.len().min(4096)])
                    .contains("FBXHeaderExtension")
        }
        // These formats are validated by bundle_gltf or the required parsers in prepare_local.
        "gltf" | "obj" | "mesh" | "rbxm" | "rbxmx" => return Ok(()),
        _ => false,
    };
    if !valid {
        return Err(format!("The file contents are not valid {kind} data for .{ext}"));
    }
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub async fn inspect_publish_files(
    app: AppHandle,
    files: Vec<PublishFile>,
    profile_id: Option<String>,
    group_id: Option<String>,
    normalize_center: Option<bool>,
) -> crate::error::Result<Vec<PublishFileInspection>> {
    if files.len() > 1000 {
        return Err("Inspect at most 1000 files at a time".into());
    }
    let cache_path = app.path().app_data_dir()?.join("publish-cache.sqlite3");
    let scope = InspectionScope {
        cache_path,
        profile_id,
        group_id,
        normalize_center: normalize_center.unwrap_or(false),
    };
    let scope = &scope;
    let inspections = stream::iter(files)
        .map(|file| inspect_one(file, scope))
        .buffered(INSPECTION_CONCURRENCY)
        .collect::<Vec<_>>()
        .await;
    Ok(inspections)
}

/// Files inspected at once. Inspection is local (disk, hashing, mesh and
/// animation parsing) and makes no Roblox requests.
const INSPECTION_CONCURRENCY: usize = 4;

struct InspectionScope {
    cache_path: PathBuf,
    profile_id: Option<String>,
    group_id: Option<String>,
    normalize_center: bool,
}

fn blank_inspection(file: &PublishFile) -> PublishFileInspection {
    let name = file.name.clone().unwrap_or_else(|| {
        Path::new(&file.path).file_stem().and_then(|name| name.to_str()).unwrap_or("Asset").into()
    });
    PublishFileInspection {
        path: file.path.clone(),
        name,
        asset_type: String::new(),
        size: 0,
        sha256: None,
        cache_hit: false,
        cached_asset_id: None,
        error: None,
        warnings: vec![],
        bounds: None,
        source_bounds: None,
        mesh_version: None,
        axis_conversion: None,
        animation: None,
    }
}

async fn inspect_one(file: PublishFile, scope: &InspectionScope) -> PublishFileInspection {
    let mut inspection = blank_inspection(&file);
    let (_, prepared, kind) = match read_local(&file, scope.normalize_center).await {
        Ok(local) => local,
        Err(error) => {
            inspection.error = Some(error);
            return inspection;
        }
    };
    let key = local_key(
        &prepared,
        scope.profile_id.as_deref(),
        scope.group_id.as_deref(),
        kind,
        scope.normalize_center,
    );
    inspection.asset_type = kind.into();
    inspection.size = prepared.bytes.len() as u64;
    inspection.sha256 = Some(prepared.hash);
    inspection.mesh_version = prepared.mesh_version;
    inspection.warnings = prepared.warnings;
    if let Some(clip) = prepared.clip {
        inspection.animation = Some(clip.info);
    }
    if let Some(mesh) = prepared.mesh {
        inspection.bounds = Some(mesh.bounds);
        inspection.source_bounds = Some(mesh.source_bounds);
        inspection.axis_conversion = Some(mesh.axis_conversion);
    }
    let cache_path = scope.cache_path.clone();
    match tokio::task::spawn_blocking(move || cache_read(&cache_path, &key)).await {
        Ok(Ok(Some(cached))) => {
            inspection.cache_hit = cached.occupied();
            inspection.cached_asset_id = cached.asset_id;
            if let Some(reason) = cached.rejected {
                inspection.warnings.push(reason);
            }
            if cached.uncertain {
                inspection.warnings.push("An earlier request has an uncertain outcome; verify Creator Hub before retrying".into());
            }
        }
        Ok(Ok(None)) => {}
        Ok(Err(error)) => inspection.error = Some(error),
        Err(_) => inspection.error = Some("Could not inspect local publish cache".into()),
    }
    inspection
}

/// Hash plus mesh and animation preparation for a file about to be published.
struct PreparedLocal {
    bytes: Vec<u8>,
    hash: String,
    mesh_version: Option<String>,
    rotate_y: bool,
    mesh: Option<PreparedMesh>,
    nodes: Vec<String>,
    clip: Option<animation::PreparedAnimation>,
    warnings: Vec<String>,
}

fn prepare_local(
    bytes: Vec<u8>,
    extension: &str,
    kind: &str,
    normalize_center: bool,
) -> Result<PreparedLocal, String> {
    let hash = hex::encode(Sha256::digest(&bytes));
    let mut warnings = Vec::new();
    let roblox_mesh = kind == "Mesh" && extension.eq_ignore_ascii_case("mesh");
    let mesh_version = if roblox_mesh { roblox_version(&bytes).map(str::to_owned) } else { None };
    let rotate_y = roblox_mesh && needs_y_rotation(&bytes);
    let mesh = if kind == "Mesh" {
        let must_convert = normalize_center || roblox_mesh || extension.eq_ignore_ascii_case("obj");
        match prepare_upload(&bytes, extension, normalize_center) {
            Ok(mesh) => Some(mesh),
            Err(error) if must_convert => return Err(error),
            Err(error) => {
                warnings.push(format!("Local mesh bounds unavailable: {error}"));
                None
            }
        }
    } else {
        None
    };
    if let Some(mesh) = &mesh {
        if mesh.bytes.len() as u64 > MAX_UPLOAD_BYTES {
            return Err("Converted file exceeds Roblox's 20 MiB upload limit".into());
        }
        warnings.extend_from_slice(&mesh.warnings);
        if rotate_y {
            warnings.push("Compare the original and published meshes side by side in Studio. Decoded vertex bounds cannot verify rendered orientation.".into());
        }
    }
    let clip = if kind == "Animation" {
        let clip = animation::prepare(&bytes).map_err(|error| {
            format!("The .{extension} file is not a publishable animation: {error}")
        })?;
        warnings.extend_from_slice(&clip.warnings);
        Some(clip)
    } else {
        None
    };
    let nodes = if extension.eq_ignore_ascii_case("glb") {
        match crate::commands::spoofer::mesh::glb_node_names(&bytes) {
            Ok(names) => names,
            Err(error) => {
                warnings.push(format!("GLB node names unavailable: {error}"));
                vec![]
            }
        }
    } else {
        vec![]
    };
    Ok(PreparedLocal { bytes, hash, mesh_version, rotate_y, mesh, nodes, clip, warnings })
}

// Previous normalized multi-node GLBs were flattened to a single mesh.
fn local_key(
    prepared: &PreparedLocal,
    profile: Option<&str>,
    group: Option<&str>,
    kind: &str,
    normalize: bool,
) -> String {
    let hash = if normalize && prepared.nodes.len() > 1 {
        format!("{}|preserveNodes:v1", prepared.hash)
    } else {
        prepared.hash.clone()
    };
    cache_key(&hash, profile, group, kind, normalize, prepared.rotate_y)
}

#[tauri::command]
#[specta::specta]
pub async fn list_publish_folder(
    directory: String,
    recursive: bool,
    glob: Option<String>,
    asset_type: Option<String>,
) -> crate::error::Result<Vec<PublishFile>> {
    let requested = asset_type.as_deref().filter(|value| !value.is_empty());
    if requested.is_some_and(|requested| {
        !["Image", "Audio", "Mesh", "Model", "Animation"]
            .iter()
            .any(|kind| kind.eq_ignore_ascii_case(requested))
    }) {
        return Err("assetType must be Image, Audio, Mesh or Animation".into());
    }
    let root = tokio::fs::canonicalize(directory)
        .await
        .map_err(|_| "Publish directory could not be found")?;
    if !root.is_dir() {
        return Err("Choose a directory".into());
    }
    let pattern = glob
        .as_deref()
        .filter(|value| !value.is_empty())
        .map(glob::Pattern::new)
        .transpose()
        .map_err(|_| "Invalid filename glob")?;
    let mut directories = vec![root.clone()];
    let mut files = Vec::new();
    while let Some(directory) = directories.pop() {
        let mut entries = tokio::fs::read_dir(&directory).await?;
        while let Some(entry) = entries.next_entry().await? {
            let kind = entry.file_type().await?;
            if kind.is_symlink() {
                continue;
            }
            if kind.is_dir() && recursive {
                directories.push(entry.path());
                continue;
            }
            if !kind.is_file() {
                continue;
            }
            let path = entry.path();
            let Ok(kind) = kind_from_path(&path, None) else {
                continue;
            };
            if requested.is_some_and(|requested| !type_matches(kind, requested)) {
                continue;
            }
            if pattern.as_ref().is_some_and(|pattern| {
                !pattern.matches_path(path.strip_prefix(&root).unwrap_or(&path))
                    && !pattern.matches(&entry.file_name().to_string_lossy())
            }) {
                continue;
            }
            // Without an explicit type, .rbxm/.rbxmx files join the job only
            // when they really contain an animation clip, so folders of other
            // Roblox models keep their previous publish behavior.
            if kind == "Animation" && requested.is_none() && !folder_clip(&path).await {
                continue;
            }
            files.push(PublishFile {
                path: path.to_string_lossy().into_owned(),
                asset_type: None,
                name: None,
                description: None,
            });
            if files.len() > 1000 {
                return Err("Folder contains more than 1000 supported files; narrow the glob or choose a smaller folder".into());
            }
        }
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(files)
}

async fn folder_clip(path: &Path) -> bool {
    match tokio::fs::metadata(path).await {
        Ok(metadata) if metadata.len() > 0 && metadata.len() <= MAX_UPLOAD_BYTES => {}
        _ => return false,
    }
    tokio::fs::read(path).await.is_ok_and(|bytes| animation::is_animation_clip(&bytes))
}

async fn bundle_gltf(source: &Path, bytes: &[u8]) -> Result<Vec<u8>, String> {
    let mut document: Value = serde_json::from_slice(bytes).map_err(|_| "Invalid glTF document")?;
    if !document
        .pointer("/asset/version")
        .and_then(Value::as_str)
        .is_some_and(|version| version.starts_with("2."))
    {
        return Err("The file contents are not valid Mesh data for .gltf".into());
    }
    let parent = tokio::fs::canonicalize(source.parent().ok_or("glTF has no parent directory")?)
        .await
        .map_err(|_| "Could not access glTF source directory")?;
    let mut resource_bytes = bytes.len() as u64;
    for category in ["buffers", "images"] {
        if let Some(entries) = document.get_mut(category).and_then(Value::as_array_mut) {
            for entry in entries {
                let Some(uri) = entry.get("uri").and_then(Value::as_str).map(str::to_owned) else {
                    continue;
                };
                if uri.starts_with("data:") {
                    continue;
                }
                if uri.contains(':') || uri.contains('?') || uri.contains('#') {
                    return Err("glTF resources must be local files or data URIs".into());
                }
                let decoded = urlencoding::decode(&uri).map_err(|_| "Invalid glTF resource URI")?;
                let path = tokio::fs::canonicalize(parent.join(decoded.as_ref()))
                    .await
                    .map_err(|_| "Could not read glTF resource")?;
                if !path.starts_with(&parent) {
                    return Err("glTF resource is outside its source directory".into());
                }
                let metadata = tokio::fs::metadata(&path)
                    .await
                    .map_err(|_| "Could not inspect glTF resource")?;
                if !metadata.is_file() || metadata.len() > MAX_UPLOAD_BYTES {
                    return Err("glTF resource exceeds 20 MiB".into());
                }
                resource_bytes =
                    resource_bytes.saturating_add(metadata.len().saturating_mul(4) / 3 + 128);
                if resource_bytes > MAX_UPLOAD_BYTES {
                    return Err(
                        "glTF with its resources exceeds Roblox's 20 MiB upload limit".into()
                    );
                }
                let payload =
                    tokio::fs::read(&path).await.map_err(|_| "Could not read glTF resource")?;
                let mime = match path
                    .extension()
                    .and_then(|value| value.to_str())
                    .unwrap_or_default()
                    .to_ascii_lowercase()
                    .as_str()
                {
                    "png" => "image/png",
                    "jpg" | "jpeg" => "image/jpeg",
                    _ => "application/octet-stream",
                };
                entry["uri"] = Value::String(format!(
                    "data:{mime};base64,{}",
                    base64::engine::general_purpose::STANDARD.encode(payload)
                ));
            }
        }
    }
    let bytes = serde_json::to_vec(&document).map_err(|_| "Could not encode glTF resources")?;
    if bytes.len() as u64 > MAX_UPLOAD_BYTES {
        return Err("glTF with its resources exceeds Roblox's 20 MiB upload limit".into());
    }
    Ok(bytes)
}

async fn stage_file(
    source: &Path,
    bytes: Vec<u8>,
    directory: &Path,
) -> Result<tempfile::TempPath, String> {
    let extension = source
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if matches!(extension.as_str(), "mesh" | "obj") {
        return Err("Mesh or OBJ must be converted to GLB before staging".into());
    }
    if bytes.len() as u64 > MAX_UPLOAD_BYTES {
        return Err("Converted file exceeds Roblox's 20 MiB upload limit".into());
    }
    tokio::fs::create_dir_all(directory)
        .await
        .map_err(|_| "Could not create publish staging directory")?;
    let path = directory.join(format!("{}.{}", uuid::Uuid::new_v4(), extension));
    tokio::fs::write(&path, bytes).await.map_err(|_| "Could not stage local file")?;
    tempfile::TempPath::try_from_path(path).map_err(|_| "Invalid staging path".into())
}

fn asset_id_from_content(value: &str) -> Option<String> {
    let value = value.strip_prefix("rbxassetid://").unwrap_or(value);
    if numeric_id(value) {
        return Some(value.into());
    }
    urlencoding::decode(value)
        .ok()
        .and_then(|value| {
            value.split("id=").nth(1).map(|id| {
                id.split(|c: char| !c.is_ascii_digit()).next().unwrap_or_default().to_owned()
            })
        })
        .filter(|id| numeric_id(id))
}

async fn read_model_bytes(mut response: reqwest::Response) -> Result<Vec<u8>, String> {
    const LIMIT: usize = 100 * 1024 * 1024;
    let size = response.content_length().unwrap_or(0);
    if size > LIMIT as u64 {
        return Err("Uploaded asset exceeds the download size limit".into());
    }
    // Compressed and chunked responses can omit Content-Length. Enforce the
    // same limit while reading and avoid a second full-sized body allocation.
    let mut bytes = Vec::with_capacity(size as usize);
    while let Some(chunk) = response.chunk().await.map_err(|_| "Could not read uploaded model")? {
        if chunk.len() > LIMIT - bytes.len() {
            return Err("Uploaded asset exceeds the download size limit".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

async fn download_asset_bytes(api: &Api<'_>, asset_id: &str) -> Result<Vec<u8>, String> {
    let use_key = api.cookie.trim().is_empty() && !api.api_key.trim().is_empty();
    let auth = UploadAuth::new(
        if use_key { Some(api.api_key) } else { None },
        api.cookie,
        &api.current_csrf(),
    )?;
    let client = &api.client;
    let url = api.url(if use_key {
        format!("https://apis.roblox.com/asset-delivery-api/v1/assetId/{asset_id}")
    } else {
        format!("https://assetdelivery.roblox.com/v1/asset/?id={asset_id}")
    });
    let mut attempt = 0;
    let (response, _permit) = loop {
        let permit = api.acquire(&DELIVERY).await?;
        let response = auth
            .apply(client.get(&url))
            .timeout(Duration::from_secs(20))
            .send()
            .await
            .map_err(|_| "Network error while downloading uploaded asset")?;
        permit.observe(response.headers());
        if response.status().is_success() {
            permit.succeeded();
            break (response, permit);
        }
        if response.status().as_u16() == 429 {
            permit.throttled(response.headers(), attempt);
            attempt += 1;
            if attempt < 4 {
                continue;
            }
        }
        return Err(format!(
            "Could not download uploaded asset (HTTP {})",
            response.status().as_u16()
        ));
    };
    let bytes = read_model_bytes(response).await?;
    if let Ok(value) = serde_json::from_slice::<Value>(&bytes) {
        let location = value
            .get("location")
            .and_then(Value::as_str)
            .or_else(|| value.pointer("/locations/0/location").and_then(Value::as_str))
            .ok_or("Roblox returned no Model download location")?;
        let url = reqwest::Url::parse(location)
            .map_err(|_| "Roblox returned an invalid Model download location")?;
        let host = url.host_str().unwrap_or_default();
        if url.scheme() != "https"
            || !url.username().is_empty()
            || url.password().is_some()
            || !(host == "rbxcdn.com"
                || host.ends_with(".rbxcdn.com")
                || host.ends_with(".roblox.com"))
        {
            return Err("Roblox returned an untrusted Model download location".into());
        }
        let response = client
            .get(url)
            .timeout(Duration::from_secs(20))
            .send()
            .await
            .map_err(|_| "Could not download uploaded Model")?;
        if !response.status().is_success() {
            return Err("Uploaded Model download failed".into());
        }
        return read_model_bytes(response).await;
    }
    Ok(bytes)
}

async fn resolve_model(
    api: &Api<'_>,
    asset_id: &str,
    expected_names: &[String],
) -> Result<Vec<ModelMesh>, String> {
    let mut last_error = "Model is still processing".to_owned();
    for attempt in 0..6 {
        if attempt > 0 {
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
        match download_asset_bytes(api, asset_id).await {
            Ok(bytes) => {
                let names = expected_names.to_vec();
                match tokio::task::spawn_blocking(move || model_meshes(&bytes, &names))
                    .await
                    .map_err(|_| "Could not decode uploaded Model")?
                {
                    Ok(meshes) => return Ok(meshes),
                    Err(error) => last_error = error,
                }
            }
            Err(error) => {
                let unauthorized = error.contains("HTTP 401") || error.contains("HTTP 403");
                last_error = error;
                if unauthorized {
                    break;
                }
            }
        }
    }
    Err(last_error)
}

async fn uploaded_mesh_bounds(api: &Api<'_>, mesh_id: &str) -> Result<MeshBounds, String> {
    let bytes = download_asset_bytes(api, mesh_id).await?;
    tokio::task::spawn_blocking(move || crate::commands::spoofer::mesh::roblox_bounds(&bytes))
        .await
        .map_err(|_| "Could not decode uploaded mesh")?
}

fn moderation_from_value(value: &Value) -> &'static str {
    match value
        .pointer("/moderationResult/moderationState")
        .and_then(Value::as_str)
        .unwrap_or_default()
    {
        "MODERATION_STATE_APPROVED" | "Approved" => "approved",
        "MODERATION_STATE_REJECTED" | "MODERATION_STATE_DENIED" | "Rejected" | "Denied" => {
            "rejected"
        }
        _ => "pending",
    }
}

/// Moderation state plus Roblox's raw moderation result when the asset was rejected.
async fn wait_for_moderation(api: &Api<'_>, asset_id: &str) -> (String, Option<String>) {
    let Ok(auth) = UploadAuth::new(Some(api.api_key), api.cookie, &api.current_csrf()) else {
        return ("pending".into(), None);
    };
    let client = &api.client;
    let prefix = api.url(auth.upload_url());
    for attempt in 0..5 {
        // A later recheck can finish pending moderation. Never hold up an
        // entire publish job while this optional GET is cooling down.
        if api.metadata_limit.cooling_down() {
            break;
        }
        if attempt > 0 {
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
        if api.metadata_limit.cooling_down() {
            break;
        }
        let Ok(permit) = api.acquire(api.metadata_limit).await else { break };
        let response = auth
            .apply(client.get(format!("{prefix}/{asset_id}")))
            .timeout(Duration::from_secs(8))
            .send()
            .await;
        let Ok(response) = response else {
            continue;
        };
        permit.observe(response.headers());
        if !response.status().is_success() {
            if response.status().as_u16() == 429 {
                permit.throttled(response.headers(), attempt);
                break;
            }
            if matches!(response.status().as_u16(), 401 | 403 | 404) {
                break;
            }
            continue;
        }
        permit.succeeded();
        if let Ok(value) = response.json::<Value>().await {
            let state = moderation_from_value(&value);
            if state != "pending" {
                let raw = (state == "rejected")
                    .then(|| value.get("moderationResult").map(Value::to_string))
                    .flatten();
                return (state.into(), raw);
            }
        }
    }
    ("pending".into(), None)
}

struct JobGuard(String);
impl Drop for JobGuard {
    fn drop(&mut self) {
        finish_spoofer_job(&self.0);
    }
}

pub async fn process_publish_action(
    app: AppHandle,
    data: SpooferActionRequest,
) -> crate::error::Result<()> {
    let files = data.publish_files.as_deref().unwrap_or_default();
    let permission_ids = data.permission_asset_ids.as_deref().unwrap_or_default();
    if files.is_empty() && permission_ids.is_empty() {
        return Err("Choose at least one file or asset ID".into());
    }
    if files.len() + permission_ids.len() > 1000 {
        return Err("Process at most 1000 assets per job".into());
    }
    if permission_ids.iter().any(|id| !numeric_id(id)) {
        return Err("Permission asset IDs must be positive numeric IDs".into());
    }
    if let Some(grant) = data.grant_permissions.as_ref().filter(|grant| grant.enabled) {
        validate_permission_targets(&grant.subject_type, &grant.ids)?;
    }
    if files.is_empty() && !data.grant_permissions.as_ref().is_some_and(|grant| grant.enabled) {
        return Err("Enable permissions and choose a target for the permission job".into());
    }
    let job_id = data
        .job_id
        .as_deref()
        .and_then(|id| uuid::Uuid::parse_str(id).ok())
        .unwrap_or_else(uuid::Uuid::new_v4)
        .to_string();
    let app_data = app.path().app_data_dir()?;
    std::fs::create_dir_all(&app_data)?;
    begin_spoofer_job(&job_id)?;
    if let Some(limit) = data.publish_rate_limit {
        set_publish_rate_limit(limit);
    }
    let guard = JobGuard(job_id.clone());
    tauri::async_runtime::spawn(async move {
        let _guard = guard;
        if let Err(error) = run_publish_job(&app, &data, &job_id, &app_data).await {
            let error = sanitize_response(
                &error.to_string(),
                data.cookie.as_deref(),
                data.api_key.as_deref(),
            );
            let _ = app.emit(
                "spoofer-result",
                json!({
                    "jobId":job_id, "success":false, "partial":false,
                    "output":error,"replacements":{}, "assetResults":[]
                }),
            );
            let _ = crate::commands::jobs::persist_job(
                &app,
                json!({
                    "id":job_id, "status":"errored", "assetResults":[], "error":error,
                    "config":{
                        "kind":"publish", "publishFiles":data.publish_files,
                        "normalizeCenter":data.normalize_center, "bundleMeshes":data.bundle_meshes,
                        "grantPermissions":data.grant_permissions
                    }
                }),
            )
            .await;
        }
    });
    Ok(())
}

async fn run_publish_job(
    app: &AppHandle,
    data: &SpooferActionRequest,
    job_id: &str,
    app_data: &Path,
) -> crate::error::Result<()> {
    let start = chrono::Utc::now();
    let files = data.publish_files.as_deref().unwrap_or_default();
    let permission_ids = data.permission_asset_ids.as_deref().unwrap_or_default();
    let total = files.len() + permission_ids.len();
    let logs = app_data.join("trapspoofer_logs");
    tokio::fs::create_dir_all(&logs).await?;
    let log_path = logs.join(format!("job-{job_id}.txt"));
    let _ = app
        .emit("spoofer-started", json!({"jobId":job_id,"logFilePath":log_path.to_string_lossy()}));
    let cookie = data.cookie.as_deref().unwrap_or_default();
    let api_key = data.api_key.as_deref().unwrap_or_default();
    let user_id = account_id(data.account.as_ref());
    if cookie.trim().is_empty() && api_key.trim().is_empty() {
        return Err("Sign in or provide an API key before publishing".into());
    }
    if !files.is_empty()
        && data.group_id.as_deref().or(user_id.as_deref()).is_none_or(|id| !numeric_id(id))
    {
        return Err("Choose a creator account or group before publishing".into());
    }
    let upload_job = UploadJob::new(&log_path, api_key, user_id.as_deref());
    if !files.is_empty() {
        let concurrency = data.publish_rate_limit.unwrap_or_default().concurrency.clamp(1, 32);
        crate::commands::spoofer::configure_upload_concurrency(concurrency as usize);
    }
    let cache_path = app_data.join("publish-cache.sqlite3");
    let staging = app_data.join("downloads").join("local-publish").join(job_id);
    let publisher = pipeline::Publisher {
        api: Api {
            app: Some(app),
            client: crate::utils::get_http_client_with_proxy(data.proxy_url.as_deref()),
            cookie,
            api_key,
            csrf: tokio::sync::OnceCell::new(),
            upload_job,
            permission_session: std::sync::OnceLock::new(),
            user_id: user_id.as_deref(),
            group_id: data.group_id.as_deref(),
            poll_interval_ms: data.operation_poll_interval_ms,
            job_id,
            create_limit: &PUBLISH,
            poll_limit: &POLL,
            metadata_limit: &METADATA,
            #[cfg(test)]
            base_url: None,
            #[cfg(test)]
            timeout: None,
        },
        data,
        cache_path: &cache_path,
        staging: &staging,
    };
    let mut completed = 0;
    let mut replacements = serde_json::Map::new();
    let (mut results, mut cancelled) = publisher
        .run(files, |result| {
            if result["success"] == true {
                if let (Some(path), Some(new_id)) =
                    (result["path"].as_str(), result["newId"].as_str())
                {
                    replacements.insert(path.into(), Value::String(new_id.into()));
                }
            }
            log_result(app, &log_path, result);
            completed += 1;
            emit_progress(app, job_id, completed, total);
        })
        .await;
    if !cancelled && !permission_ids.is_empty() {
        let permissions = publisher.api.permissions();
        // Owned ids keep the spawned job future `Send`: a closure over `&String`
        // is not general enough once it sits inside `async_runtime::spawn`.
        let statuses = stream::iter(permission_ids.iter().cloned())
            .map(|asset_id| async move {
                if wait_if_paused(job_id).await.is_err() {
                    return None;
                }
                let Some(grant) = &data.grant_permissions else {
                    return Some(json!({"status":"not_requested"}));
                };
                tokio::select! {
                    result = tokio::time::timeout(Duration::from_secs(60), permissions.status(app, &asset_id, grant, None)) => {
                        Some(result.unwrap_or_else(|_| json!({"status":"failed","reason":"Permission grant timed out"})))
                    }
                    () = cancellation(job_id) => None,
                }
            })
            .buffered(request_concurrency());
        let mut statuses = std::pin::pin!(statuses);
        let mut asset_ids = permission_ids.iter();
        while let Some(permission) = statuses.next().await {
            let (Some(permission), Some(asset_id)) = (permission, asset_ids.next()) else {
                cancelled = true;
                break;
            };
            let result = json!({"jobId":job_id,"id":asset_id,"assetId":asset_id,"newId":asset_id,"type":"permission","name":format!("Asset {asset_id}"),"success":permission["status"]=="granted","errorReason":permission.get("reason"),"permission":permission});
            log_result(app, &log_path, &result);
            results.push(result);
            emit_progress(app, job_id, results.len(), total);
        }
    }
    if cancelled {
        let processed_permissions =
            results.iter().filter(|result| result["type"] == "permission").count();
        for id in permission_ids.iter().skip(processed_permissions) {
            results.push(json!({"id":id,"type":"permission","success":false,"cancelled":true,"errorReason":"Job cancelled before processing this asset"}));
        }
    }
    let _ = tokio::fs::remove_dir_all(&staging).await;
    let succeeded = results.iter().filter(|result| result["success"] == true).count();
    let success = !cancelled && succeeded == total;
    let end = chrono::Utc::now();
    let status = if cancelled {
        "cancelled"
    } else if success {
        "successful"
    } else if succeeded > 0 {
        "partially_finished"
    } else {
        "errored"
    };
    let report = publisher.api.upload_job.finish();
    let history = json!({
        "id":job_id, "status":status, "startTime":start.to_rfc3339(), "endTime":end.to_rfc3339(),
        "sessionUploadStats":report.stats, "uploadAuth":report.auth, "uploadLogPath":report.path,
        "durationMs":(end-start).num_milliseconds(), "logFilePath":log_path.to_string_lossy(),
        "account":creator_metadata(data.account.as_ref()), "group":creator_metadata(data.group.as_ref()),
        "assetResults":results,
        "config":{
            "kind":if files.is_empty() { "permissions" } else { "publish" },
            "publishFiles":files, "bundleMeshes":data.bundle_meshes,
            "publishRateLimit":data.publish_rate_limit,
            "normalizeCenter":data.normalize_center.unwrap_or(false),
            "permissionAssetIds":permission_ids, "grantPermissions":data.grant_permissions,
            "groupId":data.group_id
        }
    });
    if let Err(error) = crate::commands::jobs::persist_job(app, history).await {
        let _ = crate::commands::ipc::append_log_entry(
            app,
            "error",
            "publish",
            &format!("Could not save publishing history: {error}"),
        );
    }
    let _ = app.emit("spoofer-result",json!({
        "jobId":job_id, "success":success, "partial":!success && succeeded>0,
        "sessionUploadStats":report.stats,
        "cancelled":cancelled, "assetResults":results, "replacements":replacements,
        "localPathReplacements":replacements, "output":format!("Processed {succeeded}/{total} assets"),
        "logFilePath":log_path.to_string_lossy()
    }));
    Ok(())
}

fn log_result(app: &AppHandle, path: &Path, result: &Value) {
    let _ =
        app.emit("spoofer-asset-result", json!({"jobId": result.get("jobId"), "result": result}));
    let success = result["success"] == true;
    let message = format!(
        "{}: {}{}",
        result.get("name").and_then(Value::as_str).unwrap_or("Asset"),
        if success { "completed" } else { "needs attention" },
        result
            .get("errorReason")
            .and_then(Value::as_str)
            .map(|reason| format!(": {reason}"))
            .unwrap_or_default()
    );
    let _ = app.emit("spoofer-asset-status", json!({"id":result.get("id"),"jobId":result.get("jobId"),"stage":if success {"done"}else{"error"},"message":result.get("errorReason")}));
    let _ = crate::commands::ipc::append_log_entry(
        app,
        if success { "info" } else { "warn" },
        "publish",
        &message,
    );
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(
            file,
            "{} {}",
            chrono::Utc::now().to_rfc3339(),
            crate::commands::ipc::redact_log_message(&message)
        );
    }
    let _ = app
        .emit("spoofer-log", json!({"level":if success{"success"}else{"warn"},"message":message}));
}

fn emit_progress(app: &AppHandle, job_id: &str, current: usize, total: usize) {
    super::state::mark_progress(job_id);
    let _=app.emit("spoofer-progress",json!({"jobId":job_id,"current":current,"total":total,"progress":(current*100).checked_div(total).unwrap_or(100)}));
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn normalization_is_optional_and_uses_the_public_camel_case_option() {
        let defaults: SpooferActionRequest =
            serde_json::from_value(json!({})).expect("legacy request");
        assert_eq!(defaults.normalize_center, None);
        let enabled: SpooferActionRequest =
            serde_json::from_value(json!({"normalizeCenter":true})).expect("normalized request");
        assert_eq!(enabled.normalize_center, Some(true));
    }
    #[tokio::test]
    async fn gltf_dependency_changes_invalidate_fingerprint_and_resources_are_local() {
        let directory = std::env::temp_dir().join(format!("trap-gltf-{}", uuid::Uuid::new_v4()));
        tokio::fs::create_dir(&directory).await.expect("directory");
        let source = directory.join("model.gltf");
        let document =
            br#"{"asset":{"version":"2.0"},"buffers":[{"uri":"mesh.bin","byteLength":4}]}"#;
        tokio::fs::write(directory.join("mesh.bin"), b"1234").await.expect("buffer");
        let first = bundle_gltf(&source, document).await.expect("bundle");
        tokio::fs::write(directory.join("mesh.bin"), b"5678").await.expect("buffer");
        let second = bundle_gltf(&source, document).await.expect("bundle");
        assert_ne!(Sha256::digest(&first), Sha256::digest(&second));
        assert!(bundle_gltf(&source, br#"{"asset":{"version":"1.0"}}"#).await.is_err());
        assert!(bundle_gltf(
            &source,
            br#"{"asset":{"version":"2.0"},"buffers":[{"uri":"https://example.com/mesh.bin"}]}"#
        )
        .await
        .is_err());
        let _ = tokio::fs::remove_dir_all(directory).await;
    }
    #[test]
    fn cache_is_content_creator_and_type_scoped() {
        assert_ne!(
            cache_key("hash", Some("1"), None, "Mesh", false, false),
            cache_key("hash", Some("1"), None, "Mesh", true, false)
        );
        assert_eq!(
            cache_key("hash", Some("1"), None, "Image", false, false),
            cache_key("hash", Some("1"), None, "Image", true, false),
            "mesh normalization cannot invalidate image cache entries"
        );
        assert_eq!(
            cache_key("hash", Some("1"), None, "Mesh", false, false),
            hex::encode(Sha256::digest(b"hash|profile:1|group:|type:Mesh")),
            "default cache keys remain compatible"
        );
        assert_eq!(
            cache_key("hash", Some("1"), None, "Mesh", true, false),
            hex::encode(Sha256::digest(b"hash|profile:1|group:|type:Mesh|normalizeCenter:true:v1")),
            "normalized cache keys remain compatible for unchanged formats"
        );
        assert_ne!(
            cache_key("hash", Some("1"), None, "Image", false, false),
            cache_key("hash", Some("2"), None, "Image", false, false)
        );
        assert_ne!(
            cache_key("hash", Some("1"), None, "Image", false, false),
            cache_key("hash", Some("1"), Some("2"), "Image", false, false)
        );
        let path =
            std::env::temp_dir().join(format!("trap-publish-{}.sqlite3", uuid::Uuid::new_v4()));
        let receipt =
            CachedUpload { operation_path: Some("operations/test".into()), ..Default::default() };
        assert!(cache_read(&path, "key").expect("empty cache").is_none());
        assert!(!path.exists(), "inspection must not create a cache file");
        cache_write(&path, "key", &receipt).expect("save");
        assert_eq!(
            cache_read(&path, "key").expect("read").expect("receipt").operation_path.as_deref(),
            Some("operations/test")
        );
        let _ = std::fs::remove_file(path);
    }
    #[test]
    fn local_preparation_hashes_bytes_and_keeps_failure_rules() {
        let image = prepare_local(b"payload".to_vec(), "png", "Image", false).expect("image");
        assert_eq!(image.hash, hex::encode(Sha256::digest(b"payload")));
        assert_eq!(image.bytes, b"payload");
        assert!(image.mesh.is_none() && image.clip.is_none() && image.warnings.is_empty());
        let mesh = prepare_local(b"junk".to_vec(), "glb", "Mesh", false).expect("lenient mesh");
        assert!(mesh.mesh.is_none());
        let warned = mesh.warnings.iter().any(|warning| warning.starts_with("Local mesh bounds"));
        assert!(warned);
        assert!(prepare_local(b"junk".to_vec(), "glb", "Mesh", true).is_err());
        assert!(prepare_local(b"not a clip".to_vec(), "rbxm", "Animation", false).is_err());
    }

    #[tokio::test]
    async fn only_v4_meshes_ignore_old_upload_receipts_in_both_centering_modes() {
        use crate::commands::spoofer::mesh::orientation_tests::binary_mesh;

        let directory = tempfile::tempdir().expect("directory");
        let path = directory.path().join("triangle.MESH");
        let file = PublishFile {
            path: path.to_string_lossy().into_owned(),
            asset_type: None,
            name: None,
            description: None,
        };
        let mut scope = InspectionScope {
            cache_path: directory.path().join("cache.sqlite3"),
            profile_id: Some("1".into()),
            group_id: None,
            normalize_center: false,
        };
        let receipt = CachedUpload { asset_id: Some("123".into()), ..Default::default() };
        for version in ["2.00", "3.00", "3.01", "4.00", "4.01", "5.00", "6.00", "7.00"] {
            let bytes = binary_mesh(version, false);
            let hash = hex::encode(Sha256::digest(&bytes));
            std::fs::write(&path, bytes).expect("mesh");
            let rotated = matches!(version, "4.00" | "4.01");
            for normalize in [false, true] {
                scope.normalize_center = normalize;
                let key = |rotate| cache_key(&hash, Some("1"), None, "Mesh", normalize, rotate);
                cache_write(&scope.cache_path, &key(false), &receipt).expect("old receipt");
                let inspection = inspect_one(file.clone(), &scope).await;
                assert!(inspection.error.is_none(), "{version}: {:?}", inspection.error);
                assert_eq!(inspection.sha256.as_deref(), Some(hash.as_str()));
                assert_eq!(inspection.mesh_version.as_deref(), Some(version));
                assert_eq!(inspection.cache_hit, !rotated, "{version}, centered={normalize}");
                if rotated {
                    cache_write(&scope.cache_path, &key(true), &receipt).expect("new receipt");
                    assert!(inspect_one(file.clone(), &scope).await.cache_hit);
                }
            }
        }
    }

    #[tokio::test]
    async fn required_mesh_conversions_never_fall_back_to_raw_uploads() {
        let directory = tempfile::tempdir().expect("directory");
        for extension in ["MESH", "obj"] {
            let source = directory.path().join(format!("invalid.{extension}"));
            let bytes = b"version 4.01\n";
            for normalize in [false, true] {
                assert!(prepare_local(bytes.to_vec(), extension, "Mesh", normalize).is_err());
            }
            assert!(stage_file(&source, bytes.to_vec(), directory.path()).await.is_err());
        }
        let obj = b"version 4.01\nv 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n";
        let prepared = prepare_local(obj.to_vec(), "obj", "Mesh", false).expect("OBJ");
        assert!(prepared.mesh_version.is_none() && !prepared.rotate_y);
        assert_eq!(prepared.mesh.expect("converted OBJ").extension, "glb");
    }
    #[tokio::test]
    async fn inspection_keeps_input_order_and_reports_errors_per_file() {
        let directory =
            std::env::temp_dir().join(format!("trap-inspect-order-{}", uuid::Uuid::new_v4()));
        tokio::fs::create_dir(&directory).await.expect("directory");
        let image_bytes = b"\x89PNG\r\n\x1a\nrest";
        let image = directory.join("b.png");
        tokio::fs::write(&image, image_bytes).await.expect("image");
        let broken = directory.join("a.png");
        tokio::fs::write(&broken, b"not an image").await.expect("broken");
        let missing = directory.join("gone.png");
        let cache_path = directory.join("cache.sqlite3");
        let scope = InspectionScope {
            cache_path: cache_path.clone(),
            profile_id: Some("1".into()),
            group_id: None,
            normalize_center: false,
        };
        let files = [&image, &broken, &missing].map(|path| PublishFile {
            path: path.to_string_lossy().into_owned(),
            asset_type: None,
            name: None,
            description: None,
        });
        let inspected: Vec<_> = stream::iter(files)
            .map(|file| inspect_one(file, &scope))
            .buffered(INSPECTION_CONCURRENCY)
            .collect()
            .await;
        assert_eq!(
            inspected.iter().map(|inspection| inspection.name.as_str()).collect::<Vec<_>>(),
            ["b", "a", "gone"]
        );
        assert_eq!(inspected[0].asset_type, "Image");
        assert_eq!(inspected[0].size, image_bytes.len() as u64);
        assert_eq!(
            inspected[0].sha256.as_deref(),
            Some(hex::encode(Sha256::digest(image_bytes)).as_str())
        );
        assert!(inspected[0].error.is_none() && !inspected[0].cache_hit);
        assert!(inspected[1].error.is_some());
        assert!(inspected[2].error.is_some());
        assert!(!cache_path.exists(), "inspection must not create a cache file");
        let _ = tokio::fs::remove_dir_all(directory).await;
    }
    #[test]
    fn moderation_states_remain_pending_until_explicit_approval() {
        assert_eq!(moderation_from_value(&json!({})), "pending");
        assert_eq!(
            moderation_from_value(
                &json!({"moderationResult":{"moderationState":"MODERATION_STATE_REJECTED"}})
            ),
            "rejected"
        );
    }
    #[test]
    fn extension_and_explicit_type_must_agree() {
        assert_eq!(kind_from_path(Path::new("A.PNG"), Some("image")).expect("type"), "Image");
        assert!(kind_from_path(Path::new("a.mp3"), Some("mesh")).is_err());
        assert!(kind_from_path(Path::new("a.exe"), None).is_err());
        assert_eq!(
            kind_from_path(Path::new("Idle.RBXM"), Some("Animation")).expect("type"),
            "Animation"
        );
        assert_eq!(kind_from_path(Path::new("Idle.rbxmx"), None).expect("type"), "Animation");
        assert!(kind_from_path(Path::new("Idle.rbxm"), Some("Mesh")).is_err());
        assert!(kind_from_path(Path::new("a.png"), Some("Animation")).is_err());
    }
    #[test]
    fn animation_cache_entries_are_separate_from_other_types() {
        assert_ne!(
            cache_key("hash", Some("1"), Some("764544807"), "Animation", false, false),
            cache_key("hash", Some("1"), Some("764544807"), "Mesh", false, false)
        );
        assert_eq!(
            cache_key("hash", Some("1"), None, "Animation", true, false),
            cache_key("hash", Some("1"), None, "Animation", false, false),
            "mesh normalization cannot invalidate animation cache entries"
        );
    }
    #[tokio::test]
    async fn folders_detect_clips_and_filter_by_requested_type() {
        use rbx_dom_weak::types::Enum;
        use rbx_dom_weak::{InstanceBuilder, WeakDom};
        let directory = std::env::temp_dir().join(format!("trap-anim-{}", uuid::Uuid::new_v4()));
        tokio::fs::create_dir(&directory).await.expect("directory");
        let encode = |builder: InstanceBuilder| {
            let mut dom = WeakDom::new(InstanceBuilder::new("DataModel"));
            dom.insert(dom.root_ref(), builder);
            let mut bytes = Vec::new();
            rbx_binary::to_writer(&mut bytes, &dom, dom.root().children()).expect("binary");
            bytes
        };
        let clip = encode(
            InstanceBuilder::new("KeyframeSequence")
                .with_property("Loop", true)
                .with_property("Priority", Enum::from_u32(0))
                .with_child(InstanceBuilder::new("Keyframe").with_property("Time", 0.0f32)),
        );
        tokio::fs::write(directory.join("Goku_Idle_R15.rbxm"), &clip).await.expect("clip");
        tokio::fs::write(directory.join("Rig.rbxm"), encode(InstanceBuilder::new("Model")))
            .await
            .expect("model");
        tokio::fs::write(directory.join("icon.png"), b"\x89PNG\r\n\x1a\n").await.expect("image");
        let names = |files: Vec<PublishFile>| {
            files
                .into_iter()
                .map(|file| {
                    Path::new(&file.path)
                        .file_name()
                        .expect("file name")
                        .to_string_lossy()
                        .into_owned()
                })
                .collect::<Vec<_>>()
        };
        let root = directory.to_string_lossy().into_owned();
        let all = list_publish_folder(root.clone(), false, None, None).await.expect("all");
        assert_eq!(names(all), ["Goku_Idle_R15.rbxm", "icon.png"]);
        let animations = list_publish_folder(root.clone(), false, None, Some("Animation".into()))
            .await
            .expect("animations");
        assert_eq!(names(animations), ["Goku_Idle_R15.rbxm", "Rig.rbxm"]);
        let globbed = list_publish_folder(
            root.clone(),
            false,
            Some("*_Idle_R15.rbxm".into()),
            Some("animation".into()),
        )
        .await
        .expect("glob");
        assert_eq!(names(globbed), ["Goku_Idle_R15.rbxm"]);
        assert!(list_publish_folder(root, false, None, Some("Video".into())).await.is_err());
        let _ = tokio::fs::remove_dir_all(directory).await;
    }
}
