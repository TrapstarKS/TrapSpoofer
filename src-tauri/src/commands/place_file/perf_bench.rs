//! Manual throughput benchmark for the offline place pipeline (decode, scan,
//! record analysis, patch planning, patch application and encode).
//!
//! Ignored by default. Run it against the profile you want to measure:
//!
//! ```text
//! cargo test --release --manifest-path src-tauri/Cargo.toml --lib \
//!     place_pipeline_throughput -- --ignored --nocapture
//! ```
//!
//! `TRAPSPOOFER_BENCH_MODELS` changes the size of the synthetic place.

use std::fmt::Write as _;
use std::time::Instant;

use rbx_dom_weak::InstanceBuilder;

use super::*;

const DEFAULT_MODELS: usize = 8_000;
const UNIQUE_IDS: usize = 4_000;
const MAPPED_IDS: usize = 2_000;
const ASSET_KINDS: usize = 8;
const ROUNDS: usize = 3;

fn asset_id(kind: usize, index: usize) -> u64 {
    1_000_000_000 + (kind as u64) * 100_000_000 + ((index % UNIQUE_IDS) as u64) * 13
}

fn asset_uri(kind: usize, index: usize) -> String {
    format!("rbxassetid://{}", asset_id(kind, index))
}

fn script_source(index: usize) -> String {
    let mut source = String::with_capacity(4_096);
    source.push_str("local Assets = {\n");
    for slot in 0..6 {
        let _ = writeln!(source, "\tAnimation{slot} = \"{}\",", asset_uri(5, index + slot));
    }
    source.push_str("}\n\n");
    let _ = writeln!(source, "local SOUND_ID = {}", asset_id(6, index));
    source.push_str("local function play(character)\n");
    source.push_str("\tlocal animator = character:FindFirstChildWhichIsA(\"Animator\", true)\n");
    source.push_str("\tlocal sound = Instance.new(\"Sound\")\n");
    let _ = writeln!(source, "\tsound.SoundId = \"{}\"", asset_uri(6, index + 1));
    let _ = writeln!(
        source,
        "\tlocal model = game:GetService(\"InsertService\"):LoadAsset({})",
        asset_id(7, index)
    );
    for line in 0..40 {
        let _ = writeln!(
            source,
            "\tlocal value{line} = math.floor(({line} + {index}) * 0.5) -- filler line {line}"
        );
    }
    source.push_str("\treturn animator, sound, model\nend\n\nreturn { Assets = Assets, play = play, sound = SOUND_ID }\n");
    source
}

fn synthetic_place(models: usize) -> WeakDom {
    let mut dom = WeakDom::new(InstanceBuilder::new("DataModel"));
    let root = dom.root_ref();
    let workspace = dom.insert(root, InstanceBuilder::new("Workspace").with_name("Workspace"));
    for index in 0..models {
        let mut children = vec![
            InstanceBuilder::new("MeshPart")
                .with_name("Body")
                .with_property("MeshId", ContentId::from(asset_uri(0, index).as_str()))
                .with_property("TextureID", ContentId::from(asset_uri(1, index).as_str())),
            InstanceBuilder::new("Decal")
                .with_name("Logo")
                .with_property("Texture", ContentId::from(asset_uri(2, index).as_str())),
            InstanceBuilder::new("Sound")
                .with_name("Loop")
                .with_property("SoundId", ContentId::from(asset_uri(3, index).as_str())),
            InstanceBuilder::new("Animation")
                .with_name("Idle")
                .with_property("AnimationId", ContentId::from(asset_uri(4, index).as_str())),
            InstanceBuilder::new("StringValue")
                .with_name("AnimRef")
                .with_property("Value", asset_uri(4, index + 1)),
            InstanceBuilder::new("ModuleScript")
                .with_name("Controller")
                .with_property("Source", script_source(index)),
        ];
        for part in 0..4 {
            children.push(InstanceBuilder::new("Part").with_name(format!("Part{part}")));
        }
        dom.insert(
            workspace,
            InstanceBuilder::new("Model")
                .with_name(format!("Model{index}"))
                .with_children(children),
        );
    }
    dom
}

fn elapsed_ms(started: Instant) -> f64 {
    started.elapsed().as_secs_f64() * 1000.0
}

#[test]
#[ignore = "manual benchmark; run with --ignored --nocapture"]
fn place_pipeline_throughput() {
    let models = std::env::var("TRAPSPOOFER_BENCH_MODELS")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(DEFAULT_MODELS);
    let dir = std::env::temp_dir().join(format!("trapspoofer-bench-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("create bench dir");
    let source = dir.join("bench.rbxl");
    write_dom(&synthetic_place(models), FileFormat::Binary, &source).expect("write bench place");
    let path = source.to_str().expect("utf8 path");
    let props = ApiDumpProperties::default();

    let mut mapping = serde_json::Map::new();
    for index in 0..MAPPED_IDS {
        for kind in 0..ASSET_KINDS {
            let id = asset_id(kind, index);
            mapping.insert(id.to_string(), Value::String((id + 5_000_000_000).to_string()));
        }
    }
    let mappings = AnyValue(Value::Object(mapping));

    let mut best_scan = f64::MAX;
    let mut best_write = f64::MAX;
    let mut instances = 0;
    let mut records = 0;
    let mut applied = 0;
    let mut failed = 0;
    for _ in 0..ROUNDS {
        let started = Instant::now();
        let summary = scan_place_file_inner(path, &props).expect("scan bench place");
        best_scan = best_scan.min(elapsed_ms(started));
        instances = summary["instanceCount"].as_u64().unwrap_or(0);
        records = summary["recordCount"].as_u64().unwrap_or(0);

        let started = Instant::now();
        let result = write_spoofed_place_file_inner(path, None, &mappings, &props)
            .expect("write bench place");
        best_write = best_write.min(elapsed_ms(started));
        applied = result["patchesApplied"].as_u64().unwrap_or(0);
        failed = result["patchesFailed"].as_u64().unwrap_or(0);
    }
    let _ = std::fs::remove_dir_all(&dir);

    assert!(records > 0, "the synthetic place produced no records");
    assert!(applied > 0, "no patch was applied to the synthetic place");
    println!(
        "BENCH place_pipeline models={models} instances={instances} records={records} \
         patches={applied} failed={failed} scan_ms={best_scan:.1} write_ms={best_write:.1}"
    );
}
