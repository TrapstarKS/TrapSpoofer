//! Per-job state for the cookie-authenticated create endpoint. Only aggregate
//! measurements leave this module. Authentication never enters a report.
use super::quota::{ReportedLimit, ReportedWindow};
use super::session_budget::{Pacing, SessionBudget};
use super::UploadAuth;
use reqwest::{Response, StatusCode};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tauri::Emitter;
use tokio::time::Instant;

const MINUTE: Duration = Duration::from_secs(60);

#[derive(Default)]
pub(crate) struct SessionUploads {
    pub(super) budget: Arc<SessionBudget>,
    last_pacing: Mutex<Option<(Pacing, Instant)>>,
    refreshed_csrf: Mutex<Option<String>>,
    measurements: Mutex<Measurements>,
}

#[derive(Default)]
struct Measurements {
    start: Option<Instant>,
    last_activity: Option<Instant>,
    attempts: usize,
    throttled: usize,
    accepted: Throughput,
    confirmed: Throughput,
    limits: Vec<ReportedWindow>,
    unspecified_limit: Option<u64>,
}

/// Keep only timestamps from the last minute. The one-second window is
/// a suffix of the minute, so each confirmation is processed O(1) times.
#[derive(Default)]
struct Throughput {
    count: usize,
    minute: VecDeque<Instant>,
    second: VecDeque<Instant>,
    peak_second: usize,
    peak_minute: usize,
}

impl Throughput {
    fn record(&mut self, now: Instant) {
        self.count += 1;
        for (queue, span) in
            [(&mut self.second, Duration::from_secs(1)), (&mut self.minute, MINUTE)]
        {
            while queue.front().is_some_and(|&t| now.duration_since(t) >= span) {
                queue.pop_front();
            }
            queue.push_back(now);
        }
        self.peak_second = self.peak_second.max(self.second.len());
        self.peak_minute = self.peak_minute.max(self.minute.len());
    }
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SessionUploadStats {
    attempts: usize,
    accepted: usize,
    confirmed: usize,
    throttled: usize,
    observed_seconds: f64,
    peak_accepted_per_second: usize,
    peak_confirmed_per_second: usize,
    #[serde(rename = "bestAcceptedPerSecond60s")]
    best_accepted_per_second_60s: Option<f64>,
    #[serde(rename = "bestConfirmedPerSecond60s")]
    best_confirmed_per_second_60s: Option<f64>,
    limits: Vec<ReportedWindow>,
    unspecified_limit: Option<u64>,
}

impl SessionUploads {
    pub(super) fn for_job(api_key: &str, account_id: Option<&str>) -> Option<Self> {
        api_key.trim().is_empty().then(|| Self {
            budget: super::session_cache::for_account(account_id),
            ..Self::default()
        })
    }

    pub(super) fn emit_pacing(&self, app: &tauri::AppHandle, job_id: Option<&str>) {
        let Some(job_id) = job_id else { return };
        let pacing = self.budget.pacing();
        let mut last = self.last_pacing.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let now = Instant::now();
        if let Some((previous, at)) = *last {
            if previous == pacing
                || (previous.mode == pacing.mode
                    && now.duration_since(at) < Duration::from_millis(500))
            {
                return;
            }
        }
        *last = Some((pacing, now));
        drop(last);
        let _ = app.emit(
            "session-upload-pacing",
            serde_json::json!({
                "jobId": job_id, "mode": pacing.mode, "targetPerSecond": pacing.target_per_second
            }),
        );
    }

    fn measurements(&self) -> MutexGuard<'_, Measurements> {
        self.measurements.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(super) fn latest_csrf(&self) -> Option<String> {
        self.refreshed_csrf.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    pub(super) fn sync_csrf(&self, auth: &mut UploadAuth) {
        if let (UploadAuth::Cookie { csrf, .. }, Some(latest)) = (auth, self.latest_csrf()) {
            *csrf = latest;
        }
    }

    /// A late 403 from a request sent before a refresh cannot roll back the
    /// current token. Only reuse tokens within this job's selected session.
    pub(super) fn refresh_csrf(&self, auth: &mut UploadAuth, response: &Response) -> bool {
        if response.status() != StatusCode::FORBIDDEN
            || !response.headers().contains_key("x-csrf-token")
        {
            return false;
        }
        let mut current =
            self.refreshed_csrf.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let (UploadAuth::Cookie { csrf, .. }, Some(latest)) = (&mut *auth, &*current) {
            if latest != csrf {
                csrf.clone_from(latest);
                return true;
            }
        }
        if !auth.refresh_csrf(response) {
            return false;
        }
        if let UploadAuth::Cookie { csrf, .. } = auth {
            *current = Some(csrf.clone());
        }
        true
    }

    pub(super) fn reserve(&self) -> Result<SessionAttempt<'_>, Instant> {
        let start = self.budget.reserve()?;
        Ok(SessionAttempt { session: self, phase: Phase::Reserved, start })
    }

    pub(super) fn accepted(&self, sent: Instant) {
        self.budget.accepted(sent);
        let mut m = self.measurements();
        let now = Instant::now();
        m.last_activity = Some(now);
        m.accepted.record(now);
    }

    pub(super) fn confirmed(&self) {
        let mut m = self.measurements();
        let now = Instant::now();
        m.last_activity = Some(now);
        m.confirmed.record(now);
    }

    pub(crate) fn stats(&self) -> Option<SessionUploadStats> {
        let m = self.measurements();
        let start = m.start?;
        // A long post-processing or permissions stage must not turn a short
        // upload burst into a full minute of observations.
        let elapsed = m.last_activity.unwrap_or(start).duration_since(start);
        let best_rate =
            |series: &Throughput| (elapsed >= MINUTE).then_some(series.peak_minute as f64 / 60.0);
        Some(SessionUploadStats {
            attempts: m.attempts,
            accepted: m.accepted.count,
            confirmed: m.confirmed.count,
            throttled: m.throttled,
            observed_seconds: elapsed.as_secs_f64(),
            peak_accepted_per_second: m.accepted.peak_second,
            peak_confirmed_per_second: m.confirmed.peak_second,
            best_accepted_per_second_60s: best_rate(&m.accepted),
            best_confirmed_per_second_60s: best_rate(&m.confirmed),
            limits: m.limits.clone(),
            unspecified_limit: m.unspecified_limit,
        })
    }
}

enum Phase {
    Reserved,
    Sent,
    Answered,
}

pub(super) struct SessionAttempt<'a> {
    session: &'a SessionUploads,
    phase: Phase,
    start: Instant,
}

impl SessionAttempt<'_> {
    pub(super) fn sent(&mut self) {
        self.phase = Phase::Sent;
        let mut m = self.session.measurements();
        let now = Instant::now();
        m.start.get_or_insert(now);
        m.last_activity = Some(now);
        m.attempts += 1;
    }

    pub(super) fn observe(
        mut self,
        response: &Response,
        limit: &ReportedLimit,
        retry_after: Option<u64>,
    ) -> Instant {
        self.phase = Phase::Answered;
        let throttle = (response.status() == StatusCode::TOO_MANY_REQUESTS)
            .then(|| Duration::from_millis(retry_after.unwrap_or(2000).max(500)));
        self.session.budget.observe(self.start, response.headers(), limit, throttle);
        let mut m = self.session.measurements();
        m.last_activity = Some(Instant::now());
        if response.status() == StatusCode::TOO_MANY_REQUESTS {
            m.throttled += 1;
        }
        if limit.windows.is_empty() {
            m.unspecified_limit = limit.count.or(m.unspecified_limit);
        }
        for &window in &limit.windows {
            if !m.limits.contains(&window) {
                m.limits.push(window);
            }
        }
        self.start
    }
}

impl Drop for SessionAttempt<'_> {
    fn drop(&mut self) {
        match self.phase {
            Phase::Reserved => self.session.budget.cancel(self.start),
            Phase::Sent => {
                // A timeout can happen after dispatch. Charge this slot even
                // though a receipt and new server balance are unavailable.
                self.session.budget.observe(
                    self.start,
                    &reqwest::header::HeaderMap::new(),
                    &ReportedLimit::default(),
                    None,
                );
                self.session.measurements().last_activity = Some(Instant::now());
            }
            Phase::Answered => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::advance;

    fn response(status: u16, limit: &str) -> Response {
        axum::http::Response::builder()
            .status(status)
            .header("x-ratelimit-limit", limit)
            .header("x-csrf-token", "test-token")
            .header("set-cookie", "test-cookie")
            .body("")
            .expect("response")
            .into()
    }

    async fn post(session: &SessionUploads, status: u16, limit: &str) {
        let mut attempt = loop {
            match session.reserve() {
                Ok(slot) => break slot,
                Err(until) => session.budget.wait_for_change(until).await,
            }
        };
        attempt.sent();
        let resp = response(status, limit);
        let sent = attempt.observe(&resp, &ReportedLimit::parse(resp.headers()), None);
        if resp.status().is_success() {
            session.accepted(sent);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn reports_throttling_and_server_windows_separately_from_receipts() {
        assert!(SessionUploads::for_job("key", None).is_none());
        let session = SessionUploads::for_job(" ", None).expect("session");
        drop(session.reserve().expect("cancel before dispatch"));
        assert!(session.stats().is_none());
        post(&session, 429, "12").await;
        for _ in 0..3 {
            post(&session, 202, "12, 12;w=1, 360;w=60, 12;w=1").await;
        }
        session.confirmed();
        advance(Duration::from_secs(1)).await;
        session.confirmed();
        advance(MINUTE).await; // Unrelated work after uploads.
        let stats = session.stats().expect("summary");
        assert_eq!(
            (stats.attempts, stats.throttled, stats.accepted, stats.confirmed),
            (4, 1, 3, 2)
        );
        assert_eq!(stats.peak_accepted_per_second, 2);
        assert_eq!(stats.peak_confirmed_per_second, 1);
        assert_eq!(stats.best_confirmed_per_second_60s, None);
        assert_eq!(stats.limits.len(), 2);
        assert_eq!(stats.unspecified_limit, Some(12));
        let json = serde_json::to_value(stats).expect("report JSON");
        assert!(!json.to_string().contains("test-"));
        assert_eq!(json["limits"][1]["windowSeconds"], 60);
        assert_eq!(json["peakConfirmedPerSecond"], 1);
        assert_eq!(json["bestConfirmedPerSecond60s"], serde_json::Value::Null);
    }

    #[tokio::test(start_paused = true)]
    async fn measures_sliding_windows_and_excludes_the_expired_boundary() {
        let session = SessionUploads::default();
        post(&session, 403, "").await;
        advance(Duration::from_millis(990)).await;
        for _ in 0..61 {
            post(&session, 200, "").await;
            session.confirmed();
            advance(Duration::from_millis(500)).await;
            post(&session, 200, "").await;
            session.confirmed();
            advance(Duration::from_millis(500)).await;
        }
        let stats = session.stats().expect("summary");
        assert_eq!(stats.peak_confirmed_per_second, 2);
        assert_eq!(stats.best_confirmed_per_second_60s, Some(2.0));
        assert_eq!(stats.best_accepted_per_second_60s, Some(2.0));
        assert!(stats.limits.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn dropped_futures_only_charge_slots_after_dispatch() {
        let session = SessionUploads::default();
        let mut attempt = session.reserve().expect("first slot");
        attempt.sent();
        let response: Response = axum::http::Response::builder()
            .header("x-ratelimit-remaining", "1")
            .header("x-ratelimit-reset", "3")
            .body("")
            .expect("response")
            .into();
        attempt.observe(&response, &ReportedLimit::default(), None);
        advance(Duration::from_secs(2)).await;
        drop(session.reserve().expect("cancelled before POST"));
        let mut in_flight = session.reserve().expect("slot returned");
        in_flight.sent();
        drop(in_flight);
        assert!(session.reserve().is_err());
        advance(Duration::from_secs(3)).await;
        assert!(session.reserve().is_ok());
        assert_eq!(session.stats().expect("summary").attempts, 2);
    }

    #[tokio::test(start_paused = true)]
    async fn one_refresh_per_active_worker_instead_of_one_per_file() {
        // Compare an expired initial token with and without job-wide sharing.
        // Simulate a four-file batch worker pool. No actual requests are sent.
        use futures::{stream, StreamExt};
        async fn run(shared: bool) -> usize {
            let job = &SessionUploads::default();
            stream::iter(0..40)
                .map(|_| async move {
                    let local = SessionUploads::default();
                    let session = if shared { job } else { &local };
                    let mut auth = UploadAuth::new(None, "synthetic", "expired").expect("session");
                    for attempt in 1..=2 {
                        session.sync_csrf(&mut auth);
                        let expired =
                            matches!(&auth, UploadAuth::Cookie { csrf, .. } if csrf == "expired");
                        tokio::time::sleep(Duration::from_millis(25)).await;
                        if !expired {
                            return attempt;
                        }
                        assert!(session.refresh_csrf(&mut auth, &response(403, "")));
                    }
                    panic!("the next attempt must use the new token");
                })
                .buffer_unordered(4)
                .collect::<Vec<_>>()
                .await
                .into_iter()
                .sum()
        }
        assert_eq!(run(false).await, 80);
        assert_eq!(run(true).await, 44);
    }

    #[test]
    fn csrf_refresh_reaches_queued_files_and_rejects_late_rollbacks() {
        let session = SessionUploads::default();
        let auth = || UploadAuth::new(None, "test-cookie", "old").expect("cookie");
        let mut first = auth();
        let mut late = auth();
        assert!(session.refresh_csrf(&mut first, &response(403, "")));
        let stale: Response = axum::http::Response::builder()
            .status(403)
            .header("x-csrf-token", "stale")
            .body("")
            .expect("response")
            .into();
        assert!(session.refresh_csrf(&mut late, &stale));
        let mut queued = auth();
        session.sync_csrf(&mut queued);
        for item in [&first, &late, &queued] {
            assert!(matches!(item,UploadAuth::Cookie{ csrf,.. } if csrf=="test-token"));
        }
        let mut separate = auth();
        SessionUploads::default().sync_csrf(&mut separate);
        assert!(matches!(separate,UploadAuth::Cookie{ csrf,.. } if csrf=="old"));
        assert!(!session.refresh_csrf(&mut queued, &response(401, "")));
    }
}
