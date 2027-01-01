//! A single admission point for create attempts from the asset processor
//! and the local-file publisher. The HTTP implementations differ because
//! local publishing must persist receipts and handle model bundles.
use super::quota::ReportedLimit;
use super::report::{AuthKind, UploadJob};
use super::session::{SessionAttempt, SessionUploads};
use super::{emit_spoofer_log, UploadAuth};
use crate::commands::ipc::job::state::{cancellation, wait_if_paused};
use crate::commands::spoofer::{
    self,
    publish_limit::{Limiter, Permit},
    AdaptivePermit,
};
use futures::FutureExt;
use reqwest::{Response, StatusCode};
use std::time::Duration;
use tauri::AppHandle;
use tokio::time::Instant;

pub(crate) struct CreatePermit<'a> {
    shared: Permit<'a>,
    adaptive: Option<AdaptivePermit>,
    attempt: Option<SessionAttempt<'a>>,
    dispatched: bool,
    sent_at: Option<Instant>,
    job: Option<&'a UploadJob>,
    auth: AuthKind,
    app: Option<&'a AppHandle>,
    job_id: Option<&'a str>,
}

enum Wait<'a> {
    Paused,
    Pacing(&'a SessionUploads, Instant),
}

pub(crate) async fn acquire_create<'a>(
    app: Option<&'a AppHandle>,
    job_id: Option<&'a str>,
    job: Option<&'a UploadJob>,
    auth: &mut UploadAuth,
    limiter: &'a Limiter,
) -> Option<CreatePermit<'a>> {
    let session = job.and_then(|job| job.session.as_ref());
    let acquire = async {
        let _turn = match session {
            Some(session) => Some(session.budget.turn.lock().await),
            None => None,
        };
        loop {
            if let Some(id) = job_id {
                wait_if_paused(id).await.ok()?;
            }
            // Offline publishers inject their own limiter and never change
            // the application's adaptive concurrency or cooldown.
            let adaptive = match app {
                Some(_) => Some(spoofer::acquire_upload_permit().await),
                None => None,
            };
            let admission = limiter
                .acquire_if(|| {
                    // A pause may have started while waiting on the shared quota.
                    if job_id.is_some_and(|id| {
                        !matches!(wait_if_paused(id).now_or_never(), Some(Ok(())))
                    }) {
                        return Err(Wait::Paused);
                    }
                    session
                        .map(|session| {
                            session.reserve().map_err(|until| Wait::Pacing(session, until))
                        })
                        .transpose()
                })
                .await;
            match admission {
                Ok((shared, attempt)) => {
                    if let Some(session) = session {
                        session.sync_csrf(auth);
                        if let Some(app) = app {
                            session.emit_pacing(app, job_id);
                        }
                    }
                    return Some(CreatePermit {
                        shared,
                        adaptive,
                        attempt,
                        dispatched: false,
                        sent_at: None,
                        job,
                        auth: AuthKind::from(&*auth),
                        app,
                        job_id,
                    });
                }
                Err(Wait::Paused) => {}
                Err(Wait::Pacing(session, until)) => {
                    drop(adaptive);
                    if let Some(app) = app {
                        session.emit_pacing(app, job_id);
                    }
                    session.budget.wait_for_change(until).await;
                }
            }
        }
    };
    let Some(id) = job_id else { return acquire.await };
    tokio::select! {
        permit = acquire => permit,
        () = cancellation(id) => None,
    }
}

impl CreatePermit<'_> {
    pub(crate) fn sent(&mut self) {
        self.dispatched = true;
        if let Some(attempt) = &mut self.attempt {
            attempt.sent();
        }
    }

    pub(crate) fn observe(&mut self, response: &Response, throttles: u32) -> Option<u64> {
        let status = response.status();
        let mut retry_after = crate::utils::extract_retry_after(response, Some(throttles));
        let exhausted = response
            .headers()
            .get("x-ratelimit-remaining")
            .and_then(|v| v.to_str().ok()?.trim().parse::<i64>().ok())
            .is_some_and(|remaining| remaining <= 0);
        // Install all shared deadlines before a response wakes session waiters.
        self.shared.observe(response.headers());
        if status == StatusCode::TOO_MANY_REQUESTS {
            let wait = Duration::from_millis(retry_after.unwrap_or(2_000).max(500));
            let wait = self.shared.throttled_for(wait).as_millis() as u64;
            retry_after = Some(wait);
            if self.adaptive.is_some() {
                spoofer::record_upload_rate_limit(wait);
            }
        } else if let Some(ms) = retry_after.filter(|_| exhausted || !status.is_success()) {
            // On successful 202 responses Retry-After can refer to polling.
            self.shared.pause(Duration::from_millis(ms));
            if self.adaptive.is_some() {
                spoofer::record_explicit_rate_limit(ms);
            }
        }

        let limit = ReportedLimit::parse(response.headers());
        self.sent_at =
            self.attempt.take().map(|attempt| attempt.observe(response, &limit, retry_after));
        if let Some(job) = self.job {
            job.record(self.auth, response, &limit);
        }
        if let Some(app) = self.app {
            if let Some(session) = self.job.and_then(|job| job.session.as_ref()) {
                session.emit_pacing(app, self.job_id);
            }
            let (channel, label) = match self.auth {
                AuthKind::Session => ("session-upload-quota", "Roblox session"),
                AuthKind::Key => ("key-upload-quota", "Open Cloud API key"),
            };
            if limit.count.is_some() && spoofer::should_log_rate_limit_warning(channel) {
                emit_spoofer_log(
                    app,
                    "info",
                    &format!("Roblox create limit for {label}: {limit}."),
                );
            }
        }
        retry_after
    }

    pub(crate) fn accepted(self) {
        if let (Some(session), Some(sent)) =
            (self.job.and_then(|job| job.session.as_ref()), self.sent_at)
        {
            session.accepted(sent);
            if let Some(app) = self.app {
                session.emit_pacing(app, self.job_id);
            }
        }
        self.shared.succeeded();
        if self.adaptive.is_some() {
            spoofer::record_upload_success();
        }
    }
}

impl Drop for CreatePermit<'_> {
    fn drop(&mut self) {
        if !self.dispatched {
            self.shared.cancel_start();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::FutureExt;
    use tokio::time::advance;

    #[tokio::test(start_paused = true)]
    async fn cancelled_and_paced_attempts_do_not_spend_shared_slots() {
        let job = UploadJob::standalone("", None);
        let mut auth = UploadAuth::new(None, "test-session", "").expect("session");
        let limit = Limiter::new(2, 2);
        drop(
            acquire_create(None, None, Some(&job), &mut auth, &limit)
                .await
                .expect("pre-dispatch reservation"),
        );

        let mut first =
            acquire_create(None, None, Some(&job), &mut auth, &limit).await.expect("first POST");
        first.sent();
        let response = axum::http::Response::builder()
            .header("x-ratelimit-limit", "2;w=1")
            .body("")
            .expect("response");
        first.observe(&response.into(), 0);
        first.accepted();
        assert!(!limit.cooling_down());

        // The session is pacing, but there is still one shared slot.
        assert!(acquire_create(None, None, Some(&job), &mut auth, &limit).now_or_never().is_none());
        assert!(!limit.cooling_down());
        advance(Duration::from_millis(600)).await;
        let mut second = acquire_create(None, None, Some(&job), &mut auth, &limit)
            .now_or_never()
            .flatten()
            .expect("second POST");
        second.sent();
        drop(second); // A network failure after dispatch still counts.
        assert!(limit.cooling_down());
    }

    #[tokio::test(start_paused = true)]
    async fn throttling_blocks_both_auth_modes_but_poll_hints_do_not() {
        let job = UploadJob::standalone("", None);
        let mut session = UploadAuth::new(None, "test-session", "").expect("session");
        let mut key = UploadAuth::ApiKey("test-key".into());
        let limit = Limiter::new(3, 100);
        let mut first = acquire_create(None, None, Some(&job), &mut session, &limit)
            .await
            .expect("session POST");
        first.sent();
        let response = axum::http::Response::builder()
            .status(429)
            .header("x-ratelimit-reset", "10")
            .body("")
            .expect("response");
        assert_eq!(first.observe(&response.into(), 0), Some(10_000));
        drop(first);

        advance(Duration::from_secs(9)).await;
        assert!(acquire_create(None, None, None, &mut key, &limit).now_or_never().is_none());
        advance(Duration::from_secs(1)).await;
        let mut second = acquire_create(None, None, None, &mut key, &limit)
            .now_or_never()
            .flatten()
            .expect("key POST");
        second.sent();
        let response = axum::http::Response::builder()
            .status(202)
            .header("retry-after", "4")
            .body("")
            .expect("response");
        assert_eq!(second.observe(&response.into(), 0), Some(4_000));
        second.accepted();
        assert!(!limit.cooling_down());
    }
}
