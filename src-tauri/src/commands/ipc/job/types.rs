use crate::commands::AnyValue;
use validator::Validate;

#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize, specta::Type, Validate)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct PublishRateLimit {
    #[validate(range(min = 1, max = 32))]
    pub concurrency: u32,
    #[validate(range(min = 1, max = 120))]
    pub requests_per_minute: u32,
}

impl Default for PublishRateLimit {
    fn default() -> Self {
        Self { concurrency: 8, requests_per_minute: 100 }
    }
}

#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize, specta::Type, Validate)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct BundleMeshes {
    #[validate(range(min = 1, max = 1000))]
    pub max_meshes: u32,
    #[serde(rename = "maxMB")]
    #[validate(range(min = 1, max = 20))]
    pub max_mb: u32,
}

impl Default for BundleMeshes {
    fn default() -> Self {
        Self { max_meshes: 25, max_mb: 18 }
    }
}

#[derive(serde::Deserialize, specta::Type, Validate)]
pub struct SpooferActionRequest {
    #[serde(rename = "publishFiles")]
    pub publish_files: Option<Vec<super::publish::PublishFile>>,
    #[serde(rename = "normalizeCenter")]
    pub normalize_center: Option<bool>,
    #[serde(rename = "publishRateLimit")]
    #[validate(nested)]
    pub publish_rate_limit: Option<PublishRateLimit>,
    #[serde(rename = "bundleMeshes")]
    #[validate(nested)]
    pub bundle_meshes: Option<BundleMeshes>,
    #[serde(rename = "grantPermissions")]
    pub grant_permissions: Option<super::publish::GrantPermissions>,
    #[serde(rename = "permissionAssetIds")]
    pub permission_asset_ids: Option<Vec<String>>,
    #[serde(rename = "jobId")]
    pub job_id: Option<String>,
    #[validate(length(min = 1))]
    pub assets: Option<String>,
    pub cookie: Option<String>,
    #[serde(rename = "fallbackCookies")]
    pub fallback_cookies: Option<Vec<String>>,
    #[serde(rename = "apiKey")]
    pub api_key: Option<String>,
    #[serde(rename = "groupId")]
    pub group_id: Option<String>,
    #[serde(rename = "spoofSounds")]
    pub spoof_sounds: Option<bool>,
    #[serde(rename = "uploadTypes")]
    pub upload_types: Option<Vec<String>>,
    #[serde(rename = "downloadPath")]
    pub download_path: Option<String>,
    #[serde(rename = "overwriteDownloads")]
    pub overwrite_downloads: Option<bool>,
    #[serde(rename = "openDownloadFolder")]
    pub open_download_folder: Option<bool>,
    #[serde(rename = "forcePlaceIds")]
    pub force_place_ids: Option<String>,
    #[serde(rename = "assetForcePlaceIds")]
    pub asset_force_place_ids: Option<std::collections::HashMap<String, String>>,
    #[serde(rename = "operationPollIntervalMs")]
    pub operation_poll_interval_ms: Option<u32>,

    #[serde(rename = "placeName")]
    pub place_name: Option<String>,
    pub concurrent: Option<bool>,
    #[serde(rename = "concurrentDownloading")]
    pub concurrent_downloading: Option<bool>,

    #[serde(rename = "maxConcurrency")]
    pub max_concurrency: Option<u32>,
    #[serde(rename = "maxDownloadConcurrency")]
    pub max_download_concurrency: Option<u32>,
    #[serde(rename = "skipOwned")]
    pub skip_owned: Option<bool>,
    #[serde(rename = "excludedUserIds")]
    pub excluded_user_ids: Option<String>,
    #[serde(rename = "excludedGroupIds")]
    pub excluded_group_ids: Option<String>,
    #[serde(rename = "skipExistingReplacements")]
    pub skip_existing_replacements: Option<bool>,
    #[serde(rename = "existingReplacements")]
    #[specta(type = Option<String>)]
    pub existing_replacements: Option<AnyValue>,
    #[specta(type = Option<String>)]
    pub account: Option<AnyValue>,
    #[specta(type = Option<String>)]
    pub group: Option<AnyValue>,
    #[serde(rename = "preserveMetadata")]
    pub preserve_metadata: Option<bool>,
    #[serde(rename = "enableArchiveRecovery")]
    pub enable_archive_recovery: Option<bool>,
    #[serde(rename = "proxyUrl")]
    pub proxy_url: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct AssetDetails {
    pub name: String,
    pub description: String,
}

impl SpooferActionRequest {
    pub fn is_download_only(&self) -> bool {
        self.upload_types.as_deref().is_some_and(|types| types == ["download"])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn validates_publish_limits_and_preserves_defaults_for_partial_options() {
        let request: SpooferActionRequest = serde_json::from_value(json!({
            "publishRateLimit":{"requestsPerMinute":73}, "bundleMeshes":{"maxMB":14}
        }))
        .expect("publish request");
        request.validate().expect("valid limits");
        assert_eq!(
            json!(request.publish_rate_limit),
            json!({"concurrency":8,"requestsPerMinute":73})
        );
        assert_eq!(json!(request.bundle_meshes), json!({"maxMeshes":25,"maxMB":14}));
        for invalid in [
            json!({"publishRateLimit":{"concurrency":0}}),
            json!({"publishRateLimit":{"requestsPerMinute":121}}),
            json!({"bundleMeshes":{"maxMeshes":0}}),
            json!({"bundleMeshes":{"maxMB":21}}),
        ] {
            let request: SpooferActionRequest = serde_json::from_value(invalid).expect("request");
            assert!(request.validate().is_err());
        }
    }
}
