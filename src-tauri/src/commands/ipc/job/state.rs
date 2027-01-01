use std::sync::{Mutex, OnceLock};
use tokio::sync::Notify;

static CHANGED: Notify = Notify::const_new();

#[derive(Default)]
pub struct SpooferControl {
    pub active_job_id: Option<String>,
    pub paused: bool,
    pub cancelled: bool,
    /// Last time the job reported any asset progress; drives stall detection.
    pub last_progress_at: Option<std::time::Instant>,
}

pub static SPOOFER_CONTROL: OnceLock<Mutex<SpooferControl>> = OnceLock::new();

pub fn spoofer_control() -> &'static Mutex<SpooferControl> {
    SPOOFER_CONTROL.get_or_init(|| Mutex::new(SpooferControl::default()))
}

pub fn begin_spoofer_job(job_id: &str) -> crate::error::Result<()> {
    let mut control =
        spoofer_control().lock().map_err(|_| "Spoofer control state is unavailable.")?;
    if control.active_job_id.is_some() {
        return Err("A spoofing job is already running.".into());
    }
    *control = SpooferControl {
        active_job_id: Some(job_id.to_string()),
        paused: false,
        cancelled: false,
        last_progress_at: Some(std::time::Instant::now()),
    };
    Ok(())
}

/// Records that `job_id` made progress (an asset changed stage or finished).
pub fn mark_progress(job_id: &str) {
    update_spoofer_control(job_id, |control| {
        control.last_progress_at = Some(std::time::Instant::now());
    });
}

pub fn is_stopped(job_id: &str) -> bool {
    spoofer_control().lock().map_or(true, |control| {
        control.cancelled || control.active_job_id.as_deref() != Some(job_id)
    })
}

pub fn finish_spoofer_job(job_id: &str) {
    if let Ok(mut control) = spoofer_control().lock() {
        if control.active_job_id.as_deref() == Some(job_id) {
            *control = SpooferControl::default();
            CHANGED.notify_waiters();
        }
    }
}

pub fn reset_spoofer_job() {
    if let Ok(mut control) = spoofer_control().lock() {
        *control = SpooferControl::default();
        CHANGED.notify_waiters();
    }
}

/// Resolves when the job is cancelled, reset or replaced.
/// Register the notification before inspecting the state to avoid missing
/// cancellation between checking the job ID and starting a long quota wait.
pub async fn cancellation(job_id: &str) {
    loop {
        let changed = CHANGED.notified();
        if is_stopped(job_id) {
            return;
        }
        changed.await;
    }
}

pub async fn wait_if_paused(job_id: &str) -> crate::error::Result<()> {
    loop {
        let changed = CHANGED.notified();
        let paused = {
            let control =
                spoofer_control().lock().map_err(|_| "Spoofer control state is unavailable.")?;
            if control.active_job_id.as_deref() != Some(job_id) {
                return Err("Spoofing job is no longer active.".into());
            }
            if control.cancelled {
                return Err("Job cancelled by user".into());
            }
            control.paused
        };
        if !paused {
            return Ok(());
        }
        changed.await;
    }
}

pub fn update_spoofer_control(job_id: &str, update: impl FnOnce(&mut SpooferControl)) -> bool {
    let Ok(mut control) = spoofer_control().lock() else {
        return false;
    };
    if control.active_job_id.as_deref() != Some(job_id) {
        return false;
    }
    // Asset progress also updates the control, but must not wake every
    // cancellation waiter for every asset transition.
    let previous = (control.paused, control.cancelled);
    update(&mut control);
    if previous != (control.paused, control.cancelled) {
        CHANGED.notify_waiters();
    }
    true
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use std::time::Duration;

    static TEST_MUTEX: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
    fn test_mutex() -> &'static std::sync::Mutex<()> {
        TEST_MUTEX.get_or_init(|| std::sync::Mutex::new(()))
    }

    #[tokio::test]
    async fn test_spoofer_job_lifecycle() {
        let _guard = test_mutex().lock().unwrap();

        {
            *spoofer_control().lock().unwrap() = SpooferControl::default();
        }

        let job_id = "test_job_123";

        assert!(begin_spoofer_job(job_id).is_ok());

        assert!(begin_spoofer_job("another_job").is_err());

        assert!(update_spoofer_control(job_id, |c| c.paused = true));

        let is_paused = spoofer_control().lock().unwrap().paused;
        assert!(is_paused);

        finish_spoofer_job(job_id);

        let is_active = spoofer_control().lock().unwrap().active_job_id.is_some();
        assert!(!is_active);

        assert!(begin_spoofer_job("job_456").is_ok());
        finish_spoofer_job("job_456");
    }

    #[test]
    fn paused_and_cancelled_waiters_wake_without_a_timer() {
        use futures::FutureExt;
        let _guard = test_mutex().lock().unwrap();
        reset_spoofer_job();
        let job = "waiting";
        begin_spoofer_job(job).unwrap();
        update_spoofer_control(job, |c| c.paused = true);
        let mut paused = Box::pin(wait_if_paused(job));
        let mut cancelled = Box::pin(cancellation(job));
        assert!(paused.as_mut().now_or_never().is_none());
        assert!(cancelled.as_mut().now_or_never().is_none());
        update_spoofer_control(job, |c| c.paused = false);
        assert!(paused.now_or_never().is_some_and(|r| r.is_ok()));
        assert!(cancelled.as_mut().now_or_never().is_none());
        update_spoofer_control(job, |c| c.cancelled = true);
        assert!(cancelled.now_or_never().is_some());
        assert!(wait_if_paused(job).now_or_never().is_some_and(|r| r.is_err()));
        reset_spoofer_job();
    }

    #[tokio::test]
    async fn test_update_invalid_job_id() {
        let _guard = test_mutex().lock().unwrap();
        {
            *spoofer_control().lock().unwrap() = SpooferControl::default();
        }

        assert!(begin_spoofer_job("job_1").is_ok());

        assert!(!update_spoofer_control("job_2", |c| c.paused = true));

        let is_paused = spoofer_control().lock().unwrap().paused;
        assert!(!is_paused);

        finish_spoofer_job("job_1");
    }

    // The guard only serialises tests that share the global job state; the
    // current-thread test runtime never parks it across threads.
    #[allow(clippy::await_holding_lock)]
    #[tokio::test]
    async fn cancel_and_force_reset_abort_in_flight_work() {
        let _guard = test_mutex().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        *spoofer_control().lock().unwrap() = SpooferControl::default();
        let hung = std::future::pending::<()>();

        assert!(begin_spoofer_job("job_cancel").is_ok());
        assert!(update_spoofer_control("job_cancel", |c| c.cancelled = true));
        let stopped = tokio::time::timeout(Duration::from_secs(2), async {
            tokio::select! { () = hung => false, () = cancellation("job_cancel") => true }
        })
        .await;
        assert_eq!(stopped.ok(), Some(true));
        assert!(is_stopped("job_cancel"));

        *spoofer_control().lock().unwrap() = SpooferControl::default();
        assert!(begin_spoofer_job("job_hung").is_ok());
        mark_progress("job_hung");
        let mut stopped = Box::pin(cancellation("job_hung"));
        assert!(futures::poll!(&mut stopped).is_pending());
        reset_spoofer_job();
        let stopped = tokio::time::timeout(Duration::from_secs(2), stopped).await;
        assert!(stopped.is_ok());
        assert!(begin_spoofer_job("job_next").is_ok());
        finish_spoofer_job("job_next");
    }
}
