pub mod app;
pub mod job;
pub mod logging;
pub mod profile;
pub mod secrets;

use keyring::Entry;
use regex::Regex;
use reqwest::header::{COOKIE, USER_AGENT};
use serde_json::Value;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use tauri::{AppHandle, Manager};
use tauri_plugin_dialog::DialogExt;

use crate::utils::build_roblox_cookie_header;

static REDACTION_REGEXES: OnceLock<Vec<(Regex, &'static str)>> = OnceLock::new();

pub(super) async fn read_json_file(path: &PathBuf) -> crate::error::Result<Value> {
    match tokio::fs::read_to_string(path).await {
        Ok(content) => Ok(serde_json::from_str(&content)?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            Ok(Value::Object(serde_json::Map::new()))
        }
        Err(e) => Err(e.into()),
    }
}

pub(super) async fn write_json_file(
    path: &Path,
    value: &impl serde::Serialize,
) -> crate::error::Result<()> {
    let bytes = serde_json::to_vec_pretty(value)?;
    let destination = path.to_owned();
    tokio::task::spawn_blocking(move || {
        crate::atomic_file::write(&destination, |writer| Ok(writer.write_all(&bytes)?))
    })
    .await
    .map_err(|error| error.to_string())?
}

static REDACTION_ENV_VARS: OnceLock<Vec<String>> = OnceLock::new();

pub(super) fn redact_log_message(message: &str) -> String {
    let mut redacted = message.to_string();

    let env_vars = REDACTION_ENV_VARS.get_or_init(|| {
        let mut vars = Vec::new();
        for key in ["USERPROFILE", "HOME"] {
            if let Ok(value) = std::env::var(key) {
                if !value.is_empty() {
                    vars.push(value);
                }
            }
        }
        for key in ["USERNAME", "USER"] {
            if let Ok(value) = std::env::var(key) {
                if value.len() > 2 {
                    vars.push(value);
                }
            }
        }
        vars
    });

    for value in env_vars {
        if redacted.contains(value.as_str()) {
            redacted = redacted.replace(value.as_str(), "####");
        }
    }

    let regexes = REDACTION_REGEXES.get_or_init(|| {
        let patterns = [
            (r"(?i)([a-z]:\\users\\)[^\\/\s]+", "$1####"),
            (r"(?i)(/users/)[^/\s]+", "$1####"),
            (r"(?i)(/home/)[^/\s]+", "$1####"),
            (r"(?i)(\b(?:user(?:name)?|display[_ -]?name|profile)\s*[:=]\s*)[^\s,;]+", "$1####"),
            (r"(?i)(\.roblosecurity=)[^\s,;]+", "$1####"),
            (r"(?i)(\b(?:x-api-key|api[_ -]?key)\s*[:=]\s*)[^\s,;]+", "$1####"),
        ];
        patterns
            .into_iter()
            .filter_map(|(pat, rep)| Regex::new(pat).ok().map(|r| (r, rep)))
            .collect()
    });

    for (regex, replacement) in regexes {
        let replaced = match regex.replace_all(&redacted, *replacement) {
            std::borrow::Cow::Borrowed(_) => None,
            std::borrow::Cow::Owned(value) => Some(value),
        };
        if let Some(value) = replaced {
            redacted = value;
        }
    }
    redacted
}

/// Expired log files are swept at most this often; scanning the whole logs
/// folder on every log line made logging cost grow with the number of jobs.
const LOG_CLEANUP_INTERVAL: std::time::Duration = std::time::Duration::from_secs(60 * 60);

fn log_cleanup_due(last_cleanup: &std::sync::Mutex<Option<std::time::Instant>>) -> bool {
    let Ok(mut last) = last_cleanup.lock() else {
        return false;
    };
    if last.is_some_and(|at| at.elapsed() < LOG_CLEANUP_INTERVAL) {
        return false;
    }
    *last = Some(std::time::Instant::now());
    true
}

pub fn append_log_entry(
    app: &AppHandle,
    level: &str,
    source: &str,
    message: &str,
) -> crate::error::Result<()> {
    append_redacted_log_entry(app, level, source, &redact_log_message(message))
}

/// Same as [`append_log_entry`] for a message that already went through
/// [`redact_log_message`].
pub(crate) fn append_redacted_log_entry(
    app: &AppHandle,
    level: &str,
    source: &str,
    redacted_message: &str,
) -> crate::error::Result<()> {
    static LAST_CLEANUP: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
    let logs_dir = app.path().app_data_dir()?.join("trapspoofer_logs");
    if log_cleanup_due(&LAST_CLEANUP) {
        std::fs::create_dir_all(&logs_dir)?;
        logging::cleanup_logs_dir(&logs_dir);
    }
    let now = chrono::Local::now();
    let file_path = logs_dir.join(format!("debug-{}.txt", now.format("%Y-%m-%d")));
    let mut file = match OpenOptions::new().create(true).append(true).open(&file_path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            std::fs::create_dir_all(&logs_dir)?;
            OpenOptions::new().create(true).append(true).open(&file_path)?
        }
        Err(error) => return Err(error.into()),
    };
    writeln!(
        file,
        "[{}] [{}] [{}] {}",
        now.format("%Y-%m-%d %H:%M:%S"),
        level.to_uppercase(),
        source,
        redacted_message
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{log_cleanup_due, logging::sanitized_context_pub, redact_log_message};

    #[test]
    fn log_cleanup_runs_at_most_once_per_interval() {
        let last = std::sync::Mutex::new(None);
        assert!(log_cleanup_due(&last));
        assert!(!log_cleanup_due(&last));
        if let Some(past) = std::time::Instant::now().checked_sub(super::LOG_CLEANUP_INTERVAL) {
            *last.lock().expect("cleanup clock") = Some(past);
            assert!(log_cleanup_due(&last));
            assert!(!log_cleanup_due(&last));
        }
    }

    #[test]
    fn redaction_leaves_clean_messages_untouched() {
        let message = "Processing asset 123 (4/10)";
        assert_eq!(redact_log_message(message), message);
    }

    #[test]
    fn redacts_identifying_paths_and_cookie_values() {
        let message = r#"C:\Users\private-name\project /Users/private-name/project /home/private-name/project username=private-name .ROBLOSECURITY=secret x-api-key=also-secret apiKey=another-secret"#;
        let redacted = redact_log_message(message);

        assert!(!redacted.contains("private-name"));
        assert!(!redacted.contains("secret"));
        assert!(redacted.contains("####"));
    }

    #[test]
    fn redacts_sensitive_support_report_context() {
        let context = serde_json::json!({
            "cookie": "secret-cookie",
            "apiKey": "secret-key",
            "nested": {
                "path": r"C:\Users\private-name\project"
            }
        });
        let redacted = sanitized_context_pub(Some(context)).to_string();

        assert!(!redacted.contains("secret"));
        assert!(!redacted.contains("private-name"));
        assert!(redacted.contains("####"));
    }
}
