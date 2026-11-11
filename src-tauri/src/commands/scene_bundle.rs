use super::AnyValue;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::{Seek, Write};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use tauri::AppHandle;

struct BundleWriter {
    file: File,
    staging: PathBuf,
    destination: PathBuf,
    session_id: String,
    ids: HashSet<String>,
    page: u32,
}

fn writers() -> &'static Mutex<HashMap<String, BundleWriter>> {
    static WRITERS: OnceLock<Mutex<HashMap<String, BundleWriter>>> = OnceLock::new();
    WRITERS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn begin(output_dir: &str, job_id: &str, session_id: &str) -> Result<Value, String> {
    uuid::Uuid::parse_str(job_id).map_err(|_| "Invalid bundle job ID")?;
    let directory = PathBuf::from(output_dir);
    if !directory.is_absolute()
        || directory.components().any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err("outputDir must be an absolute path without parent traversal".into());
    }
    std::fs::create_dir_all(&directory).map_err(|e| e.to_string())?;
    let directory = directory.canonicalize().map_err(|e| e.to_string())?;
    let destination = directory.join("manifest.json");
    if destination.exists() {
        return Err("manifest.json already exists; choose a new outputDir".into());
    }
    let staging = directory.join(format!("manifest.json.part-{job_id}"));
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&staging)
        .map_err(|e| e.to_string())?;
    write!(file, "{{\"schemaVersion\":1,\"units\":\"studs\",\"coordinateSystem\":\"Roblox Y-up\",\"sessionId\":{},\"instances\":[", json!(session_id)).map_err(|e| e.to_string())?;
    let result = json!({"manifestPath":destination, "stagingPath":staging});
    let mut guard = writers().lock().map_err(|e| e.to_string())?;
    guard.insert(
        job_id.into(),
        BundleWriter {
            file,
            staging,
            destination,
            session_id: session_id.into(),
            ids: HashSet::new(),
            page: 0,
        },
    );
    Ok(result)
}

#[tauri::command]
#[specta::specta]
pub fn begin_scene_bundle(
    output_dir: String,
    job_id: String,
    session_id: String,
) -> Result<AnyValue, String> {
    begin(&output_dir, &job_id, &session_id).map(AnyValue)
}

fn append(job_id: &str, session_id: &str, page: u32, records: &Value) -> Result<Value, String> {
    let records = records.as_array().ok_or("records must be an array")?;
    if records.len() > 500
        || serde_json::to_vec(records).map_err(|e| e.to_string())?.len() > 4 * 1024 * 1024
    {
        return Err("Scene page exceeds the record or byte limit".into());
    }
    let mut guard = writers().lock().map_err(|e| e.to_string())?;
    let writer = guard.get_mut(job_id).ok_or("Bundle writer not found")?;
    if writer.session_id != session_id || writer.page != page {
        return Err("Scene session or page sequence changed".into());
    }
    let mut ids = HashSet::new();
    for record in records {
        let id = record.get("id").and_then(Value::as_str).ok_or("Scene instance has no ID")?;
        if writer.ids.contains(id) || !ids.insert(id.to_string()) {
            return Err("Duplicate scene instance ID".into());
        }
    }
    let mut bytes = Vec::new();
    for (index, record) in records.iter().enumerate() {
        if !writer.ids.is_empty() || index > 0 {
            bytes.push(b',');
        }
        serde_json::to_writer(&mut bytes, record).map_err(|e| e.to_string())?;
    }
    let offset = writer.file.stream_position().map_err(|e| e.to_string())?;
    if let Err(error) = writer.file.write_all(&bytes).and_then(|()| writer.file.flush()) {
        let _ = writer.file.set_len(offset);
        let _ = writer.file.seek(std::io::SeekFrom::Start(offset));
        return Err(error.to_string());
    }
    writer.ids.extend(ids);
    writer.page += 1;
    Ok(json!({"instances":writer.ids.len(),"nextPage":writer.page}))
}

#[tauri::command]
#[specta::specta]
pub fn append_scene_bundle(
    job_id: String,
    session_id: String,
    page: u32,
    records: AnyValue,
) -> Result<AnyValue, String> {
    append(&job_id, &session_id, page, &records.0).map(AnyValue)
}

fn finish(job_id: &str, session_id: &str, metadata: &Value) -> Result<Value, String> {
    let metadata = metadata.as_object().ok_or("Bundle metadata must be an object")?;
    let mut guard = writers().lock().map_err(|e| e.to_string())?;
    let writer = guard.get_mut(job_id).ok_or("Bundle writer not found")?;
    if writer.session_id != session_id {
        return Err("Scene session changed".into());
    }
    let mut suffix = Vec::from(b"]".as_slice());
    for (key, value) in metadata {
        if matches!(
            key.as_str(),
            "instances" | "units" | "coordinateSystem" | "sessionId" | "schemaVersion"
        ) {
            continue;
        }
        write!(&mut suffix, ",{}:{}", json!(key), value).map_err(|e| e.to_string())?;
    }
    suffix.push(b'}');
    let offset = writer.file.stream_position().map_err(|e| e.to_string())?;
    let published = writer
        .file
        .write_all(&suffix)
        .and_then(|()| writer.file.sync_all())
        .and_then(|()| std::fs::hard_link(&writer.staging, &writer.destination));
    if let Err(error) = published {
        let _ = writer.file.set_len(offset);
        let _ = writer.file.seek(std::io::SeekFrom::Start(offset));
        return Err(error.to_string());
    }
    let result = json!({"manifestPath":writer.destination,"instances":writer.ids.len()});
    let staging = writer.staging.clone();
    guard.remove(job_id);
    let _ = std::fs::remove_file(staging);
    Ok(result)
}

#[tauri::command]
#[specta::specta]
pub async fn finish_scene_bundle(
    app: AppHandle,
    job_id: String,
    session_id: String,
    metadata: AnyValue,
) -> Result<AnyValue, String> {
    let result = finish(&job_id, &session_id, &metadata.0)?;
    let status = metadata.0.get("status").and_then(Value::as_str).unwrap_or("failed");
    super::jobs::persist_job(
        &app,
        json!({
            "id":job_id,"status":status,"manifestPath":result["manifestPath"],
            "assetResults":metadata.0.get("assets").cloned().unwrap_or(json!([])),
            "bundle":metadata.0,"config":{"kind":"scene_bundle"},
            "endTime":chrono::Utc::now().to_rfc3339()
        }),
    )
    .await
    .map_err(|e| e.to_string())?;
    Ok(AnyValue(result))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preserves_identity_and_geometry_and_refuses_wrong_session_and_overwrite() {
        let id = uuid::Uuid::new_v4().to_string();
        let dir = std::env::temp_dir().join(format!("trap-bundle-{id}"));
        begin(dir.to_str().expect("path"), &id, "chosen").expect("begin");
        let records = json!([
            {"id":"1","name":"Map","className":"Folder"},
            {"id":"2","name":"Map","className":"Model","worldCFrame":[1,2,3,0,-1,0,1,0,0,0,0,1],"size":[2,3,4]}
        ]);
        assert!(append(&id, "other", 0, &records).is_err());
        append(&id, "chosen", 0, &records).expect("page");
        assert!(append(&id, "chosen", 1, &records).is_err());
        finish(&id, "chosen", &json!({"status":"partial","complete":false})).expect("finish");
        let output: Value =
            serde_json::from_slice(&std::fs::read(dir.join("manifest.json")).expect("read"))
                .expect("json");
        assert_eq!(output["instances"], records);
        assert_eq!(output["units"], "studs");
        assert_eq!(output["complete"], false);
        assert!(begin(dir.to_str().expect("path"), &uuid::Uuid::new_v4().to_string(), "chosen")
            .is_err());
        std::fs::remove_dir_all(dir).expect("cleanup");
    }
}
