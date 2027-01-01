//! Exercise the real multipart sender, job scheduler and persistent cache over
//! loopback. No Roblox account, Studio session or Tauri runtime is needed.
use super::http::Api;
use super::pipeline::Publisher;
use super::{PublishFile, SpooferActionRequest, UploadJob};
use crate::commands::spoofer::{
    mesh::{bundle_glbs, convert_to_glb, glb_node_names, orientation_tests::binary_mesh},
    publish_limit::Limiter,
};
use axum::{
    body::Bytes,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::time::{sleep, timeout};

#[path = "benchmark.rs"]
mod benchmark;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Normal,
    Parallel,
    Network,
    Split,
    RejectCreate,
    RejectModeration,
    RejectInline,
    RejectPoll,
    SplitPoll,
    Interrupt,
    Benchmark,
    FastBenchmark,
    Session,
    MetadataLimited,
}

#[derive(Default)]
struct Log {
    posts: Vec<(Vec<String>, Instant)>,
    accepted: HashMap<u32, Vec<String>>,
    polls: HashMap<String, usize>,
    metadata_checks: usize,
    creating: usize,
    polling: usize,
    max_creating: usize,
    max_polling: usize,
    retry: bool,
}

struct Service {
    mode: Mode,
    log: Mutex<Log>,
    polling_started: tokio::sync::Notify,
}

// Read the metadata and the actual nodes from the uploaded multipart GLB,
// independently of the list of paths the test passed to the publisher.
fn payload(body: &[u8]) -> Vec<String> {
    let after = |tag: &[u8]| {
        let start = body.windows(tag.len()).position(|w| w == tag).expect("multipart field");
        &body[start + tag.len()..]
    };
    let metadata = serde_json::Deserializer::from_slice(after(b"\r\n\r\n"))
        .into_iter::<Value>()
        .next()
        .expect("metadata")
        .expect("JSON");
    assert_eq!(metadata["creationContext"]["creator"], json!({"userId":"123"}));
    let name = metadata["displayName"].as_str().expect("displayName").to_owned();
    if metadata["assetType"] == "Image" {
        assert!(after(b"\r\n\r\n\x89PNG").starts_with(b"\r\n\x1a\n"));
        return vec![name];
    }
    assert_eq!(metadata["assetType"], "Model");
    let rest = after(b"\r\n\r\nglTF");
    let size = u32::from_le_bytes(rest[4..8].try_into().expect("GLB size")) as usize;
    let start = body.len() - rest.len() - 4;
    let mut names = glb_node_names(&body[start..start + size]).expect("uploaded GLB");
    if names.len() == 1 && names[0].is_empty() {
        names[0] = name;
    }
    names
}

async fn create(State(server): State<Arc<Service>>, headers: HeaderMap, body: Bytes) -> Response {
    if server.mode == Mode::Session {
        assert!(!headers.contains_key("x-api-key"));
        assert!(headers.contains_key("cookie"));
    } else {
        assert_eq!(headers["x-api-key"], "test-key");
    }
    let names = payload(&body);
    let id = {
        let mut log = server.log.lock().expect("log");
        log.posts.push((names.clone(), Instant::now()));
        if server.mode == Mode::Network
            && names[0] == "limited"
            && log.posts.iter().filter(|(p, _)| p == &names).count() == 1
        {
            return (StatusCode::TOO_MANY_REQUESTS, [("retry-after", "1")]).into_response();
        }
        if server.mode == Mode::Split && !log.retry && names.iter().any(|name| name == "D") {
            return (
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(json!({"message":"Invalid GLB geometry"})),
            )
                .into_response();
        }
        if server.mode == Mode::RejectCreate {
            return (
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(json!({"message":"GLB rejected by moderation"})),
            )
                .into_response();
        }
        let id = 1000 + log.posts.len() as u32;
        log.accepted.insert(id, names.clone());
        log.creating += 1;
        log.max_creating = log.max_creating.max(log.creating);
        id
    };
    match server.mode {
        Mode::Benchmark => sleep(Duration::from_millis(100)).await,
        Mode::FastBenchmark | Mode::Parallel => sleep(Duration::from_millis(40)).await,
        Mode::Network if names[0] == "lost" => sleep(Duration::from_secs(2)).await,
        _ => {}
    }
    server.log.lock().expect("log").creating -= 1;
    if server.mode == Mode::FastBenchmark || (server.mode == Mode::Session && names[0] == "inline")
    {
        return Json(json!({"done":true,"response":{"assetId":id,"moderationResult":{"moderationState":"Approved"}}})).into_response();
    }
    if server.mode == Mode::Network && names[0] == "known" {
        return (
            StatusCode::REQUEST_TIMEOUT,
            [("location", format!("/assets/v1/operations/{id}"))],
        )
            .into_response();
    }
    Json(json!({"path":format!("operations/{id}")})).into_response()
}

async fn poll(State(server): State<Arc<Service>>, Path(id): Path<u32>) -> Response {
    let (name, attempt) = {
        let mut log = server.log.lock().expect("log");
        let name = log.accepted[&id][0].clone();
        log.polling += 1;
        log.max_polling = log.max_polling.max(log.polling);
        let attempt = log.polls.entry(name.clone()).or_default();
        *attempt += 1;
        (name, *attempt)
    };
    match server.mode {
        Mode::Parallel => {
            // A scheduler holding creation slots while polling would deadlock.
            while server.log.lock().expect("log").posts.len() < 6 {
                sleep(Duration::from_millis(10)).await;
            }
            if name == "0" {
                sleep(Duration::from_millis(60)).await;
            }
        }
        Mode::Network if name == "slow" && attempt == 1 => sleep(Duration::from_secs(2)).await,
        Mode::Interrupt if attempt == 1 => {
            server.polling_started.notify_one();
            sleep(Duration::from_secs(5)).await;
        }
        Mode::Benchmark => sleep(Duration::from_millis(700)).await,
        _ => {}
    }
    server.log.lock().expect("log").polling -= 1;
    if server.mode == Mode::Network && name == "known" && attempt == 1 {
        return (StatusCode::TOO_MANY_REQUESTS, [("retry-after", "0")]).into_response();
    }
    if server.mode == Mode::RejectInline {
        return Json(json!({"done":true, "response":{"assetId":id, "moderationResult":{"moderationState":"MODERATION_STATE_DENIED"}}})).into_response();
    }
    if server.mode == Mode::Session {
        return Json(json!({"done":true,"response":{"assetId":id,"moderationResult":{"moderationState":"MODERATION_STATE_APPROVED"}}})).into_response();
    }
    if server.mode == Mode::RejectPoll {
        return Json(json!({"done":true, "error":{"message":"GLB rejected by moderation"}}))
            .into_response();
    }
    if server.mode == Mode::SplitPoll && server.log.lock().expect("log").accepted[&id].len() > 2 {
        return Json(json!({"done":true, "error":{"message":"Mesh import failed"}}))
            .into_response();
    }
    Json(json!({"done":true,"response":{"assetId":id.to_string()}})).into_response()
}

async fn metadata(State(server): State<Arc<Service>>) -> Response {
    server.log.lock().expect("log").metadata_checks += 1;
    if server.mode == Mode::MetadataLimited {
        return (StatusCode::TOO_MANY_REQUESTS, [("retry-after", "60")]).into_response();
    }
    if server.mode == Mode::Benchmark {
        sleep(Duration::from_millis(300)).await;
    }
    let state = if server.mode == Mode::RejectModeration { "Rejected" } else { "Approved" };
    Json(json!({"moderationResult":{"moderationState":state}})).into_response()
}

async fn delivery(State(server): State<Arc<Service>>, Path(id): Path<u32>) -> Vec<u8> {
    if id < 1000 {
        return binary_mesh("2.00", false);
    }
    let log = server.log.lock().expect("log");
    let mut xml = String::from("<roblox version=\"4\">");
    for name in log.accepted[&id].iter().rev() {
        // Deliberately return the parts in reverse order.
        let index = name.as_bytes()[0] - b'A' + 1;
        xml.push_str(&format!(
            r#"<Item class="MeshPart" referent="p{index}"><Properties>
            <string name="Name">{name}</string>
            <Content name="MeshId"><url>rbxassetid://10{index}</url></Content>
            <Content name="TextureID"><url>rbxassetid://20{index}</url></Content>
            </Properties></Item>"#
        ));
    }
    xml.push_str("</roblox>");
    xml.into_bytes()
}

struct Fixture {
    state: Arc<Service>,
    url: String,
    root: tempfile::TempDir,
    cache: std::path::PathBuf,
    staging: std::path::PathBuf,
    client: reqwest::Client,
    create_limit: Limiter,
    poll_limit: Limiter,
    metadata_limit: Limiter,
    data: SpooferActionRequest,
}

impl Fixture {
    async fn new(mode: Mode, options: Value) -> Self {
        let state = Arc::new(Service {
            mode,
            log: Mutex::default(),
            polling_started: tokio::sync::Notify::new(),
        });
        let router = Router::new()
            .route("/assets/v1/assets", post(create))
            .route("/assets/v1/operations/:id", get(poll))
            .route("/assets/v1/assets/:id", get(metadata))
            .route("/assets/user-auth/v1/assets", post(create))
            .route("/assets/user-auth/v1/operations/:id", get(poll))
            .route("/assets/user-auth/v1/assets/:id", get(metadata))
            .route("/asset-delivery-api/v1/assetId/:id", get(delivery))
            .with_state(Arc::clone(&state));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let url = format!("http://{}", listener.local_addr().expect("address"));
        tokio::spawn(async move { axum::serve(listener, router).await.expect("server") });
        let root = tempfile::tempdir().expect("directory");
        let concurrency = if mode == Mode::Parallel { 2 } else { 8 };
        Self {
            state,
            url,
            cache: root.path().join("cache.sqlite3"),
            staging: root.path().join("staging"),
            root,
            client: reqwest::Client::builder().no_proxy().build().expect("client"),
            create_limit: Limiter::new(concurrency, 100),
            poll_limit: Limiter::new(concurrency, 300),
            metadata_limit: Limiter::new(8, 600),
            data: serde_json::from_value(options).expect("options"),
        }
    }

    fn publisher(&self) -> Publisher<'_> {
        let (cookie, api_key) = if self.state.mode == Mode::Session {
            ("synthetic-session", "")
        } else {
            ("", "test-key")
        };
        Publisher {
            api: Api {
                app: None,
                client: self.client.clone(),
                cookie,
                api_key,
                csrf: tokio::sync::OnceCell::new(),
                upload_job: UploadJob::new(&self.root.path().join("test.log"), api_key, None),
                permission_session: std::sync::OnceLock::new(),
                user_id: Some("123"),
                group_id: None,
                poll_interval_ms: Some(100),
                job_id: "test",
                create_limit: &self.create_limit,
                poll_limit: &self.poll_limit,
                metadata_limit: &self.metadata_limit,
                base_url: Some(self.url.clone()),
                timeout: (self.state.mode == Mode::Network).then_some(Duration::from_millis(400)),
            },
            data: &self.data,
            cache_path: &self.cache,
            staging: &self.staging,
        }
    }

    fn file(&self, name: &str, bytes: &[u8]) -> PublishFile {
        let path = self.root.path().join(name);
        std::fs::write(&path, bytes).expect("fixture");
        PublishFile {
            path: path.to_string_lossy().into_owned(),
            name: None,
            description: None,
            asset_type: None,
        }
    }

    fn image(&self, name: &str) -> PublishFile {
        self.file(&format!("{name}.png"), &[b"\x89PNG\r\n\x1a\n", name.as_bytes()].concat())
    }

    fn meshes(&self) -> [PublishFile; 4] {
        [("A", "2.00"), ("B", "3.00"), ("C", "4.01"), ("D", "5.00")]
            .map(|(name, version)| self.file(&format!("{name}.mesh"), &binary_mesh(version, false)))
    }

    async fn run(&self, files: &[PublishFile]) -> Vec<Value> {
        let (results, cancelled) =
            timeout(Duration::from_secs(10), self.publisher().run(files, |_| {}))
                .await
                .expect("publish deadline");
        assert!(!cancelled);
        assert_eq!(results.len(), files.len());
        for (file, result) in files.iter().zip(&results) {
            assert_eq!(result["path"], file.path);
        }
        results
    }
}

#[tokio::test]
async fn session_counts_new_creations_once_and_reuses_explicit_moderation() {
    let fixture = Fixture::new(Mode::Session, json!({})).await;
    let files = [fixture.image("inline"), fixture.image("polled"), fixture.image("inline")];
    let publisher = fixture.publisher();
    let (results, cancelled) = publisher.run(&files, |_| {}).await;
    assert!(!cancelled);
    assert!(
        results.iter().all(|r| r["success"] == true && r["moderation"] == "approved"),
        "{results:?}"
    );
    assert_eq!(results[2]["cacheHit"], true);
    let report = publisher.api.upload_job.finish();
    assert_eq!(json!(report.auth), "session");
    let stats = json!(report.stats);
    assert_eq!(stats["attempts"], 2);
    assert_eq!(stats["accepted"], 2);
    assert_eq!(stats["confirmed"], 2);
    assert_eq!(fixture.state.log.lock().expect("log").metadata_checks, 0);
    let cached = fixture.publisher();
    let (results, _) = cached.run(&files, |_| {}).await;
    assert!(results.iter().all(|r| r["cacheHit"] == true));
    assert!(cached.api.upload_job.finish().stats.is_none());
    let log = fixture.state.log.lock().expect("log");
    assert_eq!(log.posts.len(), 2);
    assert_eq!(log.metadata_checks, 2);
}

#[tokio::test]
async fn limited_moderation_stays_pending_without_blocking_other_uploads() {
    let fixture = Fixture::new(Mode::MetadataLimited, json!({})).await;
    for name in ["a", "b"] {
        let results = fixture.run(&[fixture.image(name)]).await;
        assert_eq!(results[0]["moderation"], "pending");
        assert_eq!(results[0]["success"], true);
    }
    let log = fixture.state.log.lock().expect("log");
    assert_eq!(log.posts.len(), 2);
    assert_eq!(log.metadata_checks, 1);
}

#[tokio::test]
async fn concurrent_runs_share_upload_and_poll_slots_and_return_ordered_results() {
    let fixture = Fixture::new(Mode::Parallel, json!({})).await;
    let files = (0..6).map(|i| fixture.image(&i.to_string())).collect::<Vec<_>>();
    let (first, second) = tokio::join!(fixture.run(&files[..3]), fixture.run(&files[3..]));
    assert!(first.iter().chain(&second).all(|r| r["success"] == true), "{first:?} {second:?}");
    let log = fixture.state.log.lock().expect("log");
    assert_eq!((log.max_creating, log.max_polling), (2, 2));
    assert_eq!(log.accepted.len(), 6);
}

#[tokio::test]
async fn rate_limits_and_timeouts_never_repeat_an_accepted_post() {
    let fixture = Fixture::new(Mode::Network, json!({})).await;
    let files = ["limited", "known", "slow", "lost"].map(|name| fixture.image(name));
    for _ in 0..2 {
        let results = fixture.run(&files).await;
        assert!(results[..3].iter().all(|r| r["success"] == true), "{results:?}");
        assert_eq!(results[3]["success"], false);
        assert!(results[3]["errorReason"].as_str().expect("reason").contains("uncertain"));
    }
    let log = fixture.state.log.lock().expect("log");
    assert_eq!(log.accepted.len(), 4);
    assert_eq!(log.posts.len(), 5);
    let attempts = log.posts.iter().filter(|(names, _)| names[0] == "limited").collect::<Vec<_>>();
    assert_eq!(attempts.len(), 2);
    assert!(attempts[1].1.duration_since(attempts[0].1) >= Duration::from_secs(1));
    assert_eq!(log.polls["known"], 2);
    assert_eq!(log.polls["slow"], 2);
    assert!(!log.polls.contains_key("lost"));
}

#[tokio::test]
async fn dropping_a_job_mid_poll_resumes_the_operation_from_disk() {
    let fixture = Fixture::new(Mode::Interrupt, json!({"bundleMeshes":{}})).await;
    let files = fixture.meshes();
    {
        let publisher = fixture.publisher();
        tokio::select! {
            _ = publisher.run(&files, |_| {}) => panic!("unexpected completion"),
            result = timeout(Duration::from_secs(3), fixture.state.polling_started.notified()) => {
                result.expect("publisher should reach operation polling");
            }
        }
    }
    // Retry just the third member of the accepted Model, without its siblings.
    let results = fixture.run(&files[2..3]).await;
    assert_eq!(results[0]["cacheHit"], true);
    assert_eq!(results[0]["success"], true);
    assert_eq!(results[0]["meshId"], "103");
    let log = fixture.state.log.lock().expect("log");
    assert_eq!(log.posts.len(), 1);
    assert_eq!(log.polls["A"], 2);
}

#[tokio::test]
async fn one_glb_one_model_maps_nodes_and_textures_by_name_including_cache_hits() {
    let fixture = Fixture::new(Mode::Normal, json!({})).await;
    let glb = convert_to_glb(&binary_mesh("2.00", false), "mesh").expect("mesh");
    let bytes = bundle_glbs(&[("A", &glb), ("B", &glb)]).expect("bundle");
    let files = [fixture.file("scene.glb", &bytes)];
    for cached in [false, true] {
        let results = fixture.run(&files).await;
        assert_eq!(results[0]["success"], true, "{results:?}");
        assert_eq!(results[0]["cacheHit"], cached);
        assert!(results[0]["meshId"].is_null() && results[0]["newId"].is_null());
        assert_eq!(
            results[0]["meshes"],
            json!([
                {"name":"A","meshId":"101","textureId":"201"},
                {"name":"B","meshId":"102","textureId":"202"}
            ])
        );
    }
    assert_eq!(fixture.state.log.lock().expect("log").posts.len(), 1);
}

#[tokio::test]
async fn technical_failure_is_bisected_and_retry_only_uploads_the_failed_file() {
    let fixture = Fixture::new(Mode::Split, json!({"bundleMeshes":{}})).await;
    let files = fixture.meshes();
    let results = fixture.run(&files).await;
    for (index, result) in results.iter().enumerate() {
        assert_eq!(result["success"], index < 3, "{results:?}");
        if index < 3 {
            assert_eq!(result["meshId"], (101 + index).to_string());
        }
    }
    assert_eq!(results[0]["assetId"], results[1]["assetId"]);
    assert!(results[2]["axisConversion"].as_str().expect("axis").contains("180°"));
    {
        let mut log = fixture.state.log.lock().expect("log");
        let mut posts = log.posts.iter().map(|(nodes, _)| nodes.join("")).collect::<Vec<_>>();
        posts.sort();
        assert_eq!(posts, ["AB", "ABCD", "C", "CD", "D"]);
        log.retry = true;
    }
    let results = fixture.run(&files).await;
    for (index, result) in results.iter().enumerate() {
        assert_eq!(result["success"], true, "{results:?}");
        assert_eq!(result["cacheHit"], index < 3);
        assert_eq!(result["meshId"], (101 + index).to_string());
    }
    let log = fixture.state.log.lock().expect("log");
    assert_eq!(log.posts.len(), 6);
    assert_eq!(log.posts[5].0, ["D"]);
}

#[tokio::test]
async fn identical_content_and_bundle_count_limits_keep_each_input_path() {
    let fixture = Fixture::new(Mode::Normal, json!({"bundleMeshes":{"maxMeshes":2}})).await;
    let mut files = fixture.meshes().to_vec();
    files.push(fixture.file("copy.mesh", &binary_mesh("2.00", false)));
    let results = fixture.run(&files).await;
    assert!(results.iter().all(|r| r["success"] == true), "{results:?}");
    assert_eq!(results[0]["meshId"], results[4]["meshId"]);
    let log = fixture.state.log.lock().expect("log");
    assert_eq!(log.posts.len(), 2);
    assert!(log.posts.iter().all(|(nodes, _)| nodes.len() == 2));
}

#[tokio::test]
async fn max_mb_also_limits_a_bundle_below_the_mesh_count_limit() {
    let fixture = Fixture::new(Mode::Normal, json!({"bundleMeshes":{"maxMB":1}})).await;
    let files = [("A", 48_000u32), ("B", 48_001)].map(|(name, faces)| {
        // Expand a v2 triangle's index buffer to just over half a MiB.
        let mut bytes = binary_mesh("2.00", false);
        let count = b"version 2.00\n".len() + 8;
        bytes[count..count + 4].copy_from_slice(&faces.to_le_bytes());
        let triangle = bytes.split_off(bytes.len() - 12);
        bytes.extend(triangle.repeat(faces as usize));
        fixture.file(&format!("{name}.mesh"), &bytes)
    });
    let results = fixture.run(&files).await;
    assert!(results.iter().all(|r| r["success"] == true), "{results:?}");
    let log = fixture.state.log.lock().expect("log");
    assert_eq!(log.posts.len(), 2);
    assert!(log.posts.iter().all(|(nodes, _)| nodes.len() == 1));
}

#[tokio::test]
async fn terminal_import_failure_releases_the_parent_operation_before_halving() {
    let fixture = Fixture::new(Mode::SplitPoll, json!({"bundleMeshes":{}})).await;
    let files = fixture.meshes();
    for cached in [false, true] {
        let results = fixture.run(&files).await;
        for (index, result) in results.iter().enumerate() {
            assert_eq!(result["success"], true, "{result:?}");
            assert_eq!(result["meshId"], (101 + index).to_string());
            assert_eq!(result["cacheHit"], cached);
        }
    }
    let log = fixture.state.log.lock().expect("log");
    let mut posts = log.posts.iter().map(|(nodes, _)| nodes.join("")).collect::<Vec<_>>();
    posts.sort();
    assert_eq!(posts, ["AB", "ABCD", "CD"]);
}

#[tokio::test]
async fn moderation_rejection_never_splits_or_reuploads_the_bundle() {
    for mode in [Mode::RejectCreate, Mode::RejectPoll, Mode::RejectInline, Mode::RejectModeration] {
        let fixture = Fixture::new(mode, json!({"bundleMeshes":{}})).await;
        let files = fixture.meshes();
        for _ in 0..2 {
            let results = fixture.run(&files).await;
            if matches!(mode, Mode::RejectInline | Mode::RejectModeration) {
                assert!(results.iter().all(|r| r["assetId"] == "1001"));
                assert!(results.iter().all(|r| r["moderationText"]
                    .as_str()
                    .is_some_and(|text| text.contains("moderationState"))));
            }
            assert!(
                results.iter().all(|r| r["success"] == false && r["moderation"] == "rejected"),
                "{results:?}"
            );
        }
        assert_eq!(fixture.state.log.lock().expect("log").posts.len(), 1);
    }
}

#[tokio::test]
#[ignore = "one-minute wall clock benchmark against two local delayed HTTP servers"]
async fn benchmark_sustained_publish_files_per_minute() {
    async fn measure(
        fixture: &Fixture,
        files: &[PublishFile],
        serial: bool,
        deadline: Instant,
    ) -> (usize, usize) {
        let publisher = fixture.publisher();
        let mut completed = 0;
        let run = async {
            for batch in files.chunks(if serial { 1 } else { files.len() }) {
                publisher
                    .run(batch, |result| {
                        assert_eq!(result["success"], true, "{result:?}");
                        assert_eq!(result["cacheHit"], false);
                        completed += usize::from(Instant::now() < deadline);
                    })
                    .await;
            }
        };
        // 110 inputs cannot all be sent within the first 100-POST window.
        tokio::time::timeout_at(deadline.into(), run).await.expect_err("rolling cap");
        let log = fixture.state.log.lock().expect("log");
        let posts = log.posts.iter().filter(|(_, time)| *time < deadline).count();
        assert!(completed > 0 && completed <= posts && posts <= 100);
        (completed, posts)
    }

    let before = Fixture::new(Mode::Benchmark, json!({})).await;
    let after = Fixture::new(Mode::Benchmark, json!({})).await;
    let images =
        |fixture: &Fixture| (0..110).map(|i| fixture.image(&i.to_string())).collect::<Vec<_>>();
    let before_files = images(&before);
    let after_files = images(&after);
    let deadline = Instant::now() + Duration::from_secs(60);
    let (serial, parallel) = tokio::join!(
        measure(&before, &before_files, true, deadline),
        measure(&after, &after_files, false, deadline),
    );
    println!("60s serial: {} files completed, {} POSTs", serial.0, serial.1);
    println!("60s parallel: {} files completed, {} POSTs", parallel.0, parallel.1);
    assert!(parallel.0 > serial.0);
}
