//! Pace actual create requests within server-provided budgets. No probe
//! requests, credentials, operation checks or asset confirmations enter here.
use super::quota::{ReportedLimit, ReportedWindow};
use reqwest::header::HeaderMap;
use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;
use tokio::sync::Notify;
use tokio::time::{sleep_until, Instant};

#[cfg(test)]
mod simulation;
#[cfg(test)]
mod tests;

const SECOND: Duration = Duration::from_secs(1);
const DAY: Duration = Duration::from_secs(86_400);
// Leave room for timer granularity and other clients of the same account.
const HEADROOM: f64 = 0.99;
// Long usage budgets (e.g. daily allowances) are enforced as counts. Spacing
// a small batch over the entire day would strand the job between uploads.
const PACE_HORIZON: Duration = Duration::from_secs(300);
const MAX_HISTORY: usize = 65_536;

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Pacing {
    pub(super) mode: &'static str,
    pub(super) target_per_second: Option<f64>,
}

#[derive(Default)]
pub(super) struct SessionBudget {
    // Only one sender needs a timer. Queued senders remain cancellable and
    // consume neither request slots nor adaptive permits while waiting.
    pub(super) turn: tokio::sync::Mutex<()>,
    state: Mutex<State>,
    changed: Notify,
}

#[derive(Default)]
struct State {
    starts: VecDeque<Instant>,
    outstanding: u64,
    latest_policy: Option<Instant>,
    policies: Vec<ReportedWindow>,
    balance: Option<Balance>,
    last_reset: Option<Instant>,
    cooldown: Option<Instant>,
    learned: Option<f64>,
    recovery_cap: Option<f64>,
    last_adjustment: Option<Instant>,
    successes: usize,
}

struct Balance {
    remaining: u64,
    until: Instant,
}

impl State {
    fn expire(&mut self, now: Instant) {
        if self.balance.as_ref().is_some_and(|b| b.until <= now) {
            self.last_reset = self.balance.take().map(|b| b.until);
        }
        while self.starts.front().is_some_and(|&first| now.duration_since(first) >= DAY) {
            self.starts.pop_front();
        }
    }

    fn advertised_rate(&self) -> Option<f64> {
        self.policies
            .iter()
            .filter(|p| p.window_seconds <= PACE_HORIZON.as_secs())
            .map(|p| p.requests as f64 / p.window_seconds as f64)
            .reduce(f64::min)
    }

    fn target(&self, now: Instant) -> Option<f64> {
        let mut rate = self.advertised_rate().map(|rate| HEADROOM * rate).or(self.learned)?;
        if let Some(cap) = self.recovery_cap {
            rate = rate.min(cap);
        }
        if let Some(balance) = &self.balance {
            // This is a temporary spending rate, never a claim about the
            // window length. Count in-flight requests as already spoken for.
            let seconds = balance.until.saturating_duration_since(now).as_secs_f64();
            let free = balance.remaining.saturating_sub(self.outstanding);
            if seconds > 0.0 && seconds <= PACE_HORIZON.as_secs_f64() && free > 0 {
                rate = rate.min((free as f64 + 1.0) / seconds);
            }
        }
        Some(rate.clamp(1.0 / DAY.as_secs_f64(), 1000.0))
    }

    fn blocked_until(&self, now: Instant) -> Option<Instant> {
        let mut until = self.cooldown.filter(|&d| d > now);
        if let Some(balance) = &self.balance {
            if self.outstanding >= balance.remaining {
                until = until.max(Some(balance.until));
            }
        }
        if let Some(&last) = self.starts.back() {
            if let Some(rate) = self.target(now) {
                until = until.max(Some(last + Duration::from_secs_f64(1.0 / rate)));
            } else if self.outstanding > 0 {
                // Learn from the first real response before admitting a burst.
                until = until.max(Some(last + super::POST_TIMEOUT));
            }
            // Spacing alone is insufficient after a policy change. Include
            // all attempts (even retries) in every announced rolling window.
            for policy in &self.policies {
                if policy.requests <= self.starts.len() as u64 {
                    let oldest = self.starts[self.starts.len() - policy.requests as usize];
                    until = until.max(Some(oldest + Duration::from_secs(policy.window_seconds)));
                }
            }
        }
        until.filter(|&d| d > now)
    }

    fn update_headers(
        &mut self,
        sent: Instant,
        now: Instant,
        headers: &HeaderMap,
        limit: &ReportedLimit,
    ) {
        if self.latest_policy.is_none_or(|latest| sent >= latest) {
            let valid = |p: &ReportedWindow| {
                p.requests > 0 && (1..=DAY.as_secs()).contains(&p.window_seconds)
            };
            if limit.windows.iter().any(valid) {
                self.policies.clear();
                self.policies.extend(limit.windows.iter().copied().filter(valid));
                self.latest_policy = Some(sent);
            }
        }

        // A response that started in the previous window cannot restore its
        // exhausted balance after a reset.
        if self.last_reset.is_some_and(|reset| sent < reset) {
            return;
        }
        let number = |name: &str| headers.get(name)?.to_str().ok()?.trim().parse::<u64>().ok();
        let remaining = number("x-ratelimit-remaining");
        let reset = number("x-ratelimit-reset").filter(|s| (1..=86_400).contains(s));
        if let (Some(remaining), Some(seconds)) = (remaining, reset) {
            let until = now + Duration::from_secs(seconds);
            // Out-of-order replies may release a hold, never refill a window.
            match &mut self.balance {
                Some(old) if remaining >= old.remaining => {
                    if remaining == old.remaining && remaining == 0 {
                        old.until = old.until.max(until);
                    }
                }
                _ => self.balance = Some(Balance { remaining, until }),
            }
        } else if let Some(balance) = &mut self.balance {
            balance.remaining =
                balance.remaining.saturating_sub(1).min(remaining.unwrap_or(u64::MAX));
        } else if let Some(remaining) = remaining {
            // A missing reset cannot establish a permanent cap. If there is
            // an explicit window, use its length as a conservative upper bound.
            let seconds = self.policies.iter().map(|p| p.window_seconds).max();
            if let Some(seconds) = seconds.or_else(|| (remaining == 0).then_some(2)) {
                self.balance =
                    Some(Balance { remaining, until: now + Duration::from_secs(seconds) });
            }
        }
    }

    fn throttle(&mut self, sent: Instant, now: Instant, wait: Duration) {
        if self.cooldown.is_none_or(|until| sent >= until) {
            // Multiple failures from one wave extend the deadline but only
            // reduce the rate once. Retain the reduction across valid headers.
            let rate = self.target(now).unwrap_or(1.0);
            // If a hidden limit forces a long wait, also account for time
            // spent cooling down. Replaying the same burst after reset would
            // repeatedly spend a whole window in a fraction of the time.
            let recent = self
                .starts
                .iter()
                .rev()
                .take_while(|&&start| now.duration_since(start) < PACE_HORIZON)
                .filter(|&&start| start < sent);
            let mut cap = rate / 2.0;
            if wait >= SECOND * 5 {
                let mut samples = 0;
                let mut first = now;
                for &start in recent {
                    samples += 1;
                    first = start;
                }
                if samples >= 4 {
                    let observed =
                        samples as f64 / (now.duration_since(first) + wait).as_secs_f64();
                    cap = cap.min(observed * HEADROOM);
                }
            }
            self.recovery_cap = Some(cap);
            self.successes = 0;
        }
        self.cooldown = self.cooldown.max(Some(now + wait));
        self.last_adjustment = self.cooldown;
    }

    fn accepted(&mut self, sent: Instant, now: Instant) {
        if self.cooldown.is_some_and(|until| sent < until) {
            return;
        }
        let recovering = self.recovery_cap.is_some();
        if !recovering && self.advertised_rate().is_some() {
            return;
        }
        self.successes += 1;
        let period = if recovering { SECOND * 5 } else { SECOND };
        if self.successes < 4
            || self.last_adjustment.is_some_and(|last| now.saturating_duration_since(last) < period)
        {
            return;
        }
        // Grow only if clean traffic is actually making use of the current
        // pace. A slow file or a long pause is not evidence of more capacity.
        let Some(rate) = self.target(now) else { return };
        let recent =
            self.starts.iter().rev().take_while(|&&t| now.duration_since(t) < SECOND * 2).count();
        if (recent as f64) < (rate * 1.5).floor() {
            return;
        }
        let ceiling = self.advertised_rate().map(|r| r * HEADROOM);
        if let Some(cap) = self.recovery_cap {
            let next = cap * 1.1;
            self.recovery_cap = Some(next).filter(|&v| v < ceiling.or(self.learned).unwrap_or(v));
        } else if ceiling.is_none() {
            self.learned = Some((rate * 1.15).min(1000.0));
        }
        self.successes = 0;
        self.last_adjustment = Some(now);
    }
}

impl SessionBudget {
    fn state(&self) -> MutexGuard<'_, State> {
        let mut state = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        state.expire(Instant::now());
        state
    }

    pub(super) fn pacing(&self) -> Pacing {
        let state = self.state();
        let now = Instant::now();
        if state.cooldown.is_some_and(|until| until > now)
            || state.balance.as_ref().is_some_and(|b| b.remaining == 0)
        {
            return Pacing { mode: "cooldown", target_per_second: None };
        }
        let target_per_second = state.target(now);
        let mode = if target_per_second.is_none() {
            "learning"
        } else if state.advertised_rate().is_none() {
            "estimated"
        } else {
            "reported"
        };
        Pacing { mode, target_per_second }
    }

    pub(super) fn reserve(&self) -> Result<Instant, Instant> {
        let mut state = self.state();
        let now = Instant::now();
        if let Some(until) = state.blocked_until(now) {
            return Err(until);
        }
        state.outstanding += 1;
        if state.starts.len() >= MAX_HISTORY {
            state.starts.pop_front();
        }
        state.starts.push_back(now);
        Ok(now)
    }

    pub(super) async fn wait_for_change(&self, until: Instant) {
        let changed = self.changed.notified();
        tokio::pin!(changed);
        changed.as_mut().enable();
        let Some(current) = self.state().blocked_until(Instant::now()) else { return };
        tokio::select! {
            () = changed => {},
            () = sleep_until(current.min(until)) => {},
        }
    }

    // A failure saving the local reservation did not consume a POST.
    pub(super) fn cancel(&self, sent: Instant) {
        let mut state = self.state();
        state.outstanding = state.outstanding.saturating_sub(1);
        if let Some(index) = state.starts.iter().rposition(|&t| t == sent) {
            state.starts.remove(index);
        }
        drop(state);
        self.changed.notify_waiters();
    }

    pub(super) fn observe(
        &self,
        sent: Instant,
        headers: &HeaderMap,
        limit: &ReportedLimit,
        throttled_for: Option<Duration>,
    ) {
        let mut state = self.state();
        let now = Instant::now();
        state.outstanding = state.outstanding.saturating_sub(1);
        // Cold start from the measured request latency, with a conservative
        // upper bound only for the initial estimate. Clean demand can raise it.
        state
            .learned
            .get_or_insert_with(|| (1.0 / now.duration_since(sent).as_secs_f64()).clamp(1.0, 4.0));
        state.last_adjustment.get_or_insert(now);
        state.update_headers(sent, now, headers, limit);
        if let Some(wait) = throttled_for {
            state.throttle(sent, now, wait);
        }
        drop(state);
        self.changed.notify_waiters();
    }

    pub(super) fn accepted(&self, sent: Instant) {
        self.state().accepted(sent, Instant::now());
    }
}
