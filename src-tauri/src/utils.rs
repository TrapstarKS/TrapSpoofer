use log::warn;
use reqwest::Response;
use std::collections::HashMap;
use std::path::Path;
use std::sync::OnceLock;
use tauri::{AppHandle, Emitter};

static LOCAL_CLIENT: OnceLock<reqwest::Client> = OnceLock::new();

static EXPLICIT_PROXY: OnceLock<std::sync::RwLock<Option<String>>> = OnceLock::new();

/// Shared clients keyed by proxy URL. Callers with and without a per-job
/// proxy used to evict each other from a single slot, which threw away pooled
/// connections and their TLS sessions on every switch.
static PROXY_CLIENTS: OnceLock<std::sync::RwLock<HashMap<Option<String>, reqwest::Client>>> =
    OnceLock::new();

type ClientsByTimeout = HashMap<(u128, Option<String>), reqwest::Client>;

/// Shared clients keyed by request timeout and proxy URL.
static TIMEOUT_CLIENTS: OnceLock<std::sync::Mutex<ClientsByTimeout>> = OnceLock::new();

/// Upper bound on cached clients; the cache is cleared when it is exceeded.
const MAX_CACHED_CLIENTS: usize = 16;

pub fn set_explicit_proxy(url: Option<String>) {
    let lock = EXPLICIT_PROXY.get_or_init(|| std::sync::RwLock::new(None));
    if let Ok(mut guard) = lock.write() {
        let normalized = url.and_then(|s| {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        });
        *guard = normalized;
    }
}

fn effective_proxy_url() -> Option<String> {
    if let Some(lock) = EXPLICIT_PROXY.get() {
        if let Ok(guard) = lock.read() {
            if let Some(url) = guard.as_ref() {
                return Some(url.clone());
            }
        }
    }
    system_proxy()
}

pub fn effective_reqwest_proxy() -> Option<reqwest::Proxy> {
    let url = effective_proxy_url()?;
    reqwest::Proxy::all(&url).ok()
}

fn new_client_with_timeout(
    timeout: std::time::Duration,
    proxy_url: Option<&str>,
) -> reqwest::Client {
    let mut builder = reqwest::Client::builder()
        .timeout(timeout)
        .pool_idle_timeout(std::time::Duration::from_secs(90))
        .pool_max_idle_per_host(32);
    if let Some(proxy) = proxy_url.and_then(|url| reqwest::Proxy::all(url).ok()) {
        builder = builder.proxy(proxy);
    }
    builder.build().unwrap_or_else(|_| reqwest::Client::new())
}

/// Client with a fixed request timeout. Clients are shared per timeout and
/// proxy so repeated lookups reuse pooled connections instead of opening a new
/// TLS session for every call.
pub fn build_client_with_timeout(timeout: std::time::Duration) -> reqwest::Client {
    let key = (timeout.as_millis(), effective_proxy_url());
    let cache = TIMEOUT_CLIENTS.get_or_init(|| std::sync::Mutex::new(HashMap::new()));
    let Ok(mut cached) = cache.lock() else {
        return new_client_with_timeout(timeout, key.1.as_deref());
    };
    if let Some(existing) = cached.get(&key) {
        return existing.clone();
    }
    if cached.len() >= MAX_CACHED_CLIENTS {
        cached.clear();
    }
    let created = new_client_with_timeout(timeout, key.1.as_deref());
    cached.insert(key, created.clone());
    created
}

fn build_client(proxy_url: Option<&str>) -> reqwest::Client {
    let mut builder = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .pool_idle_timeout(std::time::Duration::from_secs(90))
        .pool_max_idle_per_host(32);

    if let Some(url) = proxy_url {
        if !url.trim().is_empty() {
            if let Ok(proxy) = reqwest::Proxy::all(url.trim()) {
                builder = builder.proxy(proxy);
            }
        }
    }
    builder.build().unwrap_or_else(|_| reqwest::Client::new())
}

fn cached_proxy_client(proxy_url: Option<&str>) -> reqwest::Client {
    let key = proxy_url.map(str::trim).filter(|url| !url.is_empty()).map(str::to_string);
    let lock = PROXY_CLIENTS.get_or_init(|| std::sync::RwLock::new(HashMap::new()));

    if let Ok(read_guard) = lock.read() {
        if let Some(existing) = read_guard.get(&key) {
            return existing.clone();
        }
    }

    if let Ok(mut write_guard) = lock.write() {
        if let Some(existing) = write_guard.get(&key) {
            return existing.clone();
        }
        if write_guard.len() >= MAX_CACHED_CLIENTS {
            write_guard.clear();
        }
        let new_client = build_client(key.as_deref());
        write_guard.insert(key, new_client.clone());
        return new_client;
    }

    build_client(key.as_deref())
}

pub fn get_http_client() -> reqwest::Client {
    cached_proxy_client(effective_proxy_url().as_deref())
}

pub fn get_local_http_client() -> &'static reqwest::Client {
    LOCAL_CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .no_proxy()
            .timeout(std::time::Duration::from_secs(15))
            .pool_idle_timeout(std::time::Duration::from_secs(90))
            .pool_max_idle_per_host(8)
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    })
}

pub fn get_http_client_with_proxy(proxy_url: Option<&str>) -> reqwest::Client {
    cached_proxy_client(proxy_url)
}

#[cfg(windows)]
fn system_proxy() -> Option<String> {
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ, REG_DWORD,
        REG_EXPAND_SZ, REG_SZ,
    };

    fn encw(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    let subkey = encw("Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings");
    let enable_name = encw("ProxyEnable");
    let server_name = encw("ProxyServer");

    unsafe {
        let mut hkey: HKEY = std::ptr::null_mut();
        if RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_READ, &mut hkey) != 0 {
            return None;
        }

        let mut enabled: u32 = 0;
        let mut enabled_len: u32 = 4;
        let mut enabled_type: u32 = 0;
        let _ = RegQueryValueExW(
            hkey,
            enable_name.as_ptr(),
            std::ptr::null_mut(),
            &mut enabled_type,
            &mut enabled as *mut u32 as *mut u8,
            &mut enabled_len,
        );
        let proxy_enabled = enabled_type == REG_DWORD && enabled != 0;

        let mut server: Option<String> = None;
        if proxy_enabled {
            let mut buf = [0u16; 512];
            let mut buf_len: u32 = (buf.len() * 2) as u32;
            let mut server_type: u32 = 0;
            if RegQueryValueExW(
                hkey,
                server_name.as_ptr(),
                std::ptr::null_mut(),
                &mut server_type,
                buf.as_mut_ptr() as *mut u8,
                &mut buf_len,
            ) == 0
                && (server_type == REG_SZ || server_type == REG_EXPAND_SZ)
            {
                let nul = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
                let raw = String::from_utf16_lossy(&buf[..nul]);
                server = parse_wininet_proxy(&raw);
            }
        }

        RegCloseKey(hkey);
        server
    }
}

#[cfg(windows)]
fn parse_wininet_proxy(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }

    let entry = if raw.contains('=') {
        raw.split(';').find_map(|part| {
            let (key, val) = part.split_once('=')?;
            let val = val.trim();
            if val.is_empty() {
                return None;
            }
            let key = key.trim();
            if key.eq_ignore_ascii_case("https") || key.eq_ignore_ascii_case("http") {
                Some(val)
            } else {
                None
            }
        })
    } else {
        Some(raw)
    };

    entry.map(|addr| if addr.contains("://") { addr.to_string() } else { format!("http://{addr}") })
}

#[cfg(not(windows))]
const fn system_proxy() -> Option<String> {
    None
}

fn http_date_seconds(value: &str) -> Option<u64> {
    chrono::DateTime::parse_from_rfc2822(value).ok()?.timestamp().try_into().ok()
}

/// Milliseconds before the next request. Only a 429 without a usable deadline
/// gets a synthetic backoff. Callers pass a zero-based retry count.
#[must_use]
pub fn extract_retry_after(response: &Response, attempt: Option<u32>) -> Option<u64> {
    let header = |name: &str| response.headers().get(name)?.to_str().ok().map(str::trim);
    // Use the server's clock for absolute deadlines when available.
    let now = || {
        header("date")
            .and_then(http_date_seconds)
            .unwrap_or_else(|| chrono::Utc::now().timestamp().try_into().unwrap_or_default())
    };
    // Bound pathological inputs before converting to milliseconds. Real
    // server waits can exceed the two-minute cap on synthetic backoff.
    let delay_ms = |seconds: u64| (seconds > 0).then_some(seconds.min(86_400) * 1000);

    // A successful response can also tell us when to poll an operation.
    if let Some(value) = header("retry-after") {
        let seconds = value
            .parse::<u64>()
            .ok()
            .or_else(|| http_date_seconds(value).map(|deadline| deadline.saturating_sub(now())));
        if let Some(ms) = seconds.and_then(delay_ms) {
            return Some(ms);
        }
    }

    let throttled = response.status() == reqwest::StatusCode::TOO_MANY_REQUESTS;
    let exhausted = header("x-ratelimit-remaining")
        .and_then(|value| value.parse::<i64>().ok())
        .is_some_and(|remaining| remaining <= 0);
    if !throttled && !exhausted {
        return None;
    }

    if let Some(reset) = header("x-ratelimit-reset").and_then(|v| v.parse::<u64>().ok()) {
        // Roblox reports seconds remaining. Keep support for ten-digit
        // Unix timestamps from endpoints using absolute reset times.
        let seconds = if reset >= 1_000_000_000 { reset.saturating_sub(now()) } else { reset };
        if let Some(ms) = delay_ms(seconds) {
            return Some(ms);
        }
    }

    throttled.then(|| {
        // Leave room for jitter even when repeated throttling hits the cap.
        let base_ms = (2_000_u64 << attempt.unwrap_or(0).min(6)).min(96_000);
        base_ms + rand::random_range(0..=base_ms / 4)
    })
}

#[must_use]
pub fn build_roblox_cookie_header(cookie_value: &str) -> String {
    let normalized = normalize_roblox_cookie(cookie_value);
    if normalized.is_empty() {
        String::new()
    } else {
        format!(".ROBLOSECURITY={normalized}")
    }
}

#[must_use]
pub fn normalize_roblox_cookie(cookie_value: &str) -> String {
    let trimmed = cookie_value.trim().trim_matches(|c| c == '\'' || c == '"');

    let prefix = ".ROBLOSECURITY=";
    let normalized = if let Some(idx) = trimmed.find(prefix) {
        let rest = &trimmed[idx + prefix.len()..];
        if let Some(end_idx) = rest.find(';') {
            &rest[..end_idx]
        } else {
            rest
        }
    } else {
        trimmed
    };

    normalized.trim().to_string()
}

#[must_use]
pub fn sanitize_filename(filename: &str) -> String {
    let mut safe = String::new();
    for c in filename.chars() {
        if matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' | '\x00'..='\x1F') {
            safe.push('_');
        } else {
            safe.push(c);
        }
    }

    let trimmed = safe.trim_end_matches(|c: char| c == '.' || c.is_whitespace());
    if trimmed.is_empty() {
        "untitled".to_string()
    } else {
        trimmed.chars().take(180).collect()
    }
}

pub async fn clear_downloads_directory(dir_path: &Path) -> Result<bool, String> {
    if !dir_path.exists() {
        if let Err(e) = tokio::fs::create_dir_all(dir_path).await {
            return Err(format!("Failed to create directory: {e}"));
        }
        return Ok(true);
    }

    match tokio::fs::read_dir(dir_path).await {
        Ok(mut entries) => {
            while let Ok(Some(entry)) = entries.next_entry().await {
                let path = entry.path();
                if path.is_file() {
                    let _ = tokio::fs::remove_file(path).await;
                } else if path.is_dir() {
                    let _ = tokio::fs::remove_dir_all(path).await;
                }
            }
            Ok(true)
        }
        Err(e) => {
            warn!("Error reading directory {}: {}", dir_path.display(), e);
            Err(e.to_string())
        }
    }
}

pub fn check_for_roblosecurity_update(app: &AppHandle, resp: &Response, original_cookie: &str) {
    let original_val = original_cookie.strip_prefix(".ROBLOSECURITY=").unwrap_or(original_cookie);

    for val in &resp.headers().get_all(reqwest::header::SET_COOKIE) {
        if let Ok(cookie_str) = val.to_str() {
            if let Some(rest) = cookie_str.strip_prefix(".ROBLOSECURITY=") {
                let new_cookie = rest.split_once(';').map_or(rest, |(v, _)| v);
                if !new_cookie.is_empty() && new_cookie != original_val {
                    let _ = app.emit("roblosecurity-updated", new_cookie);
                }
            }
        }
    }
}

pub fn extract_human_error(err_val: &serde_json::Value, status: Option<u16>) -> String {
    extract_human_error_inner(err_val, status, 0)
}

fn extract_human_error_inner(
    err_val: &serde_json::Value,
    status: Option<u16>,
    depth: u8,
) -> String {
    if let Some(err_str) = err_val.as_str() {
        return err_str.to_string();
    }

    if let Some(errors) = err_val.get("errors").and_then(|e| e.as_array()) {
        if let Some(first_err) = errors.first() {
            if let Some(msg) = first_err.get("message").and_then(|m| m.as_str()) {
                if !msg.trim().is_empty() {
                    return msg.to_string();
                }
            }
            if let Some(msg) = first_err.get("userFacingMessage").and_then(|m| m.as_str()) {
                if !msg.trim().is_empty() {
                    return msg.to_string();
                }
            }
        }
    }

    if let Some(msg) = err_val.get("message").and_then(|m| m.as_str()) {
        if !msg.trim().is_empty() {
            return msg.to_string();
        }
    }

    if let Some(msg) = err_val.get("userFacingMessage").and_then(|m| m.as_str()) {
        if !msg.trim().is_empty() {
            return msg.to_string();
        }
    }

    if depth < 3 {
        if let Some(obj) = err_val.as_object() {
            for (_, value) in obj {
                let nested = extract_human_error_inner(value, None, depth + 1);
                if !nested.starts_with("HTTP ")
                    && nested != "An unexpected error occurred. Please verify your connection and try again."
                {
                    return nested;
                }
            }
        }
    }

    if let Some(code) = status {
        return match code {
            401 => "Your Roblox session or cookie has expired. Please sign in again or update your .ROBLOSECURITY cookie.".to_string(),
            403 => "Access denied (HTTP 403). You do not have permission to access or modify this asset, or your credentials lack required scopes.".to_string(),
            404 => "Asset or endpoint not found (HTTP 404). Please verify that the asset ID exists and is accessible.".to_string(),
            429 => "Roblox rate limit reached (HTTP 429). Please wait a moment before retrying.".to_string(),
            500..=599 => format!("Roblox servers encountered a temporary issue (HTTP {code}). Please try again shortly."),
            _ => format!("Request failed with HTTP {code}."),
        };
    }

    "An unexpected error occurred. Please verify your connection and try again.".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn response_with_headers(status: u16, headers: &[(&str, &str)]) -> Response {
        let mut builder = axum::http::Response::builder().status(status);
        for &(name, value) in headers {
            builder = builder.header(name, value);
        }
        Response::from(builder.body("").expect("test response"))
    }

    #[test]
    fn retry_after_takes_priority_including_on_pending_operations() {
        for status in [200, 202, 429, 503] {
            let response = response_with_headers(
                status,
                &[("retry-after", " 180 "), ("x-ratelimit-reset", "10")],
            );
            assert_eq!(extract_retry_after(&response, None), Some(180_000));
        }
    }

    #[test]
    fn absolute_retry_deadlines_use_the_response_clock() {
        let date = ("date", "Sun, 02 Oct 2016 14:44:11 GMT");
        let response =
            response_with_headers(503, &[date, ("retry-after", "Sun, 02 Oct 2016 14:44:22 GMT")]);
        assert_eq!(extract_retry_after(&response, None), Some(11_000));

        let response = response_with_headers(429, &[date, ("x-ratelimit-reset", "1475419460")]);
        assert_eq!(extract_retry_after(&response, None), Some(9_000));
    }

    #[test]
    fn roblox_reset_is_relative_and_applies_only_to_exhausted_quota_or_429() {
        let reset = ("x-ratelimit-reset", "20");
        for (remaining, expected) in [("1", None), ("0", Some(20_000))] {
            let response =
                response_with_headers(200, &[("x-ratelimit-remaining", remaining), reset]);
            assert_eq!(extract_retry_after(&response, None), expected);
        }
        let response = response_with_headers(200, &[("x-ratelimit-remaining", "0")]);
        assert_eq!(extract_retry_after(&response, None), None);
        let date = ("date", "Sun, 02 Oct 2016 14:45:00 GMT");
        for invalid in ["0", "invalid", "Sun, 02 Oct 2016 14:44:11 GMT"] {
            let response = response_with_headers(429, &[date, ("retry-after", invalid), reset]);
            assert_eq!(extract_retry_after(&response, None), Some(20_000));
        }
    }

    #[test]
    fn missing_deadlines_back_off_only_on_429_and_stay_bounded() {
        let response = response_with_headers(503, &[]);
        assert_eq!(extract_retry_after(&response, None), None);
        let response = response_with_headers(429, &[("x-ratelimit-reset", "0")]);
        for (attempt, range) in
            [(0, 2_000..=2_500), (1, 4_000..=5_000), (u32::MAX, 96_000..=120_000)]
        {
            let delay = extract_retry_after(&response, Some(attempt)).expect("429 backoff");
            assert!(range.contains(&delay));
        }
        let response = response_with_headers(429, &[("retry-after", "18446744073709551615")]);
        assert_eq!(extract_retry_after(&response, None), Some(86_400_000));
    }

    #[test]
    fn test_sanitize_filename() {
        assert_eq!(sanitize_filename("valid_name.txt"), "valid_name.txt");
        assert_eq!(sanitize_filename("invalid<name>.txt"), "invalid_name_.txt");
        assert_eq!(sanitize_filename("test?file*name.txt"), "test_file_name.txt");
        assert_eq!(sanitize_filename(".."), "untitled");
    }

    #[test]
    fn test_normalize_roblox_cookie() {
        assert_eq!(normalize_roblox_cookie("cookie_value"), "cookie_value");
        assert_eq!(
            normalize_roblox_cookie(
                ".ROBLOSECURITY=_|WARNING:-DO-NOT-SHARE-THIS|_; domain=.roblox.com"
            ),
            "_|WARNING:-DO-NOT-SHARE-THIS|_"
        );
        assert_eq!(
            normalize_roblox_cookie("'_|WARNING:-DO-NOT-SHARE-THIS|_'"),
            "_|WARNING:-DO-NOT-SHARE-THIS|_"
        );
    }

    #[test]
    fn test_extract_human_error() {
        let json_with_message = serde_json::json!({ "message": "Asset is not found." });
        assert_eq!(extract_human_error(&json_with_message, Some(404)), "Asset is not found.");

        let json_with_errors = serde_json::json!({
            "errors": [{ "userFacingMessage": "You do not own this asset." }]
        });
        assert_eq!(extract_human_error(&json_with_errors, Some(403)), "You do not own this asset.");

        let empty_json = serde_json::json!({});
        assert_eq!(
            extract_human_error(&empty_json, Some(401)),
            "Your Roblox session or cookie has expired. Please sign in again or update your .ROBLOSECURITY cookie."
        );
        assert_eq!(
            extract_human_error(&empty_json, Some(429)),
            "Roblox rate limit reached (HTTP 429). Please wait a moment before retrying."
        );
        assert_eq!(
            extract_human_error(&empty_json, None),
            "An unexpected error occurred. Please verify your connection and try again."
        );
    }

    #[test]
    fn proxy_clients_are_shared_per_normalized_proxy_url() {
        let _ = get_http_client_with_proxy(Some("   "));
        let _ = get_http_client_with_proxy(Some(" http://127.0.0.1:9 "));
        let _ = get_http_client_with_proxy(Some("http://127.0.0.1:9"));
        let clients = PROXY_CLIENTS.get().expect("client cache").read().expect("client lock");
        assert!(clients.contains_key(&None), "blank proxy URLs share the direct client");
        assert!(clients.contains_key(&Some("http://127.0.0.1:9".to_string())));
        assert!(!clients.keys().flatten().any(|url| url.trim() != url.as_str()));
    }
}
