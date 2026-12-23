use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use tokio::io::AsyncWriteExt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OriginalFormat {
    pub kind: &'static str,
    pub extension: &'static str,
    pub directory: &'static str,
}

fn format(kind: &'static str, extension: &'static str) -> OriginalFormat {
    OriginalFormat {
        kind,
        extension,
        directory: match kind {
            "mesh" => "meshes",
            "image" => "textures",
            _ => "outros",
        },
    }
}

fn invalid() -> String {
    "Downloaded asset is empty, corrupt, or has an unrecognized file format.".into()
}

fn le_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(offset..offset + 4)?.try_into().ok()?))
}

fn classify_image(bytes: &[u8]) -> Result<Option<OriginalFormat>, String> {
    let detected = image::guess_format(bytes)
        .ok()
        .or_else(|| bytes.ends_with(b"TRUEVISION-XFILE.\0").then_some(image::ImageFormat::Tga));
    let Some(detected) = detected else { return Ok(None) };
    let extension = match detected {
        image::ImageFormat::Png => "png",
        image::ImageFormat::Jpeg => "jpg",
        image::ImageFormat::Gif => "gif",
        image::ImageFormat::WebP => "webp",
        image::ImageFormat::Dds => "dds",
        image::ImageFormat::Bmp => "bmp",
        image::ImageFormat::Tga => "tga",
        _ => return Err("Unsupported image encoding in original asset.".into()),
    };
    image::ImageReader::with_format(std::io::Cursor::new(bytes), detected)
        .decode()
        .map_err(|error| format!("Corrupt {extension} image: {error}"))?;
    Ok(Some(format("image", extension)))
}

pub fn classify_original(bytes: &[u8]) -> Result<OriginalFormat, String> {
    if bytes.is_empty() {
        return Err(invalid());
    }
    let text = std::str::from_utf8(bytes).ok().map(str::trim_start);
    if let Some(text) = text {
        let prefix = text.chars().take(32).collect::<String>().to_ascii_lowercase();
        if prefix.starts_with("<!doctype html") || prefix.starts_with("<html") {
            return Err("Roblox returned an HTML error page instead of asset content.".into());
        }
        if text.starts_with('{') || text.starts_with('[') {
            return Err("Roblox returned JSON instead of a downloadable asset.".into());
        }
    }
    if let Some(image) = classify_image(bytes)? {
        return Ok(image);
    }
    if bytes.starts_with(b"RIFF") {
        if bytes.len() < 20 || le_u32(bytes, 4).map(u64::from) != Some(bytes.len() as u64 - 8) {
            return Err(invalid());
        }
        return match &bytes[8..12] {
            b"WAVE" => Ok(format("audio", "wav")),
            b"AVI " => Ok(format("video", "avi")),
            _ => Err(invalid()),
        };
    }
    if bytes.starts_with(b"version ") {
        if text.is_some_and(|value| {
            value.starts_with("version 1.00\n") || value.starts_with("version 1.01\n")
        }) {
            let text = text.ok_or_else(invalid)?;
            let mut lines = text.lines();
            lines.next();
            let faces = lines
                .next()
                .and_then(|line| line.trim().parse::<usize>().ok())
                .filter(|n| *n > 0)
                .ok_or_else(invalid)?;
            let values = lines.collect::<String>();
            let vectors = values.split('[').skip(1).collect::<Vec<_>>();
            if vectors.len() != faces.saturating_mul(9)
                || vectors.iter().any(|vector| {
                    let Some((vector, _)) = vector.split_once(']') else { return true };
                    let values = vector
                        .split(',')
                        .map(|value| value.trim().parse::<f64>())
                        .collect::<Vec<_>>();
                    values.len() != 3
                        || values.iter().any(|value| !value.as_ref().is_ok_and(|n| n.is_finite()))
                })
            {
                return Err(invalid());
            }
        } else {
            crate::commands::spoofer::mesh::roblox_bounds(bytes)
                .map_err(|error| format!("Invalid Roblox mesh: {error}"))?;
        }
        return Ok(format("mesh", "mesh"));
    }
    if bytes.starts_with(b"<roblox!\x89\xff\r\n\x1a\n") {
        let dom = rbx_binary::from_reader(std::io::Cursor::new(bytes))
            .map_err(|error| format!("Invalid binary Roblox asset: {error}"))?;
        let kind = if dom.descendants().any(|instance| {
            matches!(instance.class.as_str(), "KeyframeSequence" | "CurveAnimation")
        }) {
            "animation"
        } else {
            "model"
        };
        return Ok(format(kind, "rbxm"));
    }
    if text.is_some_and(|text| text.starts_with("<roblox") || text.starts_with("<?xml")) {
        let dom = rbx_xml::from_reader(
            std::io::Cursor::new(bytes),
            rbx_xml::DecodeOptions::new()
                .property_behavior(rbx_xml::DecodePropertyBehavior::ReadUnknown),
        )
        .map_err(|error| format!("Invalid XML Roblox asset: {error}"))?;
        let kind = if dom.descendants().any(|instance| {
            matches!(instance.class.as_str(), "KeyframeSequence" | "CurveAnimation")
        }) {
            "animation"
        } else {
            "model"
        };
        return Ok(format(kind, "rbxmx"));
    }
    if bytes.starts_with(b"OggS") && bytes.len() >= 28 && bytes[4] == 0 {
        let segments = usize::from(bytes[26]);
        if let Some(table) = bytes.get(27..27 + segments) {
            if 27 + segments + table.iter().map(|n| usize::from(*n)).sum::<usize>() <= bytes.len() {
                return Ok(format("audio", "ogg"));
            }
        }
        return Err(invalid());
    }
    if bytes.starts_with(b"fLaC") && bytes.len() > 42 {
        return Ok(format("audio", "flac"));
    }
    if (bytes.starts_with(b"ID3") && bytes.len() > 10)
        || (bytes.len() > 4 && bytes[0] == 0xff && bytes[1] & 0xe0 == 0xe0)
    {
        return Ok(format("audio", "mp3"));
    }
    if bytes.len() > 16 && &bytes[4..8] == b"ftyp" {
        let size = u32::from_be_bytes(bytes[..4].try_into().expect("four bytes")) as usize;
        return (size >= 16 && size <= bytes.len())
            .then(|| format("video", "mp4"))
            .ok_or_else(invalid);
    }
    Err(invalid())
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OriginalDownload {
    pub id: String,
    pub asset_id: String,
    pub status: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub format: String,
    #[serde(skip_deserializing, skip_serializing_if = "Option::is_none")]
    pub mesh_version: Option<String>,
    pub absolute_path: String,
    pub local_path: String,
    pub byte_length: u64,
    pub sha256: String,
    pub cache_hit: bool,
    pub success: bool,
}

/// Format detection (full image decode, Roblox model parse, mesh bounds) and
/// the SHA-256 digest, run on the blocking pool so large assets do not stall
/// the async workers that drive other downloads.
async fn analyze_original(
    bytes: Vec<u8>,
) -> Result<(OriginalFormat, String, Option<String>), String> {
    tokio::task::spawn_blocking(move || {
        let detected = classify_original(&bytes)?;
        let mesh_version = if detected.kind == "mesh" {
            crate::commands::spoofer::mesh::roblox_version(&bytes).map(str::to_owned)
        } else {
            None
        };
        Ok((detected, hex::encode(Sha256::digest(&bytes)), mesh_version))
    })
    .await
    .map_err(|error| error.to_string())?
}

pub async fn prepare_directory(directory: &Path) -> Result<PathBuf, String> {
    if !directory.is_absolute()
        || directory.components().any(|part| matches!(part, std::path::Component::ParentDir))
    {
        return Err("Download directory must be an absolute path without parent traversal.".into());
    }
    tokio::fs::create_dir_all(directory).await.map_err(|error| error.to_string())?;
    tokio::fs::canonicalize(directory).await.map_err(|error| error.to_string())
}

fn metadata_path(directory: &Path, id: &str) -> PathBuf {
    directory.join(".trapspoofer-downloads").join(format!("{id}.json"))
}

pub async fn cached_original(
    directory: &Path,
    id: &str,
    overwrite: bool,
) -> Result<Option<OriginalDownload>, String> {
    let path = metadata_path(directory, id);
    let raw = match tokio::fs::read(&path).await {
        Ok(raw) => raw,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.to_string()),
    };
    let validate = async {
        let mut entry: OriginalDownload =
            serde_json::from_slice(&raw).map_err(|_| "Download cache metadata is invalid.")?;
        if entry.id != id || entry.asset_id != id {
            return Err("Download cache asset ID does not match.".to_string());
        }
        let expected = directory
            .join(match entry.kind.as_str() {
                "mesh" => "meshes",
                "image" => "textures",
                _ => "outros",
            })
            .join(format!("{id}.{}", entry.format));
        if Path::new(&entry.absolute_path) != expected || entry.local_path != entry.absolute_path {
            return Err("Download cache path does not match its asset.".to_string());
        }
        let resolved =
            tokio::fs::canonicalize(&expected).await.map_err(|error| error.to_string())?;
        if !resolved.starts_with(directory) {
            return Err("Download cache path is outside the requested directory.".into());
        }
        let bytes = tokio::fs::read(&expected).await.map_err(|error| error.to_string())?;
        let byte_length = bytes.len() as u64;
        let (kind, sha256, mesh_version) = analyze_original(bytes).await?;
        if kind.extension != entry.format
            || kind.kind != entry.kind
            || entry.byte_length != byte_length
            || entry.sha256 != sha256
        {
            return Err("Existing download failed file type, size, or SHA256 validation.".into());
        }
        entry.mesh_version = mesh_version;
        entry.cache_hit = true;
        entry.status = "downloaded".into();
        entry.success = true;
        Ok(entry)
    }
    .await;
    match validate {
        Ok(entry) => Ok(Some(entry)),
        Err(_) if overwrite => Ok(None),
        Err(error) => Err(format!("{error} Set overwriteDownloads=true to replace it.")),
    }
}

pub async fn save_original(
    directory: &Path,
    id: &str,
    bytes: &[u8],
    overwrite: bool,
) -> Result<OriginalDownload, String> {
    let (detected, sha256, mesh_version) = analyze_original(bytes.to_vec()).await?;
    let parent = prepare_directory(&directory.join(detected.directory)).await?;
    if !parent.starts_with(directory) {
        return Err("Download output folder is outside the requested directory.".into());
    }
    let destination = parent.join(format!("{id}.{}", detected.extension));
    let staging = parent.join(format!(".{id}-{}.part", uuid::Uuid::new_v4()));
    tokio::fs::write(&staging, bytes).await.map_err(|error| error.to_string())?;
    let written = if overwrite {
        tokio::fs::rename(&staging, &destination).await
    } else {
        // A hard link atomically refuses an existing destination without exposing a partial file.
        tokio::fs::hard_link(&staging, &destination).await
    };
    let _ = tokio::fs::remove_file(&staging).await;
    written.map_err(|error| {
        format!("Could not save original asset without replacing existing data: {error}")
    })?;
    let entry = OriginalDownload {
        id: id.into(),
        asset_id: id.into(),
        status: "downloaded".into(),
        kind: detected.kind.into(),
        format: detected.extension.into(),
        mesh_version,
        absolute_path: destination.to_string_lossy().into_owned(),
        local_path: destination.to_string_lossy().into_owned(),
        byte_length: bytes.len() as u64,
        sha256,
        cache_hit: false,
        success: true,
    };
    let cache = prepare_directory(&directory.join(".trapspoofer-downloads")).await?;
    if !cache.starts_with(directory) {
        return Err("Download cache is outside the requested directory.".into());
    }
    let staging = cache.join(format!(".{id}-{}.json", uuid::Uuid::new_v4()));
    let raw = serde_json::to_vec(&entry).map_err(|error| error.to_string())?;
    let mut file = tokio::fs::File::create(&staging).await.map_err(|error| error.to_string())?;
    file.write_all(&raw).await.map_err(|error| error.to_string())?;
    file.flush().await.map_err(|error| error.to_string())?;
    tokio::fs::rename(&staging, metadata_path(directory, id))
        .await
        .map_err(|error| error.to_string())?;
    Ok(entry)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::spoofer::mesh::orientation_tests::binary_mesh;

    fn png() -> Vec<u8> {
        let pixels = image::RgbaImage::from_pixel(1, 1, image::Rgba([10, 20, 30, 255]));
        let mut output = std::io::Cursor::new(Vec::new());
        pixels.write_to(&mut output, image::ImageFormat::Png).expect("encode PNG");
        output.into_inner()
    }

    #[test]
    fn detects_actual_content_and_rejects_corruption_or_error_bodies() {
        assert_eq!(classify_original(&png()).expect("PNG"), format("image", "png"));
        for invalid in [
            b"{ \"errors\": [] }".as_slice(),
            b"\xef\xbb\xbf{\"error\":\"denied\"}",
            b"<!DOCTYPE html><html>Denied</html>",
            b"version 4.00\n",
            b"\x89PNG\r\n\x1a\n",
            b"random",
        ] {
            assert!(classify_original(invalid).is_err());
        }
        let mut corrupt = png();
        corrupt[20] ^= 1;
        assert!(classify_original(&corrupt).is_err());
    }

    #[tokio::test]
    async fn derives_mesh_version_from_original_bytes_even_with_legacy_or_stale_metadata() {
        let directory = tempfile::tempdir().expect("directory");
        let root = prepare_directory(directory.path()).await.expect("root");
        let bytes = binary_mesh("4.01", false);
        let entry = save_original(&root, "456", &bytes, false).await.expect("save mesh");
        let mut legacy = serde_json::to_value(&entry).expect("metadata");
        assert_eq!(legacy["meshVersion"], "4.01");
        assert_eq!(entry.sha256, hex::encode(Sha256::digest(&bytes)));
        legacy.as_object_mut().expect("object").remove("meshVersion");
        let mut stale = legacy.clone();
        stale["meshVersion"] = "2.00".into();
        for metadata in [legacy, stale] {
            tokio::fs::write(metadata_path(&root, "456"), metadata.to_string())
                .await
                .expect("write");
            let cached = cached_original(&root, "456", false).await.expect("cache").expect("hit");
            assert!(cached.cache_hit);
            assert_eq!(cached.mesh_version.as_deref(), Some("4.01"));
            assert_eq!(cached.sha256, entry.sha256);
        }
        assert_eq!(tokio::fs::read(&entry.absolute_path).await.expect("bytes"), bytes);
    }

    #[tokio::test]
    async fn preserves_original_mesh_bytes_and_rejects_mismatched_cache_paths() {
        let bytes = binary_mesh("2.00", false);
        assert_eq!(classify_original(&bytes).expect("mesh"), format("mesh", "mesh"));
        assert!(classify_original(&bytes[..30]).is_err());
        let directory =
            std::env::temp_dir().join(format!("trapspoofer-mesh-{}", uuid::Uuid::new_v4()));
        let root = prepare_directory(&directory).await.expect("directory");
        let entry = save_original(&root, "456", &bytes, false).await.expect("save mesh");
        assert_eq!(entry.mesh_version.as_deref(), Some("2.00"));
        assert!(Path::new(&entry.absolute_path).ends_with(Path::new("meshes").join("456.mesh")));
        assert_eq!(tokio::fs::read(&entry.absolute_path).await.expect("bytes"), bytes);
        let mut changed = entry.clone();
        changed.absolute_path = root.join("other.mesh").to_string_lossy().into_owned();
        tokio::fs::write(
            metadata_path(&root, "456"),
            serde_json::to_vec(&changed).expect("metadata"),
        )
        .await
        .expect("metadata write");
        assert!(cached_original(&root, "456", false).await.is_err());
        assert!(Path::new(&entry.absolute_path).exists());
        tokio::fs::remove_dir_all(directory).await.expect("cleanup");
    }

    #[tokio::test]
    async fn preserves_bytes_checks_cache_hash_and_refuses_overwrite() {
        let directory =
            std::env::temp_dir().join(format!("trapspoofer-originals-{}", uuid::Uuid::new_v4()));
        let root = prepare_directory(&directory).await.expect("directory");
        let bytes = png();
        let entry = save_original(&root, "123", &bytes, false).await.expect("save");
        assert!(serde_json::to_value(&entry).expect("result").get("meshVersion").is_none());
        assert!(Path::new(&entry.absolute_path).ends_with(Path::new("textures").join("123.png")));
        assert_eq!(tokio::fs::read(&entry.absolute_path).await.expect("read"), bytes);
        assert!(cached_original(&root, "123", false).await.expect("cache").expect("hit").cache_hit);
        assert!(save_original(&root, "123", &bytes, false).await.is_err());
        let mut changed = bytes.clone();
        changed[20] ^= 1;
        tokio::fs::write(&entry.absolute_path, changed).await.expect("corrupt");
        assert!(cached_original(&root, "123", false).await.is_err());
        assert!(cached_original(&root, "123", true).await.expect("replace cache").is_none());
        save_original(&root, "123", &bytes, true).await.expect("replace");
        assert!(cached_original(&root, "123", false).await.expect("cache").is_some());
        tokio::fs::remove_dir_all(directory).await.expect("cleanup");
    }
}
