use aho_corasick::AhoCorasick;
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use rayon::prelude::{IndexedParallelIterator, IntoParallelRefIterator, ParallelIterator};
use regex::{Captures, Regex};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::borrow::Cow;
use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use std::time::Instant;

static LOOSE_NUM_RE: OnceLock<Regex> = OnceLock::new();

#[inline]
fn loose_num_re() -> &'static Regex {
    LOOSE_NUM_RE.get_or_init(|| {
        Regex::new(r"(?ix)(?:rbxassetid://)?(\d{7,15})")
            .expect("LOOSE_NUM_RE pattern is a compile-time constant and must be valid")
    })
}

#[derive(Clone, Default, Serialize, Debug, specta::Type)]
pub struct AssetStore {
    #[specta(type = Vec<String>)]
    pub assets: Vec<Value>,
    pub scanning: bool,
    pub complete: bool,
    #[serde(skip)]
    pub timestamp: Option<Instant>,
}

impl AssetStore {
    #[must_use]
    pub fn completed() -> Self {
        Self { complete: true, timestamp: Some(Instant::now()), ..Default::default() }
    }
}

#[derive(Debug)]
pub struct AssetServerStateData {
    pub completing_scan: bool,
    pub active_scan_id: Option<String>,
    pub completed_scan_id: Option<String>,
    pub requested_scan_id: Option<String>,
    pub pending_patch_id: Option<String>,
    pub completed_patch_id: Option<String>,
    /// When the current replacement lock was taken and last showed life (progress/heartbeat).
    pub pending_patch_since: Option<Instant>,
    pub patch_heartbeat: Option<Instant>,
    pub patch_delivered: bool,
    pub patch_progress: Value,
    /// Operation the plugin must abort, delivered once through `/poll-replacements`.
    pub cancel_operation_id: Option<String>,
    pub pending_mesh_apply: Option<super::mesh::PendingMeshApply>,
    pub completed_mesh_apply_id: Option<String>,
    pub supports_mesh_apply: bool,
    pub supports_scene_export: bool,
    pub active_scene_export_id: Option<String>,
    pub cancel_scene_export_id: Option<String>,
    pub scene_exports: HashMap<String, super::scene_export::SceneExport>,
    pub animation_mode: String,

    pub request_sounds: bool,
    pub request_animations: bool,
    pub request_images: bool,
    pub request_meshes: bool,
    pub request_script_refs: bool,
    pub last_sounds: AssetStore,
    pub last_animations: AssetStore,
    pub last_images: AssetStore,
    pub last_meshes: AssetStore,
    pub last_script_refs: AssetStore,
    pub stored_mappings: Vec<Value>,
    pub stored_patches: Vec<Value>,
    pub studio_records: std::sync::Arc<Vec<StudioRecord>>,
    pub pending_studio_records: std::sync::Arc<std::sync::Mutex<Vec<StudioRecord>>>,
    pub last_plugin_poll_time: Option<Instant>,
    pub skip_owned_check: bool,
    pub scan_status: Option<Value>,
    pub studio_place_id: Option<String>,
    pub studio_place_name: Option<String>,
    pub studio_creator_type: Option<String>,
    pub studio_creator_id: Option<String>,
    pub studio_creator_resolved_at: Option<Instant>,
    pub keyframe_warning_count: usize,
    pub scan_records_truncated: bool,
    pub notify: std::sync::Arc<tokio::sync::Notify>,
    pub scan_types: Vec<String>,
    pub scan_path: Option<String>,
    pub batch_size: Option<u32>,
}

impl Default for AssetServerStateData {
    fn default() -> Self {
        Self {
            completing_scan: false,
            active_scan_id: None,
            completed_scan_id: None,
            requested_scan_id: None,
            pending_patch_id: None,
            completed_patch_id: None,
            pending_patch_since: None,
            patch_heartbeat: None,
            patch_delivered: false,
            patch_progress: Value::Null,
            cancel_operation_id: None,
            pending_mesh_apply: None,
            completed_mesh_apply_id: None,
            supports_mesh_apply: false,
            supports_scene_export: false,
            active_scene_export_id: None,
            cancel_scene_export_id: None,
            scene_exports: HashMap::new(),
            animation_mode: "animation".into(),
            request_sounds: false,
            request_animations: false,
            request_images: false,
            request_meshes: false,
            request_script_refs: false,
            last_sounds: Default::default(),
            last_animations: Default::default(),
            last_images: Default::default(),
            last_meshes: Default::default(),
            last_script_refs: Default::default(),
            stored_mappings: Default::default(),
            stored_patches: Default::default(),
            studio_records: Default::default(),
            pending_studio_records: Default::default(),
            last_plugin_poll_time: None,
            skip_owned_check: false,
            scan_status: None,
            studio_place_id: None,
            studio_place_name: None,
            studio_creator_type: None,
            studio_creator_id: None,
            studio_creator_resolved_at: None,
            keyframe_warning_count: 0,
            scan_records_truncated: false,
            notify: std::sync::Arc::new(tokio::sync::Notify::new()),
            scan_types: vec![
                "sounds".into(),
                "animations".into(),
                "images".into(),
                "meshes".into(),
                "scripts".into(),
            ],
            scan_path: None,
            batch_size: None,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct StudioRecord {
    pub token: String,
    pub class_name: String,
    pub name: String,
    pub full_name: String,
    pub property: String,
    pub value: String,
}

fn asset_id_pattern() -> &'static Regex {
    static RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| {
        #[allow(clippy::unwrap_used)]
        Regex::new(
            r#"^(?i)(?:(?:https?://(?:www\.)?)?roblox\.com/asset/?\?id=(\d+)&version=\d+|(?:(?:https?://(?:www\.)?)?roblox\.com/(?:asset/?\?[^"'\s&]*?id=|library/)|create\.roblox\.com/(?:marketplace/)?|rbxassetid://|rbxasset://|rbxthumb://[^/]*/?)?(\d+))$"#,
        ).expect("Invalid asset id regex")
    })
}

fn script_ref_pattern() -> &'static Regex {
    static RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| {
        #[allow(clippy::unwrap_used)]
        Regex::new(
            r#"(?ix)(?:(?:(?:https?://(?:www\.)?)?roblox\.com/asset/?\?[^"'\s&]*?id=|rbxassetid://|rbxthumb://[^/]*/?)|\.AnimationId\s*=\s*|\.SoundId\s*=\s*|\.MeshId\s*=\s*|\.TextureId\s*=\s*|\.TextureID\s*=\s*|\.Image\s*=\s*|anim[a-z_]*\s*[=:]\s*|sound[a-z_]*\s*[=:]\s*|audio[a-z_]*\s*[=:]\s*|music[a-z_]*\s*[=:]\s*|mesh[a-z_]*\s*[=:]\s*|assetid[a-z_]*\s*[=:]\s*|\["anim[a-z_]*"\]\s*=\s*|\["sound[a-z_]*"\]\s*=\s*|\["mesh[a-z_]*"\]\s*=\s*)(\d{7,15})"#,
        ).expect("Invalid script reference regex")
    })
}

fn script_rewrite_pattern() -> &'static Regex {
    static RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| {
        #[allow(clippy::unwrap_used)]
        Regex::new(r#"(?ix)((?:(?:https?://(?:www\.)?)?roblox\.com/asset/?\?[^"'\s&]*?id=|rbxassetid://|rbxthumb://[^/]*/?)|\.AnimationId\s*=\s*|\.SoundId\s*=\s*|\.MeshId\s*=\s*|\.TextureId\s*=\s*|\.TextureID\s*=\s*|\.Image\s*=\s*|anim[a-z_]*\s*[=:]\s*|sound[a-z_]*\s*[=:]\s*|audio[a-z_]*\s*[=:]\s*|music[a-z_]*\s*[=:]\s*|mesh[a-z_]*\s*[=:]\s*|assetid[a-z_]*\s*[=:]\s*|\["anim[a-z_]*"\]\s*=\s*|\["sound[a-z_]*"\]\s*=\s*|\["mesh[a-z_]*"\]\s*=\s*)?(\d{7,15})"#).expect("Invalid script rewrite regex")
    })
}

fn table_block_pattern() -> &'static Regex {
    static RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| {
        #[allow(clippy::unwrap_used)]
        Regex::new(r"(?ix)(?:(anim|sound|audio|music|mesh|texture|image|assetid)[a-zA-Z0-9_]*\s*(?:=|:)\s*\{)").expect("Invalid table block regex")
    })
}

fn rich_text_pattern() -> &'static Regex {
    static RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| {
        #[allow(clippy::unwrap_used)]
        Regex::new(r#"(?i)<image\s*=\s*["']?(?:rbxassetid://)?(\d{4,15})["']?\s*/?>"#)
            .expect("Invalid rich text regex")
    })
}

fn runtime_load_pattern() -> &'static Regex {
    static RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| {
        #[allow(clippy::unwrap_used)]
        Regex::new(
            r#"(?x)
            (?:
                (?:InsertService|game\.InsertService)\s*:\s*LoadAsset\s*\(\s*(\d{7,15})\s*\)
                |
                \brequire\s*\(\s*(\d{7,15})\s*\)
                |
                :\s*GetAsync\s*\(\s*["']?(\d{7,15})["']?\s*\)
                |
                DataStoreService\s*:\s*GetDataStore\s*\(\s*["'](\d{7,15})["']
            )"#,
        )
        .expect("Invalid runtime load regex")
    })
}

pub(crate) fn infer_category_from_property(property: &str) -> Option<&'static str> {
    match property {
        "AnimationId" | "AnimationContent" | "ClimbAnimation" | "FallAnimation"
        | "IdleAnimation" | "JumpAnimation" | "RunAnimation" | "SwimAnimation"
        | "WalkAnimation" | "MoodAnimation" => Some("animation"),
        "SoundId" | "AudioContent" | "Asset" => Some("sound"),
        "Video" => Some("image"),

        "MeshId" | "MeshContent" | "ReferenceMeshId" | "CageMeshId" => Some("mesh"),
        "TextureID" => Some("image"),
        "BackAccessory" | "FaceAccessory" | "FrontAccessory" | "HairAccessory" | "HatAccessory"
        | "NeckAccessory" | "ShouldersAccessory" | "WaistAccessory" | "Head" | "LeftArm"
        | "LeftLeg" | "RightArm" | "RightLeg" | "Torso" => Some("mesh"),
        "Texture" | "Image" | "HoverImage" | "PressedImage" | "CursorIcon" | "BaseTextureId"
        | "OverlayTextureId" | "ColorMap" | "MetalnessMap" | "NormalMap" | "RoughnessMap"
        | "ShirtTemplate" | "PantsTemplate" | "Graphic" | "SkyboxBk" | "SkyboxDn" | "SkyboxFt"
        | "SkyboxLf" | "SkyboxRt" | "SkyboxUp" | "SunTextureId" | "MoonTextureId" | "TextureId"
        | "Face" | "GraphicTShirt" | "Pants" | "Shirt" => Some("image"),
        prop if prop.ends_with("Animation") => Some("animation"),
        prop if prop.ends_with("Sound") => Some("sound"),
        prop if prop.ends_with("Accessory") => Some("mesh"),
        prop if prop.ends_with("Map") => Some("image"),
        prop if prop.ends_with("Image") || prop.ends_with("Texture") => Some("image"),
        prop if prop.ends_with("Template") => Some("image"),
        _ => None,
    }
}

fn infer_category_from_attribute_name(property: &str) -> &'static str {
    let lower = property.to_lowercase();
    if lower.contains("anim") {
        "animation"
    } else if lower.contains("sound") || lower.contains("audio") || lower.contains("music") {
        "sound"
    } else if lower.contains("mesh") {
        "mesh"
    } else if lower.contains("image")
        || lower.contains("texture")
        || lower.contains("video")
        || lower.contains("decal")
        || lower.contains("icon")
    {
        "image"
    } else {
        "unknown"
    }
}

/// A reference is explicit when one of these prefixes is immediately followed by
/// the id. `roblox.com/asset/?id=` is covered by `id=`. None of the prefixes can
/// overlap itself, so non-overlapping searches find every occurrence.
const EXPLICIT_REFERENCE_PREFIXES: [&str; 5] = [
    "rbxassetid://",
    "rbxasset://",
    "id=",
    "roblox.com/library/",
    "create.roblox.com/marketplace/asset/",
];

/// The text following every explicit reference prefix, collected once per source
/// so each candidate id is checked without rescanning the whole script.
fn explicit_reference_tails(source: &str) -> Vec<&str> {
    EXPLICIT_REFERENCE_PREFIXES
        .into_iter()
        .flat_map(|prefix| {
            source.match_indices(prefix).map(move |(start, _)| &source[start + prefix.len()..])
        })
        .collect()
}

fn has_explicit_asset_reference(source: &str, asset_id: &str) -> bool {
    EXPLICIT_REFERENCE_PREFIXES.into_iter().any(|prefix| {
        source
            .match_indices(prefix)
            .any(|(start, _)| source[start + prefix.len()..].starts_with(asset_id))
    })
}

/// Conservative check for `min` consecutive digits. Non-ASCII bytes count as
/// digits so Unicode `\d` runs are never rejected.
fn may_contain_digit_run(text: &str, min: usize) -> bool {
    let mut run = 0usize;
    for &byte in text.as_bytes() {
        if byte.is_ascii_digit() || !byte.is_ascii() {
            run += 1;
            if run >= min {
                return true;
            }
        } else {
            run = 0;
        }
    }
    false
}

/// `serde_json` only accepts input whose first non-whitespace byte starts a value.
fn may_be_json(value: &str) -> bool {
    matches!(
        value.trim_start_matches([' ', '\t', '\n', '\r']).as_bytes().first(),
        Some(b'{' | b'[' | b'"' | b'-' | b't' | b'f' | b'n' | b'0'..=b'9')
    )
}

/// True when the first token can never start a Luau statement, which makes
/// `full_moon::parse` fail: a number, table, string or long bracket, or a name
/// followed by `://` (a method call needs a name after `:`).
fn cannot_parse_as_luau(source: &str) -> bool {
    let bytes = source.trim_start_matches(|c: char| c.is_ascii_whitespace()).as_bytes();
    match bytes.first() {
        Some(b'0'..=b'9' | b'[' | b'{' | b'"' | b'\'') => true,
        Some(first) if first.is_ascii_alphabetic() => {
            let name_end = bytes
                .iter()
                .position(|byte| !(byte.is_ascii_alphanumeric() || *byte == b'_'))
                .unwrap_or(bytes.len());
            bytes[name_end..].starts_with(b"://")
        }
        _ => false,
    }
}

fn extract_rich_text_asset_ids(text: &str) -> Vec<String> {
    let mut ids = Vec::new();
    for cap in rich_text_pattern().captures_iter(text) {
        if let Some(m) = cap.get(1) {
            let id = m.as_str();
            if !is_blocked_asset_id(id) {
                ids.push(id.to_string());
            }
        }
    }
    ids
}

fn walk_json_for_asset_ids(value: &Value, out: &mut Vec<String>, depth: u8) {
    if depth > 8 {
        return;
    }
    match value {
        Value::String(s) => {
            if let Some(id) = normalize_asset_id(s) {
                out.push(id.to_string());
            }

            if s.len() > 50 {
                if let Ok(nested) = serde_json::from_str::<Value>(s) {
                    walk_json_for_asset_ids(&nested, out, depth + 1);
                }
            }
        }
        Value::Number(n) => {
            if let Some(id_num) = n.as_u64() {
                let s = id_num.to_string();
                if s.len() >= 7 && s.len() <= 15 {
                    out.push(s);
                }
            }
        }
        Value::Array(arr) => {
            for item in arr {
                walk_json_for_asset_ids(item, out, depth + 1);
            }
        }
        Value::Object(map) => {
            for v in map.values() {
                walk_json_for_asset_ids(v, out, depth + 1);
            }
        }
        _ => {}
    }
}

fn deep_scan_string(value: &str) -> Vec<String> {
    if value.len() < 20 {
        return vec![];
    }

    let mut found = Vec::new();

    if may_be_json(value) {
        if let Ok(parsed) = serde_json::from_str::<Value>(value) {
            walk_json_for_asset_ids(&parsed, &mut found, 0);

            if !found.is_empty() {
                return found;
            }
        }
    }

    let trimmed = value.trim();

    let looks_base64 = trimmed.len() >= 8
        && trimmed.chars().all(|c| {
            c.is_alphanumeric() || c == '+' || c == '/' || c == '=' || c == '-' || c == '_'
        });

    if looks_base64 {
        let decoded = B64
            .decode(trimmed)
            .or_else(|_| base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(trimmed));
        if let Ok(bytes) = decoded {
            if let Ok(text) = std::str::from_utf8(&bytes) {
                if let Ok(parsed) = serde_json::from_str::<Value>(text) {
                    walk_json_for_asset_ids(&parsed, &mut found, 0);
                }
            }
        }
    }

    found
}

fn category_keywords() -> &'static AhoCorasick {
    static KEYWORDS: OnceLock<AhoCorasick> = OnceLock::new();
    KEYWORDS.get_or_init(|| {
        AhoCorasick::builder()
            .ascii_case_insensitive(true)
            .build(["anim", "sound", "audio", "music", "mesh", "texture", "image"])
            .expect("category keywords are valid patterns")
    })
}

/// Same answer as lowercasing the line and searching it: the only non-ASCII
/// characters that lowercase to ASCII are the Kelvin sign (`k`, in no keyword)
/// and dotted capital I (`i` plus a combining dot, and no keyword ends in `i`).
fn infer_category_from_line(line: &str) -> Option<&'static str> {
    let mut found = [false; 7];
    for keyword in category_keywords().find_overlapping_iter(line) {
        let index = keyword.pattern().as_usize();
        if index == 0 {
            return Some("animation");
        }
        found[index] = true;
    }
    if found[1] || found[2] || found[3] {
        Some("sound")
    } else if found[4] {
        Some("mesh")
    } else if found[5] || found[6] {
        Some("image")
    } else {
        None
    }
}

fn is_blocked_asset_id(id: &str) -> bool {
    id == "0" || id == "016666666666666" || id == "16666666666666"
}

fn extract_table_block_ids_with_context(
    source: &str,
) -> Vec<(String, Option<&'static str>, Option<String>)> {
    let mut results = Vec::new();
    let mut seen: HashSet<&str> = HashSet::new();
    let mut lines = LineContext::default();

    for captures in table_block_pattern().captures_iter(source) {
        let Some(match_whole) = captures.get(0) else {
            continue;
        };
        let Some(keyword_match) = captures.get(1) else {
            continue;
        };
        let keyword = keyword_match.as_str().to_lowercase();

        let hint = if keyword.contains("anim") {
            Some("animation")
        } else if keyword.contains("sound")
            || keyword.contains("audio")
            || keyword.contains("music")
        {
            Some("sound")
        } else if keyword.contains("mesh") {
            Some("mesh")
        } else if keyword.contains("texture") || keyword.contains("image") {
            Some("image")
        } else {
            None
        };

        let mut depth = 1;
        let mut block_end = match_whole.end();
        let bytes = source.as_bytes();
        let max_scan = block_end + 20_000;
        let mut in_string = false;
        let mut string_char = 0;
        let mut escape = false;

        while block_end < bytes.len() && depth > 0 && block_end < max_scan {
            let ch = bytes[block_end];
            if in_string {
                if escape {
                    escape = false;
                } else if ch == b'\\' {
                    escape = true;
                } else if ch == string_char {
                    in_string = false;
                }
            } else if ch == b'"' || ch == b'\'' || ch == b'`' {
                in_string = true;
                string_char = ch;
            } else if ch == b'{' {
                depth += 1;
            } else if ch == b'}' {
                depth -= 1;
            }
            block_end += 1;
        }

        if depth == 0 {
            let end_idx = block_end - 1;
            if source.is_char_boundary(end_idx) {
                let block_text = &source[match_whole.end()..end_idx];

                for id_cap in loose_num_re().captures_iter(block_text) {
                    if let Some(asset_id) = id_cap.get(1) {
                        if !is_blocked_asset_id(asset_id.as_str()) && seen.insert(asset_id.as_str())
                        {
                            let Some(full_match) = id_cap.get(0) else { continue };
                            let id_start = match_whole.end() + full_match.start();
                            let (_, var_name) = lines.describe(source, id_start);
                            results.push((asset_id.as_str().to_string(), hint, var_name));
                        }
                    }
                }
            }
        }
    }
    results
}

/// Byte range of the line holding `index`: back to the previous `\n`, forward to
/// the next `\n` or `\r`.
fn line_bounds(source: &str, index: usize) -> (usize, usize) {
    let bytes = source.as_bytes();
    let mut start =
        bytes[..index].iter().rposition(|&byte| byte == b'\n').map_or(0, |newline| newline + 1);
    let mut end = bytes[index..]
        .iter()
        .position(|&byte| byte == b'\n' || byte == b'\r')
        .map_or(bytes.len(), |offset| index + offset);
    while start > 0 && !source.is_char_boundary(start) {
        start -= 1;
    }
    while end < source.len() && !source.is_char_boundary(end) {
        end += 1;
    }
    (start, end)
}

/// Category hint and variable name of the most recent line. Both depend only on
/// the line, so ids that share a line (minified scripts, one-line tables) reuse
/// them instead of rescanning it.
#[derive(Default)]
struct LineContext {
    /// (line start, first index looked up, line end). Any later index before the
    /// end resolves to the same line.
    span: Option<(usize, usize, usize)>,
    hint: Option<&'static str>,
    variable: Option<String>,
}

impl LineContext {
    fn describe(&mut self, source: &str, index: usize) -> (Option<&'static str>, Option<String>) {
        let cached = self.span.is_some_and(|(_, from, end)| from <= index && index < end);
        if !cached {
            let (start, end) = line_bounds(source, index);
            let line = &source[start..end];
            self.hint = infer_category_from_line(line);
            self.variable = extract_variable_name(line);
            self.span = Some((start, index, end));
        }
        (self.hint, self.variable.clone())
    }
}

fn is_repeating_digits(s: &str) -> bool {
    let mut chars = s.chars();
    if let Some(first) = chars.next() {
        chars.all(|c| c == first)
    } else {
        false
    }
}

fn extract_variable_name(line: &str) -> Option<String> {
    static RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| {
        #[allow(clippy::unwrap_used)]
        Regex::new(r#"(?i)([a-zA-Z0-9_]+)\s*[:=]\s*(?:(?:(?:https?://(?:www\.)?)?roblox\.com/asset/?\?[^"'\s&]*?id=|rbxassetid://|rbxthumb://[^/]*/?)|['"]?)?\d{7,15}"#).expect("Invalid var name regex")
    });
    if let Some(caps) = re.captures(line) {
        if let Some(mat) = caps.get(1) {
            return Some(mat.as_str().to_string());
        }
    }
    None
}

fn extract_script_asset_ids_with_context(
    source: &str,
) -> Vec<(String, Option<&'static str>, Option<String>)> {
    let pattern = script_ref_pattern();
    let mut seen: HashSet<&str> = HashSet::new();
    let mut results = Vec::new();
    let mut lines = LineContext::default();

    for captures in pattern.captures_iter(source) {
        let Some(mat) = captures.get(1) else {
            continue;
        };
        let asset_id = mat.as_str();
        // Only the first occurrence of an id is reported, so later ones skip the
        // line and context analysis entirely.
        if is_blocked_asset_id(asset_id) || !seen.insert(asset_id) {
            continue;
        }

        let start = mat.start();
        let (mut hint, var_name) = lines.describe(source, start);

        if hint.is_none() {
            let mut context_start = start.saturating_sub(160);
            while context_start > 0 && !source.is_char_boundary(context_start) {
                context_start -= 1;
            }
            let mut context_end = (start + 160).min(source.len());
            while context_end < source.len() && !source.is_char_boundary(context_end) {
                context_end += 1;
            }
            let context = &source[context_start..context_end];
            hint = infer_category_from_line(context);
        }

        results.push((asset_id.to_string(), hint, var_name));
    }

    results
}

#[derive(Debug)]
struct RuntimeLoadRef {
    asset_id: String,
    call_type: &'static str,
}

fn extract_runtime_load_ids(source: &str) -> Vec<RuntimeLoadRef> {
    let pattern = runtime_load_pattern();
    let mut seen: HashSet<String> = HashSet::new();
    let mut results = Vec::new();

    for cap in pattern.captures_iter(source) {
        let (id, call_type) = if let Some(m) = cap.get(1) {
            (m.as_str(), "LoadAsset")
        } else if let Some(m) = cap.get(2) {
            (m.as_str(), "Require")
        } else if let Some(m) = cap.get(3) {
            (m.as_str(), "GetAsync")
        } else if let Some(m) = cap.get(4) {
            (m.as_str(), "DataStore")
        } else {
            continue;
        };

        if !is_blocked_asset_id(id) && seen.insert(id.to_string()) {
            results.push(RuntimeLoadRef { asset_id: id.to_string(), call_type });
        }
    }

    results
}

const CLIP_ASSET_ATTRIBUTE: &str = "__Attribute__:TrapSpooferClipAssetId";
const ATTRIBUTE_PREFIX: &str = "__Attribute__:";
const SCRIPT_REFS_STORE: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Category {
    Animation,
    Sound,
    Image,
    Mesh,
}

impl Category {
    fn from_name(name: &str) -> Option<Self> {
        match name {
            "animation" => Some(Self::Animation),
            "sound" => Some(Self::Sound),
            "image" => Some(Self::Image),
            "mesh" => Some(Self::Mesh),
            _ => None,
        }
    }

    const fn as_str(self) -> &'static str {
        match self {
            Self::Animation => "animation",
            Self::Sound => "sound",
            Self::Image => "image",
            Self::Mesh => "mesh",
        }
    }

    /// Position in the `(animations, sounds, images, meshes, script_refs)` result.
    const fn store(self) -> usize {
        self as usize
    }
}

/// One reference found in a record before it is deduplicated against earlier
/// records. Extraction depends only on the record, so it runs in parallel.
enum Hit {
    Keyframe,
    Runtime {
        asset_id: String,
        call_type: &'static str,
    },
    /// Counted per (category, token, id); later hits raise `instanceCount`.
    Grouped {
        category: Category,
        asset_id: String,
        name: Option<String>,
        source_hint: &'static str,
    },
    ScriptReference {
        asset_id: String,
    },
    RichText {
        asset_id: String,
    },
    DeepScan {
        asset_id: String,
    },
    Direct {
        category: Category,
        asset_id: String,
    },
}

fn is_script_source(record: &StudioRecord) -> bool {
    matches!(record.class_name.as_str(), "Script" | "LocalScript" | "ModuleScript")
        && record.property == "Source"
}

fn is_blob_property(property: &str) -> bool {
    matches!(property, "__Tags__" | "__Emotes__" | "__Accessories__")
}

fn infer_category_from_value_name(name: &str) -> &'static str {
    let lower = name.to_lowercase();
    if lower.contains("anim") {
        "animation"
    } else if lower.contains("sound") || lower.contains("audio") || lower.contains("music") {
        "sound"
    } else if lower.contains("mesh") {
        "mesh"
    } else if lower.contains("image") || lower.contains("texture") || lower.contains("video") {
        "image"
    } else {
        "unknown"
    }
}

fn record_hits(record: &StudioRecord) -> Vec<Hit> {
    let mut hits = Vec::new();
    if record.property == "KeyframeSequence" {
        hits.push(Hit::Keyframe);
    } else if is_script_source(record) || is_blob_property(&record.property) {
        script_hits(record, &mut hits);
    } else {
        property_hits(record, &mut hits);
    }
    hits
}

fn script_hits(record: &StudioRecord, hits: &mut Vec<Hit>) {
    let source = record.value.as_str();
    let extracted = if is_script_source(record) {
        // Every script pattern needs a run of at least seven digits.
        if !may_contain_digit_run(source, 7) {
            return;
        }
        for load in extract_runtime_load_ids(source) {
            hits.push(Hit::Runtime { asset_id: load.asset_id, call_type: load.call_type });
        }
        let mut extracted = extract_table_block_ids_with_context(source);
        let mut block_seen: HashSet<String> =
            extracted.iter().map(|(id, _, _)| id.clone()).collect();
        for (id, hint, var_name) in extract_script_asset_ids_with_context(source) {
            if block_seen.insert(id.clone()) {
                extracted.push((id, hint, var_name));
            }
        }
        extracted
    } else {
        let hint = match record.property.as_str() {
            "__Emotes__" => Some("animation"),
            "__Accessories__" => Some("mesh"),
            _ => None,
        };
        extract_script_asset_ids(source).into_iter().map(|id| (id, hint, None)).collect()
    };

    let mut explicit_tails: Option<Vec<&str>> = None;
    for (asset_id, hint, name) in extracted {
        if let Some(category) = hint.and_then(Category::from_name) {
            hits.push(Hit::Grouped { category, asset_id, name, source_hint: category.as_str() });
        } else {
            let tails = explicit_tails.get_or_insert_with(|| explicit_reference_tails(source));
            if tails.iter().any(|tail| tail.starts_with(asset_id.as_str())) {
                hits.push(Hit::ScriptReference { asset_id });
            }
        }
    }
}

fn property_hits(record: &StudioRecord, hits: &mut Vec<Hit>) {
    let value = record.value.as_str();
    let property = record.property.as_str();
    if !value.is_empty() && property != "Source" {
        for asset_id in extract_rich_text_asset_ids(value) {
            hits.push(Hit::RichText { asset_id });
        }
        let category = infer_category_from_property(property).and_then(Category::from_name);
        if let Some(category) = category {
            for asset_id in extract_script_asset_ids(value) {
                hits.push(Hit::Grouped { category, asset_id, name: None, source_hint: "embedded" });
            }
        }
    }

    if value.len() >= 20 && property != "Source" {
        let attribute = property.strip_prefix(ATTRIBUTE_PREFIX);
        let category = infer_category_from_property(property)
            .or_else(|| attribute.map(infer_category_from_attribute_name))
            .and_then(Category::from_name);
        for asset_id in deep_scan_string(value) {
            if let Some(category) = category {
                hits.push(Hit::Grouped { category, asset_id, name: None, source_hint: "deepscan" });
            } else {
                hits.push(Hit::DeepScan { asset_id });
            }
        }
    }

    let Some(asset_id) = normalize_asset_id(value) else {
        return;
    };
    let category = if let Some(attribute) = property.strip_prefix(ATTRIBUTE_PREFIX) {
        infer_category_from_attribute_name(attribute)
    } else if property == "Value" {
        infer_category_from_value_name(&record.name)
    } else {
        infer_category_from_property(property).unwrap_or("unknown")
    };
    if let Some(category) = Category::from_name(category) {
        hits.push(Hit::Direct { category, asset_id: asset_id.to_owned() });
    } else if has_explicit_asset_reference(value, asset_id) {
        hits.push(Hit::ScriptReference { asset_id: asset_id.to_owned() });
    }
}

/// Deduplication namespaces. Each matches one key prefix of the original
/// single `seen` set, so identical (token, id) pairs never collide across them.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum SeenKind {
    Keyframe,
    Runtime,
    Script,
    RichText,
    DeepScan,
    Direct(Category),
}

#[derive(Clone, Copy)]
enum Shape<'a> {
    Asset { name: &'a str, source_hint: Option<&'static str> },
    Unuploaded,
    RuntimeLoad(&'static str),
    ScriptReference,
    DeepScan,
}

struct StoreEntry<'a> {
    record: &'a StudioRecord,
    asset_id: &'a str,
    shape: Shape<'a>,
    instance_count: u64,
}

impl<'a> StoreEntry<'a> {
    const fn new(record: &'a StudioRecord, asset_id: &'a str, shape: Shape<'a>) -> Self {
        Self { record, asset_id, shape, instance_count: 1 }
    }

    fn to_json(&self) -> Value {
        let record = self.record;
        let asset_id = self.asset_id;
        match self.shape {
            Shape::Asset { name, source_hint: Some(source_hint) } => json!({
                "kind": record.class_name,
                "name": name,
                "fullName": record.full_name,
                "property": record.property,
                "assetId": asset_id,
                "instanceCount": self.instance_count,
                "sourceHint": source_hint
            }),
            Shape::Asset { name, source_hint: None } => json!({
                "kind": record.class_name,
                "name": name,
                "fullName": record.full_name,
                "property": record.property,
                "assetId": asset_id,
                "instanceCount": self.instance_count
            }),
            Shape::Unuploaded => json!({
                "kind": "UnuploadedAnimation",
                "script": record.full_name,
                "scriptType": record.class_name,
                "assetId": null,
                "rawUrl": null,
                "resolvedType": "unuploaded",
                "warning": "This animation has not been uploaded to Roblox yet and cannot be spoofed."
            }),
            Shape::RuntimeLoad(call_type) => json!({
                "kind": "RuntimeLoad",
                "script": record.full_name,
                "scriptType": record.class_name,
                "assetId": asset_id,
                "rawUrl": format!("rbxassetid://{asset_id}"),
                "resolvedType": "unknown",
                "callType": call_type
            }),
            Shape::ScriptReference => json!({
                "kind": "ScriptReference",
                "script": record.full_name,
                "scriptType": record.class_name,
                "assetId": asset_id,
                "rawUrl": format!("rbxassetid://{asset_id}"),
                "resolvedType": "unknown"
            }),
            Shape::DeepScan => json!({
                "kind": "DeepScan",
                "script": record.full_name,
                "scriptType": record.class_name,
                "assetId": asset_id,
                "rawUrl": format!("rbxassetid://{asset_id}"),
                "resolvedType": "unknown"
            }),
        }
    }
}

/// Builds the five asset stores. Per-record extraction (regexes, Luau parsing,
/// JSON/base64 probing) runs in parallel; deduplication then walks the hits in
/// record order, so ordering, counts and first-seen context match a serial scan.
#[must_use]
pub fn analyze_records(
    records: &[StudioRecord],
) -> (AssetStore, AssetStore, AssetStore, AssetStore, AssetStore) {
    let hits: Vec<(usize, Hit)> = records
        .par_iter()
        .enumerate()
        .filter(|(_, record)| record.property != CLIP_ASSET_ATTRIBUTE)
        .flat_map_iter(|(index, record)| {
            record_hits(record).into_iter().map(move |hit| (index, hit))
        })
        .collect();

    let mut stores: [Vec<StoreEntry<'_>>; 5] = Default::default();
    let mut seen: HashSet<(SeenKind, &str, &str)> = HashSet::new();
    let mut grouped: HashMap<(Category, &str, &str), usize> = HashMap::new();
    for (index, hit) in &hits {
        let record = &records[*index];
        let token = record.token.as_str();
        match hit {
            Hit::Keyframe => {
                if seen.insert((SeenKind::Keyframe, token, record.full_name.as_str())) {
                    stores[SCRIPT_REFS_STORE].push(StoreEntry::new(record, "", Shape::Unuploaded));
                }
            }
            Hit::Runtime { asset_id, call_type } => {
                if seen.insert((SeenKind::Runtime, token, asset_id.as_str())) {
                    let shape = Shape::RuntimeLoad(call_type);
                    stores[SCRIPT_REFS_STORE].push(StoreEntry::new(record, asset_id, shape));
                }
            }
            Hit::Grouped { category, asset_id, name, source_hint } => {
                let store = &mut stores[category.store()];
                match grouped.entry((*category, token, asset_id.as_str())) {
                    Entry::Vacant(slot) => {
                        slot.insert(store.len());
                        let name = name.as_deref().unwrap_or(record.name.as_str());
                        let shape = Shape::Asset { name, source_hint: Some(*source_hint) };
                        store.push(StoreEntry::new(record, asset_id, shape));
                    }
                    Entry::Occupied(slot) => {
                        if let Some(existing) = store.get_mut(*slot.get()) {
                            existing.instance_count += 1;
                        }
                    }
                }
            }
            Hit::ScriptReference { asset_id } => {
                if seen.insert((SeenKind::Script, token, asset_id.as_str())) {
                    let shape = Shape::ScriptReference;
                    stores[SCRIPT_REFS_STORE].push(StoreEntry::new(record, asset_id, shape));
                }
            }
            Hit::RichText { asset_id } => {
                if seen.insert((SeenKind::RichText, token, asset_id.as_str())) {
                    let shape = Shape::Asset { name: &record.name, source_hint: Some("richtext") };
                    stores[Category::Image.store()].push(StoreEntry::new(record, asset_id, shape));
                }
            }
            Hit::DeepScan { asset_id } => {
                if seen.insert((SeenKind::DeepScan, token, asset_id.as_str())) {
                    let shape = Shape::DeepScan;
                    stores[SCRIPT_REFS_STORE].push(StoreEntry::new(record, asset_id, shape));
                }
            }
            // A repeated (category, token, id) pair never raised the count, so only
            // the first one is kept.
            Hit::Direct { category, asset_id } => {
                if seen.insert((SeenKind::Direct(*category), token, asset_id.as_str())) {
                    let shape = Shape::Asset { name: &record.name, source_hint: None };
                    stores[category.store()].push(StoreEntry::new(record, asset_id, shape));
                }
            }
        }
    }

    let [animations, sounds, images, meshes, script_refs] = stores.map(|entries| AssetStore {
        assets: entries.par_iter().map(StoreEntry::to_json).collect(),
        ..AssetStore::completed()
    });
    (animations, sounds, images, meshes, script_refs)
}

/// Instance path as `targetPaths` matching compares it: trimmed, `/` turned into
/// `.`, leading `game.` segments removed.
fn clean_target_path(path: &str) -> String {
    path.trim().replace('/', ".").trim_start_matches("game.").to_owned()
}

/// Both sides already cleaned. Equal raw or dotted paths are also equal once
/// cleaned, so comparing cleaned paths covers every earlier shortcut.
fn cleaned_paths_match(target: &str, record: &str) -> bool {
    if target.is_empty() || record.is_empty() {
        return target == record;
    }
    target.ends_with(record) || record.ends_with(target)
}

/// Read-only replacement preview: what `plan_patches` would touch, without queueing anything.
#[must_use]
pub fn preview_patches(records: &[StudioRecord], mappings: &[Value], batch_size: usize) -> Value {
    static DIGITS: OnceLock<Regex> = OnceLock::new();
    #[allow(clippy::unwrap_used)]
    let digits = DIGITS.get_or_init(|| Regex::new(r"\d+").unwrap());
    let ids: Vec<&str> = mappings.iter().filter_map(|m| m.get("originalId")?.as_str()).collect();
    let wanted: HashSet<&str> = ids.iter().copied().collect();
    let mut hits: HashSet<&str> = HashSet::new();
    let mut textured: HashSet<&str> = HashSet::new();
    for record in records {
        if record.class_name == "MeshPart"
            && matches!(record.property.as_str(), "TextureID" | "TextureId")
            && !record.value.is_empty()
        {
            textured.insert(record.token.as_str());
        }
        if matches!(
            record.property.as_str(),
            "Source" | "__Tags__" | "__Emotes__" | "__Accessories__"
        ) {
            for found in digits.find_iter(&record.value) {
                if let Some(id) = wanted.get(found.as_str()) {
                    hits.insert(id);
                }
            }
            for found in super::local_references::local_uri_pattern().find_iter(&record.value) {
                if let Some(id) = wanted.get(found.as_str()) {
                    hits.insert(id);
                }
            }
        } else if let Some(id) = normalize_asset_id(&record.value)
            .or(Some(record.value.as_str()))
            .and_then(|id| wanted.get(id))
        {
            hits.insert(id);
        }
    }
    let patches = plan_patches(records, mappings);
    let mut by_property: HashMap<String, usize> = HashMap::new();
    let mut instances: Vec<&str> = Vec::new();
    let (mut mesh_swaps, mut textures_to_preserve) = (0, 0);
    for patch in &patches {
        let mut bump = |key: &str| *by_property.entry(key.to_string()).or_default() += 1;
        match patch["action"].as_str().unwrap_or_default() {
            "replaceMeshPart" => {
                if patch.get("meshId").is_some() {
                    bump("MeshId");
                    mesh_swaps += 1;
                    if patch.get("textureId").is_none()
                        && patch["token"].as_str().is_some_and(|t| textured.contains(t))
                    {
                        textures_to_preserve += 1;
                    }
                }
                if patch.get("textureId").is_some() {
                    bump("TextureID");
                }
            }
            "setProperty" => bump(patch["property"].as_str().unwrap_or("Unknown")),
            "replaceAttribute" => bump("Attribute"),
            "replaceScriptSource" => bump("ScriptSource"),
            "replaceTags" => bump("Tags"),
            "replaceEmotes" => bump("Emotes"),
            "replaceAccessories" => bump("Accessories"),
            other => bump(other),
        }
        if let Some(path) = patch["fullName"].as_str() {
            instances.push(path);
        }
    }
    instances.sort_unstable();
    instances.dedup();
    let batch_size = batch_size.max(1);
    let batches = ids.len().div_ceil(batch_size);
    let unused: Vec<&str> = ids.iter().copied().filter(|id| !hits.contains(id)).collect();
    json!({
        "dry_run": true,
        "totalMappings": ids.len(),
        "mappingsWithOccurrences": ids.len() - unused.len(),
        "mappingsWithoutOccurrences": unused,
        "patches": patches.len(),
        "byProperty": by_property,
        "affectedInstances": instances.len(),
        "samplePaths": instances.iter().take(10).collect::<Vec<_>>(),
        "meshSwaps": mesh_swaps,
        "meshTexturesToPreserve": textures_to_preserve,
        "batchSize": batch_size,
        "batches": batches,
        // ponytail: rough constants measured by feel; replace with recorded timings if needed.
        "estimatedSeconds": batches * 3 + patches.len() / 40 + mesh_swaps * 2,
    })
}

/// Maps an original id (or local URI) to its replacement.
trait IdLookup {
    fn new_id(&self, original: &str) -> Option<&str>;
}

impl IdLookup for HashMap<&str, &str> {
    fn new_id(&self, original: &str) -> Option<&str> {
        self.get(original).copied()
    }
}

/// Mappings indexed once per plan. Later duplicates win, like collecting into a map.
struct MappingIndex<'m> {
    new_ids: HashMap<&'m str, &'m str>,
    /// Cleaned `targetPaths` per original id, also taken from mappings without `newId`.
    targets: HashMap<&'m str, Vec<String>>,
    /// Some id applies everywhere, so every record has at least one usable mapping.
    any_unrestricted: bool,
    any_restricted: bool,
}

impl<'m> MappingIndex<'m> {
    fn new(mappings: &'m [Value]) -> Self {
        let new_ids: HashMap<&str, &str> = mappings
            .iter()
            .filter_map(|mapping| {
                Some((mapping.get("originalId")?.as_str()?, mapping.get("newId")?.as_str()?))
            })
            .collect();
        let targets: HashMap<&str, Vec<String>> = mappings
            .iter()
            .filter_map(|mapping| {
                let original = mapping.get("originalId")?.as_str()?;
                let targets = mapping
                    .get("targetPaths")
                    .and_then(Value::as_array)
                    .map(|paths| {
                        paths
                            .iter()
                            .filter_map(Value::as_str)
                            .map(clean_target_path)
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                Some((original, targets))
            })
            .collect();
        let any_unrestricted = new_ids.keys().any(|id| targets.get(id).is_none_or(Vec::is_empty));
        let any_restricted = targets.values().any(|paths| !paths.is_empty());
        Self { new_ids, targets, any_unrestricted, any_restricted }
    }

    /// `record_path` is already cleaned with `clean_target_path`.
    fn allows(&self, asset_id: &str, record_path: &str) -> bool {
        match self.targets.get(asset_id) {
            Some(targets) if !targets.is_empty() => {
                targets.iter().any(|target| cleaned_paths_match(target, record_path))
            }
            _ => true,
        }
    }

    fn allows_full_name(&self, asset_id: &str, full_name: &str) -> bool {
        match self.targets.get(asset_id) {
            Some(targets) if !targets.is_empty() => {
                let record_path = clean_target_path(full_name);
                targets.iter().any(|target| cleaned_paths_match(target, &record_path))
            }
            _ => true,
        }
    }

    fn any_allowed(&self, record_path: &str) -> bool {
        self.any_unrestricted || self.new_ids.keys().any(|id| self.allows(id, record_path))
    }
}

/// The mappings one record may use, checked per id instead of copying the
/// filtered mapping table for every script.
struct RecordLookup<'i, 'm> {
    index: &'i MappingIndex<'m>,
    path: String,
}

impl IdLookup for RecordLookup<'_, '_> {
    fn new_id(&self, original: &str) -> Option<&str> {
        let new_id = self.index.new_ids.get(original).copied()?;
        self.index.allows(original, &self.path).then_some(new_id)
    }
}

enum PlannedPatch<'a> {
    Patch(Value),
    MeshPart {
        record: &'a StudioRecord,
        is_texture: bool,
        new_id: &'a str,
        expected: Option<&'a str>,
    },
}

fn plan_record<'a>(record: &'a StudioRecord, index: &MappingIndex<'a>) -> Option<PlannedPatch<'a>> {
    let blob_action = match record.property.as_str() {
        "Source" => Some("replaceScriptSource"),
        "__Tags__" => Some("replaceTags"),
        "__Emotes__" => Some("replaceEmotes"),
        "__Accessories__" => Some("replaceAccessories"),
        _ => None,
    };
    if let Some(action) = blob_action {
        let record_path =
            if index.any_restricted { clean_target_path(&record.full_name) } else { String::new() };
        let lookup = RecordLookup { index, path: record_path };
        if !index.any_allowed(&lookup.path) {
            return None;
        }
        let Cow::Owned(rewritten) = replace_script_asset_ids(&record.value, &lookup) else {
            return None;
        };
        let mut patch = json!({
            "action": action,
            "token": record.token,
            "fullName": record.full_name,
            "value": rewritten
        });
        if record.property == "Source"
            && super::local_references::local_uri_pattern()
                .find_iter(&record.value)
                .any(|uri| lookup.new_id(uri.as_str()).is_some())
        {
            patch["expectedValue"] = json!(record.value);
        }
        return Some(PlannedPatch::Patch(patch));
    }

    let is_local = super::local_references::is_local_asset_uri(&record.value);
    let asset_id =
        if is_local { record.value.as_str() } else { normalize_asset_id(&record.value)? };
    let new_id = index.new_ids.get(asset_id).copied()?;
    if !index.allows_full_name(asset_id, &record.full_name) {
        return None;
    }
    let local_value =
        if is_local { Some(format!("rbxassetid://{}", normalize_asset_id(new_id)?)) } else { None };

    if record.class_name == "MeshPart"
        && matches!(record.property.as_str(), "MeshId" | "MeshContent" | "TextureID" | "TextureId")
    {
        return Some(PlannedPatch::MeshPart {
            record,
            is_texture: matches!(record.property.as_str(), "TextureID" | "TextureId"),
            new_id,
            expected: is_local.then_some(record.value.as_str()),
        });
    }

    // Plain substring replacement: the digit-bounded regexes this once tried to
    // build use look-around, which the regex crate rejects, so they never applied.
    let replaced = local_value.unwrap_or_else(|| record.value.replace(asset_id, new_id));
    let mut patch = if let Some(attribute) = record.property.strip_prefix(ATTRIBUTE_PREFIX) {
        let value = if replaced.chars().all(|c| c.is_ascii_digit()) {
            Value::Number(replaced.parse::<u64>().unwrap_or(0).into())
        } else {
            Value::String(replaced)
        };
        json!({
            "action": "replaceAttribute",
            "token": record.token,
            "fullName": record.full_name,
            "property": attribute,
            "value": value
        })
    } else {
        json!({
            "action": "setProperty",
            "token": record.token,
            "fullName": record.full_name,
            "property": record.property,
            "value": replaced
        })
    };
    if is_local {
        patch["expectedValue"] = json!(record.value);
    }
    Some(PlannedPatch::Patch(patch))
}

/// Plans every replacement. Records are planned in parallel and merged in
/// record order; mesh part patches keep the order their instances first appear.
#[must_use]
pub fn plan_patches(records: &[StudioRecord], mappings: &[Value]) -> Vec<Value> {
    let index = MappingIndex::new(mappings);
    let planned: Vec<PlannedPatch<'_>> = records
        .par_iter()
        .filter(|record| record.property != CLIP_ASSET_ATTRIBUTE)
        .filter_map(|record| plan_record(record, &index))
        .collect();

    let mut patches = Vec::new();
    let mut mesh_patches: Vec<Value> = Vec::new();
    let mut mesh_slots: HashMap<&str, usize> = HashMap::new();
    for planned_patch in planned {
        match planned_patch {
            PlannedPatch::Patch(patch) => patches.push(patch),
            PlannedPatch::MeshPart { record, is_texture, new_id, expected } => {
                let slot = *mesh_slots.entry(record.token.as_str()).or_insert_with(|| {
                    mesh_patches.push(json!({
                        "action": "replaceMeshPart",
                        "token": record.token,
                        "fullName": record.full_name
                    }));
                    mesh_patches.len() - 1
                });
                let patch = &mut mesh_patches[slot];
                patch[if is_texture { "textureId" } else { "meshId" }] =
                    Value::String(new_id.to_owned());
                if let Some(expected) = expected {
                    patch[if is_texture { "expectedTextureId" } else { "expectedMeshId" }] =
                        json!(expected);
                }
            }
        }
    }

    patches.extend(mesh_patches);
    patches.truncate(100_000);
    patches
}

fn normalize_asset_id(value: &str) -> Option<&str> {
    let trimmed = value.trim();
    if trimmed.is_empty() || is_blocked_asset_id(trimmed) {
        return None;
    }

    if let Some(captures) = asset_id_pattern().captures(trimmed) {
        if let Some(asset_id) = captures.get(1).or_else(|| captures.get(2)) {
            let id = asset_id.as_str();
            if !is_blocked_asset_id(id) && !id.is_empty() {
                return Some(id);
            }
        }
    }

    let captures = script_ref_pattern().captures(trimmed)?;
    let asset_id = captures.get(1)?.as_str();
    (!is_blocked_asset_id(asset_id)).then_some(asset_id)
}

/// Ids in first-seen order without duplicates.
#[derive(Default)]
struct UniqueIds {
    ids: Vec<String>,
    seen: HashSet<String>,
}

impl UniqueIds {
    fn insert(&mut self, id: &str) {
        if !self.seen.contains(id) {
            self.seen.insert(id.to_owned());
            self.ids.push(id.to_owned());
        }
    }
}

fn extract_script_asset_ids(source: &str) -> Vec<String> {
    struct AstExtractor {
        ids: UniqueIds,
    }

    impl full_moon::visitors::Visitor for AstExtractor {
        fn visit_string_literal(&mut self, token: &full_moon::tokenizer::Token) {
            let text = token.to_string();
            let pattern = script_ref_pattern();
            for captures in pattern.captures_iter(&text) {
                if let Some(asset_id) = captures.get(1) {
                    if !is_blocked_asset_id(asset_id.as_str()) {
                        self.ids.insert(asset_id.as_str());
                    }
                }
            }
        }

        fn visit_number(&mut self, token: &full_moon::tokenizer::Token) {
            let text = token.to_string();
            if text.len() >= 7
                && text.chars().all(|c| c.is_ascii_digit())
                && !is_repeating_digits(&text)
                && !is_blocked_asset_id(&text)
            {
                self.ids.insert(&text);
            }
        }
    }

    // Both the syntax tree and the regex fallback only report runs of 7+ digits.
    if !may_contain_digit_run(source, 7) {
        return Vec::new();
    }
    if !cannot_parse_as_luau(source) {
        if let Ok(ast) = full_moon::parse(source) {
            let mut extractor = AstExtractor { ids: UniqueIds::default() };
            full_moon::visitors::Visitor::visit_ast(&mut extractor, &ast);
            return extractor.ids.ids;
        }
    }

    let pattern = script_ref_pattern();
    let mut ids = UniqueIds::default();
    for captures in pattern.captures_iter(source) {
        if let Some(asset_id) = captures.get(1) {
            if !is_blocked_asset_id(asset_id.as_str()) {
                ids.insert(asset_id.as_str());
            }
        }
    }
    ids.ids
}

fn replace_script_asset_ids<'a, L: IdLookup + ?Sized>(
    source: &'a str,
    mappings: &L,
) -> Cow<'a, str> {
    let mut rewritten = String::new();
    let mut end = 0;
    for found in super::local_references::local_uri_pattern().find_iter(source) {
        if rewritten.capacity() == 0 {
            rewritten.reserve(source.len());
        }
        rewritten
            .push_str(&replace_numeric_script_asset_ids(&source[end..found.start()], mappings));
        let uri = found.as_str();
        if super::local_references::is_local_asset_uri(uri) {
            if let Some(id) = mappings.new_id(uri).and_then(normalize_asset_id) {
                rewritten.push_str("rbxassetid://");
                rewritten.push_str(id);
            } else {
                rewritten.push_str(uri);
            }
        } else {
            rewritten.push_str(&replace_numeric_script_asset_ids(uri, mappings));
        }
        end = found.end();
    }
    if end == 0 {
        return replace_numeric_script_asset_ids(source, mappings);
    }
    rewritten.push_str(&replace_numeric_script_asset_ids(&source[end..], mappings));
    if rewritten == source {
        Cow::Borrowed(source)
    } else {
        Cow::Owned(rewritten)
    }
}

/// Appends each rewritten match straight into the output buffer.
struct MappedIdReplacer<'l, L: ?Sized> {
    mappings: &'l L,
}

impl<L: IdLookup + ?Sized> regex::Replacer for MappedIdReplacer<'_, L> {
    fn replace_append(&mut self, captures: &Captures<'_>, dst: &mut String) {
        let asset_id = captures.get(2).map_or("", |item| item.as_str());
        if let Some(new_id) = self.mappings.new_id(asset_id) {
            dst.push_str(captures.get(1).map_or("", |item| item.as_str()));
            dst.push_str(new_id);
        } else {
            dst.push_str(captures.get(0).map_or("", |item| item.as_str()));
        }
    }
}

/// Like `Regex::replace_all`, the result is owned whenever any id-like number
/// matched, even if none was mapped.
fn replace_numeric_script_asset_ids<'a, L: IdLookup + ?Sized>(
    source: &'a str,
    mappings: &L,
) -> Cow<'a, str> {
    script_rewrite_pattern().replace_all(source, MappedIdReplacer { mappings })
}

#[must_use]
pub fn count_keyframe_warnings(script_refs: &AssetStore) -> usize {
    script_refs.assets.iter().filter(|a| a["kind"] == "UnuploadedAnimation").count()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(property: &str, value: &str) -> StudioRecord {
        StudioRecord {
            token: "1".into(),
            class_name: "Animation".into(),
            name: "Example".into(),
            full_name: "Workspace.Example".into(),
            property: property.into(),
            value: value.into(),
        }
    }

    #[test]
    fn preview_counts_occurrences_meshes_and_textures_without_side_effects() {
        let mesh = |property: &str, value: &str| StudioRecord {
            token: "m".into(),
            class_name: "MeshPart".into(),
            name: "Body".into(),
            full_name: "Workspace.Body".into(),
            property: property.into(),
            value: value.into(),
        };
        let records = vec![
            mesh("MeshId", "rbxassetid://111"),
            mesh("TextureID", "rbxassetid://999"),
            record("AnimationId", "rbxassetid://222"),
            record("Source", "local id = 333"),
        ];
        let mappings: Vec<Value> = [("111", "1"), ("222", "2"), ("333", "3"), ("444", "4")]
            .iter()
            .map(|(from, to)| json!({"originalId": from, "newId": to}))
            .collect();
        let preview = preview_patches(&records, &mappings, 2);
        assert_eq!(preview["totalMappings"], 4);
        assert_eq!(preview["mappingsWithOccurrences"], 3);
        assert_eq!(preview["mappingsWithoutOccurrences"], json!(["444"]));
        assert_eq!(preview["byProperty"]["MeshId"], 1);
        assert_eq!(preview["byProperty"]["AnimationId"], 1);
        assert_eq!(preview["meshSwaps"], 1);
        assert_eq!(preview["meshTexturesToPreserve"], 1);
        assert_eq!(preview["batches"], 2);
        assert_eq!(preview["affectedInstances"], 2);
    }

    #[test]
    fn extracts_supported_content_ids() {
        assert_eq!(normalize_asset_id("rbxassetid://12345"), Some("12345"));
        assert_eq!(normalize_asset_id("roblox.com/asset/?id=54321&version=1"), Some("54321"));
        assert_eq!(
            normalize_asset_id("https://www.roblox.com/asset?id=1234567890123456&version=2"),
            Some("1234567890123456")
        );
        assert_eq!(normalize_asset_id("0"), None);
    }

    #[test]
    fn extracts_all_long_numbers_as_script_ids() {
        let mut ids = extract_script_asset_ids("local count = 12345678\nlocal soundId = 87654321");
        ids.sort();
        assert_eq!(ids, vec!["12345678".to_string(), "87654321".to_string()]);
    }

    #[test]
    fn ignores_unhinted_script_numbers() {
        let records = vec![StudioRecord {
            token: "6".into(),
            class_name: "Script".into(),
            name: "Script".into(),
            full_name: "Workspace.Script".into(),
            property: "Source".into(),
            value: "local score = 12345678\nlocal cooldown = 87654321".into(),
        }];
        let (animations, sounds, images, meshes, script_refs) = analyze_records(&records);
        assert!(animations.assets.is_empty());
        assert!(sounds.assets.is_empty());
        assert!(images.assets.is_empty());
        assert!(meshes.assets.is_empty());
        assert!(script_refs.assets.is_empty());
    }

    #[test]
    fn ignores_unhinted_non_asset_strings() {
        let records = vec![StudioRecord {
            token: "7".into(),
            class_name: "StringValue".into(),
            name: "BuildNumber".into(),
            full_name: "ReplicatedStorage.BuildNumber".into(),
            property: "Value".into(),
            value: "build 12345678 generated at 87654321".into(),
        }];
        let (animations, sounds, images, meshes, script_refs) = analyze_records(&records);
        assert!(animations.assets.is_empty());
        assert!(sounds.assets.is_empty());
        assert!(images.assets.is_empty());
        assert!(meshes.assets.is_empty());
        assert!(script_refs.assets.is_empty());
    }

    #[test]
    fn rewrites_all_script_references() {
        let mappings = HashMap::from([("87654321", "99999999"), ("12345678", "11111111")]);
        let rewritten =
            replace_script_asset_ids("local count = 12345678\nlocal soundId = 87654321", &mappings);
        assert_eq!(rewritten.into_owned(), "local count = 11111111\nlocal soundId = 99999999");
    }

    #[test]
    fn categorizes_records_and_builds_targeted_patches() {
        let mut records = vec![record("AnimationId", "rbxassetid://123")];
        records.push(StudioRecord {
            token: "2".into(),
            class_name: "Script".into(),
            name: "Script".into(),
            full_name: "Workspace.Script".into(),
            property: "Source".into(),
            value: "local animationId = 12345678".into(),
        });
        let (animations, _, _, _, script_refs) = analyze_records(&records);
        assert_eq!(animations.assets.len(), 2);

        assert_eq!(script_refs.assets.len(), 0);
        let patches = plan_patches(
            &records,
            &[
                json!({"originalId": "123", "newId": "456"}),
                json!({"originalId": "12345678", "newId": "87654321"}),
            ],
        );
        assert_eq!(patches.len(), 2);
    }

    #[test]
    fn categorizes_attribute_records() {
        let records = vec![StudioRecord {
            token: "3".into(),
            class_name: "Part".into(),
            name: "Example".into(),
            full_name: "Workspace.Example".into(),
            property: "__Attribute__:RunAnimationId".into(),
            value: "rbxassetid://12345678".into(),
        }];
        let (animations, _, _, _, script_refs) = analyze_records(&records);
        assert_eq!(animations.assets.len(), 1);
        assert_eq!(script_refs.assets.len(), 0);
    }

    #[test]
    fn rich_text_extracts_image_ids() {
        let ids = extract_rich_text_asset_ids(
            r#"Hello <image="rbxassetid://12345678"></image> and <image="rbxassetid://87654321"></image>"#,
        );
        assert_eq!(ids.len(), 2);
        assert!(ids.contains(&"12345678".to_string()));
        assert!(ids.contains(&"87654321".to_string()));
    }

    #[test]
    fn deep_scan_extracts_ids_from_json() {
        let json_blob = r#"{"animations":{"run":12345678,"idle":87654321, "padding": "this is some padding to make the string longer than 50 chars"}}"#;
        let ids = deep_scan_string(json_blob);
        assert!(ids.contains(&"12345678".to_string()));
        assert!(ids.contains(&"87654321".to_string()));
    }

    #[test]
    fn ast_hints_animation_from_variable_name() {
        let results = extract_script_asset_ids_with_context("local RunAnimation = 12345678");
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].1, Some("animation"));
        assert_eq!(results[0].2, Some("RunAnimation".to_string()));
    }

    #[test]
    fn ast_hints_sound_from_variable_name() {
        let results = extract_script_asset_ids_with_context("local backgroundMusic = 12345678");
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].1, Some("sound"));
        assert_eq!(results[0].2, Some("backgroundMusic".to_string()));
    }

    #[test]
    fn ast_hints_from_multi_line_table() {
        let source = r#"
        local PlayerAnimations = {
            Idle = 12345678,
            Run = 87654321,
            -- Even nested tables work
            Actions = {
                Jump = 99999999
            }
        }
        "#;
        let results = extract_table_block_ids_with_context(source);
        assert_eq!(results.len(), 3);
        assert_eq!(results[0].1, Some("animation"));
        assert_eq!(results[0].2, Some("Idle".to_string()));
        assert_eq!(results[1].1, Some("animation"));
        assert_eq!(results[2].1, Some("animation"));
        assert!(results.iter().any(|(id, _, _)| id == "12345678"));
        assert!(results.iter().any(|(id, _, _)| id == "87654321"));
        assert!(results.iter().any(|(id, _, _)| id == "99999999"));
    }

    #[test]
    fn runtime_load_detects_loadasset() {
        let refs = extract_runtime_load_ids(
            "local obj = InsertService:LoadAsset(12345678)\nrequire(87654321)",
        );
        assert_eq!(refs.len(), 2);
        assert_eq!(refs[0].call_type, "LoadAsset");
        assert_eq!(refs[1].call_type, "Require");
    }

    #[test]
    fn keyframe_sequence_warning_detected() {
        let records = vec![StudioRecord {
            token: "5".into(),
            class_name: "KeyframeSequence".into(),
            name: "Run".into(),
            full_name: "Workspace.Character.Animate.run.RunAnim".into(),
            property: "KeyframeSequence".into(),
            value: "Workspace.Character.Animate.run.RunAnim".into(),
        }];
        let (_, _, _, _, script_refs) = analyze_records(&records);
        assert_eq!(count_keyframe_warnings(&script_refs), 1);
        assert_eq!(script_refs.assets[0]["kind"], "UnuploadedAnimation");
    }

    #[test]
    fn set_property_replacement_does_not_corrupt_longer_ids() {
        let records = vec![StudioRecord {
            token: "10".into(),
            class_name: "Sound".into(),
            name: "MySound".into(),
            full_name: "Workspace.MySound".into(),
            property: "SoundId".into(),
            value: "rbxassetid://12345".into(),
        }];
        let patches = plan_patches(&records, &[json!({"originalId": "12345", "newId": "99999"})]);
        assert_eq!(patches.len(), 1);
        assert_eq!(patches[0]["value"], "rbxassetid://99999");
    }

    #[test]
    fn script_rewrite_does_not_replace_short_numbers() {
        let mappings = HashMap::from([("1234", "9999")]);
        let source = "local LEVEL_CAP = 1234\nlocal score = 9999999";
        let rewritten = replace_script_asset_ids(source, &mappings);

        assert_eq!(rewritten.into_owned(), source);
    }

    #[test]
    fn attribute_replacement_does_not_corrupt_longer_ids() {
        let records = vec![StudioRecord {
            token: "11".into(),
            class_name: "Part".into(),
            name: "Part".into(),
            full_name: "Workspace.Part".into(),
            property: "__Attribute__:SoundAsset".into(),
            value: "12345".into(),
        }];
        let patches = plan_patches(&records, &[json!({"originalId": "12345", "newId": "67890"})]);
        assert_eq!(patches.len(), 1);

        assert_eq!(patches[0]["value"], 67890u64);
    }

    #[test]
    fn targeted_replacement_only_replaces_matching_path() {
        let records = vec![
            StudioRecord {
                token: "1".into(),
                class_name: "Sound".into(),
                name: "SoundA".into(),
                full_name: "Workspace.ModelA.SoundA".into(),
                property: "SoundId".into(),
                value: "rbxassetid://12345".into(),
            },
            StudioRecord {
                token: "2".into(),
                class_name: "Sound".into(),
                name: "SoundB".into(),
                full_name: "Workspace.ModelB.SoundB".into(),
                property: "SoundId".into(),
                value: "rbxassetid://12345".into(),
            },
        ];
        let mappings = vec![json!({
            "originalId": "12345",
            "newId": "99999",
            "targetPaths": ["Workspace.ModelA.SoundA"]
        })];
        let patches = plan_patches(&records, &mappings);
        assert_eq!(patches.len(), 1);
        assert_eq!(patches[0]["token"], "1");
        assert_eq!(patches[0]["fullName"], "Workspace.ModelA.SoundA");
        assert_eq!(patches[0]["value"], "rbxassetid://99999");
    }

    #[test]
    fn local_properties_keep_expected_uris_and_upload_as_asset_uris() {
        for property in [
            "TextureID",
            "TextureId",
            "Texture",
            "ColorMap",
            "ShirtTemplate",
            "PantsTemplate",
            "Image",
            "MeshId",
            "MeshContent",
        ] {
            let mut original = record(property, "rbxasset://textures/face.png");
            original.class_name = "SpecialMesh".into();
            let patches = plan_patches(
                &[original],
                &[json!({
                    "originalId": "rbxasset://textures/face.png", "newId": "987654321"
                })],
            );
            assert_eq!(patches.len(), 1, "{property}");
            assert_eq!(patches[0]["action"], "setProperty");
            assert_eq!(patches[0]["property"], property);
            assert_eq!(patches[0]["value"], "rbxassetid://987654321");
            assert_eq!(patches[0]["expectedValue"], "rbxasset://textures/face.png");
        }
    }

    #[test]
    fn local_mesh_and_texture_share_existing_meshpart_patch() {
        let mut mesh = record("MeshId", "rbxasset://models/body.mesh");
        mesh.class_name = "MeshPart".into();
        let mut texture = mesh.clone();
        texture.property = "TextureID".into();
        texture.value = "rbxasset://textures/body.png".into();
        let patches = plan_patches(
            &[mesh, texture],
            &[
                json!({"originalId": "rbxasset://models/body.mesh", "newId": "123456789"}),
                json!({"originalId": "rbxasset://textures/body.png", "newId": "987654321"}),
            ],
        );
        assert_eq!(patches.len(), 1);
        assert_eq!(patches[0]["action"], "replaceMeshPart");
        assert_eq!(patches[0]["meshId"], "123456789");
        assert_eq!(patches[0]["textureId"], "987654321");
        assert_eq!(patches[0]["expectedMeshId"], "rbxasset://models/body.mesh");
        assert_eq!(patches[0]["expectedTextureId"], "rbxasset://textures/body.png");
    }

    #[test]
    fn local_script_rewrites_preserve_content_calls_and_respect_target_paths() {
        let source = "local face = Content.fromUri('rbxasset://textures/123456789.png')\nlocal mesh = \"rbxasset://models/body.mesh\"\nlocal keep = 'rbxasset://textures/987654321.png'";
        let mut script = record("Source", source);
        script.class_name = "ModuleScript".into();
        let mappings = [
            json!({"originalId": "rbxasset://textures/123456789.png", "newId": "555666777"}),
            json!({"originalId": "rbxasset://models/body.mesh", "newId": "111222333", "targetPaths": ["Workspace.Other"]}),
            json!({"originalId": "987654321", "newId": "222333444"}),
        ];
        let patches = plan_patches(&[script], &mappings);
        assert_eq!(patches.len(), 1);
        assert_eq!(patches[0]["action"], "replaceScriptSource");
        assert_eq!(patches[0]["value"], "local face = Content.fromUri('rbxassetid://555666777')\nlocal mesh = \"rbxasset://models/body.mesh\"\nlocal keep = 'rbxasset://textures/987654321.png'");
        assert_eq!(patches[0]["expectedValue"], source);
    }

    #[test]
    fn invalid_local_replacement_id_produces_no_patch() {
        assert!(plan_patches(
            &[record("Image", "rbxasset://textures/face.png")],
            &[json!({"originalId": "rbxasset://textures/face.png", "newId": "invalid"})]
        )
        .is_empty());
    }

    // Serial reference of the original record analysis and patch planning. The
    // optimized versions must produce exactly the same stores and patches.

    fn reference_infer_category_from_line(line: &str) -> Option<&'static str> {
        let lower = line.to_lowercase();
        if lower.contains("anim") {
            return Some("animation");
        }
        if lower.contains("sound") || lower.contains("audio") || lower.contains("music") {
            return Some("sound");
        }
        if lower.contains("mesh") {
            return Some("mesh");
        }
        if lower.contains("texture") || lower.contains("image") {
            return Some("image");
        }
        None
    }

    fn reference_find_line_containing(source: &str, index: usize) -> &str {
        let bytes = source.as_bytes();
        let mut start = index;
        while start > 0 && bytes[start - 1] != b'\n' {
            start -= 1;
        }
        let mut end = index;
        while end < source.len() && bytes[end] != b'\n' && bytes[end] != b'\r' {
            end += 1;
        }
        &source[start..end]
    }

    fn reference_table_block_ids(
        source: &str,
    ) -> Vec<(String, Option<&'static str>, Option<String>)> {
        let mut results = Vec::new();
        let mut seen = HashSet::new();
        for captures in table_block_pattern().captures_iter(source) {
            let (Some(match_whole), Some(keyword_match)) = (captures.get(0), captures.get(1))
            else {
                continue;
            };
            let keyword = keyword_match.as_str().to_lowercase();
            let hint = if keyword.contains("anim") {
                Some("animation")
            } else if keyword.contains("sound")
                || keyword.contains("audio")
                || keyword.contains("music")
            {
                Some("sound")
            } else if keyword.contains("mesh") {
                Some("mesh")
            } else if keyword.contains("texture") || keyword.contains("image") {
                Some("image")
            } else {
                None
            };
            let mut depth = 1;
            let mut block_end = match_whole.end();
            let bytes = source.as_bytes();
            let max_scan = block_end + 20_000;
            let mut in_string = false;
            let mut string_char = 0;
            let mut escape = false;
            while block_end < bytes.len() && depth > 0 && block_end < max_scan {
                let ch = bytes[block_end];
                if in_string {
                    if escape {
                        escape = false;
                    } else if ch == b'\\' {
                        escape = true;
                    } else if ch == string_char {
                        in_string = false;
                    }
                } else if ch == b'"' || ch == b'\'' || ch == b'`' {
                    in_string = true;
                    string_char = ch;
                } else if ch == b'{' {
                    depth += 1;
                } else if ch == b'}' {
                    depth -= 1;
                }
                block_end += 1;
            }
            if depth == 0 && source.is_char_boundary(block_end - 1) {
                let block_text = &source[match_whole.end()..block_end - 1];
                for id_cap in loose_num_re().captures_iter(block_text) {
                    let (Some(full_match), Some(asset_id)) = (id_cap.get(0), id_cap.get(1)) else {
                        continue;
                    };
                    if !is_blocked_asset_id(asset_id.as_str())
                        && seen.insert(asset_id.as_str().to_string())
                    {
                        let line = reference_find_line_containing(
                            source,
                            match_whole.end() + full_match.start(),
                        );
                        results.push((
                            asset_id.as_str().to_string(),
                            hint,
                            extract_variable_name(line),
                        ));
                    }
                }
            }
        }
        results
    }

    fn reference_script_ids_with_context(
        source: &str,
    ) -> Vec<(String, Option<&'static str>, Option<String>)> {
        let mut seen: HashSet<String> = HashSet::new();
        let mut results = Vec::new();
        for captures in script_ref_pattern().captures_iter(source) {
            let Some(mat) = captures.get(1) else {
                continue;
            };
            let asset_id = mat.as_str();
            if is_blocked_asset_id(asset_id) {
                continue;
            }
            let start = mat.start();
            let line = reference_find_line_containing(source, start);
            let mut hint = reference_infer_category_from_line(line);
            let var_name = extract_variable_name(line);
            if hint.is_none() {
                let mut context_start = start.saturating_sub(160);
                while context_start > 0 && !source.is_char_boundary(context_start) {
                    context_start -= 1;
                }
                let mut context_end = (start + 160).min(source.len());
                while context_end < source.len() && !source.is_char_boundary(context_end) {
                    context_end += 1;
                }
                hint = reference_infer_category_from_line(&source[context_start..context_end]);
            }
            if seen.insert(asset_id.to_string()) {
                results.push((asset_id.to_string(), hint, var_name));
            }
        }
        results
    }

    fn reference_has_explicit_asset_reference(source: &str, asset_id: &str) -> bool {
        source.contains(&format!("rbxassetid://{asset_id}"))
            || source.contains(&format!("rbxasset://{asset_id}"))
            || source.contains(&format!("id={asset_id}"))
            || source.contains(&format!("roblox.com/asset/?id={asset_id}"))
            || source.contains(&format!("roblox.com/library/{asset_id}"))
            || source.contains(&format!("create.roblox.com/marketplace/asset/{asset_id}"))
    }

    /// Always attempts the Luau parse, without the digit and syntax prefilters.
    fn reference_extract_script_asset_ids(source: &str) -> Vec<String> {
        struct Collector {
            ids: UniqueIds,
        }

        impl full_moon::visitors::Visitor for Collector {
            fn visit_string_literal(&mut self, token: &full_moon::tokenizer::Token) {
                let text = token.to_string();
                for captures in script_ref_pattern().captures_iter(&text) {
                    if let Some(asset_id) = captures.get(1) {
                        if !is_blocked_asset_id(asset_id.as_str()) {
                            self.ids.insert(asset_id.as_str());
                        }
                    }
                }
            }

            fn visit_number(&mut self, token: &full_moon::tokenizer::Token) {
                let text = token.to_string();
                if text.len() >= 7
                    && text.chars().all(|c| c.is_ascii_digit())
                    && !is_repeating_digits(&text)
                    && !is_blocked_asset_id(&text)
                {
                    self.ids.insert(&text);
                }
            }
        }

        if let Ok(ast) = full_moon::parse(source) {
            let mut collector = Collector { ids: UniqueIds::default() };
            full_moon::visitors::Visitor::visit_ast(&mut collector, &ast);
            return collector.ids.ids;
        }
        let mut ids = UniqueIds::default();
        for captures in script_ref_pattern().captures_iter(source) {
            if let Some(asset_id) = captures.get(1) {
                if !is_blocked_asset_id(asset_id.as_str()) {
                    ids.insert(asset_id.as_str());
                }
            }
        }
        ids.ids
    }

    fn reference_store(category: &str) -> Option<usize> {
        match category {
            "animation" => Some(0),
            "sound" => Some(1),
            "image" => Some(2),
            "mesh" => Some(3),
            _ => None,
        }
    }

    fn reference_group(
        stores: &mut [Vec<Value>; 5],
        indices: &mut HashMap<(&'static str, String, String), usize>,
        category: &'static str,
        record: &StudioRecord,
        asset_id: &str,
        name: String,
        hint: &str,
    ) {
        let Some(store) = reference_store(category) else {
            return;
        };
        match indices.entry((category, record.token.clone(), asset_id.to_string())) {
            Entry::Vacant(slot) => {
                slot.insert(stores[store].len());
                stores[store].push(json!({
                    "kind": record.class_name,
                    "name": name,
                    "fullName": record.full_name,
                    "property": record.property,
                    "assetId": asset_id,
                    "instanceCount": 1,
                    "sourceHint": hint
                }));
            }
            Entry::Occupied(slot) => {
                if let Some(existing) = stores[store].get_mut(*slot.get()) {
                    existing["instanceCount"] =
                        json!(existing["instanceCount"].as_u64().unwrap_or(1) + 1);
                }
            }
        }
    }

    fn reference_script_ref(kind: &str, record: &StudioRecord, asset_id: &str) -> Value {
        json!({
            "kind": kind,
            "script": record.full_name,
            "scriptType": record.class_name,
            "assetId": asset_id,
            "rawUrl": format!("rbxassetid://{asset_id}"),
            "resolvedType": "unknown"
        })
    }

    fn reference_analyze(records: &[StudioRecord]) -> [Vec<Value>; 5] {
        let mut stores: [Vec<Value>; 5] = Default::default();
        let mut seen: HashSet<(String, String, String)> = HashSet::new();
        let mut seen_instance_tokens: HashSet<(String, String, String)> = HashSet::new();
        let mut indices: HashMap<(&'static str, String, String), usize> = HashMap::new();
        for record in records
            .iter()
            .filter(|record| record.property != "__Attribute__:TrapSpooferClipAssetId")
        {
            if record.property == "KeyframeSequence" {
                if seen.insert(("kf".into(), record.token.clone(), record.full_name.clone())) {
                    stores[4].push(json!({
                        "kind": "UnuploadedAnimation",
                        "script": record.full_name,
                        "scriptType": record.class_name,
                        "assetId": null,
                        "rawUrl": null,
                        "resolvedType": "unuploaded",
                        "warning": "This animation has not been uploaded to Roblox yet and cannot be spoofed."
                    }));
                }
                continue;
            }
            let is_script =
                matches!(record.class_name.as_str(), "Script" | "LocalScript" | "ModuleScript")
                    && record.property == "Source";
            let is_blob =
                matches!(record.property.as_str(), "__Tags__" | "__Emotes__" | "__Accessories__");
            if is_script || is_blob {
                if is_script {
                    for load in extract_runtime_load_ids(&record.value) {
                        if seen.insert((
                            "runtime".to_string(),
                            record.token.clone(),
                            load.asset_id.clone(),
                        )) {
                            stores[4].push(json!({
                                "kind": "RuntimeLoad",
                                "script": record.full_name,
                                "scriptType": record.class_name,
                                "assetId": load.asset_id,
                                "rawUrl": format!("rbxassetid://{}", load.asset_id),
                                "resolvedType": "unknown",
                                "callType": load.call_type
                            }));
                        }
                    }
                }
                let all_extracted: Vec<(String, Option<&'static str>, Option<String>)> =
                    if is_script {
                        let mut table = reference_table_block_ids(&record.value);
                        let mut block_seen: HashSet<String> =
                            table.iter().map(|(id, _, _)| id.clone()).collect();
                        for (id, hint, var_name) in reference_script_ids_with_context(&record.value)
                        {
                            if block_seen.insert(id.clone()) {
                                table.push((id, hint, var_name));
                            }
                        }
                        table
                    } else {
                        let hint = match record.property.as_str() {
                            "__Emotes__" => Some("animation"),
                            "__Accessories__" => Some("mesh"),
                            _ => None,
                        };
                        reference_extract_script_asset_ids(&record.value)
                            .into_iter()
                            .map(|id| (id, hint, None))
                            .collect()
                    };
                for (asset_id, hint, var_name) in all_extracted {
                    if let Some(category @ ("animation" | "sound" | "image" | "mesh")) = hint {
                        let name = var_name.unwrap_or_else(|| record.name.clone());
                        reference_group(
                            &mut stores,
                            &mut indices,
                            category,
                            record,
                            &asset_id,
                            name,
                            category,
                        );
                        continue;
                    }
                    if reference_has_explicit_asset_reference(&record.value, &asset_id)
                        && seen.insert((
                            "script".to_string(),
                            record.token.clone(),
                            asset_id.clone(),
                        ))
                    {
                        stores[4].push(reference_script_ref("ScriptReference", record, &asset_id));
                    }
                }
                continue;
            }

            if !record.value.is_empty() && record.property != "Source" {
                for asset_id in extract_rich_text_asset_ids(&record.value) {
                    if seen.insert(("richtext".to_string(), record.token.clone(), asset_id.clone()))
                    {
                        stores[2].push(json!({
                            "kind": record.class_name,
                            "name": record.name.clone(),
                            "fullName": record.full_name,
                            "property": record.property,
                            "assetId": asset_id,
                            "instanceCount": 1,
                            "sourceHint": "richtext"
                        }));
                    }
                }
                for asset_id in reference_extract_script_asset_ids(&record.value) {
                    if let Some(category) = infer_category_from_property(&record.property) {
                        reference_group(
                            &mut stores,
                            &mut indices,
                            category,
                            record,
                            &asset_id,
                            record.name.clone(),
                            "embedded",
                        );
                    }
                }
            }

            if record.value.len() >= 20 && record.property != "Source" {
                for asset_id in deep_scan_string(&record.value) {
                    let category = infer_category_from_property(&record.property)
                        .or_else(|| {
                            record
                                .property
                                .strip_prefix("__Attribute__:")
                                .map(infer_category_from_attribute_name)
                        })
                        .filter(|category| *category != "unknown");
                    if let Some(category) = category {
                        reference_group(
                            &mut stores,
                            &mut indices,
                            category,
                            record,
                            &asset_id,
                            record.name.clone(),
                            "deepscan",
                        );
                        continue;
                    }
                    if seen.insert(("deepscan".to_string(), record.token.clone(), asset_id.clone()))
                    {
                        stores[4].push(reference_script_ref("DeepScan", record, &asset_id));
                    }
                }
            }

            let Some(asset_id) = normalize_asset_id(&record.value) else {
                continue;
            };
            let category = if let Some(attribute) = record.property.strip_prefix("__Attribute__:") {
                infer_category_from_attribute_name(attribute)
            } else if record.property == "Value" {
                let lower = record.name.to_lowercase();
                if lower.contains("anim") {
                    "animation"
                } else if lower.contains("sound")
                    || lower.contains("audio")
                    || lower.contains("music")
                {
                    "sound"
                } else if lower.contains("mesh") {
                    "mesh"
                } else if lower.contains("image")
                    || lower.contains("texture")
                    || lower.contains("video")
                {
                    "image"
                } else {
                    "unknown"
                }
            } else {
                infer_category_from_property(&record.property).unwrap_or("unknown")
            };
            if category == "unknown" {
                if reference_has_explicit_asset_reference(&record.value, asset_id)
                    && seen.insert((
                        "script".to_string(),
                        record.token.clone(),
                        asset_id.to_string(),
                    ))
                {
                    stores[4].push(reference_script_ref("ScriptReference", record, asset_id));
                }
                continue;
            }
            let Some(store) = reference_store(category) else {
                continue;
            };
            if !seen.insert((category.to_string(), record.token.clone(), asset_id.to_string())) {
                if let Some(last) =
                    stores[store].iter_mut().find(|asset| asset["assetId"] == asset_id)
                {
                    if seen_instance_tokens.insert((
                        category.to_string(),
                        asset_id.to_string(),
                        record.token.clone(),
                    )) {
                        last["instanceCount"] =
                            json!(last["instanceCount"].as_u64().unwrap_or(1) + 1);
                    }
                }
                continue;
            }
            seen_instance_tokens.insert((
                category.to_string(),
                asset_id.to_string(),
                record.token.clone(),
            ));
            stores[store].push(json!({
                "kind": record.class_name,
                "name": record.name.clone(),
                "fullName": record.full_name,
                "property": record.property,
                "assetId": asset_id,
                "instanceCount": 1
            }));
        }
        stores
    }

    fn studio_record(
        token: &str,
        class_name: &str,
        name: &str,
        property: &str,
        value: &str,
    ) -> StudioRecord {
        StudioRecord {
            token: token.into(),
            class_name: class_name.into(),
            name: name.into(),
            full_name: format!("Workspace.{name}"),
            property: property.into(),
            value: value.into(),
        }
    }

    fn analysis_fixture() -> Vec<StudioRecord> {
        use base64::Engine as _;
        let filler = format!("-- {}\n", "x".repeat(200));
        let main_script = format!(
            "local Animations = {{\n    Idle = \"rbxassetid://1000001\",\n    Run = 1000002,\n    Nested = {{ Jump = 1000003 }}\n}}\nlocal backgroundMusic = 2000001\nlocal SOUND_ID = 2000001\npart.TextureId = \"rbxassetid://4000001\"\nlocal obj = InsertService:LoadAsset(6000001)\nrequire(6000002)\nrequire(6000002)\nlocal again = 1000002\nlocal a = 1000004; local b = 1000005; local walkAnim = 1000006\nlocal meshes = {{ Body = 'rbxassetid://3000001' }}\r local tail = 3000002\n{filler}{filler}local thing = \"rbxassetid://5000001\"\n{filler}{filler}local plain = 5000002\n{filler}{filler}local url = \"https://www.roblox.com/asset/?id=5000003\"\nlocal store = DataStoreService:GetDataStore(\"7000001\")\n"
        );
        let other_script = format!(
            "local walkAnimation = 1000001\nlocal ui = {{ image = 'rbxassetid://4000002' }}\n{filler}{filler}local lib = 'roblox.com/library/5000004'\n"
        );
        let config = json!({
            "walk": 9_500_001,
            "nested": json!({"x": "rbxassetid://9500002", "pad": "a".repeat(60)}).to_string()
        })
        .to_string();
        let blob = B64.encode(r#"{"anim": 9700001, "pad": "abcdefghij"}"#);
        vec![
            studio_record("a", "Animation", "Wave", "AnimationId", "rbxassetid://1000001"),
            studio_record("a", "Animation", "Wave", "AnimationContent", "rbxassetid://1000001"),
            studio_record("b", "Animation", "Wave2", "AnimationId", "rbxassetid://1000001"),
            studio_record("s1", "Script", "Main", "Source", &main_script),
            studio_record("s1", "Script", "Main", "Source", &main_script),
            studio_record("s2", "LocalScript", "Client", "Source", &other_script),
            studio_record("s3", "ModuleScript", "Empty", "Source", "return { level = 12 }"),
            studio_record("k", "KeyframeSequence", "Run", "KeyframeSequence", "Workspace.Run"),
            studio_record("k", "KeyframeSequence", "Run", "KeyframeSequence", "Workspace.Run"),
            studio_record("k2", "KeyframeSequence", "Walk", "KeyframeSequence", "Workspace.Walk"),
            studio_record(
                "p",
                "Part",
                "Door",
                "__Attribute__:RunAnimationId",
                "rbxassetid://9400001",
            ),
            studio_record("p", "Part", "Door", "__Attribute__:Config", &config),
            studio_record(
                "p",
                "Part",
                "Door",
                "__Attribute__:SoundData",
                "[9600001, 9600002, 9600003]",
            ),
            studio_record("p", "Part", "Door", "__Attribute__:Blob", &blob),
            studio_record(
                "p",
                "Part",
                "Door",
                "__Attribute__:TrapSpooferClipAssetId",
                "rbxassetid://9990001",
            ),
            studio_record(
                "t",
                "TextLabel",
                "Label",
                "Text",
                r#"Hi <image="rbxassetid://9300001"/> and <image=9300001> and <IMAGE = 9300002 />"#,
            ),
            studio_record("v", "StringValue", "MusicId", "Value", "rbxassetid://9800001"),
            studio_record("v", "StringValue", "MusicId", "Value", "rbxassetid://9800001"),
            studio_record("v2", "StringValue", "MusicId", "Value", "rbxassetid://9800001"),
            studio_record(
                "v3",
                "StringValue",
                "Notes",
                "Value",
                "build 9800002 rbxassetid://9800003",
            ),
            studio_record("f", "Folder", "Holder", "Source", "rbxassetid://9900001"),
            studio_record(
                "n",
                "Model",
                "http://www.roblox.com/asset/?id=9910001",
                "Name",
                "http://www.roblox.com/asset/?id=9910001",
            ),
            studio_record("m", "MeshPart", "Rock", "MeshId", "rbxassetid://9920001"),
            studio_record("m", "MeshPart", "Rock", "TextureID", "rbxassetid://9920002"),
            studio_record("m", "MeshPart", "Rock", "MeshContent", "rbxassetid://9920001"),
            studio_record(
                "e",
                "Animation",
                "Emote",
                "AnimationId",
                "local wave = 9930001 local run = \"rbxassetid://9930002\"",
            ),
            studio_record(
                "u",
                "Sound",
                "Wide",
                "SoundId",
                "rbxassetid://\u{ff11}\u{ff12}\u{ff13}\u{ff14}\u{ff15}\u{ff16}\u{ff17}",
            ),
            studio_record(
                "h",
                "HumanoidDescription",
                "Desc",
                "__Tags__",
                r#"["rbxassetid://8000001","8000002 rbxassetid://8000003"]"#,
            ),
            studio_record(
                "h",
                "HumanoidDescription",
                "Desc",
                "__Emotes__",
                r#"{"Wave":[9000001],"Dance":["rbxassetid://9000002"]}"#,
            ),
            studio_record(
                "h",
                "HumanoidDescription",
                "Desc",
                "__Accessories__",
                "local hat = 9100001 local hair = 9100002",
            ),
            studio_record("d", "Decal", "Logo", "Texture", "rbxassetid://1111111"),
            studio_record("z", "Part", "Plain", "Name", "Part"),
        ]
    }

    #[test]
    fn parallel_analysis_matches_serial_reference() {
        let base = analysis_fixture();
        let mut records = Vec::new();
        for copy in 0..40 {
            for record in &base {
                let mut record = record.clone();
                record.token = format!("{}-{}", record.token, copy % 3);
                records.push(record);
            }
        }
        let expected = reference_analyze(&records);
        let (animations, sounds, images, meshes, script_refs) = analyze_records(&records);
        for (store, actual) in
            [animations, sounds, images, meshes, script_refs].into_iter().enumerate()
        {
            assert!(actual.complete && !actual.scanning, "store {store}");
            assert_eq!(actual.assets, expected[store], "store {store}");
        }
        assert!(expected.iter().all(|store| !store.is_empty()), "fixture covers every store");
        assert!(
            expected[0].iter().any(|asset| asset["instanceCount"].as_u64() > Some(1)),
            "fixture exercises repeated grouped ids"
        );
    }

    #[test]
    fn prefilters_only_skip_work_that_finds_nothing() {
        let inputs = [
            "rbxassetid://1234567",
            "http://www.roblox.com/asset/?id=1234567&v=2",
            "rbxasset://textures/face1234567.png",
            "local://1234567",
            "1234567890",
            "  9876543",
            "[\"rbxassetid://1234567\", 7654321]",
            "{\"id\": 1234567}",
            "'rbxassetid://1234567'",
            "\"rbxassetid://1234567\"",
            "local animationId = 1234567",
            "local sound = \"rbxassetid://7654321\"\nlocal n = 2345678",
            "return { walk = 1234567, run = 'rbxassetid://7654321' }",
            "-- 1234567\nlocal x = 1",
            "short 123456 numbers only",
            "anim_id = \u{ff11}\u{ff12}\u{ff13}\u{ff14}\u{ff15}\u{ff16}\u{ff17}",
            "",
        ];
        for input in inputs {
            assert_eq!(
                extract_script_asset_ids(input),
                reference_extract_script_asset_ids(input),
                "{input:?}"
            );
            if cannot_parse_as_luau(input) {
                assert!(full_moon::parse(input).is_err(), "{input:?} must not parse");
            }
            if !may_contain_digit_run(input, 7) {
                assert!(reference_extract_script_asset_ids(input).is_empty(), "{input:?}");
                assert!(reference_script_ids_with_context(input).is_empty(), "{input:?}");
                assert!(reference_table_block_ids(input).is_empty(), "{input:?}");
                assert!(extract_runtime_load_ids(input).is_empty(), "{input:?}");
            }
            assert!(
                may_be_json(input) || serde_json::from_str::<Value>(input).is_err(),
                "{input:?}"
            );
        }
        assert!(cannot_parse_as_luau("rbxassetid://1234567"));
        assert!(cannot_parse_as_luau("1234567"));
        assert!(!cannot_parse_as_luau("local x = 1234567"));
        assert!(!may_contain_digit_run("abc 123456 def", 7));
        assert!(may_contain_digit_run("abc \u{ff11}\u{ff12}\u{ff13}\u{ff14}", 7));
    }

    #[test]
    fn keyword_categories_match_unicode_lowercasing() {
        for line in [
            "local RunAnimation = 1",
            "SOUND",
            "AuDiO",
            "MuSiC",
            "MESH",
            "Texture",
            "IMAGE",
            "nothing here",
            "\u{212a}",
            "\u{130}mage",
            "an\u{130}m",
            "animesh",
            "meshanim",
            "sound and mesh",
            "\u{c0}NIM",
            "texture and audio",
        ] {
            assert_eq!(
                infer_category_from_line(line),
                reference_infer_category_from_line(line),
                "{line:?}"
            );
        }
    }

    #[test]
    fn line_context_and_explicit_references_match_reference_scans() {
        let sources = [
            "local walkAnim = 1234567; local soundId = 7654321; local plain = 2345678",
            "a = 1234567\rlocal music = 7654321\nlocal x = 'id=2345678'",
            "local t = { anim = 'rbxassetid://1234567', other = 7654321 }",
            "local url = \"https://www.roblox.com/asset/?id=1234567\"\nlocal lib = 'roblox.com/library/7654321'",
            "local m = 'create.roblox.com/marketplace/asset/2345678' -- rbxasset://3456789",
        ];
        for source in sources {
            assert_eq!(
                extract_script_asset_ids_with_context(source),
                reference_script_ids_with_context(source),
                "{source:?}"
            );
            assert_eq!(
                extract_table_block_ids_with_context(source),
                reference_table_block_ids(source),
                "{source:?}"
            );
            let tails = explicit_reference_tails(source);
            for id in ["1234567", "7654321", "2345678", "3456789", "123456", "9999999"] {
                let expected = reference_has_explicit_asset_reference(source, id);
                assert_eq!(has_explicit_asset_reference(source, id), expected, "{source:?} {id}");
                assert_eq!(tails.iter().any(|tail| tail.starts_with(id)), expected, "{source:?}");
            }
        }
    }

    #[test]
    fn replacer_matches_closure_replacement() {
        let mappings = HashMap::from([("1234567", "7654321"), ("2345678", "8765432")]);
        for source in [
            "local a = 1234567\nlocal b = \"rbxassetid://2345678\"\nlocal c = 3456789",
            "nothing to see",
            "local c = 3456789",
            "anim_id = 1234567, sound = 2345678",
        ] {
            let expected =
                script_rewrite_pattern().replace_all(source, |captures: &Captures<'_>| {
                    let prefix = captures.get(1).map_or("", |item| item.as_str());
                    let asset_id = captures.get(2).map_or("", |item| item.as_str());
                    mappings.get(asset_id).map_or_else(
                        || captures[0].to_string(),
                        |new_id| format!("{prefix}{new_id}"),
                    )
                });
            let actual = replace_numeric_script_asset_ids(source, &mappings);
            assert_eq!(actual, expected, "{source:?}");
            assert_eq!(
                matches!(actual, Cow::Owned(_)),
                matches!(expected, Cow::Owned(_)),
                "{source:?}"
            );
        }
    }

    fn reference_path_matches_target(target: &str, record_full_name: &str) -> bool {
        let target_text = target.trim();
        let record_text = record_full_name.trim();
        if target_text == record_text {
            return true;
        }
        let dotted_target = target_text.replace('/', ".");
        let dotted_record = record_text.replace('/', ".");
        if dotted_target == dotted_record {
            return true;
        }
        let bare_target = dotted_target.trim_start_matches("game.");
        let bare_record = dotted_record.trim_start_matches("game.");
        if bare_target == bare_record {
            return true;
        }
        !bare_target.is_empty()
            && !bare_record.is_empty()
            && (bare_target.ends_with(bare_record) || bare_record.ends_with(bare_target))
    }

    fn reference_plan(records: &[StudioRecord], mappings: &[Value]) -> Vec<Value> {
        let mapping_map: HashMap<&str, &str> = mappings
            .iter()
            .filter_map(|mapping| {
                Some((mapping.get("originalId")?.as_str()?, mapping.get("newId")?.as_str()?))
            })
            .collect();
        let mapping_targets: HashMap<&str, Vec<&str>> = mappings
            .iter()
            .filter_map(|mapping| {
                let original = mapping.get("originalId")?.as_str()?;
                let targets = mapping
                    .get("targetPaths")
                    .and_then(Value::as_array)
                    .map(|paths| paths.iter().filter_map(Value::as_str).collect::<Vec<_>>())
                    .unwrap_or_default();
                Some((original, targets))
            })
            .collect();
        let is_path_allowed = |asset_id: &str, full_name: &str| match mapping_targets.get(asset_id)
        {
            Some(targets) if !targets.is_empty() => {
                targets.iter().any(|target| reference_path_matches_target(target, full_name))
            }
            _ => true,
        };
        let bounded_re_cache: HashMap<&str, Regex> = mapping_map
            .keys()
            .filter_map(|id| {
                Regex::new(&format!(r"(?<![0-9]){}(?![0-9])", regex::escape(id)))
                    .ok()
                    .map(|re| (*id, re))
            })
            .collect();
        let mut patches = Vec::new();
        let mut mesh_patches: HashMap<String, Value> = HashMap::new();
        for record in records
            .iter()
            .filter(|record| record.property != "__Attribute__:TrapSpooferClipAssetId")
        {
            let action = match record.property.as_str() {
                "Source" => Some("replaceScriptSource"),
                "__Tags__" => Some("replaceTags"),
                "__Emotes__" => Some("replaceEmotes"),
                "__Accessories__" => Some("replaceAccessories"),
                _ => None,
            };
            if let Some(action) = action {
                let filtered: HashMap<&str, &str> = mapping_map
                    .iter()
                    .filter(|(original, _)| is_path_allowed(original, &record.full_name))
                    .map(|(original, new_id)| (*original, *new_id))
                    .collect();
                if filtered.is_empty() {
                    continue;
                }
                if let Cow::Owned(rewritten) = replace_script_asset_ids(&record.value, &filtered) {
                    let mut patch = json!({
                        "action": action,
                        "token": record.token,
                        "fullName": record.full_name,
                        "value": rewritten
                    });
                    if record.property == "Source"
                        && super::super::local_references::local_uri_pattern()
                            .find_iter(&record.value)
                            .any(|uri| filtered.contains_key(uri.as_str()))
                    {
                        patch["expectedValue"] = json!(record.value);
                    }
                    patches.push(patch);
                }
                continue;
            }
            let is_local = super::super::local_references::is_local_asset_uri(&record.value);
            let Some(asset_id) = (if is_local {
                Some(record.value.as_str())
            } else {
                normalize_asset_id(&record.value)
            }) else {
                continue;
            };
            let Some(new_id) = mapping_map.get(&asset_id) else {
                continue;
            };
            if !is_path_allowed(asset_id, &record.full_name) {
                continue;
            }
            let local_value = if is_local {
                let Some(id) = normalize_asset_id(new_id) else {
                    continue;
                };
                Some(format!("rbxassetid://{id}"))
            } else {
                None
            };
            if record.class_name == "MeshPart"
                && matches!(
                    record.property.as_str(),
                    "MeshId" | "MeshContent" | "TextureID" | "TextureId"
                )
            {
                let patch = mesh_patches.entry(record.token.clone()).or_insert_with(|| {
                    json!({
                        "action": "replaceMeshPart",
                        "token": record.token,
                        "fullName": record.full_name
                    })
                });
                let is_texture = matches!(record.property.as_str(), "TextureID" | "TextureId");
                patch[if is_texture { "textureId" } else { "meshId" }] =
                    Value::String((*new_id).to_string());
                if is_local {
                    patch[if is_texture { "expectedTextureId" } else { "expectedMeshId" }] =
                        json!(record.value);
                }
                continue;
            }
            let replaced = local_value.unwrap_or_else(|| {
                bounded_re_cache.get(asset_id).map_or_else(
                    || record.value.replace(asset_id, new_id),
                    |re| re.replace_all(&record.value, *new_id).into_owned(),
                )
            });
            let mut patch = if let Some(attribute) = record.property.strip_prefix("__Attribute__:")
            {
                let value = if replaced.chars().all(|c| c.is_ascii_digit()) {
                    Value::Number(replaced.parse::<u64>().unwrap_or(0).into())
                } else {
                    Value::String(replaced)
                };
                json!({
                    "action": "replaceAttribute",
                    "token": record.token,
                    "fullName": record.full_name,
                    "property": attribute,
                    "value": value
                })
            } else {
                json!({
                    "action": "setProperty",
                    "token": record.token,
                    "fullName": record.full_name,
                    "property": record.property,
                    "value": replaced
                })
            };
            if is_local {
                patch["expectedValue"] = json!(record.value);
            }
            patches.push(patch);
        }
        patches.extend(mesh_patches.into_values());
        patches.truncate(100_000);
        patches
    }

    fn assert_same_plan(records: &[StudioRecord], mappings: &[Value]) {
        let actual = plan_patches(records, mappings);
        let expected = reference_plan(records, mappings);
        let in_order = |patches: &[Value]| -> Vec<Value> {
            patches.iter().filter(|patch| patch["action"] != "replaceMeshPart").cloned().collect()
        };
        assert_eq!(in_order(&actual), in_order(&expected));
        let as_set = |patches: &[Value]| -> Vec<String> {
            let mut serialized: Vec<String> = patches.iter().map(Value::to_string).collect();
            serialized.sort_unstable();
            serialized
        };
        assert_eq!(as_set(&actual), as_set(&expected));
    }

    #[test]
    fn plan_matches_reference_with_target_paths_and_local_uris() {
        let mut records = analysis_fixture();
        records.extend([
            studio_record(
                "s4",
                "Script",
                "Local",
                "Source",
                "local face = 'rbxasset://textures/face.png'\nlocal id = 1000002\nlocal keep = 4000001",
            ),
            studio_record("m2", "MeshPart", "Body", "MeshId", "rbxasset://models/body.mesh"),
            studio_record("m2", "MeshPart", "Body", "TextureID", "rbxassetid://9920002"),
            studio_record("i", "ImageLabel", "Icon", "Image", "rbxasset://textures/face.png"),
            studio_record("p2", "Part", "Lever", "__Attribute__:SoundAsset", "2000001"),
            studio_record("s5", "Script", "Unmapped", "Source", "local n = 1212121"),
        ]);
        let unrestricted = vec![
            json!({"originalId": "1000001", "newId": "1999999"}),
            json!({"originalId": "1000002", "newId": "1888888", "targetPaths": ["Workspace.Main", "game/Workspace/Local"]}),
            json!({"originalId": "2000001", "newId": "2999999"}),
            json!({"originalId": "4000001", "newId": "4999999"}),
            json!({"originalId": "4000001", "targetPaths": ["Workspace.Nowhere", "Client"]}),
            json!({"originalId": "9920001", "newId": "9929999"}),
            json!({"originalId": "9920002", "newId": "9928888"}),
            json!({"originalId": "rbxasset://models/body.mesh", "newId": "9927777"}),
            json!({"originalId": "rbxasset://textures/face.png", "newId": "rbxassetid://9926666"}),
            json!({"originalId": "9800001", "newId": "9809999", "targetPaths": ["MusicId"]}),
            json!({"originalId": "8000001", "newId": "8999999"}),
            json!({"originalId": "9400001", "newId": "9499999"}),
            json!({"originalId": "9900001", "newId": "9909999"}),
        ];
        assert_same_plan(&records, &unrestricted);

        let restricted = vec![
            json!({"originalId": "1000001", "newId": "1999999", "targetPaths": ["Workspace.Main"]}),
            json!({"originalId": "2000001", "newId": "2999999", "targetPaths": ["Client"]}),
            json!({"originalId": "9920001", "newId": "9929999", "targetPaths": ["game.Workspace.Rock"]}),
        ];
        assert_same_plan(&records, &restricted);
        assert_same_plan(&records, &[]);
    }
}
