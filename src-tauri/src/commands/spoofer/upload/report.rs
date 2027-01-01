//! A separate shareable log, strictly limited to the five requested fields.
//! No request/response dumps, URLs, asset identifiers, account IDs or timestamps.
use super::quota::ReportedLimit;
use super::session::{SessionUploadStats, SessionUploads};
use super::UploadAuth;
use reqwest::Response;
use serde::Serialize;
use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum AuthKind {
    Session,
    Key,
}

impl From<&UploadAuth> for AuthKind {
    fn from(auth: &UploadAuth) -> Self {
        match auth {
            UploadAuth::Cookie { .. } => Self::Session,
            UploadAuth::ApiKey(_) => Self::Key,
        }
    }
}

#[derive(Serialize)]
struct ResponseLine<'a> {
    auth: AuthKind,
    status: u16,
    limit: Option<&'a str>,
    remaining: Option<i64>,
    reset: Option<u64>,
}

#[derive(Default)]
struct Log {
    auth: Option<AuthKind>,
    file: Option<BufWriter<File>>,
    failed: bool,
}

pub(crate) struct UploadJob {
    pub(super) session: Option<SessionUploads>,
    path: Option<PathBuf>,
    log: Mutex<Log>,
}

pub(crate) struct Summary {
    pub(crate) auth: Option<AuthKind>,
    pub(crate) path: Option<PathBuf>,
    pub(crate) stats: Option<SessionUploadStats>,
}

impl UploadJob {
    pub(crate) fn new(job_log: &Path, api_key: &str, account_id: Option<&str>) -> Arc<Self> {
        let mut path = job_log.with_extension("uploads.txt");
        // A rerun may reuse a job ID. Never mix responses from separate jobs.
        if path.exists() {
            path = job_log.with_extension(format!("{}.uploads.txt", uuid::Uuid::new_v4()));
        }
        Arc::new(Self {
            session: SessionUploads::for_job(api_key, account_id),
            path: Some(path),
            log: Mutex::default(),
        })
    }

    /// A standalone command still participates in pacing but has no job log.
    pub(super) fn standalone(api_key: &str, account_id: Option<&str>) -> Self {
        Self {
            session: SessionUploads::for_job(api_key, account_id),
            path: None,
            log: Mutex::default(),
        }
    }

    pub(crate) fn confirmed(&self) {
        if let Some(session) = &self.session {
            session.confirmed();
        }
    }

    pub(crate) fn refresh_csrf(&self, auth: &mut UploadAuth, response: &Response) -> bool {
        match &self.session {
            Some(session) => session.refresh_csrf(auth, response),
            None => auth.refresh_csrf(response),
        }
    }

    pub(crate) fn current_csrf(&self, initial: &str) -> String {
        self.session
            .as_ref()
            .and_then(SessionUploads::latest_csrf)
            .unwrap_or_else(|| initial.into())
    }

    /// Called only on create POST responses, including rejected attempts.
    /// Logging failures never cause a retry of a non-idempotent POST.
    pub(super) fn record(&self, auth: AuthKind, response: &Response, limit: &ReportedLimit) {
        let Some(path) = &self.path else { return };
        let header = |name: &str| response.headers().get(name)?.to_str().ok().map(str::trim);
        let line = ResponseLine {
            auth,
            status: response.status().as_u16(),
            limit: limit.normalized.as_deref(),
            remaining: header("x-ratelimit-remaining").and_then(|v| v.parse().ok()),
            reset: header("x-ratelimit-reset").and_then(|v| v.parse().ok()),
        };
        let mut log = self.log.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        log.auth = Some(auth);
        if log.failed {
            return;
        }
        let mut write = || -> io::Result<()> {
            let file = match &mut log.file {
                Some(file) => file,
                None => log.file.insert(BufWriter::new(File::create_new(path)?)),
            };
            serde_json::to_writer(&mut *file, &line)?;
            file.write_all(b"\n")
        };
        if let Err(error) = write() {
            log.failed = true;
            log::warn!("Could not write upload limits ({:?})", error.kind());
        }
    }

    pub(crate) fn finish(&self) -> Summary {
        if let Some(session) = &self.session {
            super::session_cache::touch(&session.budget);
        }
        let mut log = self.log.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let path = log.file.take().and_then(|mut file| {
            if let Err(error) = file.flush() {
                log::warn!("Could not flush upload limits ({:?})", error.kind());
                return None;
            }
            (!log.failed).then(|| self.path.clone()).flatten()
        });
        Summary {
            path,
            auth: log.auth,
            stats: self.session.as_ref().and_then(SessionUploads::stats),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn add_response(job: &UploadJob, auth: &UploadAuth, response: Response) {
        let limit = ReportedLimit::parse(response.headers());
        job.record(auth.into(), &response, &limit);
    }

    #[test]
    fn writes_only_allowlisted_fields_per_response_even_on_retries() {
        let path = std::env::temp_dir().join(format!("job-{}.txt", uuid::Uuid::new_v4()));
        let job = UploadJob::new(&path, "", None);
        let auth = UploadAuth::new(None, "synthetic-cookie", "test-token").expect("cookie");
        add_response(
            &job,
            &auth,
            axum::http::Response::builder()
                .status(429)
                .header("x-ratelimit-limit", "100, 100;w=60, 100;w=60")
                .header("x-ratelimit-remaining", "0")
                .header("x-ratelimit-reset", "17")
                .header("set-cookie", "synthetic-cookie")
                .header("x-csrf-token", "test-token")
                .header("retry-after", "123")
                .body("private error")
                .expect("response")
                .into(),
        );
        add_response(
            &job,
            &auth,
            axum::http::Response::builder()
                .status(202)
                .header("x-ratelimit-limit", "invalid;w=secret")
                .header("x-ratelimit-remaining", "test-cookie")
                .header("x-ratelimit-reset", "test-token")
                .body("private receipt")
                .expect("response")
                .into(),
        );
        let summary = job.finish();
        assert!(matches!(summary.auth, Some(AuthKind::Session)));
        let output = summary.path.expect("limits log");
        let content = std::fs::read_to_string(&output).expect("read");
        std::fs::remove_file(output).expect("cleanup");
        let rows = content
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).expect("row"))
            .collect::<Vec<_>>();
        assert_eq!(
            rows,
            vec![
                json!({"auth":"session","status":429,"limit":"100, 100;w=60, 100;w=60","remaining":0,"reset":17}),
                json!({"auth":"session","status":202,"limit":null,"remaining":null,"reset":null}),
            ]
        );
    }

    #[test]
    fn key_jobs_are_identified_without_credentials_and_cache_hits_have_no_log() {
        let path = std::env::temp_dir().join(format!("job-{}.txt", uuid::Uuid::new_v4()));
        let cache_hit = UploadJob::new(&path, "", None).finish();
        assert!(cache_hit.path.is_none() && cache_hit.auth.is_none() && cache_hit.stats.is_none());
        let job = UploadJob::new(&path, "private-key", None);
        let auth = UploadAuth::new(Some("private-key"), "", "").expect("key");
        add_response(
            &job,
            &auth,
            axum::http::Response::builder()
                .status(201)
                .header("x-ratelimit-limit", "42;secret=private-key")
                .header("x-api-key", "private-key")
                .body("")
                .expect("response")
                .into(),
        );
        let summary = job.finish();
        assert!(matches!(summary.auth, Some(AuthKind::Key)));
        assert!(summary.stats.is_none());
        let file = summary.path.expect("file");
        let row = std::fs::read_to_string(&file).expect("read");
        std::fs::remove_file(file).expect("cleanup");
        assert_eq!(
            serde_json::from_str::<Value>(&row).expect("row"),
            json!({"auth":"key","status":201,"limit":"42","remaining":null,"reset":null})
        );
    }
}
