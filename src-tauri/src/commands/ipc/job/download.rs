use super::state::{cancellation, finish_spoofer_job, mark_progress, wait_if_paused};
use super::types::SpooferActionRequest;
use crate::commands::spoofer::download::originals::{
    cached_original, prepare_directory, save_original,
};
use futures::{stream, StreamExt};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, Manager};

fn parse_assets(input: &str) -> Vec<(String, String)> {
    let candidates: Vec<(String, String)> =
        match serde_json::from_str::<Vec<serde_json::Value>>(input) {
            Ok(values) => values
                .into_iter()
                .filter_map(|value| {
                    let id = value.get("id")?.as_str()?.to_string();
                    let kind = value
                        .get("type")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("unknown")
                        .to_string();
                    Some((id, kind))
                })
                .collect(),
            Err(_) => input
                .split(|character: char| character.is_whitespace() || character == ',')
                .map(|id| (id.to_string(), "unknown".to_string()))
                .collect(),
        };
    let mut seen = HashSet::new();
    candidates
        .into_iter()
        .filter_map(|(id, kind)| {
            let number = id.parse::<u64>().ok().filter(|id| *id > 0)?;
            let id = number.to_string();
            seen.insert(id.clone()).then_some((id, kind))
        })
        .collect()
}

fn failed_result(id: &str, status: &str, error: &str) -> serde_json::Value {
    serde_json::json!({
        "id": id, "assetId": id, "status": status, "type": "unknown", "format": null,
        "absolutePath": null, "localPath": null, "byteLength": 0, "sha256": null,
        "cacheHit": false, "success": false, "cancelled": status == "cancelled",
        "stage": "download", "error": error, "errorReason": error,
    })
}

fn record_result(
    app: &AppHandle,
    job_id: &str,
    total: usize,
    results: &Mutex<Vec<serde_json::Value>>,
    result: serde_json::Value,
) {
    let Ok(mut results) = results.lock() else { return };
    let stage = match result["status"].as_str() {
        Some("downloaded") => "done",
        Some("cancelled") => "cancelled",
        _ => "error",
    };
    let _ = app.emit(
        "spoofer-asset-status",
        serde_json::json!({
            "jobId": job_id, "id": result["id"], "stage": stage,
            "message": result.get("error").and_then(serde_json::Value::as_str).unwrap_or_default(),
        }),
    );
    let _ =
        app.emit("spoofer-asset-result", serde_json::json!({"jobId": job_id, "result": result}));
    results.push(result);
    mark_progress(job_id);
    let _ = app.emit(
        "spoofer-progress",
        serde_json::json!({"jobId": job_id, "current": results.len(), "total": total}),
    );
}

async fn download_one(
    app: &AppHandle,
    data: &SpooferActionRequest,
    job_id: &str,
    directory: &std::path::Path,
    staging_directory: &std::path::Path,
    id: &str,
    kind: &str,
    direct_url: Option<String>,
) -> serde_json::Value {
    if wait_if_paused(job_id).await.is_err() {
        return failed_result(id, "cancelled", "Job cancelled before this asset finished");
    }
    match cached_original(directory, id, data.overwrite_downloads.unwrap_or(false)).await {
        Ok(Some(entry)) => return serde_json::to_value(entry).expect("download result"),
        Err(error) => return failed_result(id, "error", &error),
        Ok(None) => {}
    }
    let staging = staging_directory.join(format!("{id}-{}.part", uuid::Uuid::new_v4()));
    let _ = app.emit("spoofer-asset-status", serde_json::json!({"jobId": job_id, "id": id, "stage": "downloading", "message": "Downloading original bytes"}));
    let place_id = data
        .asset_force_place_ids
        .as_ref()
        .and_then(|places| places.get(id))
        .cloned()
        .or_else(|| data.force_place_ids.clone());
    let cookie = data.cookie.clone().unwrap_or_default();
    let deferred = if place_id.as_deref().is_none_or(|id| id.trim().is_empty()) {
        let app = app.clone();
        let cookie = cookie.clone();
        let id = id.to_string();
        Some(Box::pin(async move {
            let Ok((creator_type, creator_id)) =
                crate::commands::spoofer::get_asset_creator_for_asset(
                    app.clone(),
                    id,
                    cookie.clone(),
                )
                .await
            else {
                return Vec::new();
            };
            crate::commands::spoofer::get_place_id_from_creator(
                app,
                creator_type,
                creator_id,
                cookie,
                Some(100),
                None,
            )
            .await
            .unwrap_or_default()
        }) as crate::commands::spoofer::DeferredPlaceIds)
    } else {
        None
    };
    let transfer = crate::commands::spoofer::download::download_original_asset(
        app.clone(),
        direct_url,
        cookie,
        data.fallback_cookies.clone(),
        staging.to_string_lossy().into_owned(),
        format!("{job_id}:dl:{id}"),
        format!("Asset {id}"),
        id.to_string(),
        (kind != "unknown").then(|| kind.to_string()),
        place_id,
        deferred,
        data.enable_archive_recovery.unwrap_or(false),
        data.proxy_url.clone(),
    );
    let outcome = tokio::select! {
        _ = cancellation(job_id) => failed_result(id, "cancelled", "Job cancelled before this asset finished"),
        result = tokio::time::timeout(std::time::Duration::from_secs(600), transfer) => {
            match result {
                Ok(Ok(result)) if result.success => {
                    match tokio::fs::read(&staging).await {
                        Ok(bytes) => match save_original(directory, id, &bytes, data.overwrite_downloads.unwrap_or(false)).await {
                            Ok(entry) => serde_json::to_value(entry).expect("download result"),
                            Err(error) => failed_result(id, "error", &error),
                        },
                        Err(error) => failed_result(id, "error", &error.to_string()),
                    }
                }
                Ok(Ok(result)) => failed_result(id, "error", result.error.as_deref().unwrap_or("Download failed")),
                Ok(Err(error)) => failed_result(id, "error", &error.to_string()),
                Err(_) => failed_result(id, "error", "Download timed out after 600 seconds"),
            }
        }
    };
    let _ = tokio::fs::remove_file(staging).await;
    outcome
}

pub async fn process_download_action(
    app: AppHandle,
    data: SpooferActionRequest,
) -> crate::error::Result<()> {
    let start = chrono::Utc::now();
    let job_id = data.job_id.clone().unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let app_data = app.path().app_data_dir()?;
    let directory = data
        .download_path
        .as_deref()
        .filter(|path| !path.trim().is_empty())
        .map_or_else(|| app_data.join("downloads"), PathBuf::from);
    let directory = prepare_directory(&directory).await?;
    let staging_directory = prepare_directory(&directory.join(".trapspoofer-downloads")).await?;
    if !staging_directory.starts_with(&directory) {
        return Err("Download staging directory is outside the requested destination.".into());
    }
    let logs = app_data.join("trapspoofer_logs");
    tokio::fs::create_dir_all(&logs).await?;
    let log_path = logs.join(format!("job-{job_id}.txt")).to_string_lossy().into_owned();
    tokio::fs::write(&log_path, "Starting original asset downloads.\n").await?;
    let _ =
        app.emit("spoofer-started", serde_json::json!({"jobId": job_id, "logFilePath": log_path}));
    let assets = parse_assets(data.assets.as_deref().unwrap_or_default());
    if assets.is_empty() {
        return Err("No valid numeric asset IDs found in input.".into());
    }
    if data.cookie.as_deref().is_none_or(|cookie| cookie.trim().len() < 50) {
        return Err("A valid Roblox cookie is required for downloading assets.".into());
    }
    let total = assets.len();
    let concurrency = if data.concurrent_downloading.unwrap_or(true) {
        data.max_download_concurrency.or(data.max_concurrency).unwrap_or(8).clamp(1, 100) as usize
    } else {
        1
    };
    crate::commands::spoofer::configure_adaptive_concurrency(concurrency);
    let _ = app.emit("spoofer-queued", serde_json::json!({"jobId": job_id, "total": total,
        "assets": assets.iter().map(|(id, kind)| serde_json::json!({"id": id, "type": kind, "name": format!("Asset {id}")})).collect::<Vec<_>>() }));
    let typed_assets =
        assets.iter().filter(|(_, kind)| kind != "unknown").cloned().collect::<Vec<_>>();
    let batch_urls = if typed_assets.is_empty() {
        std::collections::HashMap::new()
    } else {
        let batch = crate::commands::spoofer::batch_get_download_urls_for_assets(
            app.clone(),
            typed_assets,
            data.cookie.clone().unwrap_or_default(),
            data.force_place_ids.as_deref().and_then(|value| {
                crate::commands::spoofer::download::parse_place_ids(Some(value)).into_iter().next()
            }),
            data.asset_force_place_ids.as_ref(),
        );
        tokio::select! {
            urls = batch => urls.unwrap_or_default(),
            _ = cancellation(&job_id) => std::collections::HashMap::new(),
        }
    };
    let results = Arc::new(Mutex::new(Vec::new()));
    stream::iter(assets)
        .for_each_concurrent(concurrency, |(id, kind)| {
            let app = &app;
            let data = &data;
            let job_id = &job_id;
            let directory = &directory;
            let staging_directory = &staging_directory;
            let results = Arc::clone(&results);
            let direct_url = batch_urls.get(&id).cloned().or_else(|| {
                let place_id = data
                    .asset_force_place_ids
                    .as_ref()
                    .and_then(|places| places.get(&id))
                    .map(String::as_str)
                    .or(data.force_place_ids.as_deref());
                let places = crate::commands::spoofer::download::parse_place_ids(place_id);
                crate::commands::spoofer::download::build_direct_asset_download_urls(
                    &id,
                    (kind != "unknown").then_some(kind.as_str()),
                    &places,
                )
                .into_iter()
                .next()
            });
            async move {
                let _permit = tokio::select! {
                    permit = crate::commands::spoofer::acquire_adaptive_permit() => permit,
                    () = cancellation(job_id) => {
                        record_result(app, job_id, total, &results, failed_result(&id, "cancelled", "Job cancelled before download"));
                        return;
                    }
                };
                let result = download_one(
                    app,
                    data,
                    job_id,
                    directory,
                    staging_directory,
                    &id,
                    &kind,
                    direct_url,
                )
                .await;
                record_result(app, job_id, total, &results, result);
            }
        })
        .await;
    let results = results.lock().map(|results| results.clone()).unwrap_or_default();
    let downloaded = results.iter().filter(|result| result["status"] == "downloaded").count();
    let cancelled = results.iter().filter(|result| result["status"] == "cancelled").count();
    let errors = total - downloaded - cancelled;
    let success = downloaded == total;
    let status = if success {
        "successful"
    } else if downloaded > 0 {
        "partially_finished"
    } else {
        "errored"
    };
    let end = chrono::Utc::now();
    let summary = format!(
        "Downloaded {downloaded}/{total} original assets; {errors} failed, {cancelled} cancelled."
    );
    let job = serde_json::json!({
        "id": job_id, "status": status, "startTime": start.to_rfc3339(), "endTime": end.to_rfc3339(),
        "durationMs": (end - start).num_milliseconds().max(0), "account": data.account, "group": data.group,
        "assetResults": results, "config": {"kind": "download", "uploadTypes": ["download"], "downloadPath": directory,
        "assets": data.assets, "overwriteDownloads": data.overwrite_downloads.unwrap_or(false)}, "logFilePath": log_path,
    });
    if let Err(error) = crate::commands::jobs::persist_job(&app, job).await {
        let _ = crate::commands::ipc::append_log_entry(
            &app,
            "error",
            "spoofer",
            &format!("Could not save download history: {error}"),
        );
    }
    let _ = tokio::fs::write(&log_path, &summary).await;
    let _ = app.emit("spoofer-result", serde_json::json!({
        "jobId": job_id, "success": success, "partial": !success && downloaded > 0, "cancelled": cancelled > 0,
        "replacements": {}, "output": summary, "logFilePath": log_path, "assetResults": results,
    }));
    finish_spoofer_job(&job_id);
    if data.open_download_folder.unwrap_or(true) && downloaded > 0 {
        use tauri_plugin_opener::OpenerExt;
        let _ = app.opener().open_path(directory.to_string_lossy().into_owned(), None::<String>);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_and_deduplicates_download_ids_without_owner_filters() {
        assert_eq!(
            parse_assets(
                r#"[{"id":"0123","type":"mesh"},{"id":"123","type":"image"},{"id":"124"}]"#
            ),
            vec![("123".into(), "mesh".into()), ("124".into(), "unknown".into())]
        );
        assert_eq!(
            parse_assets("123,123 124 0 bad"),
            vec![("123".into(), "unknown".into()), ("124".into(), "unknown".into())]
        );
    }

    #[test]
    fn strict_download_mode_cannot_select_the_publish_branch() {
        let data: SpooferActionRequest = serde_json::from_value(serde_json::json!({"uploadTypes":["download"], "publishFiles":[], "permissionAssetIds":["123"], "skipOwned":true})).expect("request");
        assert!(data.is_download_only());
        let mixed: SpooferActionRequest =
            serde_json::from_value(serde_json::json!({"uploadTypes":["download", "mesh"]}))
                .expect("request");
        assert!(!mixed.is_download_only());
    }
}
