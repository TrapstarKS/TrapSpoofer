use super::{read_json_file, AppHandle, Entry, Manager, PathBuf};
use crate::commands::AnyValue;
use serde_json::Value;
use std::sync::OnceLock;
use tokio::sync::Mutex;

static SECRETS_MUTEX: OnceLock<Mutex<()>> = OnceLock::new();
#[cfg(not(target_os = "macos"))]
const SECRETS_CHUNK_BYTES: usize = 1_000;
const MAX_SECRET_CHUNKS: usize = 512;

#[cfg(not(target_os = "macos"))]
use self::{
    clear_chunked as clear_store, load_keyring_blob as load_store,
    save_secrets_chunked as save_store,
};
#[cfg(target_os = "macos")]
use vault::{clear as clear_store, load as load_store, save as save_store};

/// macOS asks for permission per Keychain item, and only trusts the program that
/// created it; overwriting someone else's item does not change that. Releases are
/// ad-hoc signed, so every build counts as a new program. The secrets therefore
/// live in one item per build: a new build asks once to read the previous item,
/// creates its own copy and removes the old one.
///
/// Writes use `security_framework` because `keyring` reads an item before it
/// updates it, and reading is what triggers the prompt.
#[cfg(target_os = "macos")]
mod vault {
    use crate::error::{AppError, Result};
    use security_framework::item::{ItemClass, ItemSearchOptions, Limit};
    use security_framework::passwords;
    use serde_json::Value;
    use std::sync::OnceLock;

    const SERVICE: &str = "TrapSpoofer.Vault";
    const LEGACY_ACCOUNT: &str = "default";
    const LEGACY_SECRETS: &str = "TrapSpoofer.ProfileSecrets";
    const LEGACY_API_KEY: &str = "TrapSpoofer.OpenCloudApiKey";
    /// `errSecItemNotFound`, and the exit code `security` uses for it.
    const ITEM_NOT_FOUND: i32 = -25300;
    const TOOL_ITEM_NOT_FOUND: i32 = 44;

    /// Identifies this build by the executable's timestamp. Cached because an
    /// update replaces the file while the old program is still running.
    fn current_build() -> Result<&'static str> {
        static BUILD: OnceLock<String> = OnceLock::new();
        if let Some(build) = BUILD.get() {
            return Ok(build);
        }
        let modified = std::env::current_exe()?.metadata()?.modified()?;
        let seconds =
            modified.duration_since(std::time::UNIX_EPOCH).map_or(0, |elapsed| elapsed.as_secs());
        Ok(BUILD.get_or_init(|| format!("{seconds:011}")))
    }

    /// Reads one attribute of the matching items. Never touches their contents,
    /// so it never prompts.
    fn list(options: &mut ItemSearchOptions, attribute: &str) -> Result<Vec<String>> {
        let found = options
            .class(ItemClass::generic_password())
            .load_attributes(true)
            .limit(Limit::All)
            .search();
        match found {
            Ok(items) => Ok(items
                .iter()
                .filter_map(|item| item.simplify_dict()?.remove(attribute))
                .collect()),
            Err(error) if error.code() == ITEM_NOT_FOUND => Ok(Vec::new()),
            Err(error) => Err(AppError::Custom(format!("Failed to search the Keychain: {error}"))),
        }
    }

    fn builds() -> Result<Vec<String>> {
        list(ItemSearchOptions::new().service(SERVICE), "acct")
    }

    fn read(build: &str) -> Result<Value> {
        let bytes = passwords::get_generic_password(SERVICE, build).map_err(|error| {
            AppError::Custom(format!("Failed to read the saved accounts: {error}"))
        })?;
        Ok(serde_json::from_slice(&bytes)?)
    }

    /// macOS refuses to let an ad-hoc signed build delete an item that another
    /// build created, but the system tool may.
    fn delete(service: &str, account: &str) -> Result<()> {
        let output = std::process::Command::new("/usr/bin/security")
            .args(["delete-generic-password", "-s", service, "-a", account])
            .output()?;
        if output.status.success() || output.status.code() == Some(TOOL_ITEM_NOT_FOUND) {
            return Ok(());
        }
        Err(AppError::Custom(format!("Failed to remove the Keychain item {service}")))
    }

    fn delete_copies(keep: Option<&str>) -> Result<()> {
        for build in builds()? {
            if Some(build.as_str()) != keep {
                delete(SERVICE, &build)?;
            }
        }
        for service in list(ItemSearchOptions::new().account(LEGACY_ACCOUNT), "svce")? {
            if service.starts_with(LEGACY_SECRETS) {
                delete(&service, LEGACY_ACCOUNT)?;
            }
        }
        Ok(())
    }

    pub fn load() -> Result<Option<Value>> {
        let current = current_build()?;
        let builds = builds()?;
        if builds.iter().any(|build| build == current) {
            return read(current).map(Some);
        }
        let value = match builds.iter().max() {
            Some(previous) => Some(read(previous)?),
            None => super::load_keyring_blob()?,
        };
        if let Some(value) = &value {
            // The secrets are already in memory; failing here only means that the
            // next launch asks again.
            if let Err(error) = save(&value.to_string()) {
                log::warn!("Could not move the saved accounts to a new Keychain item: {error}");
            }
        }
        Ok(value)
    }

    pub fn save(json: &str) -> Result<()> {
        let current = current_build()?;
        passwords::set_generic_password(SERVICE, current, json.as_bytes()).map_err(|error| {
            AppError::Custom(format!("Failed to save the accounts to the Keychain: {error}"))
        })?;
        // The new copy is stored by now, so a leftover must not fail the save.
        if let Err(error) = delete_copies(Some(current)) {
            log::warn!("{error}");
        }
        Ok(())
    }

    /// Stores secrets that now include the API key and drops its separate item.
    pub fn absorb_api_key(json: &str) -> Result<()> {
        save(json)?;
        // The key is in the vault by now, so a leftover must not block the saved logins.
        if let Err(error) = delete(LEGACY_API_KEY, LEGACY_ACCOUNT) {
            log::warn!("{error}");
        }
        Ok(())
    }

    pub fn clear() -> Result<()> {
        delete_copies(None)?;
        delete(LEGACY_API_KEY, LEGACY_ACCOUNT)
    }
}

fn secrets_mutex() -> &'static Mutex<()> {
    SECRETS_MUTEX.get_or_init(|| Mutex::new(()))
}

fn get_profile_secrets_path(app: &AppHandle) -> crate::error::Result<PathBuf> {
    let dir = app.path().app_data_dir()?;
    Ok(dir.join("profile-secrets.json"))
}

pub(super) fn get_secrets_keyring_entry() -> crate::error::Result<Entry> {
    Entry::new("TrapSpoofer.ProfileSecrets", "default").map_err(|e| {
        crate::error::AppError::Custom(format!("Failed to open credential store: {e}"))
    })
}

pub(super) fn get_opencloud_api_key_entry() -> crate::error::Result<Entry> {
    Entry::new("TrapSpoofer.OpenCloudApiKey", "default").map_err(|e| {
        crate::error::AppError::Custom(format!("Failed to open API key credential store: {e}"))
    })
}

fn chunk_entry(index: usize) -> crate::error::Result<Entry> {
    Entry::new(&format!("TrapSpoofer.ProfileSecrets.{index}"), "default").map_err(|e| {
        crate::error::AppError::Custom(format!("Failed to open credential store: {e}"))
    })
}

#[cfg(any(test, not(target_os = "macos")))]
fn split_chunks_by_bytes(value: &str, max_bytes: usize) -> Vec<String> {
    assert!(max_bytes > 0, "chunk size must be non-zero");
    if value.is_empty() {
        return vec![String::new()];
    }

    let mut chunks = Vec::new();
    let mut start = 0;
    let mut bytes_in_chunk = 0;

    for (offset, ch) in value.char_indices() {
        let char_bytes = ch.len_utf8();
        if bytes_in_chunk > 0 && bytes_in_chunk + char_bytes > max_bytes {
            chunks.push(value[start..offset].to_string());
            start = offset;
            bytes_in_chunk = 0;
        }
        bytes_in_chunk += char_bytes;
    }

    if start < value.len() {
        chunks.push(value[start..].to_string());
    }
    chunks
}

#[cfg(not(target_os = "macos"))]
fn read_manifest_chunk_count() -> crate::error::Result<Option<usize>> {
    let entry = get_secrets_keyring_entry()?;
    let content = match entry.get_password() {
        Ok(content) => content,
        Err(keyring::Error::NoEntry) => return Ok(None),
        Err(e) => {
            return Err(crate::error::AppError::Custom(format!(
                "Failed to read secrets manifest: {e}"
            )))
        }
    };

    let parsed: Value = serde_json::from_str(&content)?;
    let Some(count) = parsed.get("chunks").and_then(Value::as_u64) else {
        return Ok(None);
    };
    let count = usize::try_from(count)
        .map_err(|_| crate::error::AppError::Custom("Invalid secrets chunk count".to_string()))?;
    if count > MAX_SECRET_CHUNKS {
        return Err(crate::error::AppError::Custom(format!(
            "Secrets manifest requested too many chunks ({count})"
        )));
    }
    Ok(Some(count))
}

#[cfg(not(target_os = "macos"))]
fn save_secrets_chunked(json_str: &str) -> crate::error::Result<()> {
    let previous_count = read_manifest_chunk_count()?.unwrap_or(0);
    let chunks = split_chunks_by_bytes(json_str, SECRETS_CHUNK_BYTES);
    if chunks.len() > MAX_SECRET_CHUNKS {
        return Err(crate::error::AppError::Custom(
            "Profile secrets are too large for the credential store".to_string(),
        ));
    }

    for (index, chunk) in chunks.iter().enumerate() {
        let entry = chunk_entry(index)?;
        entry.set_password(chunk).map_err(|e| {
            crate::error::AppError::Custom(format!("Failed to save secrets chunk {index}: {e}"))
        })?;
    }

    let manifest = format!("{{\"v\":2,\"chunks\":{}}}", chunks.len());
    get_secrets_keyring_entry()?.set_password(&manifest).map_err(|e| {
        crate::error::AppError::Custom(format!("Failed to save secrets manifest: {e}"))
    })?;

    for index in chunks.len()..previous_count {
        let entry = chunk_entry(index)?;
        match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => {}
            Err(e) => {
                return Err(crate::error::AppError::Custom(format!(
                    "Failed to remove stale secrets chunk {index}: {e}"
                )))
            }
        }
    }
    Ok(())
}

fn load_keyring_blob() -> crate::error::Result<Option<Value>> {
    let entry = get_secrets_keyring_entry()?;
    let content = match entry.get_password() {
        Ok(content) => content,
        Err(keyring::Error::NoEntry) => return Ok(None),
        Err(e) => {
            return Err(crate::error::AppError::Custom(format!(
                "Failed to read credential store: {e}"
            )))
        }
    };

    let parsed: Value = serde_json::from_str(&content)?;
    if let Some(count) = parsed.get("chunks").and_then(Value::as_u64) {
        let count = usize::try_from(count).map_err(|_| {
            crate::error::AppError::Custom("Invalid secrets chunk count".to_string())
        })?;
        if count > MAX_SECRET_CHUNKS {
            return Err(crate::error::AppError::Custom(format!(
                "Secrets manifest requested too many chunks ({count})"
            )));
        }

        let mut combined = String::new();
        for index in 0..count {
            let chunk = match chunk_entry(index)?.get_password() {
                Ok(chunk) => chunk,
                Err(keyring::Error::NoEntry) => {
                    return Err(crate::error::AppError::Custom(format!(
                        "Secrets store is incomplete: chunk {index} is missing"
                    )))
                }
                Err(e) => {
                    return Err(crate::error::AppError::Custom(format!(
                        "Failed to read secrets chunk {index}: {e}"
                    )))
                }
            };
            combined.push_str(&chunk);
        }
        return Ok(Some(serde_json::from_str(&combined)?));
    }

    Ok(Some(parsed))
}

fn load_opencloud_api_key() -> crate::error::Result<Option<String>> {
    match get_opencloud_api_key_entry()?.get_password() {
        Ok(value) => Ok(Some(value)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(e) => {
            Err(crate::error::AppError::Custom(format!("Failed to read API key credential: {e}")))
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn save_opencloud_api_key(api_key: Option<&str>) -> crate::error::Result<()> {
    let entry = get_opencloud_api_key_entry()?;
    match api_key.map(str::trim).filter(|value| !value.is_empty()) {
        Some(value) => entry.set_password(value).map_err(|e| {
            crate::error::AppError::Custom(format!("Failed to save API key credential: {e}"))
        }),
        None => match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(crate::error::AppError::Custom(format!(
                "Failed to clear API key credential: {e}"
            ))),
        },
    }
}

#[cfg(not(target_os = "macos"))]
fn clear_chunked() -> crate::error::Result<()> {
    let count = read_manifest_chunk_count()?;

    let manifest = get_secrets_keyring_entry()?;
    match manifest.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => {}
        Err(e) => {
            return Err(crate::error::AppError::Custom(format!(
                "Failed to clear secrets manifest: {e}"
            )))
        }
    }

    match count {
        Some(count) => {
            for index in 0..count {
                let entry = chunk_entry(index)?;
                match entry.delete_credential() {
                    Ok(()) | Err(keyring::Error::NoEntry) => {}
                    Err(e) => {
                        return Err(crate::error::AppError::Custom(format!(
                            "Failed to clear secrets chunk {index}: {e}"
                        )))
                    }
                }
            }
        }
        None => {
            for index in 0..MAX_SECRET_CHUNKS {
                let entry = chunk_entry(index)?;
                match entry.delete_credential() {
                    Ok(()) => {}
                    Err(keyring::Error::NoEntry) => break,
                    Err(e) => {
                        return Err(crate::error::AppError::Custom(format!(
                            "Failed to clear orphaned secrets chunk {index}: {e}"
                        )))
                    }
                }
            }
        }
    }
    save_opencloud_api_key(None)
}

async fn load_profile_secrets_inner(app: &AppHandle) -> crate::error::Result<Value> {
    let keyring_value = tokio::task::spawn_blocking(load_store)
        .await
        .map_err(|e| crate::error::AppError::Custom(format!("Credential task failed: {e}")))??;

    let legacy_path = get_profile_secrets_path(app)?;
    let mut value = if let Some(value) = keyring_value {
        match tokio::fs::remove_file(&legacy_path).await {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(crate::error::AppError::Custom(format!(
                    "Failed to remove legacy plaintext secrets file: {e}"
                )))
            }
        }
        value
    } else if tokio::fs::try_exists(&legacy_path).await? {
        let legacy_secrets = read_json_file(&legacy_path).await?;
        if !legacy_secrets.is_object() {
            return Err(crate::error::AppError::Custom(
                "Legacy profile secrets file has an invalid root type".to_string(),
            ));
        }
        let json_str = serde_json::to_string(&legacy_secrets)?;
        tokio::task::spawn_blocking(move || save_store(&json_str)).await.map_err(|e| {
            crate::error::AppError::Custom(format!("Credential task failed: {e}"))
        })??;
        tokio::fs::remove_file(&legacy_path).await.map_err(|e| {
            crate::error::AppError::Custom(format!(
                "Secrets were migrated, but the legacy plaintext file could not be removed: {e}"
            ))
        })?;
        legacy_secrets
    } else {
        Value::Object(serde_json::Map::new())
    };

    let api_key = tokio::task::spawn_blocking(load_opencloud_api_key)
        .await
        .map_err(|e| crate::error::AppError::Custom(format!("Credential task failed: {e}")))??;
    if let Some(api_key) = api_key {
        let object = value.as_object_mut().ok_or_else(|| {
            crate::error::AppError::Custom("Profile secrets have an invalid root type".to_string())
        })?;
        object.insert("apiKey".to_string(), Value::String(api_key));

        #[cfg(target_os = "macos")]
        {
            let json_str = value.to_string();
            tokio::task::spawn_blocking(move || vault::absorb_api_key(&json_str)).await.map_err(
                |e| crate::error::AppError::Custom(format!("Credential task failed: {e}")),
            )??;
        }
    }

    Ok(value)
}

#[tauri::command]
#[specta::specta]
pub async fn load_profile_secrets(app: AppHandle) -> crate::error::Result<AnyValue> {
    let _guard = secrets_mutex().lock().await;
    Ok(AnyValue(load_profile_secrets_inner(&app).await?))
}

#[tauri::command]
#[specta::specta]
pub async fn save_profile_secrets(
    app: AppHandle,
    data: AnyValue,
) -> crate::error::Result<AnyValue> {
    let _guard = secrets_mutex().lock().await;
    let data = data.0;
    let mut all_secrets = load_profile_secrets_inner(&app).await?;

    if let (Some(all_obj), Some(data_obj)) = (all_secrets.as_object_mut(), data.as_object()) {
        for (key, value) in data_obj {
            if key != "action" && key != "secrets" {
                if matches!(key.as_str(), "profileCookies" | "accountSecrets") {
                    let target = all_obj
                        .entry(key.clone())
                        .or_insert_with(|| Value::Object(serde_json::Map::new()));
                    if let (Some(existing), Some(incoming)) =
                        (target.as_object_mut(), value.as_object())
                    {
                        for (entry_key, entry_value) in incoming {
                            existing.insert(entry_key.clone(), entry_value.clone());
                        }
                    } else {
                        all_obj.insert(key.clone(), value.clone());
                    }
                } else {
                    all_obj.insert(key.clone(), value.clone());
                }
            } else if key == "secrets" {
                if let Some(secrets_obj) = value.as_object() {
                    for (secret_key, secret_value) in secrets_obj {
                        all_obj.insert(secret_key.clone(), secret_value.clone());
                    }
                }
            }
        }
    } else if data.is_object() {
        all_secrets = data.clone();
    } else {
        return Err(crate::error::AppError::Custom(
            "Profile secrets payload must be an object".to_string(),
        ));
    }

    #[cfg(not(target_os = "macos"))]
    let api_key = all_secrets.get("apiKey").and_then(Value::as_str).map(str::to_string);
    let json_str = serde_json::to_string(&all_secrets)?;
    tokio::task::spawn_blocking(move || {
        save_store(&json_str)?;
        #[cfg(not(target_os = "macos"))]
        save_opencloud_api_key(api_key.as_deref())?;
        Ok::<(), crate::error::AppError>(())
    })
    .await
    .map_err(|e| crate::error::AppError::Custom(format!("Credential task failed: {e}")))??;

    let legacy_path = get_profile_secrets_path(&app)?;
    match tokio::fs::remove_file(legacy_path).await {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            return Err(crate::error::AppError::Custom(format!(
                "Secrets were saved, but the legacy plaintext file could not be removed: {e}"
            )))
        }
    }

    Ok(AnyValue(all_secrets))
}

#[tauri::command]
#[specta::specta]
pub async fn clear_profile_secrets(
    app: AppHandle,
    _profile_id: Option<String>,
) -> crate::error::Result<bool> {
    let _guard = secrets_mutex().lock().await;
    tokio::task::spawn_blocking(clear_store)
        .await
        .map_err(|e| crate::error::AppError::Custom(format!("Credential task failed: {e}")))??;

    let legacy_path = get_profile_secrets_path(&app)?;
    match tokio::fs::remove_file(legacy_path).await {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::split_chunks_by_bytes;

    #[test]
    fn chunking_respects_utf8_byte_limit_and_round_trips() {
        let input = format!("{}{}", "a".repeat(999), "🙂".repeat(20));
        let chunks = split_chunks_by_bytes(&input, 1_000);
        assert!(chunks.iter().all(|chunk| chunk.len() <= 1_000));
        assert_eq!(chunks.concat(), input);
    }

    #[test]
    fn chunking_handles_empty_values() {
        assert_eq!(split_chunks_by_bytes("", 1_000), vec![String::new()]);
    }
}
