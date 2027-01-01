//! Adaptive concurrency and request cooldowns. Upload requests, downloads and
//! operation polling each respond to feedback from their own endpoint.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::Duration;
use tokio::sync::Notify;
use tokio::time::{sleep_until, Instant};

const INITIAL_LIMIT: usize = 8;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum RateLimitBucket {
    Upload,
    OperationPoll,
    DownloadResolution,
    AssetDownload,
    PlaceLookup,
    AssetResolve,
}

struct State {
    max: usize,
    limit: usize,
    active: usize,
    streak: usize,
    blocked_until: Option<Instant>,
    reduced: bool,
}

impl State {
    fn deadline(&self) -> Option<Instant> {
        self.blocked_until.filter(|&until| until > Instant::now())
    }
}

struct Controller {
    state: Mutex<State>,
    available: Notify,
}

#[derive(Clone)]
struct AdaptiveLimiter {
    inner: Arc<Controller>,
}

#[must_use = "keep the permit alive for the duration of the request"]
pub struct AdaptivePermit {
    limiter: AdaptiveLimiter,
}

impl Drop for AdaptivePermit {
    fn drop(&mut self) {
        let mut state = self.limiter.state();
        state.active -= 1;
        let available = state.active < state.limit;
        drop(state);
        if available {
            self.limiter.inner.available.notify_one();
        }
    }
}

impl AdaptiveLimiter {
    fn new(max: usize) -> Self {
        let max = max.clamp(1, 100);
        Self {
            inner: Arc::new(Controller {
                state: Mutex::new(State {
                    max,
                    limit: max.min(INITIAL_LIMIT),
                    active: 0,
                    streak: 0,
                    blocked_until: None,
                    reduced: false,
                }),
                available: Notify::new(),
            }),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.inner.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn configure(&self, max: usize) {
        let mut state = self.state();
        state.max = max.clamp(1, 100);
        // Starting a new job must not undo backoff from the previous one.
        state.limit = if state.deadline().is_some() {
            state.limit.min(state.max)
        } else {
            INITIAL_LIMIT.min(state.max)
        };
        state.streak = 0;
        drop(state);
        self.inner.available.notify_waiters();
    }

    async fn acquire(&self) -> AdaptivePermit {
        loop {
            let available = self.inner.available.notified();
            tokio::pin!(available);
            let deadline = {
                let mut state = self.state();
                let deadline = state.deadline();
                if deadline.is_none() {
                    // A reduction below the active count drains naturally as
                    // requests complete. Never queue a competing resize task.
                    if state.active < state.limit {
                        state.active += 1;
                        return AdaptivePermit { limiter: self.clone() };
                    }
                    // Register before unlocking so consecutive releases can
                    // wake distinct waiters. Cancellation returns no slot debt.
                    available.as_mut().enable();
                }
                deadline
            };
            if let Some(until) = deadline {
                sleep_until(until).await;
            } else {
                available.await;
            }
        }
    }

    fn success(&self) {
        let mut state = self.state();
        if state.limit >= state.max || state.deadline().is_some() {
            return;
        }
        state.streak += 1;
        if state.streak >= (state.limit / 2).max(1) {
            state.streak = 0;
            state.limit = (state.limit + (state.limit / 4).max(1)).min(state.max);
            drop(state);
            self.inner.available.notify_waiters();
        }
    }

    fn server_error(&self) {
        let mut state = self.state();
        state.limit = state.limit.saturating_sub(1).max(1);
        state.streak = 0;
    }

    fn pause(&self, until: Instant, rate_limited: bool) {
        let mut state = self.state();
        let previous = state.deadline();
        // Multiple 429s from one in-flight group extend the same cooldown.
        // Only the first one halves concurrency.
        if previous.is_none() {
            state.reduced = false;
        }
        if rate_limited && !state.reduced {
            state.limit = (state.limit / 2).max(1);
            state.reduced = true;
        }
        state.streak = 0;
        state.blocked_until = Some(previous.map_or(until, |prev| prev.max(until)));
        drop(state);
        if previous.is_none() {
            // All capacity waiters now need a timer, even if a different
            // waiter gets cancelled immediately after a permit is released.
            self.inner.available.notify_waiters();
        }
    }

    fn rate_limit(&self, retry_after_ms: Option<u64>) {
        let duration = Duration::from_millis(retry_after_ms.unwrap_or_default().max(500));
        self.pause(Instant::now() + duration, true);
    }
}

#[derive(Default)]
struct Cooldowns {
    circuit: Option<Instant>,
    buckets: HashMap<RateLimitBucket, Instant>,
}

struct RateLimits {
    uploads: AdaptiveLimiter,
    downloads: AdaptiveLimiter,
    other: Mutex<Cooldowns>,
}

impl RateLimits {
    fn new() -> Self {
        Self {
            uploads: AdaptiveLimiter::new(INITIAL_LIMIT),
            downloads: AdaptiveLimiter::new(INITIAL_LIMIT),
            other: Mutex::default(),
        }
    }

    fn other(&self) -> MutexGuard<'_, Cooldowns> {
        self.other.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn set(&self, bucket: RateLimitBucket, dur: Duration) {
        let until = Instant::now() + dur;
        if bucket == RateLimitBucket::Upload {
            self.uploads.pause(until, false);
        } else {
            let mut cooldowns = self.other();
            let deadline = cooldowns.buckets.entry(bucket).or_insert(until);
            *deadline = (*deadline).max(until);
        }
    }

    fn circuit_breaker(&self, dur: Duration) {
        let until = Instant::now() + dur;
        self.uploads.pause(until, false);
        self.downloads.pause(until, false);
        let mut cooldowns = self.other();
        cooldowns.circuit = Some(cooldowns.circuit.map_or(until, |prev| prev.max(until)));
    }

    fn deadline(&self, bucket: RateLimitBucket) -> Option<Instant> {
        if bucket == RateLimitBucket::Upload {
            return self.uploads.state().deadline();
        }
        // There are only six buckets. Keeping expired entries avoids a
        // read-then-remove race with a concurrent extension.
        let cooldowns = self.other();
        let until = cooldowns.buckets.get(&bucket).copied().max(cooldowns.circuit);
        until.filter(|&until| until > Instant::now())
    }

    async fn wait(&self, bucket: RateLimitBucket) {
        while let Some(until) = self.deadline(bucket) {
            let jitter = Duration::from_millis(rand::random::<u64>() % 500);
            sleep_until(until + jitter).await;
        }
    }
}

static LIMITS: LazyLock<RateLimits> = LazyLock::new(RateLimits::new);

pub fn configure_adaptive_concurrency(max_concurrency: usize) {
    LIMITS.downloads.configure(max_concurrency);
}

pub async fn acquire_adaptive_permit() -> AdaptivePermit {
    LIMITS.downloads.acquire().await
}

pub fn record_adaptive_success() {
    LIMITS.downloads.success();
}

pub fn record_adaptive_rate_limit(retry_after_ms: Option<u64>) {
    LIMITS.downloads.rate_limit(retry_after_ms);
}

pub fn record_adaptive_server_error() {
    LIMITS.downloads.server_error();
}

pub(crate) fn configure_upload_concurrency(max_concurrency: usize) {
    LIMITS.uploads.configure(max_concurrency);
}

pub(crate) async fn acquire_upload_permit() -> AdaptivePermit {
    LIMITS.uploads.acquire().await
}

pub(crate) fn record_upload_success() {
    LIMITS.uploads.success();
}

pub(crate) fn record_upload_rate_limit(retry_after_ms: u64) {
    LIMITS.uploads.rate_limit(Some(retry_after_ms));
}

pub(crate) fn record_upload_server_error() {
    LIMITS.uploads.server_error();
}

pub fn record_explicit_rate_limit(reset_in_ms: u64) {
    set_rate_limit(RateLimitBucket::Upload, Duration::from_millis(reset_in_ms.max(500)));
}

pub(crate) async fn wait_rate_limit(bucket: RateLimitBucket) {
    LIMITS.wait(bucket).await;
}

pub(crate) fn set_rate_limit(bucket: RateLimitBucket, dur: Duration) {
    LIMITS.set(bucket, dur);
}

pub fn set_circuit_breaker(dur: Duration) {
    LIMITS.circuit_breaker(dur);
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::{poll, FutureExt};
    use tokio::time::advance;

    #[tokio::test]
    async fn shrinking_with_active_requests_blocks_existing_waiters_until_capacity_returns() {
        let limiter = AdaptiveLimiter::new(3);
        let first = limiter.acquire().await;
        let second = limiter.acquire().await;
        let third = limiter.acquire().await;
        let mut waiter = Box::pin(limiter.acquire());
        assert!(poll!(&mut waiter).is_pending());

        limiter.configure(0);
        drop((first, second));
        assert!(poll!(&mut waiter).is_pending());
        drop(third);
        let permit = waiter.now_or_never().expect("slot released");
        assert!(limiter.acquire().now_or_never().is_none());
        drop(permit);
        assert_eq!(limiter.state().active, 0);
    }

    #[tokio::test]
    async fn cancelled_notified_waiter_does_not_strand_remaining_waiters() {
        let limiter = AdaptiveLimiter::new(2);
        let first = limiter.acquire().await;
        let second = limiter.acquire().await;
        let mut cancelled = Box::pin(limiter.acquire());
        let mut next = Box::pin(limiter.acquire());
        let mut last = Box::pin(limiter.acquire());
        assert!(poll!(&mut cancelled).is_pending());
        assert!(poll!(&mut next).is_pending());
        assert!(poll!(&mut last).is_pending());

        drop((first, second));
        drop(cancelled);
        let _next = next.now_or_never().expect("first available slot");
        let _last = last.now_or_never().expect("second available slot");
        assert_eq!(limiter.state().active, 2);
    }

    #[tokio::test]
    async fn successes_wake_waiters_and_growth_respects_the_configured_maximum() {
        let limiter = AdaptiveLimiter::new(9);
        let mut active = Vec::new();
        for _ in 0..INITIAL_LIMIT {
            active.push(limiter.acquire().await);
        }
        let mut waiter = Box::pin(limiter.acquire());
        for _ in 0..3 {
            limiter.success();
        }
        assert!(poll!(&mut waiter).is_pending());
        limiter.success();
        active.push(waiter.now_or_never().expect("growth admits another request"));
        for _ in 0..100 {
            limiter.success();
        }
        assert!(limiter.acquire().now_or_never().is_none());
        limiter.server_error();
        assert_eq!(limiter.state().limit, 8);
        drop(active.pop());
        assert!(limiter.acquire().now_or_never().is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn overlapping_rate_limits_halve_once_and_reconfiguration_preserves_backoff() {
        let limits = RateLimits::new();
        let limiter = &limits.uploads;
        let start = Instant::now();
        limits.set(RateLimitBucket::Upload, Duration::from_secs(1));
        limiter.rate_limit(Some(180_000));
        limiter.rate_limit(Some(2_000));
        limiter.configure(100);
        for _ in 0..20 {
            limiter.success();
        }
        assert_eq!(limiter.state().limit, 4);
        assert_eq!(limiter.state().streak, 0);
        assert_eq!(
            limits.deadline(RateLimitBucket::Upload),
            Some(start + Duration::from_secs(180))
        );
        advance(Duration::from_secs(179)).await;
        assert!(limiter.acquire().now_or_never().is_none());
        advance(Duration::from_secs(1)).await;
        assert!(limiter.acquire().now_or_never().is_some());
        limiter.rate_limit(Some(5_000));
        assert_eq!(limiter.state().limit, 2);
    }

    #[tokio::test(start_paused = true)]
    async fn queued_upload_checks_cooldown_after_release_and_after_each_sleep() {
        let limits = RateLimits::new();
        limits.uploads.configure(1);
        let first = limits.uploads.acquire().await;
        let mut waiter = Box::pin(limits.uploads.acquire());
        assert!(poll!(&mut waiter).is_pending());
        limits.uploads.rate_limit(Some(5_000));
        drop(first);
        assert!(poll!(&mut waiter).is_pending());
        advance(Duration::from_secs(4)).await;
        limits.set(RateLimitBucket::Upload, Duration::from_secs(3));
        advance(Duration::from_secs(2)).await;
        assert!(poll!(&mut waiter).is_pending());
        advance(Duration::from_secs(2)).await;
        assert!(poll!(&mut waiter).is_ready());
    }

    #[tokio::test(start_paused = true)]
    async fn polling_rechecks_extended_deadlines_and_circuit_breakers() {
        let limits = RateLimits::new();
        let bucket = RateLimitBucket::OperationPoll;
        limits.set(bucket, Duration::from_secs(2));
        let mut waiter = Box::pin(limits.wait(bucket));
        assert!(poll!(&mut waiter).is_pending());
        limits.set(bucket, Duration::from_secs(5));
        limits.set(bucket, Duration::from_secs(1));
        advance(Duration::from_secs(3)).await;
        assert!(poll!(&mut waiter).is_pending());
        limits.circuit_breaker(Duration::from_secs(10));
        limits.circuit_breaker(Duration::from_secs(1));
        advance(Duration::from_secs(3)).await;
        assert!(poll!(&mut waiter).is_pending());
        assert!(limits.uploads.acquire().now_or_never().is_none());
        assert!(limits.downloads.acquire().now_or_never().is_none());
        advance(Duration::from_secs(8)).await;
        assert!(poll!(&mut waiter).is_ready());
        assert!(limits.uploads.acquire().now_or_never().is_some());
        assert!(limits.downloads.acquire().now_or_never().is_some());
    }

    #[tokio::test(start_paused = true)]
    async fn polling_and_download_feedback_do_not_change_upload_capacity() {
        let limits = RateLimits::new();
        limits.uploads.configure(20);
        limits.set(RateLimitBucket::OperationPoll, Duration::from_secs(5));
        limits.downloads.rate_limit(Some(10_000));
        assert!(limits.uploads.acquire().now_or_never().is_some());
        advance(Duration::from_secs(11)).await;
        for _ in 0..10 {
            limits.downloads.success();
        }
        assert_eq!(limits.uploads.state().limit, INITIAL_LIMIT);
        limits.uploads.rate_limit(Some(5_000));
        assert!(limits.wait(RateLimitBucket::OperationPoll).now_or_never().is_some());
        assert!(limits.downloads.acquire().now_or_never().is_some());
    }
}
