//! Request budgets shared by all jobs, regardless of profile or authentication.
//! Each HTTP attempt counts, including 429s. Only the request itself holds a
//! permit, so a pending operation never occupies a creation slot.

use reqwest::header::{HeaderMap, RETRY_AFTER};
use std::collections::VecDeque;
use std::sync::{LazyLock, Mutex, MutexGuard};
use std::time::Duration;
use tokio::sync::{Mutex as AsyncMutex, Notify};
use tokio::time::Instant;

pub(crate) static PUBLISH: LazyLock<Limiter> = LazyLock::new(|| Limiter::new(8, 100));
pub(crate) static POLL: LazyLock<Limiter> = LazyLock::new(|| Limiter::new(8, 300));
pub(crate) static METADATA: LazyLock<Limiter> = LazyLock::new(|| Limiter::new(8, 600));
pub(crate) static DELIVERY: LazyLock<Limiter> = LazyLock::new(|| Limiter::new(8, 1000));

const WINDOW: Duration = Duration::from_secs(60);

pub(crate) struct Limiter {
    state: Mutex<State>,
    // Tokio's FIFO mutex gives jobs a fair turn. Only the front waiter needs
    // to run a timer or wake on a permit release, even with 1000 queued files.
    queue: AsyncMutex<()>,
    changed: Notify,
}

struct State {
    maximum: u32,
    concurrency: u32,
    active: u32,
    rpm: usize,
    reported_limit: Option<(usize, Instant)>,
    starts: VecDeque<Instant>,
    blocked_until: Option<Instant>,
    generation: u64,
    successes: u32,
}

impl State {
    fn deadline(&mut self, now: Instant) -> Option<Instant> {
        while self.starts.front().is_some_and(|&start| now.duration_since(start) >= WINDOW) {
            self.starts.pop_front();
        }
        // A settings change can lower the cap below the current request count.
        // Wait for enough entries to expire before admitting the next attempt.
        let rpm = self
            .reported_limit
            .filter(|&(_, until)| until > now)
            .map_or(self.rpm, |(reported, _)| self.rpm.min(reported));
        let window = self.starts.len().checked_sub(rpm).map(|i| self.starts[i] + WINDOW);
        window.max(self.blocked_until.filter(|&until| until > now))
    }
}

impl Limiter {
    pub(crate) fn new(concurrency: u32, rpm: u32) -> Self {
        Self {
            state: Mutex::new(State {
                maximum: concurrency.max(1),
                concurrency: concurrency.max(1),
                active: 0,
                rpm: rpm.max(1) as usize,
                reported_limit: None,
                starts: VecDeque::new(),
                blocked_until: None,
                generation: 0,
                successes: 0,
            }),
            queue: AsyncMutex::new(()),
            changed: Notify::new(),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Reconfiguring a running app must preserve the window and any 429 penalty.
    pub(crate) fn configure(&self, concurrency: u32, rpm: u32) {
        let mut state = self.state();
        let maximum = concurrency.max(1);
        state.concurrency = if state.concurrency == state.maximum {
            maximum
        } else {
            state.concurrency.min(maximum)
        };
        state.maximum = maximum;
        state.rpm = rpm.max(1) as usize;
        self.changed.notify_one();
    }

    pub(crate) async fn acquire(&self) -> Permit<'_> {
        let _turn = self.queue.lock().await;
        loop {
            let deadline = {
                let mut state = self.state();
                let now = Instant::now();
                let deadline = state.deadline(now);
                if deadline.is_none() && state.active < state.concurrency {
                    state.starts.push_back(now);
                    state.active += 1;
                    return Permit { limiter: self, generation: state.generation };
                }
                deadline
            };
            if let Some(deadline) = deadline {
                tokio::select! {
                    () = tokio::time::sleep_until(deadline) => {},
                    () = self.changed.notified() => {},
                }
            } else {
                self.changed.notified().await;
            }
        }
    }
}

#[must_use = "hold the permit until the HTTP request finishes"]
pub(crate) struct Permit<'a> {
    limiter: &'a Limiter,
    generation: u64,
}

impl Permit<'_> {
    /// Roblox can advertise a tighter budget for a session. Treat a
    /// "limit;w=60" directive as a ceiling, never an increase or a reset.
    pub(crate) fn observe(&self, headers: &HeaderMap) {
        let Some(reported) = headers
            .get("x-ratelimit-limit")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| {
                value
                    .split(',')
                    .filter_map(|limit| {
                        let (count, params) = limit.split_once(';')?;
                        if !params.split(';').any(|part| part.trim() == "w=60") {
                            return None;
                        }
                        count.trim().parse::<usize>().ok().filter(|n| *n > 0)
                    })
                    .min()
            })
        else {
            return;
        };
        let mut state = self.limiter.state();
        let now = Instant::now();
        if state.reported_limit.is_none_or(|(old, until)| old >= reported || until <= now) {
            state.reported_limit = Some((reported, now + WINDOW));
        }
    }

    /// One multiplicative decrease per wave. A late 429 still extends the
    /// shared cooldown and a late success cannot undo a newer reduction.
    pub(crate) fn throttled(&self, headers: &HeaderMap, attempt: u32) -> Duration {
        let delay = retry_delay(headers, attempt);
        let mut state = self.limiter.state();
        if state.generation == self.generation {
            state.concurrency = (state.concurrency / 2).max(1);
            state.generation += 1;
        }
        state.successes = 0;
        let now = Instant::now();
        let until = now.checked_add(delay).unwrap_or(now + Duration::from_secs(86400));
        let until = state.blocked_until.map_or(until, |old| old.max(until));
        state.blocked_until = Some(until);
        until.duration_since(now)
    }

    pub(crate) fn succeeded(&self) {
        let mut state = self.limiter.state();
        if state.generation == self.generation && state.concurrency < state.maximum {
            state.successes += 1;
            if state.successes >= state.concurrency.max(4) {
                state.concurrency += 1;
                state.successes = 0;
                self.limiter.changed.notify_one();
            }
        }
    }
}

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        self.limiter.state().active -= 1;
        self.limiter.changed.notify_one();
    }
}

fn retry_delay(headers: &HeaderMap, attempt: u32) -> Duration {
    if let Some(value) = headers.get(RETRY_AFTER).and_then(|value| value.to_str().ok()) {
        let value = value.trim();
        if let Ok(seconds) = value.parse::<u64>() {
            return Duration::from_secs(seconds);
        }
        if let Ok(date) = chrono::DateTime::parse_from_rfc2822(value) {
            return date.signed_duration_since(chrono::Utc::now()).to_std().unwrap_or_default();
        }
    }
    let base_ms = 1000_u64 << attempt.min(5);
    Duration::from_millis(base_ms + rand::random_range(0..=base_ms))
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::FutureExt;

    fn retry_after(value: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(RETRY_AFTER, value.parse().expect("valid header"));
        headers
    }

    #[test]
    fn rolling_window_survives_reconfiguration_and_expires_at_sixty_seconds() {
        let limiter = Limiter::new(8, 3);
        let first = Instant::now();
        let second = first + Duration::from_secs(3);
        let third = first + Duration::from_secs(10);
        limiter.state().starts.extend([first, second, third]);
        assert_eq!(limiter.state().deadline(third), Some(first + WINDOW));
        limiter.configure(8, 2);
        assert_eq!(limiter.state().deadline(first + WINDOW), Some(second + WINDOW));
        assert_eq!(limiter.state().deadline(second + WINDOW), None);
        assert_eq!(limiter.state().starts.len(), 1);
        assert_eq!(limiter.state().deadline(third + WINDOW), None);
        assert!(limiter.state().starts.is_empty());
    }

    #[tokio::test]
    async fn cancelled_waiter_takes_no_slot_and_completed_attempts_still_count() {
        let limiter = Limiter::new(1, 2);
        let first = limiter.acquire().await;
        assert!(limiter.acquire().now_or_never().is_none());
        drop(first);
        let second = limiter.acquire().now_or_never().expect("slot returned");
        assert_eq!(limiter.state().starts.len(), 2);
        drop(second);
        assert!(limiter.acquire().now_or_never().is_none());
        limiter.configure(2, 3);
        assert!(limiter.acquire().now_or_never().is_some());
        assert!(limiter.acquire().now_or_never().is_none());
    }

    #[tokio::test]
    async fn throttling_blocks_all_waiters_and_stale_responses_cannot_undo_it() {
        let limiter = Limiter::new(8, 100);
        let first = limiter.acquire().await;
        let second = limiter.acquire().await;
        let third = limiter.acquire().await;
        assert_eq!(first.throttled(&retry_after("120"), 2), Duration::from_secs(120));
        let cooldown = limiter.state().blocked_until;
        second.throttled(&retry_after("1"), 0);
        third.succeeded();
        drop((first, second, third));
        limiter.configure(8, 100);
        assert_eq!(limiter.state().blocked_until, cooldown);
        assert_eq!(limiter.state().concurrency, 4);
        assert_eq!(limiter.state().successes, 0);
        assert!(limiter.acquire().now_or_never().is_none());
        limiter.state().blocked_until = Some(Instant::now());
        for _ in 0..4 {
            limiter.acquire().await.succeeded();
        }
        assert_eq!(limiter.state().concurrency, 5);
    }

    #[tokio::test]
    async fn session_headers_can_only_tighten_the_shared_minute_budget() {
        let limiter = Limiter::new(8, 3);
        let mut headers = HeaderMap::new();
        headers.insert("x-ratelimit-limit", "300, 300;w=60, 2;w=60".parse().expect("header"));
        limiter.acquire().await.observe(&headers);
        headers.insert("x-ratelimit-limit", "300, 300;w=60".parse().expect("header"));
        limiter.acquire().await.observe(&headers);
        limiter.configure(8, 100);
        assert!(limiter.acquire().now_or_never().is_none());
        limiter.state().reported_limit = Some((2, Instant::now()));
        assert!(limiter.acquire().now_or_never().is_some());
    }

    #[test]
    fn retry_after_accepts_http_dates_and_seconds_or_uses_bounded_exponential_jitter() {
        let future = chrono::Utc::now() + chrono::Duration::minutes(5);
        let headers = retry_after(&future.format("%a, %d %b %Y %T GMT").to_string());
        assert!((298..=300).contains(&retry_delay(&headers, 0).as_secs()));
        assert_eq!(retry_delay(&retry_after("0"), 2), Duration::ZERO);
        assert_eq!(retry_delay(&retry_after("312"), 0), Duration::from_secs(312));
        for attempt in [0, 1, 2, 3, 4, 5, u32::MAX] {
            let base = Duration::from_secs(1 << attempt.min(5));
            for headers in [HeaderMap::new(), retry_after("malformed")] {
                assert!((base..=base * 2).contains(&retry_delay(&headers, attempt)));
            }
        }
    }
}
