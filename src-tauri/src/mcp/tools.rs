//! Tool catalogue exposed over MCP.
//!
//! Tools are executed by the frontend (it owns profiles, credentials and the
//! scan/spoof state), so this file only describes them. Keep the names in sync
//! with `src/mcp/handlers.ts`.

use serde_json::{json, Value};

pub struct ToolDef {
    pub name: &'static str,
    pub description: &'static str,
    pub timeout_secs: u64,
    pub schema: fn() -> Value,
}

const ASSET_TYPES: [&str; 5] = ["Animation", "Sound", "Image", "Mesh", "Video"];

fn empty() -> Value {
    json!({ "type": "object", "properties": {}, "additionalProperties": false })
}

fn scan_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "studioSessionId": {"type":"string","description":"Connected Studio session from get_status; required if several windows are connected and none selected."},
            "timeoutSeconds": { "type": "integer", "minimum": 10, "maximum": 900, "description": "How long to wait for the Studio scan to finish (default 300)." }
        },
        "additionalProperties": false
    })
}

fn list_assets_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "type": { "type": "string", "enum": ASSET_TYPES, "description": "Only return assets of this type." },
            "search": { "type": "string", "description": "Case-insensitive filter on asset id, name or instance path." },
            "onlyForeign": { "type": "boolean", "description": "Only assets NOT owned by the active profile/group (the ones that need spoofing). Default true." },
            "limit": { "type": "integer", "minimum": 1, "maximum": 500, "description": "Max items (default 100)." },
            "offset": { "type": "integer", "minimum": 0 }
        },
        "additionalProperties": false
    })
}

fn spoof_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "assetIds": { "type": "array", "items": { "type": "string" }, "description": "Specific asset ids to spoof. Omit to spoof every foreign asset of the selected types from the last scan." },
            "types": { "type": "array", "items": { "type": "string", "enum": ASSET_TYPES }, "description": "Asset types to include (default: Animation and Sound)." },
            "autoPush": { "type": "boolean", "description": "Apply replacements automatically; defaults to shared UI setting." },
            "grantPermissions": grant_schema(),
            "skipOwned": { "type": "boolean", "description": "Per-call override of the shared skip-owned setting." },
            "keepNameAndDescription": { "type": "boolean", "description": "Per-call override preserving the original name and description." },
            "dry_run": { "type": "boolean", "description": "Preview counts, types, target and estimated quota without uploading or granting permissions." }
        },
        "additionalProperties": false
    })
}

fn job_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "jobId": { "type": "string", "format":"uuid", "description":"Specific job, including persisted historical jobs. Omit for current/latest." },
            "includeMappings": {"type":"boolean","description":"Include only this job's old-to-new ID mappings. Default false."},
            "summary": {"type":"boolean","description":"Only job state, counts and failures; omit assets and mappings."},
            "waitSeconds": { "type": "integer", "minimum": 0, "maximum": 600, "description": "Wait up to this many seconds for completion. A timeout returns partial progress with done:false; call again. Default 0." },
            "waitUntilDone": {"type":"boolean","description":"Block until the job finishes (up to 1 hour)."}
        },
        "additionalProperties": false
    })
}

fn replace_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "mappings": {
                "type": "object",
                "additionalProperties": { "type": "string" },
                "description": "Map of oldAssetId -> newAssetId to replace everywhere in the open Studio place. Optional with resume:true."
            },
            "batchSize": {"type":"integer","minimum":1,"maximum":500,"description":"Mappings per Studio batch. Default from settings (40)."},
            "timeoutSeconds": {"type":"integer","minimum":10,"maximum":3600,"description":"Whole-call timeout. On timeout the Studio lock is released and pendingMappings are returned."},
            "studioSessionId": {"type":"string"},
            "resume": {"type":"boolean","description":"Apply the pendingMappings left by the last failed or timed-out replace_ids."},
            "dry_run": {"type":"boolean","description":"Change nothing; report occurrences per mapping/property, affected instances, mesh swaps, batches and a time estimate."}
        },
        "additionalProperties": false
    })
}

fn profile_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "profile": { "type": "string", "description": "Profile id, display name or @username from list_profiles." },
            "groupId": { "type": ["string", "integer", "null"], "description": "Upload group id or exact name (checked against the profile's groups); omit or null to upload to the user account." }
        },
        "required": ["profile"],
        "additionalProperties": false
    })
}

fn list_profiles_schema() -> Value {
    json!({
        "type": "object",
        "properties": { "refreshGroups": { "type": "boolean", "description": "Fetch each profile's groups from Roblox instead of the cache." } },
        "additionalProperties": false
    })
}

fn import_accounts_schema() -> Value {
    json!({
        "type": "object",
        "properties": { "activateCurrent": { "type": "boolean", "description": "Also switch to the account currently signed in to Roblox Studio. Its upload group is kept if it was already active; otherwise it uploads to its user account. Without this the active profile stays selected." } },
        "additionalProperties": false
    })
}

fn history_schema() -> Value {
    json!({
        "type": "object",
        "properties": { "limit": { "type": "integer", "minimum": 1, "maximum": 50 }, "jobId":{"type":"string","format":"uuid"}, "summary":{"type":"boolean","description":"Return only job state, counts and failures."} },
        "additionalProperties": false
    })
}

fn file_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "path": { "type": "string", "description": "Absolute path to a .rbxl, .rbxlx, .rbxm or .rbxmx file." }
        },
        "required": ["path"],
        "additionalProperties": false
    })
}

fn file_write_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "path": { "type": "string", "description": "Absolute path of the source .rbxl/.rbxm file." },
            "outputPath": { "type": "string", "description": "Where to write the patched copy. Default: '<name>.spoofed.<ext>' next to the source." },
            "mappings": { "type": "object", "additionalProperties": { "type": "string" }, "description": "oldId -> newId. Default: the mappings from the last finished job." }
        },
        "required": ["path"],
        "additionalProperties": false
    })
}

fn grant_schema() -> Value {
    json!({"type":"object","properties":{
        "enabled":{"type":"boolean"},
        "subjectType":{"type":"string","enum":["Universe","Group","User"]},
        "ids":{"type":"array","items":{"type":"string","pattern":"^[1-9]\\d{0,19}$"},"maxItems":100}
    },"required":["enabled","subjectType","ids"],"additionalProperties":false})
}

fn settings_schema() -> Value {
    let mut grant = grant_schema();
    grant.as_object_mut().expect("schema").remove("required");
    json!({"type":"object","properties":{
        "grantPermissions":grant,
        "skipOwned":{"type":"boolean"},"keepNameAndDescription":{"type":"boolean"},
        "animationMode":{"type":"string","enum":["animation","clip_replace","clip_parent","clip_parent_id"]},
        "enableArchiveRecovery":{"type":"boolean"},"autoPush":{"type":"boolean"},
        "publishRateLimit":{"type":"object","description":"App-wide creation limits shared across jobs and accounts. Omitted fields retain the current setting.","properties":{
            "concurrency":{"type":"integer","minimum":1,"maximum":32,"default":8},
            "requestsPerMinute":{"type":"integer","minimum":1,"maximum":120,"default":100}
        },"additionalProperties":false},
        "permissionRateLimit":{"type":"object","properties":{
            "maxAttempts":{"type":"integer","minimum":1,"maximum":10},
            "concurrency":{"type":"integer","minimum":1,"maximum":16},
            "requestsPerSecond":{"type":"number","minimum":0.2,"maximum":20}
        },"additionalProperties":false},
        "replace":{"type":"object","properties":{
            "batchSize":{"type":"integer","minimum":1,"maximum":500},
            "timeoutSeconds":{"type":"integer","minimum":10,"maximum":3600}
        },"additionalProperties":false}
    },"additionalProperties":false})
}

fn push_schema() -> Value {
    json!({"type":"object","properties":{
        "studioSessionId":{"type":"string","description":"Target Studio. Default: the job's Studio if still connected, else the selected one."},
        "jobId":{"type":"string","format":"uuid","description":"Use this historical job's mappings instead of the last one."},
        "batchSize":{"type":"integer","minimum":1,"maximum":500},
        "timeoutSeconds":{"type":"integer","minimum":10,"maximum":3600}
    },"additionalProperties":false})
}

fn cancel_studio_schema() -> Value {
    json!({"type":"object","properties":{"studioSessionId":{"type":"string"}},"additionalProperties":false})
}

const PUBLISH_TYPES: [&str; 4] = ["Image", "Audio", "Mesh", "Animation"];

fn publish_schema() -> Value {
    json!({"type":"object","properties":{
        "files":{"type":"array","minItems":1,"maxItems":1000,"items":{"type":"object","properties":{
            "path":{"type":"string","minLength":1,"description":"Absolute local file path. Type inferred from extension: png/jpg/bmp/tga, ogg/mp3/wav/flac, fbx/obj/gltf/glb/mesh, rbxm/rbxmx (one root KeyframeSequence or CurveAnimation)."},
            "type":{"type":"string","enum":PUBLISH_TYPES,"description":"Optional; must match the file. Overrides top-level assetType."},
            "name":{"type":"string","minLength":1,"maxLength":100,"description":"Asset name; defaults to the file name."},
            "description":{"type":"string","maxLength":1000}
        },"required":["path"],"additionalProperties":false}},
        "assetType":{"type":"string","enum":PUBLISH_TYPES,"description":"Expected type for every file without its own type. Animation uploads binary .rbxm clips byte-for-byte (Loop and Priority preserved) and converts .rbxmx to verified binary."},
        "normalizeCenter":{"type":"boolean","description":"Center mesh geometry before upload. Default false; normalized meshes have a separate cache entry."},
        "bundleMeshes":{"type":"object","description":"Group uncached .mesh files into GLB Models. Omit to upload individually or pass {} for defaults. Only confirmed technical failures can trigger splitting. Moderation rejections are reported without resubmitting.","properties":{
            "maxMeshes":{"type":"integer","minimum":1,"maximum":1000,"default":25},
            "maxMB":{"type":"integer","minimum":1,"maximum":20,"default":18,"description":"Maximum bundled GLB size in MiB."}
        },"additionalProperties":false},
        "profile":{"type":"string","description":"Saved profile id, name or @username; defaults to active profile. Does not change the app's selection."},
        "groupId":{"type":["string","null"],"description":"Target group; omit for the active group (personal when profile is another profile), null for personal uploads."},
        "grantPermissions":grant_schema(),
        "studioPathMap":{"type":"object","additionalProperties":{"type":"string"},"description":"Absolute local path -> rbxasset://relative/path. Local refs from last Studio scan are inferred automatically."},
        "pushToStudio":{"type":"boolean","description":"Apply published IDs to local references in the selected Studio. Default false."},
        "studioSessionId":{"type":"string","description":"Explicit connected Studio session id from get_status."},
        "dry_run":{"type":"boolean","description":"Preview files, destination, cache hits and quota without uploading, granting permissions or changing Studio. Roblox .mesh previews include source meshVersion (e.g. \"4.01\"), axisConversion and warnings."}
    },"required":["files"],"additionalProperties":false})
}

fn folder_schema() -> Value {
    let mut schema = publish_schema();
    let properties = schema["properties"].as_object_mut().expect("schema");
    properties.remove("files");
    properties.insert(
        "dir".into(),
        json!({"type":"string","minLength":1,"description":"Absolute folder path."}),
    );
    properties.insert("recursive".into(), json!({"type":"boolean","default":false}));
    properties.insert(
        "glob".into(),
        json!({"type":"string","description":"Optional relative-path glob, e.g. **/*.png or *_Idle_R15.rbxm."}),
    );
    properties["assetType"]["description"] = json!("Only publish files of this type. Without it, .rbxm/.rbxmx files are included only when they contain an animation clip.");
    schema["required"] = json!(["dir"]);
    schema
}

fn permission_assets_schema() -> Value {
    json!({"type":"object","properties":{
        "assetIds":{"type":"array","minItems":1,"maxItems":1000,"items":{"type":"string","pattern":"^[1-9]\\d{0,19}$"}}
    },"required":["assetIds"],"additionalProperties":false})
}

fn permission_grant_schema() -> Value {
    let mut schema = permission_assets_schema();
    schema["properties"]["subjectType"] =
        json!({"type":"string","enum":["Universe","Group","User"]});
    schema["properties"]["ids"] = json!({"type":"array","minItems":1,"maxItems":100,"items":{"type":"string","pattern":"^[1-9]\\d{0,19}$"}});
    schema["properties"]["dry_run"] = json!({"type":"boolean"});
    schema["required"] = json!(["assetIds", "subjectType", "ids"]);
    schema
}

fn retry_schema() -> Value {
    json!({"type":"object","properties":{"jobId":{"type":"string","format":"uuid"}},"required":["jobId"],"additionalProperties":false})
}

fn lookup_schema() -> Value {
    json!({"type":"object","properties":{"ids":{"type":"array","minItems":1,"maxItems":1000,"items":{"type":"string","minLength":1}}},"required":["ids"],"additionalProperties":false})
}

fn access_schema() -> Value {
    let mut schema = permission_assets_schema();
    schema["properties"]["universeId"] = json!({"type":"string","pattern":"^[1-9]\\d{0,19}$"});
    schema["properties"]["groupId"] = json!({"type":"string","pattern":"^[1-9]\\d{0,19}$"});
    schema["oneOf"] = json!([{"required":["universeId"],"not":{"required":["groupId"]}},{"required":["groupId"],"not":{"required":["universeId"]}}]);
    schema
}

fn apply_mesh_schema() -> Value {
    json!({"type":"object","properties":{
        "meshId":{"type":"string","pattern":"^[1-9]\\d{0,19}$","description":"Geometry ID from get_job. To verify orientation, apply it to a clone and compare its render with the original in Studio."},
        "instancePath":{"type":"string","minLength":1,"maxLength":4096,"description":"Path to an existing MeshPart or a Model, e.g. Workspace.MyModel.Part."},
        "meshPartName":{"type":"string","minLength":1,"maxLength":100,"description":"Required when instancePath points to a Model; creates a child with this name."},
        "studioSessionId":{"type":"string"},
        "preserveSize":{"type":"boolean","description":"Keep existing Size (default true); false uses the loaded mesh dimensions. New parts use mesh dimensions."}
    },"required":["meshId","instancePath"],"additionalProperties":false})
}

fn download_schema() -> Value {
    json!({"type":"object","properties":{
        "assetIds":{"type":"array","minItems":1,"maxItems":10000,"items":{"type":"string","pattern":"^[1-9]\\d{0,19}$"}},
        "outputDir":{"type":"string","minLength":1,"description":"Absolute local output directory. Originals are stored in meshes, textures and outros."},
        "sessionId":{"type":"string","minLength":1,"description":"Explicit connected Studio session from get_status; never defaults to the selected session."},
        "overwrite":{"type":"boolean","default":false}
    },"required":["assetIds","outputDir","sessionId"],"additionalProperties":false})
}

fn scene_bundle_schema() -> Value {
    json!({"type":"object","properties":{
        "sessionId":{"type":"string","minLength":1},
        "outputDir":{"type":"string","minLength":1,"description":"Absolute local output directory; an existing manifest.json is never overwritten."},
        "rootPaths":{"type":"array","minItems":1,"maxItems":128,"items":{"type":"string","minLength":1}},
        "roots":{"type":"array","minItems":1,"maxItems":128,"items":{"type":"object","properties":{
            "id":{"type":"string","minLength":1,"description":"Instance ID from this Studio session's scan."},
            "path":{"type":"string","minLength":1},"className":{"type":"string","minLength":1},
            "ordinal":{"type":"integer","minimum":1,"description":"1-based sibling ordinal among matching name/class children."}
        },"additionalProperties":false,"oneOf":[{"required":["id"],"not":{"required":["path"]}},{"required":["path"],"not":{"required":["id"]}}]}},
        "includeLighting":{"type":"boolean","default":true},
        "includeMaterialVariants":{"type":"boolean","default":true},
        "downloadAssets":{"type":"boolean","default":true}
    },"required":["sessionId","outputDir"],"oneOf":[{"required":["rootPaths"],"not":{"required":["roots"]}},{"required":["roots"],"not":{"required":["rootPaths"]}}],"additionalProperties":false})
}

fn cancel_job_schema() -> Value {
    json!({"type":"object","properties":{"jobId":{"type":"string","format":"uuid"},"force":{"type":"boolean","description":"Abort in-flight work immediately and free the job slot. Use when get_job reports health.stalled or cancel did not finish."}},"additionalProperties":false})
}

pub const TOOLS: &[ToolDef] = &[
    ToolDef { name: "download_assets", description: "Download original authenticated Roblox asset bytes without uploads, acquisitions, permission grants or Studio changes. Requires explicit sessionId. Returns jobId immediately. get_job reports downloaded/error per asset, actual type/format, meshVersion for Roblox meshes, absolutePath, byteLength, sha256 and cacheHit. Cancelling preserves completed files.", timeout_secs: 60, schema: download_schema },
    ToolDef { name: "export_scene_bundle", description: "Capture a visual scene from an explicit Studio session in paginated read-only batches, then download unique referenced assets. Returns jobId and manifestPath. Manifest preserves instance IDs, hierarchy, transforms in studs/Roblox Y-up, materials, Lighting and effects. Ambiguous paths require roots with className/ordinal or instance id. Scripts excluded; unsupported CSG/Terrain and missing assets are explicit, never silently converted.", timeout_secs: 30, schema: scene_bundle_schema },
    ToolDef { name: "lookup_ids", description: "Look up only requested original or uploaded IDs in local job results, returning new ID, type and moderation without network uploads.", timeout_secs: 20, schema: lookup_schema },
    ToolDef { name: "check_access", description: "Check Use permissions and matching asset ownership for a universe or group. permissionGranted reports explicit Use/All grants; canUse confirms effective use from permission or ownership, otherwise null. No grants or uploads.", timeout_secs: 100, schema: access_schema },
    ToolDef { name: "recheck_moderation", description: "Recheck only tracked pending assets with GET requests. Approved/rejected assets are reused; nothing is re-uploaded. Results update local history.", timeout_secs: 100, schema: permission_assets_schema },
    ToolDef { name: "apply_mesh_to_studio", description: "Create or update a MeshPart through AssetService:CreateMeshPartAsync in the selected Edit Studio. Preserves existing identity, CFrame, Size, appearance, collision, shadows and children. Model paths require meshPartName. Save the place afterward.", timeout_secs: 110, schema: apply_mesh_schema },
    ToolDef { name: "get_settings", description: "Read publishRateLimit, automatic permissions and other persistent upload settings. Contains no credentials.", timeout_secs: 20, schema: empty },
    ToolDef { name: "update_settings", description: "Patch publishRateLimit, automatic permissions and other persistent upload settings. Omitted fields stay unchanged. Example: {grantPermissions:{enabled:true,subjectType:Group,ids:[764544807]}} (IDs must be strings).", timeout_secs: 20, schema: settings_schema },
    ToolDef { name: "publish_assets", description: "Publish local images, audio, meshes and animation clips (.rbxm/.rbxmx with one root KeyframeSequence or CurveAnimation). Detects types, keeps Loop/Priority and caches uploads by SHA-256 per profile/group. Converts Roblox .mesh v2-7 to static GLB, automatically rotating only v4.00 and v4.01 by 180° around Y. Use bundleMeshes to group .mesh files, dry_run to preview, or get_job(jobId) for moderation, assetId, imageId, meshId and meshes.", timeout_secs: 60, schema: publish_schema },
    ToolDef { name: "publish_folder", description: "Publish a folder using the same cache, jobs, permissions and Studio path replacement as publish_assets. Supports bundleMeshes, recursion, relative glob and assetType filters. Use dry_run to preview the automatic 180° Y correction for .mesh v4.00 and v4.01 only.", timeout_secs: 60, schema: folder_schema },
    ToolDef { name: "grant_permissions", description: "Grant Use permission on existing assets to Universe, Group or User IDs. Batch runs through the shared job queue; get_job returns per-asset permission status and failure reasons. dry_run performs no grants.", timeout_secs: 60, schema: permission_grant_schema },
    ToolDef { name: "get_permissions", description: "Read existing recipients and Use permissions for each asset. Partial failures are returned per asset. Uses the active profile without exposing credentials.", timeout_secs: 620, schema: permission_assets_schema },
    ToolDef { name: "retry_failed", description: "Retry technical failures and failed permission grants from a historical job. Moderation rejections are skipped. Completed local uploads are recovered from cache rather than uploaded again.", timeout_secs: 60, schema: retry_schema },
    ToolDef {
        name: "get_status",
        description: "Compact overview: active profile and upload target (user/group), selected Studio, running job and Studio busy lock with its age. summary:false adds every Studio session, game owner and last scan. Compare game owner to upload target before publishing.",
        timeout_secs: 20,
        schema: summary_schema,
    },
    ToolDef {
        name: "scan_studio",
        description: "Scan the place currently open in Roblox Studio (requires the TrapSpoofer plugin) and wait for the result. Returns counts per asset type and local rbxasset:// references (including Content URIs) with corresponding disk paths and usages.",
        timeout_secs: 900,
        schema: scan_schema,
    },
    ToolDef {
        name: "list_assets",
        description: "List assets found by the last scan (Studio or file). Each item has id, type, name, owner and whether it still needs spoofing.",
        timeout_secs: 30,
        schema: list_assets_schema,
    },
    ToolDef {
        name: "spoof_assets",
        description: "Start a spoof job: download the assets and re-upload them to the active profile/group. Returns immediately; follow progress with get_job.",
        timeout_secs: 60,
        schema: spoof_schema,
    },
    ToolDef {
        name: "get_job",
        description: "Track current or past jobs by jobId with waitSeconds<=600 or waitUntilDone. Reports IDs, cache hits, moderation (rejections include file/hash and Roblox's text), permissions (granted/failed/rate_limited/not_requested), path mappings and failures. Published .mesh files include source meshVersion, axisConversion and warnings. Use meshId for geometry and assetId for the Model. Multi-mesh GLBs return meshes with name, meshId and textureId per node. Check health.idleSeconds on live jobs. If health.stalled (5 minutes without progress), use cancel_job with force:true.",
        timeout_secs: 110,
        schema: job_schema,
    },
    ToolDef {
        name: "cancel_job",
        description: "Cancel a download, scene bundle, publish or spoof job; in-flight assets stop immediately and are reported as cancelled. Optional jobId scopes it; force:true also frees a stuck job slot. Completed assets and files are kept.",
        timeout_secs: 20,
        schema: cancel_job_schema,
    },
    ToolDef {
        name: "push_to_studio",
        description: "Send the id replacements of the last finished job (or jobId) to Studio in batches, like replace_ids. Uses studioSessionId, else the job's Studio if still connected, else the selected Studio.",
        timeout_secs: REPLACE_TIMEOUT,
        schema: push_schema,
    },
    ToolDef {
        name: "replace_ids",
        description: "Replace asset ids in the open Studio place (properties, attributes, scripts, meshes keeping their textures) in batches with per-batch progress. Failed/timed-out calls release the Studio lock and return pendingMappings; resume:true continues. dry_run:true previews without changes.",
        timeout_secs: REPLACE_TIMEOUT,
        schema: replace_schema,
    },
    ToolDef {
        name: "cancel_studio_operation",
        description: "Cancel the running replacement, mesh apply or scan in a Studio window and release its busy lock. Returns what was applied before the cancel.",
        timeout_secs: 20,
        schema: cancel_studio_schema,
    },
    ToolDef {
        name: "list_profiles",
        description: "List saved Roblox profiles: id, name, @username, active, session (ok/expired/missing/unchecked), uploadAuth and the groups each can upload to.",
        timeout_secs: 60,
        schema: list_profiles_schema,
    },
    ToolDef {
        name: "select_profile",
        description: "Switch the active profile (account switch) and optional upload group; checks the session and returns warnings if it cannot upload.",
        timeout_secs: 60,
        schema: profile_schema,
    },
    ToolDef {
        name: "import_studio_accounts",
        description: "Import the Roblox accounts signed in to Roblox Studio on this computer as profiles (sessions are validated, never returned). Use it to add an account that list_profiles lacks.",
        timeout_secs: 90,
        schema: import_accounts_schema,
    },
    ToolDef {
        name: "get_history",
        description: "Recent jobs with counts and timestamps (summary by default; summary:false for full entries).",
        timeout_secs: 20,
        schema: history_schema,
    },
    ToolDef {
        name: "scan_file",
        description: "Scan a .rbxl/.rbxlx/.rbxm/.rbxmx file from disk without Studio. The result becomes the current asset list.",
        timeout_secs: 300,
        schema: file_schema,
    },
    ToolDef {
        name: "write_spoofed_file",
        description: "Write a copy of a place/model file with asset ids replaced (defaults to the results of the last job).",
        timeout_secs: 300,
        schema: file_write_schema,
    },
];

const REPLACE_TIMEOUT: u64 = 3615;

fn summary_schema() -> Value {
    json!({"type":"object","properties":{"summary":{"type":"boolean","description":"Default true."}},"additionalProperties":false})
}

/// Per-call relay timeout: waits and replacements can outlive the catalogue default.
pub fn timeout_for(tool: &ToolDef, arguments: &Value) -> u64 {
    let wait =
        |key: &str| arguments.get(key).and_then(Value::as_u64).map(|secs| secs.min(3600) + 15);
    match tool.name {
        "get_job" if arguments.get("waitUntilDone").and_then(Value::as_bool) == Some(true) => {
            REPLACE_TIMEOUT
        }
        "get_job" => tool.timeout_secs.max(wait("waitSeconds").unwrap_or(0)),
        _ => tool.timeout_secs,
    }
}

pub fn find(name: &str) -> Option<&'static ToolDef> {
    TOOLS.iter().find(|tool| tool.name == name)
}

pub fn list_json() -> Value {
    Value::Array(
        TOOLS
            .iter()
            .map(|tool| {
                json!({
                    "name": tool.name,
                    "description": tool.description,
                    "inputSchema": (tool.schema)(),
                })
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn catalogue_names_are_unique_and_schemas_are_closed() {
        let mut names = std::collections::HashSet::new();
        for tool in TOOLS {
            assert!(names.insert(tool.name));
            let schema = (tool.schema)();
            assert_eq!(schema["type"], "object");
            assert_eq!(schema["additionalProperties"], false);
            assert!(!tool.description.is_empty());
        }
        for name in [
            "get_settings",
            "update_settings",
            "publish_assets",
            "publish_folder",
            "grant_permissions",
            "get_permissions",
            "retry_failed",
            "lookup_ids",
            "check_access",
            "recheck_moderation",
            "apply_mesh_to_studio",
            "import_studio_accounts",
        ] {
            assert!(find(name).is_some());
        }
        assert_eq!(spoof_schema()["properties"]["grantPermissions"], grant_schema());
        assert_eq!(folder_schema()["required"], json!(["dir"]));
    }

    #[test]
    fn publish_limits_and_bundle_options_are_distinct() {
        let settings = settings_schema();
        let rate = &settings["properties"]["publishRateLimit"];
        assert_eq!(rate["additionalProperties"], false);
        assert_eq!(rate["properties"]["concurrency"]["default"], 8);
        assert_eq!(rate["properties"]["requestsPerMinute"]["default"], 100);
        for schema in [publish_schema(), folder_schema()] {
            assert!(schema["properties"].get("publishRateLimit").is_none());
            let bundle = &schema["properties"]["bundleMeshes"];
            assert_eq!(bundle["additionalProperties"], false);
            assert_eq!(bundle["properties"]["maxMeshes"]["default"], 25);
            assert_eq!(bundle["properties"]["maxMB"]["default"], 18);
        }
    }

    #[test]
    fn polling_and_new_options_preserve_legacy_inputs() {
        assert_eq!(job_schema()["properties"]["waitSeconds"]["maximum"], 600);
        let job = find("get_job").expect("job tool");
        assert_eq!(timeout_for(job, &json!({})), 110);
        assert_eq!(timeout_for(job, &json!({"waitSeconds": 600})), 615);
        assert_eq!(timeout_for(job, &json!({"waitUntilDone": true})), REPLACE_TIMEOUT);
        assert!(find("cancel_studio_operation").is_some());
        for field in ["summary", "includeMappings"] {
            assert_eq!(job_schema()["properties"][field]["type"], "boolean");
        }
        assert_eq!(history_schema()["properties"]["jobId"]["format"], "uuid");
        assert_eq!(history_schema()["properties"]["summary"]["type"], "boolean");
        assert_eq!(publish_schema()["properties"]["normalizeCenter"]["type"], "boolean");
        assert_eq!(folder_schema()["properties"]["normalizeCenter"]["type"], "boolean");
        for schema in [publish_schema(), folder_schema()] {
            assert_eq!(schema["properties"]["assetType"]["enum"], json!(PUBLISH_TYPES));
            assert_eq!(schema["properties"]["dry_run"]["type"], "boolean");
            let preview = schema["properties"]["dry_run"]["description"].as_str().expect("preview");
            for field in ["meshVersion", "axisConversion", "warnings"] {
                assert!(preview.contains(field) && job.description.contains(field), "{field}");
                assert!(schema["properties"].get(field).is_none());
            }
            assert!(!schema["required"]
                .as_array()
                .expect("required")
                .contains(&json!("assetType")));
        }
        assert_eq!(
            publish_schema()["properties"]["files"]["items"]["properties"]["type"]["enum"][3],
            "Animation"
        );
        assert_eq!(apply_mesh_schema()["required"], json!(["meshId", "instancePath"]));
        assert_eq!(access_schema()["oneOf"].as_array().expect("exclusive targets").len(), 2);
        assert_eq!(profile_schema()["required"], json!(["profile"]));
        assert_eq!(list_profiles_schema()["properties"]["refreshGroups"]["type"], "boolean");
    }
}
