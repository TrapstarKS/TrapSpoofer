//! Local publishes separate acceptance from processing so that the caller can
//! durably record the operation before doing any more network I/O.
use super::{moderation_from_value, numeric_id, wait_if_paused, PermissionSession, UploadJob};
use crate::commands::spoofer::{
    permissions::sanitize_response,
    publish_limit::{Limiter, Permit},
    upload::acquire_create,
    upload_auth::UploadAuth,
};
use crate::utils::{check_for_roblosecurity_update, extract_human_error, sanitize_filename};
use futures::FutureExt;
use reqwest::{multipart, StatusCode};
use serde_json::{json, Value};
use std::{path::Path, time::Duration};
use tauri::Emitter;

pub(super) struct Api<'a> {
    pub app: Option<&'a tauri::AppHandle>,
    pub client: reqwest::Client,
    pub cookie: &'a str,
    pub api_key: &'a str,
    pub csrf: tokio::sync::OnceCell<String>,
    pub upload_job: std::sync::Arc<UploadJob>,
    pub permission_session: std::sync::OnceLock<PermissionSession<'a>>,
    pub user_id: Option<&'a str>,
    pub group_id: Option<&'a str>,
    pub poll_interval_ms: Option<u32>,
    pub job_id: &'a str,
    pub create_limit: &'a Limiter,
    pub poll_limit: &'a Limiter,
    pub metadata_limit: &'a Limiter,
    #[cfg(test)]
    pub base_url: Option<String>,
    #[cfg(test)]
    pub timeout: Option<Duration>,
}

#[derive(Debug)]
pub(super) struct Created {
    pub id: String,
    pub approved: bool,
}

#[derive(Debug)]
pub(super) enum Accepted {
    Asset(Created),
    Operation { path: String, initial_delay: Option<Duration> },
}

#[derive(Debug)]
pub(super) enum Failure {
    /// Explicit import failure. Only this case can be split and retried.
    Technical(String),
    Rejected {
        reason: String,
        asset_id: Option<String>,
        moderation_text: Option<String>,
    },
    Definite(String),
    /// Keep the saved operation (if any) or the in-flight marker.
    Uncertain(String),
}

fn mime(extension: &str) -> Result<&'static str, Failure> {
    Ok(match extension {
        "glb" => "model/gltf-binary",
        "gltf" => "model/gltf+json",
        "fbx" => "model/fbx",
        "rbxm" => "model/x-rbxm",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "bmp" => "image/bmp",
        "tga" => "image/tga",
        "mp3" => "audio/mpeg",
        "ogg" => "audio/ogg",
        "wav" => "audio/wav",
        "flac" => "audio/flac",
        _ => return Err(Failure::Definite("Unsupported staged upload format".into())),
    })
}

fn operation_path(auth: &UploadAuth, path: &str) -> Option<String> {
    // Accept an absolute Roblox Location, but never forward credentials to a
    // server-selected origin. Rebuild the URL through the original auth mode.
    let path = path.strip_prefix("https://apis.roblox.com/").unwrap_or(path);
    auth.operation_url(path).ok().map(|_| path.to_owned())
}

fn asset_id(value: &Value) -> Option<String> {
    let asset = value.get("response").unwrap_or(value);
    let raw = asset.get("assetId").or_else(|| asset.get("Id"))?;
    let id = raw.as_str().map(str::to_owned).or_else(|| raw.as_u64().map(|id| id.to_string()))?;
    numeric_id(&id).then_some(id)
}

fn upload_unknown(reason: &str) -> Failure {
    Failure::Uncertain(format!(
        "{reason}. Upload outcome is uncertain. Check Creator Hub before retrying."
    ))
}

async fn envelope(response: reqwest::Response) -> Value {
    let text = response.text().await.unwrap_or_default();
    if text.trim().is_empty() {
        Value::Null
    } else {
        serde_json::from_str(&text).unwrap_or(Value::String(text))
    }
}

impl<'a> Api<'a> {
    // Cached files and resumed operations only need GETs. Fetch a token
    // once per session job while its first new payload is being staged.
    pub(super) async fn initial_csrf(&self) {
        self.csrf
            .get_or_init(|| async {
                let Some(app) = self.app else { return String::new() };
                if self.cookie.trim().is_empty() || !self.api_key.trim().is_empty() {
                    return String::new();
                }
                crate::commands::auth::get_csrf_token(app.clone(), self.cookie.into())
                    .await
                    .unwrap_or_default()
            })
            .await;
    }

    pub(super) fn current_csrf(&self) -> String {
        self.upload_job.current_csrf(self.csrf.get().map_or("", String::as_str))
    }

    pub(super) fn permissions(&self) -> &PermissionSession<'a> {
        self.permission_session
            .get_or_init(|| PermissionSession::new(self.cookie, self.api_key, &self.current_csrf()))
    }

    #[cfg(not(test))]
    pub(super) const fn url(&self, url: String) -> String {
        url
    }

    #[cfg(test)]
    pub(super) fn url(&self, url: String) -> String {
        if let Some(base) = &self.base_url {
            let path = url.split_once("://").and_then(|(_, rest)| rest.split_once('/'));
            return format!("{}/{}", base.trim_end_matches('/'), path.map_or("", |(_, p)| p));
        }
        url
    }

    const fn timeout(&self, seconds: u64) -> Duration {
        #[cfg(test)]
        if let Some(timeout) = self.timeout {
            return timeout;
        }
        Duration::from_secs(seconds)
    }

    async fn ready(&self) -> Result<(), String> {
        if self.app.is_some() {
            wait_if_paused(self.job_id).await.map_err(|error| error.to_string())?;
        }
        Ok(())
    }

    pub(super) async fn acquire<'b>(&self, limiter: &'b Limiter) -> Result<Permit<'b>, String> {
        loop {
            self.ready().await?;
            let permit = limiter.acquire().await;
            // A pause may have started while waiting for the request budget.
            // Release the permit and rejoin the queue after resume in that case.
            if let Some(ready) = self.ready().now_or_never() {
                ready?;
                return Ok(permit);
            }
        }
    }

    fn rate_notice(&self, operation: &'static str, auth: &UploadAuth, delay: Duration) {
        let Some(app) = self.app else { return };
        if !crate::commands::spoofer::should_log_rate_limit_warning(operation) {
            return;
        }
        let message = format!(
            "Roblox rate limited {operation} using {}. Waiting {:.1}s.",
            auth.label(),
            delay.as_secs_f64()
        );
        let _ = crate::commands::ipc::append_log_entry(app, "warn", "publish", &message);
        let _ = app.emit("spoofer-log", json!({"level":"warn", "message":message}));
    }

    fn error(&self, value: &Value, status: Option<u16>) -> Failure {
        let error = value.get("error").unwrap_or(value);
        let reason = extract_human_error(error, status);
        let reason = sanitize_response(&reason, Some(self.cookie), Some(self.api_key));
        let detail = value.to_string().to_ascii_lowercase();
        let contains = |terms: &[&str]| terms.iter().any(|term| detail.contains(term));
        // Check rejection details first. A moderation message can also mention
        // the mesh, importer, or other terms used in a technical failure.
        if contains(&[
            "moderat",
            "inappropriate",
            "content policy",
            "policy violation",
            "policy_violation",
            "community standard",
            "copyright",
            "prohibited",
            "filtered",
            "rejected",
            "banned",
        ]) {
            return Failure::Rejected {
                reason: format!("Roblox moderation rejected this asset: {reason}"),
                asset_id: asset_id(value),
                moderation_text: Some(reason),
            };
        }
        let restricted = contains(&[
            "permission",
            "quota",
            "authorization",
            "creator",
            "rate limit",
            "rate_limit",
            "resource_exhausted",
            "access denied",
        ]);
        // An operation path or a file name elsewhere in the envelope is
        // insufficient evidence of a geometry failure.
        let import_detail = error.get("message").unwrap_or(error).to_string().to_ascii_lowercase();
        let import_error = [
            "glb",
            "gltf",
            "mesh",
            "geometry",
            "import",
            "triangles",
            "vertices",
            "file size",
            "file format",
            "invalid format",
            "too large",
        ]
        .iter()
        .any(|term| import_detail.contains(term));
        if !restricted
            && (matches!(status, Some(413 | 415))
                || (matches!(status, None | Some(400 | 422)) && import_error))
        {
            return Failure::Technical(format!("Roblox asset import failed: {reason}"));
        }
        Failure::Definite(format!("Roblox upload failed: {reason}"))
    }

    fn completed(&self, value: &Value) -> Result<Option<Created>, Failure> {
        let asset = value.get("response").unwrap_or(value);
        if let Some(rejected) =
            [asset, value].into_iter().find(|v| moderation_from_value(v) == "rejected")
        {
            return Err(Failure::Rejected {
                reason: "Roblox moderation rejected this asset".into(),
                asset_id: asset_id(value),
                moderation_text: rejected.get("moderationResult").map(Value::to_string),
            });
        }
        if value["done"] == false {
            return Ok(None);
        }
        if !value["error"].is_null() || !asset["error"].is_null() {
            let error = if value["error"].is_null() { asset } else { value };
            let failure = self.error(error, None);
            // An ambiguous response carrying an ID must never cause a bundle
            // split or another create attempt.
            if matches!(failure, Failure::Rejected { .. })
                || (value["done"] == true && asset_id(value).is_none())
            {
                return Err(failure);
            }
            return Err(upload_unknown("Conflicting upload response"));
        }
        if let Some(id) = asset_id(value) {
            // Approval is only authoritative on the exact asset carrying
            // this ID. An outer operation's status cannot approve an asset.
            return Ok(Some(Created { id, approved: moderation_from_value(asset) == "approved" }));
        }
        Ok(None)
    }

    pub(super) async fn create(
        &self,
        path: &Path,
        name: &str,
        description: &str,
        kind: &str,
        before_send: impl Fn(bool) -> Result<(), String>,
    ) -> Result<Accepted, Failure> {
        let mut auth = UploadAuth::new(Some(self.api_key), self.cookie, &self.current_csrf())
            .map_err(Failure::Definite)?;
        let creator = match (self.group_id, self.user_id) {
            (Some(id), _) if numeric_id(id) => json!({"groupId": id}),
            (None, Some(id)) if numeric_id(id) => json!({"userId": id}),
            _ => return Err(Failure::Definite("Choose a valid creator account or group".into())),
        };
        let mut context = json!({"creator": creator});
        if kind == "Audio" {
            context["expectedPrice"] = json!(0);
        }
        let metadata = json!({
            "assetType": if kind == "Mesh" { "Model" } else { kind },
            "displayName": name,
            "description": description,
            "creationContext": context,
        })
        .to_string();
        let extension = path.extension().and_then(|ext| ext.to_str()).unwrap_or_default();
        let content_type = mime(extension)?;
        let filename = format!("{}.{extension}", sanitize_filename(name));
        let url = self.url(auth.upload_url());
        let mut csrf_retries = 0;
        let mut throttles = 0;
        loop {
            let file = tokio::fs::File::open(path)
                .await
                .map_err(|_| Failure::Definite("Could not open staged file".into()))?;
            let len = file
                .metadata()
                .await
                .map_err(|_| Failure::Definite("Could not inspect staged file".into()))?
                .len();
            let part = multipart::Part::stream_with_length(file, len)
                .file_name(filename.clone())
                .mime_str(content_type)
                .map_err(|_| Failure::Definite("Invalid upload MIME type".into()))?;
            let form =
                multipart::Form::new().text("request", metadata.clone()).part("fileContent", part);
            let mut permit = acquire_create(
                self.app,
                self.app.map(|_| self.job_id),
                Some(&self.upload_job),
                &mut auth,
                self.create_limit,
            )
            .await
            .ok_or_else(|| Failure::Definite("Job cancelled before upload".into()))?;
            let request = auth
                .apply(self.client.post(&url))
                .timeout(self.timeout(60))
                .multipart(form)
                .build()
                .map_err(|_| Failure::Definite("Invalid upload request".into()))?;
            // A failed reservation may mean another job already owns this
            // receipt. Never clear that job's in-flight marker on our way out.
            before_send(true).map_err(Failure::Uncertain)?;
            permit.sent();
            let response = self.client.execute(request).await.map_err(|error| {
                upload_unknown(if error.is_timeout() {
                    "Upload timed out"
                } else {
                    "Upload connection failed"
                })
            })?;
            if let (Some(app), UploadAuth::Cookie { .. }) = (self.app, &auth) {
                check_for_roblosecurity_update(app, &response, self.cookie);
            }
            let retry_ms = permit.observe(&response, throttles);
            let status = response.status();
            if status == StatusCode::TOO_MANY_REQUESTS {
                let delay = Duration::from_millis(retry_ms.unwrap_or(2_000));
                self.rate_notice("upload", &auth, delay);
                before_send(false).map_err(Failure::Uncertain)?;
                throttles += 1;
                if throttles >= 4 {
                    return Err(Failure::Definite(
                        "Roblox continued limiting uploads (HTTP 429). Try again later.".into(),
                    ));
                }
                continue;
            }
            if csrf_retries < 2 && self.upload_job.refresh_csrf(&mut auth, &response) {
                before_send(false).map_err(Failure::Uncertain)?;
                csrf_retries += 1;
                continue;
            }
            let result = self.receipt(&auth, response).await;
            if result.is_ok() {
                permit.accepted();
            }
            if matches!(result, Err(Failure::Definite(_) | Failure::Technical(_))) {
                before_send(false).map_err(Failure::Uncertain)?;
            }
            return result;
        }
    }

    async fn receipt(
        &self,
        auth: &UploadAuth,
        response: reqwest::Response,
    ) -> Result<Accepted, Failure> {
        let status = response.status();
        let initial_delay = if response.headers().contains_key("retry-after") {
            crate::utils::extract_retry_after(&response, None).map(Duration::from_millis)
        } else {
            None
        };
        let location = ["operation-location", "location"].iter().find_map(|&header| {
            operation_path(auth, response.headers().get(header)?.to_str().ok()?)
        });
        if matches!(status.as_u16(), 202 | 408 | 504) {
            if let Some(path) = location {
                return Ok(Accepted::Operation { path, initial_delay });
            }
        }
        let value = envelope(response).await;
        if status.is_success() {
            if let Some(asset) = self.completed(&value)? {
                return Ok(Accepted::Asset(asset));
            }
        }
        // Even a timeout or truncated body can carry an operation receipt.
        if let Some(path) = value["path"]
            .as_str()
            .and_then(|path| operation_path(auth, path))
            .or_else(|| {
                value["operationId"]
                    .as_str()
                    .and_then(|id| operation_path(auth, &format!("operations/{id}")))
            })
            .or(location)
        {
            return Ok(Accepted::Operation { path, initial_delay });
        }
        let code = status.as_u16();
        if status.is_client_error() && !matches!(code, 408 | 409) {
            let failure = self.error(&value, Some(code));
            if matches!(code, 401 | 403) && !matches!(failure, Failure::Rejected { .. }) {
                return Err(Failure::Definite(auth.authorization_error(code)));
            }
            return Err(failure);
        }
        Err(upload_unknown(&format!("No upload receipt from Roblox (HTTP {status})")))
    }

    pub(super) async fn poll(
        &self,
        path: &str,
        initial_delay: Option<Duration>,
    ) -> Result<Created, Failure> {
        let mut auth = UploadAuth::new(Some(self.api_key), self.cookie, &self.current_csrf())
            .map_err(Failure::Uncertain)?;
        let url = self.url(auth.operation_url(path).map_err(Failure::Uncertain)?);
        let interval = u64::from(self.poll_interval_ms.unwrap_or(250).clamp(100, 2000));
        let mut throttles = 0;
        let mut delay = initial_delay.unwrap_or_default();
        for attempt in 0..150 {
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            delay = Duration::from_millis(interval.max(if attempt >= 30 {
                1500
            } else if attempt >= 10 {
                500
            } else {
                100
            }));
            let permit = self.acquire(self.poll_limit).await.map_err(Failure::Uncertain)?;
            let Ok(response) =
                auth.apply(self.client.get(&url)).timeout(self.timeout(15)).send().await
            else {
                continue;
            };
            permit.observe(response.headers());
            let status = response.status();
            if status == StatusCode::TOO_MANY_REQUESTS {
                let delay = permit.throttled(response.headers(), throttles);
                self.rate_notice("operation polling", &auth, delay);
                throttles += 1;
                continue;
            }
            if let Some(ms) = crate::utils::extract_retry_after(&response, None) {
                delay = delay.max(Duration::from_millis(ms));
            }
            if auth.refresh_csrf(&response)
                || status.is_server_error()
                || status == StatusCode::REQUEST_TIMEOUT
            {
                continue;
            }
            if !status.is_success() {
                let value = envelope(response).await;
                if let rejected @ Failure::Rejected { .. } =
                    self.error(&value, Some(status.as_u16()))
                {
                    return Err(rejected);
                }
                return Err(Failure::Uncertain(if matches!(status.as_u16(), 401 | 403) {
                    auth.authorization_error(status.as_u16())
                } else {
                    format!("Operation check returned HTTP {status}. The upload receipt is saved.")
                }));
            }
            let Ok(value) = response.json::<Value>().await else { continue };
            permit.succeeded();
            throttles = 0;
            if let Some(asset) = self.completed(&value)? {
                return Ok(asset);
            }
        }
        Err(Failure::Uncertain(
            "Asset processing timed out. Retry to check the saved operation.".into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::spoofer::publish_limit::{METADATA, POLL, PUBLISH};

    #[test]
    fn operation_locations_are_validated_before_being_saved() {
        let auth = UploadAuth::new(Some("synthetic-key"), "", "").expect("key");
        assert_eq!(
            operation_path(&auth, "https://apis.roblox.com/assets/v1/operations/abc").as_deref(),
            Some("assets/v1/operations/abc")
        );
        assert!(operation_path(&auth, "https://untrusted.example/operations/abc").is_none());
        assert!(operation_path(&auth, "/operations/abc?target=other").is_none());
        assert!(operation_path(&auth, "/operations/../assets").is_none());
    }

    #[test]
    fn only_confirmed_import_errors_qualify_for_splitting() {
        let api = Api {
            app: None,
            client: reqwest::Client::new(),
            cookie: "",
            api_key: "synthetic-key",
            csrf: tokio::sync::OnceCell::new(),
            upload_job: UploadJob::new(Path::new("test.log"), "synthetic-key", None),
            permission_session: std::sync::OnceLock::new(),
            user_id: Some("12"),
            group_id: None,
            job_id: "test",
            poll_interval_ms: None,
            create_limit: &PUBLISH,
            poll_limit: &POLL,
            metadata_limit: &METADATA,
            base_url: None,
            timeout: None,
        };
        let done = |message| api.completed(&json!({"done":true,"error":{"message":message}}));
        assert!(matches!(done("Invalid GLB mesh"), Err(Failure::Technical(_))));
        assert!(matches!(done("GLB mesh failed moderation"), Err(Failure::Rejected { .. })));
        assert!(matches!(
            done("Insufficient permission to import mesh"),
            Err(Failure::Definite(_))
        ));
        assert!(matches!(done("Unknown error"), Err(Failure::Definite(_))));
        let nested = json!({"error":{"message":"Invalid mesh"}, "status":"MODERATION_REJECTED"});
        assert!(matches!(api.error(&nested, Some(400)), Failure::Rejected { .. }));
        let quota = json!({"error":{"message":"Invalid mesh"}, "code":"QUOTA_EXCEEDED"});
        assert!(matches!(api.error(&quota, Some(400)), Failure::Definite(_)));
        let unrelated = json!({"path":"operations/mesh", "error":{"message":"Unknown error"}});
        assert!(matches!(api.error(&unrelated, None), Failure::Definite(_)));
        assert!(matches!(
            api.completed(&json!({"done":false,"error":{"message":"Invalid GLB"}})),
            Ok(None)
        ));
        let rejected = json!({"done":true, "response":{"assetId":12, "moderationResult":{
            "moderationState":"MODERATION_STATE_DENIED"
        }}});
        assert!(matches!(api.completed(&rejected), Err(Failure::Rejected { .. })));
        for value in [
            json!({"done": true, "response":{"assetId": 12}}),
            json!({"moderationResult":{"moderationState":"Approved"}, "response":{"assetId":12}}),
            json!({"response":{"assetId":12,"moderationResult":{"moderationState":"Reviewing"}}}),
        ] {
            let created = api.completed(&value).expect("success").expect("asset");
            assert_eq!(created.id, "12");
            assert!(!created.approved);
        }
        assert!(matches!(
            api.completed(
                &json!({"done":true, "response":{"assetId":12, "error":{"message":"Invalid GLB"}}})
            ),
            Err(Failure::Uncertain(_))
        ));
    }
}
