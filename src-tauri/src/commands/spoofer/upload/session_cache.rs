//! Reuse recent pacing feedback for the signed-in account across jobs.
//! Tokens, receipts and measurements stay with the individual job.

use super::session_budget::SessionBudget;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::time::Instant;

const IDLE_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const CAPACITY: usize = 16;

struct Entry {
    account: u64,
    budget: Arc<SessionBudget>,
    touched: Instant,
}

#[derive(Default)]
struct Cache {
    entries: Vec<Entry>,
}

impl Cache {
    fn for_account(&mut self, id: Option<&str>) -> Arc<SessionBudget> {
        let Some(account) = id
            .filter(|id| id.bytes().all(|byte| byte.is_ascii_digit()))
            .and_then(|id| id.parse::<u64>().ok())
            .filter(|&id| id != 0)
        else {
            return Arc::default();
        };

        let now = Instant::now();
        self.entries.retain(|entry| {
            Arc::strong_count(&entry.budget) > 1 || now.duration_since(entry.touched) < IDLE_TIMEOUT
        });
        if let Some(entry) = self.entries.iter_mut().find(|entry| entry.account == account) {
            entry.touched = now;
            return Arc::clone(&entry.budget);
        }

        if self.entries.len() == CAPACITY {
            let Some((index, _)) = self
                .entries
                .iter()
                .enumerate()
                .filter(|(_, entry)| Arc::strong_count(&entry.budget) == 1)
                .min_by_key(|(_, entry)| entry.touched)
            else {
                // All entries are in use. Keep those controllers intact.
                return Arc::default();
            };
            self.entries.swap_remove(index);
        }
        let budget = Arc::new(SessionBudget::default());
        self.entries.push(Entry { account, budget: Arc::clone(&budget), touched: now });
        budget
    }

    fn touch(&mut self, budget: &Arc<SessionBudget>) {
        if let Some(entry) =
            self.entries.iter_mut().find(|entry| Arc::ptr_eq(&entry.budget, budget))
        {
            entry.touched = Instant::now();
        }
    }
}

fn cache() -> MutexGuard<'static, Cache> {
    static CACHE: Mutex<Cache> = Mutex::new(Cache { entries: Vec::new() });
    CACHE.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub(super) fn for_account(id: Option<&str>) -> Arc<SessionBudget> {
    cache().for_account(id)
}

/// Start the idle interval at job completion, even for a lengthy batch.
pub(super) fn touch(budget: &Arc<SessionBudget>) {
    cache().touch(budget);
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::advance;

    #[test]
    fn only_valid_matching_accounts_share_a_controller() {
        let mut cache = Cache::default();
        let first = cache.for_account(Some("123"));
        assert!(Arc::ptr_eq(&first, &cache.for_account(Some("00123"))));
        assert!(!Arc::ptr_eq(&first, &cache.for_account(Some("456"))));
        for id in
            [None, Some(""), Some("0"), Some("+123"), Some("unknown"), Some("18446744073709551616")]
        {
            assert!(!Arc::ptr_eq(&cache.for_account(id), &cache.for_account(id)));
        }
        assert_eq!(cache.entries.len(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn a_long_job_keeps_its_controller_until_five_idle_minutes_after_completion() {
        let mut cache = Cache::default();
        let active = cache.for_account(Some("123"));
        let original = Arc::downgrade(&active);
        advance(IDLE_TIMEOUT * 2).await;
        drop(cache.for_account(Some("456")));
        cache.touch(&active);
        drop(active);
        advance(IDLE_TIMEOUT - Duration::from_secs(1)).await;
        drop(cache.for_account(Some("456")));
        assert!(original.upgrade().is_some());
        advance(Duration::from_secs(1)).await;
        let _new_job = cache.for_account(Some("123"));
        assert!(original.upgrade().is_none());
    }

    #[test]
    fn eviction_preserves_busy_accounts_and_bounds_memory() {
        let mut cache = Cache::default();
        let mut busy: Vec<_> =
            (1..=CAPACITY).map(|id| cache.for_account(Some(&id.to_string()))).collect();
        let overflow = cache.for_account(Some("1000"));
        assert_eq!(Arc::strong_count(&overflow), 1);
        drop(busy.pop());
        let replacement = cache.for_account(Some("1000"));
        assert_eq!(cache.entries.len(), CAPACITY);
        assert!(Arc::ptr_eq(&replacement, &cache.for_account(Some("1000"))));
        assert!(Arc::ptr_eq(&busy[0], &cache.for_account(Some("1"))));
    }
}
