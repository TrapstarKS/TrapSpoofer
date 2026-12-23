//! Local MCP (Model Context Protocol) server.
//!
//! Speaks JSON-RPC 2.0 over the "Streamable HTTP" transport on
//! `http://127.0.0.1:<port>/mcp` (plain JSON responses; a `tools/call` carrying a
//! progressToken from a client that accepts SSE gets progress notifications over SSE). Tool calls are
//! relayed to the frontend through the `mcp://request` event and answered with
//! the `mcp_respond` command, so AI agents drive exactly the same code paths as
//! the UI (profiles, credentials, scan state, job pipeline).
//!
//! `TrapSpoofer.exe --mcp` runs [`stdio::run`], a stdio <-> HTTP proxy for
//! clients that only support stdio servers (Claude Desktop, Cursor...).

pub mod stdio;
pub mod tools;

use axum::{
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{
        sse::{Event, KeepAlive, Sse},
        IntoResponse, Response,
    },
    routing::{get, post},
    Json, Router,
};
use dashmap::DashMap;
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::OnceLock;
use std::time::Duration;
use tauri::{AppHandle, Emitter};
use tokio::sync::{mpsc, oneshot};

pub const MCP_PORT_START: u16 = 14380;
pub const MCP_PORT_END: u16 = 14389;
const PROTOCOL_VERSION: &str = "2025-06-18";

/// Sent once on `initialize`; short sections so agents find the workflow they need.
const INSTRUCTIONS: &str = concat!(
    "TrapSpoofer uses one shared job pipeline for spoofing existing assets, publishing local files and granting Use permissions. ",
    "Start with get_status (summary): it shows the active profile, upload target, session state and selected Studio session; compare the upload profile/group with the target Studio game owner.\n",
    "ACCOUNTS: list_profiles shows every saved profile (id, name, @username, active, session, groups; refreshGroups:true refetches groups). ",
    "Switch account with select_profile({\"profile\":\"<id|name|@username>\",\"groupId\":\"<group id or exact name>\"}); omit groupId for the user account. ",
    "It validates the session and the group and returns warnings. If the account is not listed or its session is expired, ask the user to sign in to it in Roblox Studio, then call import_studio_accounts({\"activateCurrent\":true}). ",
    "publish_assets/publish_folder also accept profile/groupId for one call without changing the selection; another profile never inherits the active group. spoof_assets and grant_permissions always use the selected profile.\n",
    "SETTINGS: get_settings/update_settings read and patch the UI settings; omitted fields stay unchanged. Example update_settings: {\"grantPermissions\":{\"enabled\":true,\"subjectType\":\"Group\",\"ids\":[\"764544807\"]}}.\n",
    "publishRateLimit controls asset creation across all jobs and accounts. The defaults are 8 concurrent uploads and 100 requestsPerMinute.\n",
    "SPOOF/PUBLISH: spoof_assets accepts per-call grantPermissions/skipOwned/keepNameAndDescription and dry_run. scan_studio lists local references and resolved disk paths. ",
    "Example publish_assets: {\"files\":[{\"path\":\"/absolute/texture.png\"},{\"path\":\"/absolute/body.mesh\"}],\"pushToStudio\":true,\"studioPathMap\":{\"/absolute/texture.png\":\"rbxasset://textures/example.png\"}}. ",
    "publish_folder accepts dir, recursive, glob and assetType. Animations: .rbxm/.rbxmx files with one root KeyframeSequence or CurveAnimation publish as Animation assets (assetType:\"Animation\" or auto-detected), keep Loop/Priority, need no Studio mapping and return assetId plus animation metadata. ",
    "Mesh uploads return assetId for the Model and meshId for the geometry. Multi-mesh GLBs create one Model and return meshes with name, meshId and textureId per node. Use the corresponding meshId in Studio. download_assets and local publishing report the source meshVersion for .mesh files. Use dry_run or get_job(summary:true) for byMeshVersion counts. ",
    "Both local publish tools accept bundleMeshes with maxMeshes (default 25) and maxMB (default 18). Pass {} to enable the defaults. Bundling preserves the SHA-256 cache and path mappings per .mesh file. Moderation rejections are never split or retried. ",
    "Local .mesh v4.00 and v4.01 uploads automatically rotate 180° around Y. For older uploads, republish the affected originals. Compare front views in Studio before bulk replacement. Decoded bounds and Draco coordinates cannot confirm orientation. ",
    "publish_assets/publish_folder report axisConversion and accept normalizeCenter:true. Cached uploads are scoped by SHA-256, creator, asset type and conversion settings. ",
    "dry_run:true on spoof_assets/publish_assets/publish_folder/grant_permissions inspects counts/types/destination/quota estimates without writes.\n",
    "JOBS: get_job(jobId,waitSeconds) returns only that job's assets, a queued/running/finished/failed status and done flag. waitSeconds goes up to 600 (or waitUntilDone:true); a timeout returns partial progress with done:false. ",
    "summary:true returns counts and failures; includeMappings:true adds job-scoped mappings. Results include moderation approved/pending/rejected, cacheHit, per-asset permission granted/failed/not_requested and pathMappings. ",
    "get_history supports jobId and summary. retry_failed(jobId) retries failed operations. recheck_moderation queries only tracked pending uploads without reuploading; moderation may stay pending after the bounded wait.\n",
    "PERMISSIONS: Example grant_permissions: {\"assetIds\":[\"123456789\"],\"subjectType\":\"Group\",\"ids\":[\"764544807\"]}. get_permissions reads recipients. lookup_ids reads local IDs; check_access checks Use permissions/ownership.\n",
    "STUDIO: replace_ids/push_to_studio apply in batches, release the Studio lock on failure/timeout and return pendingMappings (resume:true continues); replace_ids dry_run:true previews without changes. ",
    "cancel_studio_operation releases a stuck Studio busy lock. apply_mesh_to_studio(meshId,instancePath,meshPartName?) creates or updates a MeshPart in the selected Edit Studio. ",
    "Local replacements use the selected or explicit studioSessionId and the existing plugin; save the place after applying.\n",
    "ERRORS: {error:{code,message,action,retryable}} with codes such as RATE_LIMITED, STUDIO_BUSY, STUDIO_TARGET_GONE, STUDIO_TIMEOUT, MODERATION_REJECTED, NOT_OWNER, AUTH_FAILED, NETWORK, NOT_FOUND, INVALID_INPUT; follow action. ",
    "Credentials stay inside the app and must never be requested or exposed."
);
const SUPPORTED_PROTOCOLS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];

static ENABLED: AtomicBool = AtomicBool::new(true);
static FRONTEND_READY: AtomicBool = AtomicBool::new(false);
static BOUND_PORT: AtomicU16 = AtomicU16::new(0);

type Pending = DashMap<String, oneshot::Sender<ToolReply>>;

struct ToolReply {
    is_error: bool,
    payload: Value,
}

type ProgressSink = mpsc::UnboundedSender<Value>;

fn progress_sinks() -> &'static DashMap<String, (Value, ProgressSink)> {
    static SINKS: OnceLock<DashMap<String, (Value, ProgressSink)>> = OnceLock::new();
    SINKS.get_or_init(DashMap::new)
}

fn pending() -> &'static Pending {
    static PENDING: OnceLock<Pending> = OnceLock::new();
    PENDING.get_or_init(DashMap::new)
}

#[derive(Clone)]
struct McpState {
    app: AppHandle,
}

pub async fn start_server(app: AppHandle) {
    let mut listener = None;
    for port in MCP_PORT_START..=MCP_PORT_END {
        let addr = SocketAddr::from(([127, 0, 0, 1], port));
        if let Ok(bound) = tokio::net::TcpListener::bind(addr).await {
            listener = Some((bound, port));
            break;
        }
    }
    let Some((listener, port)) = listener else {
        log::error!("MCP server: ports {MCP_PORT_START}-{MCP_PORT_END} are all in use");
        return;
    };
    BOUND_PORT.store(port, Ordering::SeqCst);

    let router = Router::new()
        .route("/mcp", post(handle_post).get(handle_get).delete(handle_delete))
        .route(
            "/mcp-health",
            get(|| async {
                Json(json!({
                    "app": "TrapSpoofer",
                    "mcp": true,
                    "enabled": ENABLED.load(Ordering::SeqCst),
                    "version": env!("CARGO_PKG_VERSION"),
                }))
            }),
        )
        .with_state(McpState { app });

    log::info!("MCP server listening on http://127.0.0.1:{port}/mcp");
    if let Err(err) = axum::serve(listener, router).await {
        log::error!("MCP server stopped: {err}");
    }
    BOUND_PORT.store(0, Ordering::SeqCst);
}

/// Browsers always attach `Origin` to cross-site requests; local MCP clients
/// don't. Rejecting any foreign origin blocks drive-by requests from web pages
/// (DNS rebinding / CSRF against localhost).
fn origin_allowed(headers: &HeaderMap) -> bool {
    match headers.get(axum::http::header::ORIGIN).and_then(|v| v.to_str().ok()) {
        None => true,
        Some(origin) => {
            if origin == "tauri://localhost" || origin == "http://tauri.localhost" {
                return true;
            }
            reqwest::Url::parse(origin).ok().is_some_and(|url| {
                url.scheme() == "http"
                    && url.username().is_empty()
                    && url.password().is_none()
                    && matches!(url.host_str(), Some("localhost" | "127.0.0.1"))
                    && url.path() == "/"
                    && url.query().is_none()
                    && url.fragment().is_none()
            })
        }
    }
}

async fn handle_get() -> impl IntoResponse {
    // No server-initiated stream: tell the client to use plain POST responses.
    (StatusCode::METHOD_NOT_ALLOWED, "SSE stream not supported; use POST")
}

async fn handle_delete() -> impl IntoResponse {
    StatusCode::OK
}

async fn handle_post(State(state): State<McpState>, headers: HeaderMap, body: Bytes) -> Response {
    if !origin_allowed(&headers) {
        return (StatusCode::FORBIDDEN, "Origin not allowed").into_response();
    }
    if !ENABLED.load(Ordering::SeqCst) {
        return (StatusCode::SERVICE_UNAVAILABLE, "MCP is disabled in TrapSpoofer settings")
            .into_response();
    }
    let parsed: Value = match serde_json::from_slice(&body) {
        Ok(value) => value,
        Err(err) => {
            return Json(rpc_error(Value::Null, -32700, &format!("Parse error: {err}")))
                .into_response();
        }
    };

    let accepts_sse = headers
        .get(axum::http::header::ACCEPT)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.contains("text/event-stream"));
    if accepts_sse
        && parsed.get("method").and_then(Value::as_str) == Some("tools/call")
        && parsed.pointer("/params/_meta/progressToken").is_some()
    {
        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            if let Some(reply) = dispatch(&state, parsed, Some(tx.clone())).await {
                let _ = tx.send(reply);
            }
        });
        let stream = futures::stream::unfold(rx, |mut rx| async move {
            let message = rx.recv().await?;
            Some((
                Ok::<_, std::convert::Infallible>(Event::default().data(message.to_string())),
                rx,
            ))
        });
        return Sse::new(stream).keep_alive(KeepAlive::default()).into_response();
    }

    if let Value::Array(batch) = parsed {
        let mut replies = Vec::new();
        for message in batch {
            if let Some(reply) = dispatch(&state, message, None).await {
                replies.push(reply);
            }
        }
        if replies.is_empty() {
            return StatusCode::ACCEPTED.into_response();
        }
        return Json(Value::Array(replies)).into_response();
    }

    match dispatch(&state, parsed, None).await {
        Some(reply) => {
            let mut response = Json(reply).into_response();
            if let Ok(value) = "trapspoofer".parse() {
                response.headers_mut().insert("mcp-session-id", value);
            }
            response
        }
        None => StatusCode::ACCEPTED.into_response(),
    }
}

fn rpc_result(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn rpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

/// Returns `None` for notifications (no `id`).
async fn dispatch(
    state: &McpState,
    mut message: Value,
    sink: Option<ProgressSink>,
) -> Option<Value> {
    let method = message.get("method").and_then(Value::as_str).unwrap_or_default().to_string();
    let id = message.get("id").cloned();
    // Moved, not cloned: tool arguments can carry thousands of mappings or files.
    let mut params = message.get_mut("params").map(Value::take).unwrap_or(Value::Null);

    let Some(id) = id else {
        // notifications/initialized, notifications/cancelled, ...
        return None;
    };

    let reply = match method.as_str() {
        "initialize" => {
            let requested =
                params.get("protocolVersion").and_then(Value::as_str).unwrap_or(PROTOCOL_VERSION);
            let version =
                if SUPPORTED_PROTOCOLS.contains(&requested) { requested } else { PROTOCOL_VERSION };
            rpc_result(
                id,
                json!({
                    "protocolVersion": version,
                    "capabilities": { "tools": { "listChanged": false } },
                    "serverInfo": { "name": "trapspoofer", "title": "TrapSpoofer", "version": env!("CARGO_PKG_VERSION") },
                    "instructions": INSTRUCTIONS,
                }),
            )
        }
        "ping" => rpc_result(id, json!({})),
        "tools/list" => rpc_result(id, json!({ "tools": tools::list_json() })),
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or_default().to_string();
            let progress_token = params.pointer("/_meta/progressToken").cloned();
            let arguments =
                params.get_mut("arguments").map(Value::take).unwrap_or_else(|| json!({}));
            match tools::find(&name) {
                None => rpc_error(
                    id,
                    -32602,
                    &format!("Unknown tool: {name}. Call tools/list for the available tools."),
                ),
                Some(tool) => {
                    let progress = progress_token.zip(sink);
                    let result = call_frontend(&state.app, tool, arguments, progress).await;
                    rpc_result(id, result)
                }
            }
        }
        "resources/list" => rpc_result(id, json!({ "resources": [] })),
        "prompts/list" => rpc_result(id, json!({ "prompts": [] })),
        other => rpc_error(id, -32601, &format!("Method not found: {other}")),
    };
    Some(reply)
}

fn sanitized_payload(payload: &Value) -> Value {
    match payload {
        Value::Object(object) => Value::Object(
            object
                .iter()
                .filter_map(|(key, value)| {
                    let normalized = key.to_ascii_lowercase().replace(['_', '-'], "");
                    if matches!(
                        normalized.as_str(),
                        "cookie"
                            | "cookies"
                            | "fallbackcookies"
                            | "apikey"
                            | "groupapikey"
                            | "xapikey"
                            | "authorization"
                            | ".roblosecurity"
                    ) {
                        None
                    } else {
                        Some((key.clone(), sanitized_payload(value)))
                    }
                })
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(sanitized_payload).collect()),
        other => other.clone(),
    }
}

/// The text block is compact JSON: pretty printing roughly doubled the size of
/// large job/asset results that agents read token by token.
fn tool_text(is_error: bool, payload: &Value) -> Value {
    let payload = sanitized_payload(payload);
    let text = match &payload {
        Value::String(s) => s.clone(),
        other => serde_json::to_string(other).unwrap_or_default(),
    };
    let structured = !is_error && payload.is_object();
    let mut result = json!({ "content": [{ "type": "text", "text": text }], "isError": is_error });
    if structured {
        result["structuredContent"] = payload;
    }
    result
}

async fn call_frontend(
    app: &AppHandle,
    tool: &tools::ToolDef,
    arguments: Value,
    progress: Option<(Value, ProgressSink)>,
) -> Value {
    if !FRONTEND_READY.load(Ordering::SeqCst) {
        return tool_text(
            true,
            &Value::String(
                "TrapSpoofer is still starting. Open the app window and try again.".into(),
            ),
        );
    }
    let request_id = uuid::Uuid::new_v4().to_string();
    let (tx, rx) = oneshot::channel();
    pending().insert(request_id.clone(), tx);
    let timeout_secs = tools::timeout_for(tool, &arguments);
    if let Some(progress) = progress {
        progress_sinks().insert(request_id.clone(), progress);
    }
    let reply = wait_frontend(app, tool, arguments, &request_id, rx, timeout_secs).await;
    progress_sinks().remove(&request_id);
    reply
}

async fn wait_frontend(
    app: &AppHandle,
    tool: &tools::ToolDef,
    arguments: Value,
    request_id: &str,
    rx: oneshot::Receiver<ToolReply>,
    timeout_secs: u64,
) -> Value {
    let emitted = app.emit(
        "mcp://request",
        json!({ "requestId": request_id, "tool": tool.name, "arguments": arguments }),
    );
    if let Err(err) = emitted {
        pending().remove(request_id);
        return tool_text(true, &Value::String(format!("Could not reach the app UI: {err}")));
    }

    match tokio::time::timeout(Duration::from_secs(timeout_secs), rx).await {
        Ok(Ok(reply)) => tool_text(reply.is_error, &reply.payload),
        Ok(Err(_)) => tool_text(true, &Value::String("The app dropped the request.".into())),
        Err(_) => {
            pending().remove(request_id);
            tool_text(
                true,
                &json!({"error": {
                    "code": "STUDIO_TIMEOUT",
                    "message": format!("Timed out after {timeout_secs}s waiting for TrapSpoofer."),
                    "action": "Call get_status; use cancel_studio_operation if Studio stays busy.",
                    "retryable": true,
                }}),
            )
        }
    }
}

/// Frontend answer to an `mcp://request` event. `payload` is a JSON string.
#[tauri::command]
#[specta::specta]
pub fn mcp_respond(request_id: String, is_error: bool, payload: String) -> bool {
    let Some((_, sender)) = pending().remove(&request_id) else {
        return false;
    };
    let payload = serde_json::from_str(&payload).unwrap_or(Value::String(payload));
    sender.send(ToolReply { is_error, payload }).is_ok()
}

/// Frontend progress for a running tool call; forwarded as `notifications/progress` when the
/// client asked for it.
#[tauri::command]
#[specta::specta]
pub fn mcp_progress(
    request_id: String,
    progress: f64,
    total: Option<f64>,
    message: Option<String>,
) {
    if let Some(entry) = progress_sinks().get(&request_id) {
        let (token, sink) = entry.value();
        let _ = sink.send(json!({
            "jsonrpc": "2.0",
            "method": "notifications/progress",
            "params": {"progressToken": token, "progress": progress, "total": total, "message": message},
        }));
    }
}

/// Called by the frontend once its `mcp://request` listener is registered.
#[tauri::command]
#[specta::specta]
pub fn mcp_set_frontend_ready(ready: bool) {
    FRONTEND_READY.store(ready, Ordering::SeqCst);
}

#[tauri::command]
#[specta::specta]
pub fn mcp_set_enabled(enabled: bool) {
    ENABLED.store(enabled, Ordering::SeqCst);
}

#[derive(serde::Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct McpInfo {
    pub enabled: bool,
    pub port: Option<u16>,
    pub url: Option<String>,
    pub executable: String,
    pub tools: Vec<String>,
}

#[tauri::command]
#[specta::specta]
#[must_use]
pub fn mcp_get_info() -> McpInfo {
    let port = match BOUND_PORT.load(Ordering::SeqCst) {
        0 => None,
        port => Some(port),
    };
    McpInfo {
        enabled: ENABLED.load(Ordering::SeqCst),
        port,
        url: port.map(|p| format!("http://127.0.0.1:{p}/mcp")),
        executable: std::env::current_exe()
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_default(),
        tools: tools::TOOLS.iter().map(|tool| tool.name.to_string()).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prevents_cross_origin_localhost_prefix_bypasses() {
        for origin in ["http://localhost:5173", "http://127.0.0.1:14380", "tauri://localhost"] {
            let mut headers = HeaderMap::new();
            headers.insert("origin", origin.parse().expect("header"));
            assert!(origin_allowed(&headers));
        }
        for origin in [
            "http://localhost.evil.example",
            "http://127.0.0.1.evil.example",
            "http://localhost@evil.example",
            "https://example.com",
        ] {
            let mut headers = HeaderMap::new();
            headers.insert("origin", origin.parse().expect("header"));
            assert!(!origin_allowed(&headers));
        }
    }

    #[test]
    fn tool_text_is_compact_and_only_successes_carry_structured_content() {
        let response = tool_text(false, &json!({"a": [1, 2], "b": {"c": "d"}}));
        assert_eq!(response["content"][0]["text"], r#"{"a":[1,2],"b":{"c":"d"}}"#);
        assert_eq!(response["structuredContent"]["b"]["c"], "d");
        assert_eq!(response["isError"], false);
        let error = tool_text(true, &json!({"error": {"code": "STUDIO_BUSY"}}));
        assert!(error.get("structuredContent").is_none());
        assert_eq!(error["isError"], true);
        let plain = tool_text(false, &json!("done"));
        assert_eq!(plain["content"][0]["text"], "done");
        assert!(plain.get("structuredContent").is_none());
    }

    #[test]
    fn removes_nested_secrets_from_text_and_structured_responses() {
        let response = tool_text(
            false,
            &json!({"hasCookie":true,"cookie":"hidden-cookie","nested":[{"api_key":"hidden-key","path":"/Users/example/file.mesh"}]}),
        );
        let text = response.to_string();
        assert!(!text.contains("hidden-cookie"));
        assert!(!text.contains("hidden-key"));
        assert_eq!(response["structuredContent"]["hasCookie"], true);
        assert_eq!(response["structuredContent"]["nested"][0]["path"], "/Users/example/file.mesh");
    }
}
