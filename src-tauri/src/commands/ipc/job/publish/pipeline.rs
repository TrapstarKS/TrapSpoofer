//! Preparation, POST and finalization have independent lifetimes. Only a POST
//! holds a creation permit. Files waiting on a receipt never own an upload slot.
use super::super::types::BundleMeshes;
use super::http::{Accepted, Failure};
use super::*;
use crate::commands::spoofer::mesh::bundle_glbs;
use futures::stream::FuturesUnordered;
use std::collections::{HashMap, HashSet, VecDeque};
use tempfile::TempPath;
use tokio::sync::{Semaphore, SemaphorePermit};

pub(super) struct Publisher<'a> {
    pub api: Api<'a>,
    pub data: &'a SpooferActionRequest,
    pub cache_path: &'a Path,
    pub staging: &'a Path,
}

struct Local {
    index: usize,
    key: String,
    kind: &'static str,
    name: String,
    description: String,
    nodes: Vec<String>,
    receipt: CachedUpload,
    /// Only the completed create or poll response can skip this run's GET.
    approved: bool,
    staged: Option<TempPath>,
    size: usize,
    result: Value,
}

type Batch = Vec<Local>;

#[derive(Default)]
struct PendingBundle {
    members: Batch,
    bytes: usize,
}

impl PendingBundle {
    fn flush(&mut self, ready: &mut VecDeque<Batch>) {
        if !self.members.is_empty() {
            ready.push_back(std::mem::take(&mut self.members));
            self.bytes = 0;
        }
    }

    fn push(&mut self, item: Local, options: Option<BundleMeshes>, ready: &mut VecDeque<Batch>) {
        let Some(limit) =
            options.filter(|_| !item.receipt.occupied() && item.result["meshVersion"].is_string())
        else {
            ready.push_back(vec![item]);
            return;
        };
        let max_bytes = limit.max_mb as usize * 1024 * 1024;
        if self.bytes + item.size > max_bytes {
            self.flush(ready);
        }
        self.bytes += item.size;
        self.members.push(item);
        if self.members.len() >= limit.max_meshes as usize || self.bytes >= max_bytes {
            self.flush(ready);
        }
    }
}

enum Outcome {
    Done(Batch),
    Split(Batch),
}

fn file_result(file: &PublishFile, job_id: &str) -> Value {
    let kind = kind_from_path(Path::new(&file.path), file.asset_type.as_deref()).ok();
    json!({"jobId":job_id,"id":file.path,"path":file.path,"name":blank_inspection(file).name,
        "type":kind.unwrap_or("unknown").to_ascii_lowercase(),"assetType":kind,
        "success":false,"permission":{"status":"not_requested"}})
}

impl Publisher<'_> {
    async fn prepare(&self, index: usize, file: PublishFile) -> Result<Local, String> {
        let normalize = self.data.normalize_center.unwrap_or(false);
        if let Some(app) = self.api.app {
            wait_if_paused(self.api.job_id).await.map_err(|e| e.to_string())?;
            let _ = app.emit(
                "spoofer-status",
                json!({"jobId":self.api.job_id,"id":file.path,"status":"processing"}),
            );
        }
        let (path, local, kind) = read_local(&file, normalize).await?;
        let key = local_key(&local, self.api.user_id, self.api.group_id, kind, normalize);
        let receipt = cache_read(self.cache_path, &key)?.unwrap_or_default();
        let mut result = file_result(&file, self.api.job_id);
        let name = file.name.filter(|name| !name.trim().is_empty()).unwrap_or_else(|| {
            path.file_stem().and_then(|name| name.to_str()).unwrap_or("Asset").to_string()
        });
        result["name"] = json!(name);
        result["cacheHit"] = json!(receipt.occupied());
        result["sha256"] = json!(local.hash);
        result["meshVersion"] = json!(local.mesh_version);
        result["warnings"] = json!(local.warnings);
        result["normalizeCenter"] = json!(normalize && kind == "Mesh");
        let (source, bytes) = if let Some(mesh) = local.mesh {
            result["sourceBounds"] = json!(mesh.source_bounds);
            result["axisConversion"] = json!(mesh.axis_conversion);
            (path.with_extension(mesh.extension), mesh.bytes)
        } else if let Some(clip) = local.clip {
            result["animation"] = json!(clip.info);
            (path.with_extension("rbxm"), clip.bytes)
        } else {
            (path, local.bytes)
        };
        let size = bytes.len();
        let staged = if receipt.occupied() {
            None
        } else {
            let (staged, ()) =
                tokio::join!(stage_file(&source, bytes, self.staging), self.api.initial_csrf(),);
            Some(staged?)
        };
        Ok(Local {
            index,
            key,
            kind,
            name,
            description: file.description.unwrap_or_default(),
            nodes: local.nodes,
            receipt,
            approved: false,
            staged,
            size,
            result,
        })
    }

    fn error(&self, message: &str) -> Value {
        json!(sanitize_response(message, Some(self.api.cookie), Some(self.api.api_key)))
    }

    pub(super) async fn run(
        &self,
        files: &[PublishFile],
        mut on_result: impl FnMut(&Value),
    ) -> (Vec<Value>, bool) {
        let mut results = vec![Value::Null; files.len()];
        let mut seen = HashMap::<String, usize>::new();
        let mut aliases = Vec::new();

        let mut record = |index: usize, result: Value| {
            on_result(&result);
            results[index] = result;
        };
        let mut ready = VecDeque::<Batch>::new();
        let mut pending = PendingBundle::default();
        // Bound staged work even when the minute budget is exhausted. This
        // permit is returned on acceptance, before polling/moderation starts.
        let admission = Semaphore::new(32);
        let mut running = FuturesUnordered::new();
        let inputs = stream::iter(files.iter().cloned().enumerate())
            .map(|(index, file)| async move { (index, self.prepare(index, file).await) })
            .buffered(INSPECTION_CONCURRENCY);
        tokio::pin!(inputs);
        let mut feeding = true;
        let mut cancelled = false;
        let stop = cancellation(self.api.job_id);
        tokio::pin!(stop);
        while feeding || !ready.is_empty() || !running.is_empty() {
            tokio::select! {
                biased;
                () = &mut stop, if self.api.app.is_some() => {
                    cancelled = true;
                    break;
                }
                Some(outcome) = running.next(), if !running.is_empty() => match outcome {
                    Outcome::Done(batch) => {
                        for item in batch {
                            record(item.index, item.result);
                        }
                    }
                    Outcome::Split(mut batch) => {
                        let right = batch.split_off(batch.len() / 2);
                        ready.push_front(right);
                        ready.push_front(batch);
                    }
                },
                Ok(slot) = admission.acquire(), if !ready.is_empty() => {
                    if let Some(batch) = ready.pop_front() {
                        running.push(self.publish(batch, slot));
                    }
                }
                input = inputs.next(), if feeding && ready.is_empty() => {
                    let Some((index, input)) = input else {
                        feeding = false;
                        pending.flush(&mut ready);
                        continue;
                    };
                    let item = match input {
                        Ok(item) => item,
                        Err(message) => {
                            let mut result = file_result(&files[index], self.api.job_id);
                            result["stage"] = json!("publish");
                            result["errorReason"] = self.error(&message);
                            record(index, result);
                            continue;
                        }
                    };
                    // Coalesce identical content before POST, including duplicates
                    // at different paths or in different bundles.
                    if let Some(&owner) = seen.get(&item.key) {
                        aliases.push((index, owner));
                    } else {
                        seen.insert(item.key.clone(), index);
                        pending.push(item, self.data.bundle_meshes, &mut ready);
                    }
                }
            }
        }
        // Dropping these futures cancels requests and releases every permit.
        drop(running);
        for (index, owner) in aliases {
            if results[owner].is_null() {
                continue;
            }
            let mut result = results[owner].clone();
            let file = &files[index];
            result["path"] = json!(file.path);
            result["id"] = json!(file.path);
            result["name"] = json!(blank_inspection(file).name);
            result["cacheHit"] = json!(true);
            on_result(&result);
            results[index] = result;
        }
        if cancelled {
            for (file, value) in files.iter().zip(&mut results) {
                if value.is_null() {
                    *value = file_result(file, self.api.job_id);
                    value["cancelled"] = json!(true);
                    value["errorReason"] = json!("Job cancelled before this file finished");
                }
            }
        }
        (results, cancelled)
    }

    async fn publish(&self, mut batch: Batch, slot: SemaphorePermit<'_>) -> Outcome {
        let result = self.submit(&mut batch, slot).await;
        let failure = match result {
            Ok(()) => {
                // A successful receipt is final for creation. Resolution or
                // permission failures can only retry reads and grants.
                for item in &mut batch {
                    item.staged = None;
                }
                match tokio::time::timeout(
                    Duration::from_secs(PUBLISH_STAGE_TIMEOUT_SECS),
                    self.finalize(&mut batch),
                )
                .await
                {
                    Ok(Ok(())) => return Outcome::Done(batch),
                    Ok(Err(error)) => Failure::Uncertain(error),
                    Err(_) => Failure::Uncertain(
                        "Finalizing timed out. Retry to use the saved receipt".into(),
                    ),
                }
            }
            Err(failure) => failure,
        };
        let (message, rejected) = match failure {
            Failure::Technical(_) if batch.len() > 1 => return Outcome::Split(batch),
            Failure::Uncertain(error) | Failure::Technical(error) | Failure::Definite(error) => {
                (error, false)
            }
            Failure::Rejected { reason, asset_id, moderation_text } => {
                for item in &mut batch {
                    if let Some(id) = &asset_id {
                        item.receipt.asset_id = Some(id.clone());
                    }
                    item.result["moderationText"] = json!(moderation_text);
                    item.receipt.moderation_text.clone_from(&moderation_text);
                }
                (reason, true)
            }
        };
        let message = self.error(&message);
        for item in &mut batch {
            if item.result["success"] == true {
                // Finalization may time out while waiting on another member.
                continue;
            }
            item.result["stage"] = json!("publish");
            item.result["errorReason"] = message.clone();
            item.result["assetId"] = json!(item.receipt.asset_id);
            if rejected {
                item.result["moderation"] = json!("rejected");
                item.receipt.rejected = message.as_str().map(str::to_owned);
                item.receipt.uncertain = false;
            }
        }
        if rejected {
            if let Err(error) = self.save(&batch) {
                for item in &mut batch {
                    item.result["errorReason"] =
                        json!(format!("Moderation rejected the upload. {error}"));
                }
            }
        }
        Outcome::Done(batch)
    }

    fn save(&self, batch: &[Local]) -> Result<(), String> {
        cache::save(
            self.cache_path,
            batch.iter().map(|item| (item.key.as_str(), item.receipt.clone())),
        )
    }

    async fn submit(&self, batch: &mut [Local], slot: SemaphorePermit<'_>) -> Result<(), Failure> {
        let first = &batch[0].receipt;
        if let Some(reason) = &first.rejected {
            return Err(Failure::Rejected {
                reason: reason.clone(),
                asset_id: first.asset_id.clone(),
                moderation_text: first.moderation_text.clone(),
            });
        }
        if first.asset_id.is_some() {
            return Ok(());
        }
        if first.uncertain && first.operation_path.is_none() {
            return Err(Failure::Uncertain("An earlier upload has an uncertain outcome and no operation ID. Check Creator Hub before retrying to avoid a duplicate".into()));
        }
        let new_upload = first.operation_path.is_none();
        let mut initial_delay = None;
        if new_upload {
            let combined = if batch.len() > 1 {
                Some(self.combine(batch).await?)
            } else {
                batch[0].receipt.node = None;
                None
            };
            let first = &batch[0];
            let path = combined
                .as_ref()
                .or(first.staged.as_ref())
                .ok_or_else(|| Failure::Definite("Missing staged upload".into()))?;
            let accepted = self
                .api
                .create(path, &first.name, &first.description, first.kind, |uncertain| {
                    cache::save(
                        self.cache_path,
                        batch.iter().map(|item| {
                            (
                                item.key.as_str(),
                                CachedUpload {
                                    uncertain,
                                    node: item.receipt.node.clone(),
                                    ..Default::default()
                                },
                            )
                        }),
                    )
                })
                .await?;
            for item in batch.iter_mut() {
                match &accepted {
                    Accepted::Asset(asset) => {
                        item.receipt.asset_id = Some(asset.id.clone());
                        item.approved = asset.approved;
                    }
                    Accepted::Operation { path, initial_delay: delay } => {
                        item.receipt.operation_path = Some(path.clone());
                        initial_delay = *delay;
                    }
                }
            }
            self.save(batch).map_err(Failure::Uncertain)?;
        }
        drop(slot);
        // A single file cannot be bisected. Only a pending bundle needs
        // its source files for a possible terminal import error.
        if batch.len() == 1 {
            batch[0].staged = None;
        }
        if let Some(operation) = batch[0].receipt.operation_path.as_deref() {
            let poll = tokio::time::timeout(
                Duration::from_secs(PUBLISH_STAGE_TIMEOUT_SECS),
                self.api.poll(operation, initial_delay),
            )
            .await;
            let asset = match poll {
                Ok(Ok(asset)) => asset,
                Ok(Err(failure)) => {
                    if matches!(failure, Failure::Technical(_) | Failure::Definite(_)) {
                        // Only a definitive terminal failure invalidates this receipt.
                        for item in batch.iter_mut() {
                            item.receipt = CachedUpload::default();
                        }
                        self.save(batch).map_err(Failure::Uncertain)?;
                    }
                    return Err(failure);
                }
                Err(_) => {
                    return Err(Failure::Uncertain(
                        "Operation timed out. Retry to check the saved operation".into(),
                    ))
                }
            };
            for item in batch.iter_mut() {
                item.receipt.asset_id = Some(asset.id.clone());
                item.approved = asset.approved;
                item.receipt.uncertain = false;
            }
            self.save(batch).map_err(Failure::Uncertain)?;
        }
        // An accepted bundle is one creation even when several input files
        // share it. Never count a cached asset or an operation from a prior job.
        if new_upload {
            self.api.upload_job.confirmed();
        }
        Ok(())
    }

    async fn combine(&self, batch: &mut [Local]) -> Result<TempPath, Failure> {
        // Staging files are already corrected by prepare_upload. Repack only
        // their GLB buffers, without applying axis transforms a second time.
        static BUILD: Semaphore = Semaphore::const_new(2);
        let _permit = BUILD.acquire().await.map_err(|e| Failure::Definite(e.to_string()))?;
        let mut names = HashSet::new();
        let mut parts = Vec::new();
        for item in batch {
            let mut name = item.name.clone();
            let mut n = 1;
            while !names.insert(name.clone()) {
                n += 1;
                name = format!("{}_{n}", item.name);
            }
            let path = item
                .staged
                .as_ref()
                .ok_or_else(|| Failure::Definite("Missing staged mesh".into()))?;
            item.receipt.node = Some(name.clone());
            parts.push((name, path.to_path_buf()));
        }
        let bytes = tokio::task::spawn_blocking(move || {
            let data = parts
                .iter()
                .map(|(_, path)| std::fs::read(path))
                .collect::<Result<Vec<_>, _>>()
                .map_err(|_| Failure::Definite("Could not read staged mesh".into()))?;
            let inputs = parts
                .iter()
                .zip(&data)
                .map(|((name, _), bytes)| (name.as_str(), bytes.as_slice()))
                .collect::<Vec<_>>();
            bundle_glbs(&inputs).map_err(Failure::Technical)
        })
        .await
        .map_err(|_| Failure::Definite("Could not prepare bundle".into()))??;
        if bytes.len() > self.data.bundle_meshes.unwrap_or_default().max_mb as usize * 1024 * 1024 {
            return Err(Failure::Technical("Encoded GLB exceeds maxMB".into()));
        }
        stage_file(Path::new("bundle.glb"), bytes, self.staging).await.map_err(Failure::Definite)
    }

    async fn finalize(&self, batch: &mut [Local]) -> Result<(), String> {
        let first = &batch[0];
        let id = first.receipt.asset_id.clone().ok_or("No asset ID in upload receipt")?;
        if self.api.app.is_some() {
            let creator = self
                .api
                .group_id
                .map(|id| ("Group", id))
                .or_else(|| self.api.user_id.map(|id| ("User", id)));
            if let Some((kind, creator_id)) = creator {
                crate::domain::asset_owners::remember(
                    &id,
                    kind,
                    creator_id,
                    Some(first.name.clone()),
                );
            }
            super::super::state::mark_progress(self.api.job_id);
        }
        let (moderation, raw) = if first.approved {
            ("approved".to_owned(), None)
        } else {
            wait_for_moderation(&self.api, &id).await
        };
        for item in batch.iter_mut() {
            item.result["assetId"] = json!(id);
            item.result["moderation"] = json!(moderation);
            item.result["moderationText"] = json!(raw);
        }
        if moderation == "rejected" {
            for item in batch.iter_mut() {
                let reason = "Roblox moderation rejected this asset";
                item.receipt.rejected = Some(reason.into());
                item.receipt.moderation_text.clone_from(&raw);
                item.result["errorReason"] = json!(reason);
            }
            self.save(batch)?;
            return Ok(());
        }
        let first = &batch[0];
        if first.kind == "Image" && first.receipt.image_id.is_none() {
            batch[0].receipt.image_id = Some(id.clone());
            self.save(batch)?;
        } else if first.kind == "Mesh" && first.receipt.meshes.is_empty() {
            self.resolve(batch, &id).await?;
            self.save(batch)?;
        }
        // Each source mesh has independent bounds and permission results, even
        // when several sources share a Model and moderation state.
        stream::iter(batch.iter_mut())
            .for_each_concurrent(8, |item| self.finish_file(item, &id))
            .await;
        Ok(())
    }

    async fn resolve(&self, batch: &mut [Local], id: &str) -> Result<(), String> {
        let first = &batch[0];
        if let Some(mesh_id) = first.receipt.mesh_id.clone().filter(|_| first.nodes.len() <= 1) {
            // Legacy single-mesh receipt.
            let name = first.nodes.first().filter(|s| !s.is_empty()).unwrap_or(&first.name).clone();
            batch[0].receipt.meshes = vec![ModelMesh { name, mesh_id, texture_id: None }];
            return Ok(());
        }
        let names = if batch.len() > 1 {
            batch.iter().filter_map(|item| item.receipt.node.clone()).collect()
        } else {
            first.nodes.clone()
        };
        let meshes = resolve_model(&self.api, id, &names).await?;
        if first.receipt.node.is_none() {
            let receipt = &mut batch[0].receipt;
            receipt.mesh_id = match &meshes[..] {
                [mesh] => Some(mesh.mesh_id.clone()),
                _ => None,
            };
            receipt.meshes = meshes;
            return Ok(());
        }
        // A resumed member can be the only input even when the Model has
        // many MeshParts. Use its durable node name, never the part index.
        for item in batch {
            let mut matching =
                meshes.iter().filter(|mesh| Some(&mesh.name) == item.receipt.node.as_ref());
            let mesh = matching.next().ok_or("Missing MeshPart for the saved bundle node")?;
            if matching.next().is_some() {
                return Err("Ambiguous MeshPart name in uploaded bundle".into());
            }
            item.receipt.mesh_id = Some(mesh.mesh_id.clone());
            item.receipt.meshes = vec![mesh.clone()];
        }
        Ok(())
    }

    async fn finish_file(&self, item: &mut Local, id: &str) {
        let result = &mut item.result;
        let receipt = &item.receipt;
        let mut metadata_error = None;
        let mut ids = vec![id.to_owned()];
        if item.kind == "Mesh" {
            result["meshes"] = json!(receipt.meshes);
            result["meshId"] = json!(receipt.mesh_id);
            ids = receipt.meshes.iter().map(|mesh| mesh.mesh_id.clone()).collect();
            ids.sort_unstable();
            ids.dedup();
            if let Some(mesh_id) = receipt.mesh_id.as_deref() {
                result["newId"] = json!(mesh_id);
                match uploaded_mesh_bounds(&self.api, mesh_id).await {
                    Ok(bounds) => {
                        let tolerance =
                            bounds.size.x.max(bounds.size.y).max(bounds.size.z).max(1.0) * 0.00001;
                        if self.data.normalize_center == Some(true)
                            && [bounds.center.x, bounds.center.y, bounds.center.z]
                                .iter()
                                .any(|c| c.abs() > tolerance)
                        {
                            metadata_error=Some("Roblox's imported mesh vertex bounds are not centered. The uploaded ID is retained for inspection".to_owned());
                        }
                        result["bounds"] = json!(bounds);
                    }
                    Err(error) => metadata_error = Some(error),
                }
            }
        } else {
            result["newId"] = json!(id);
            result["imageId"] = json!(receipt.image_id);
        }
        let permission = self.permissions(ids).await;
        let error =
            permission.get("reason").and_then(Value::as_str).map(str::to_owned).or_else(|| {
                metadata_error.as_ref().map(|error| {
                    format!("Upload completed, but mesh bounds need attention: {error}")
                })
            });
        result["success"] = json!(metadata_error.is_none() && permission["status"] != "failed");
        result["permission"] = permission;
        result["errorReason"] = json!(error);
        result["meshMetadataError"] = json!(metadata_error);
    }

    async fn permissions(&self, ids: Vec<String>) -> Value {
        let (Some(app), Some(grant)) =
            (self.api.app, self.data.grant_permissions.as_ref().filter(|grant| grant.enabled))
        else {
            return json!({"status":"not_requested"});
        };
        let statuses = stream::iter(ids)
            .map(|id| async move {
                let status = self.api.permissions().status(app, &id, grant, None).await;
                (id, status)
            })
            .buffered(request_concurrency())
            .collect::<Vec<_>>()
            .await;
        permission_summary(statuses)
    }
}

fn permission_summary(statuses: Vec<(String, Value)>) -> Value {
    let mut errors = Vec::new();
    let mut failure = None;
    for (id, status) in statuses {
        if status["status"] == "failed" {
            errors.push(id);
            failure.get_or_insert(status);
        }
    }
    if let Some(mut status) = failure {
        status["failedAssetIds"] = json!(errors);
        return status;
    }
    json!({"status":"granted"})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_failed_mesh_permissions_are_retried_with_the_original_reason() {
        let granted = json!({"status":"granted"});
        assert_eq!(permission_summary(vec![("1".into(), granted.clone())]), granted);
        let result = permission_summary(vec![
            ("1".into(), granted),
            ("2".into(), json!({"status":"failed","reason":"Rate limited","retryAfterSeconds":3})),
            ("3".into(), json!({"status":"failed","reason":"Denied"})),
        ]);
        assert_eq!(
            result,
            json!({"status":"failed","reason":"Rate limited",
            "retryAfterSeconds":3,"failedAssetIds":["2","3"]})
        );
    }
}
