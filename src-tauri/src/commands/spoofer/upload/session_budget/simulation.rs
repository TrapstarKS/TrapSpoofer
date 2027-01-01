use super::{ReportedLimit, SessionBudget};
use futures::future::join_all;
use reqwest::header::{HeaderMap, HeaderValue};
use std::cell::Cell;
use std::time::Duration;
use tokio::time::{sleep, Instant};

// The server charges a POST on arrival and snapshots the balance before
// response latency. Its fixed windows are independent of the client clock.
async fn simulate(per_minute: usize, per_second: Option<usize>, external: usize) -> [usize; 2] {
    let budget = &SessionBudget::default();
    let policy = match per_second {
        Some(n) => format!("{n}, {n};w=1, {per_minute};w=60"),
        None => format!("{per_minute};w=60"),
    };
    let limit = &HeaderValue::from_str(&policy).expect("synthetic policy");
    let seconds = &[const { Cell::new(0usize) }; 120];
    let minutes = &[Cell::new(external), Cell::new(0usize)];
    let start = Instant::now();
    let end = start + Duration::from_secs(120);

    join_all([95, 150, 225, 375].into_iter().map(|latency| async move {
        while Instant::now() < end {
            let sent = match budget.reserve() {
                Ok(sent) => sent,
                Err(until) => {
                    budget.wait_for_change(until.min(end)).await;
                    continue;
                }
            };
            let t = start.elapsed().as_secs() as usize;
            let second = &seconds[t];
            let minute = &minutes[t / 60];
            second.set(second.get() + 1);
            minute.set(minute.get() + 1);
            assert!(minute.get() <= per_minute, "minute quota exceeded at {t}s");

            // Report the binding policy, with reset rounded up to whole seconds.
            let (remaining, reset) = if let Some(n) = per_second {
                assert!(second.get() <= n, "second quota exceeded at {t}s");
                (n - second.get(), 1)
            } else {
                (per_minute - minute.get(), 60 - t % 60)
            };
            let mut headers = HeaderMap::new();
            headers.insert("x-ratelimit-limit", limit.clone());
            headers.insert("x-ratelimit-remaining", remaining.into());
            headers.insert("x-ratelimit-reset", reset.into());
            sleep(Duration::from_millis(latency)).await;
            budget.observe(sent, &headers, &ReportedLimit::parse(&headers), None);
            budget.accepted(sent);
        }
    }))
    .await;

    let counts = [minutes[0].get() - external, minutes[1].get()];
    let peak = seconds.iter().map(Cell::get).max().unwrap_or_default();
    println!("Simulated {policy} with {external} already used, {counts:?} POSTs per minute, peak {peak}/s");
    assert!(counts.iter().all(|&n| n > 0), "workers must resume after reset");
    counts
}

#[tokio::test(start_paused = true)]
async fn four_workers_use_the_reported_minute_budget_without_overbooking() {
    for quota in [200, 300] {
        let [first, _] = simulate(quota, None, 0).await;
        assert!(first * 10 > quota * 9, "only used {first}/{quota} in the first minute");
    }
}

#[tokio::test(start_paused = true)]
async fn four_workers_respect_the_tighter_second_window() {
    simulate(300, Some(4), 0).await;
}

#[tokio::test(start_paused = true)]
async fn incomplete_first_window_uses_the_shared_balance_then_recovers() {
    let [first, next] = simulate(200, None, 136).await;
    assert!((57..=64).contains(&first), "first minute consumed {first} out of 64");
    assert!(next > 180, "second minute consumed {next} out of 200");
}
