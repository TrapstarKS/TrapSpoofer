use super::*;
use futures::{poll, FutureExt};
use tokio::time::advance;

fn report(policy: &str, remaining: &str, reset: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    for (name, value) in [
        ("x-ratelimit-limit", policy),
        ("x-ratelimit-remaining", remaining),
        ("x-ratelimit-reset", reset),
    ] {
        if !value.is_empty() {
            headers.insert(name, value.parse().expect("header"));
        }
    }
    headers
}

fn success(budget: &SessionBudget, sent: Instant, headers: &HeaderMap) {
    budget.observe(sent, headers, &ReportedLimit::parse(headers), None);
    budget.accepted(sent);
}

async fn next(budget: &SessionBudget) -> Instant {
    loop {
        match budget.reserve() {
            Ok(start) => return start,
            Err(until) => budget.wait_for_change(until).await,
        }
    }
}

#[tokio::test(start_paused = true)]
async fn waits_for_first_reply_and_never_guesses_the_length_of_a_bare_limit() {
    let budget = SessionBudget::default();
    assert_eq!(budget.pacing().mode, "learning");
    let first = next(&budget).await;
    let mut queued = Box::pin(next(&budget));
    assert!(poll!(&mut queued).is_pending());
    advance(Duration::from_millis(100)).await;
    success(&budget, first, &report("200", "40", "20"));
    let pace = budget.pacing();
    assert_eq!(pace.mode, "estimated");
    assert_eq!(pace.target_per_second, Some(2.05));
    let second = queued.await;
    assert!(second.duration_since(first) >= Duration::from_millis(480));
    budget.cancel(second);
    assert!(budget.reserve().is_ok(), "pre-dispatch cancellation refunds a slot");
}

#[tokio::test(start_paused = true)]
async fn missing_headers_ramp_up_only_on_verified_demand_and_do_not_bank_idle_time() {
    let budget = SessionBudget::default();
    let first = next(&budget).await;
    success(&budget, first, &HeaderMap::new());
    let initial = budget.pacing().target_per_second.expect("estimate");
    for _ in 0..14 {
        let slot = next(&budget).await;
        success(&budget, slot, &HeaderMap::new());
    }
    assert_eq!(budget.pacing().mode, "estimated");
    let faster = budget.pacing().target_per_second.expect("estimate");
    assert!(faster > initial);
    advance(SECOND * 45).await;
    let resumed = budget.reserve().expect("first after pause");
    success(&budget, resumed, &HeaderMap::new());
    assert!(budget.reserve().is_err());
    assert_eq!(budget.pacing().target_per_second, Some(faster));
}

#[tokio::test(start_paused = true)]
async fn lowered_policy_immediately_counts_old_starts_and_late_headers_cannot_raise_it() {
    let budget = SessionBudget::default();
    let start = next(&budget).await;
    success(&budget, start, &report("20;w=1", "", ""));
    let earlier = next(&budget).await;
    let latest = next(&budget).await;
    success(&budget, latest, &report("3;w=1, 300;w=60", "", ""));
    success(&budget, earlier, &report("20;w=1", "", ""));
    assert_eq!(budget.pacing().target_per_second, Some(3.0 * HEADROOM));
    assert_eq!(budget.reserve(), Err(start + SECOND));
    let slot = next(&budget).await;
    success(&budget, slot, &report("8;w=1", "", ""));
    assert_eq!(budget.pacing().target_per_second, Some(8.0 * HEADROOM));
    let slot = next(&budget).await;
    success(&budget, slot, &report("NaN;w=1, 60;w=0", "", ""));
    assert_eq!(budget.pacing().target_per_second, Some(8.0 * HEADROOM));
}

#[tokio::test(start_paused = true)]
async fn last_slots_are_held_until_out_of_order_responses_release_them() {
    let budget = SessionBudget::default();
    let first = next(&budget).await;
    success(&budget, first, &report("10;w=1", "2", "1"));
    let a = next(&budget).await;
    let b = next(&budget).await;
    assert!(budget.reserve().is_err());
    success(&budget, b, &report("10;w=1", "1", "1"));
    let until = budget.reserve().expect_err("another request may use the last slot");
    let mut wait = Box::pin(budget.wait_for_change(until));
    assert!(poll!(&mut wait).is_pending());
    success(&budget, a, &report("10;w=1", "3", "12"));
    assert!(wait.now_or_never().is_some());
    let last = next(&budget).await;
    assert!(budget.reserve().is_err());
    success(&budget, last, &report("10;w=1", "0", "1"));
    assert_eq!(budget.pacing().mode, "cooldown");
    assert!(next(&budget).await >= last + SECOND);
}

#[tokio::test(start_paused = true)]
async fn overlapping_429s_cut_the_target_once_and_honor_the_later_deadline() {
    let budget = SessionBudget::default();
    let first = next(&budget).await;
    success(&budget, first, &report("8;w=1", "", ""));
    let older = next(&budget).await;
    let newer = next(&budget).await;
    let pending = next(&budget).await;
    for (sent, delay) in [(newer, 2), (older, 4)] {
        budget.observe(sent, &HeaderMap::new(), &ReportedLimit::default(), Some(SECOND * delay));
    }
    success(&budget, pending, &HeaderMap::new());
    assert_eq!(budget.pacing().mode, "cooldown");
    assert_eq!(budget.reserve(), Err(pending + SECOND * 4));
    advance(SECOND * 4).await;
    assert_eq!(budget.pacing().target_per_second, Some(4.0 * HEADROOM));
    for _ in 0..22 {
        let sent = next(&budget).await;
        success(&budget, sent, &report("8;w=1", "", ""));
    }
    let recovered = budget.pacing().target_per_second.expect("pace");
    assert!(recovered > 4.0 * HEADROOM && recovered < 8.0 * HEADROOM);
}

#[tokio::test(start_paused = true)]
async fn an_expired_reply_cannot_restore_the_last_windows_zero_balance() {
    let budget = SessionBudget::default();
    let first = next(&budget).await;
    success(&budget, first, &report("8;w=1", "4", "1"));
    let slow = next(&budget).await;
    advance(SECOND * 2).await;
    let current = next(&budget).await;
    success(&budget, current, &report("8;w=1", "7", "1"));
    success(&budget, slow, &report("8;w=1", "0", "60"));
    assert!(next(&budget).await < current + SECOND);
}

#[tokio::test(start_paused = true)]
async fn long_usage_windows_are_counted_without_spreading_two_uploads_over_a_day() {
    let budget = SessionBudget::default();
    let start = next(&budget).await;
    let headers = report("2;w=86400, 30;w=1", "", "");
    success(&budget, start, &headers);
    let second = next(&budget).await;
    assert!(second < start + SECOND);
    success(&budget, second, &headers);
    assert_eq!(budget.reserve(), Err(start + DAY));
}

#[tokio::test(start_paused = true)]
async fn long_unspecified_throttle_uses_the_whole_cycle_as_a_conservative_estimate() {
    let budget = SessionBudget::default();
    let start = Instant::now();
    for _ in 0..8 {
        let sent = next(&budget).await;
        success(&budget, sent, &HeaderMap::new());
    }
    let denied = next(&budget).await;
    let wait = SECOND * 15;
    budget.observe(denied, &HeaderMap::new(), &ReportedLimit::default(), Some(wait));
    assert!(next(&budget).await >= denied + wait);
    let pacing = budget.pacing();
    assert_eq!(pacing.mode, "estimated");
    let sustainable = 8.0 / (denied.duration_since(start) + wait).as_secs_f64();
    assert!(pacing.target_per_second.is_some_and(|rate| rate <= sustainable));
}

#[tokio::test(start_paused = true)]
async fn missing_reset_or_malformed_limit_never_means_an_unbounded_cooldown() {
    let budget = SessionBudget::default();
    for malformed in ["0", "18446744073709551615", "?", ""] {
        let slot = next(&budget).await;
        success(&budget, slot, &report("0;w=1, 999;w=0, 4;w=18446744073709551615", "0", malformed));
        assert_eq!(budget.pacing().mode, "cooldown");
        let until = budget.reserve().expect_err("wait briefly while exhausted");
        assert!(until <= slot + SECOND * 2);
        advance(SECOND * 2).await;
        assert_eq!(budget.pacing().mode, "estimated");
    }
}
