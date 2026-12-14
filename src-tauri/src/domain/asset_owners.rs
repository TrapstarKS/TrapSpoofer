use super::roblox_api::ResolverAsset;
use rusqlite::{params, Connection, OptionalExtension};
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

const OWNER_TTL_SECS: i64 = 7 * 24 * 60 * 60;
const MAX_OWNER_ENTRIES: i64 = 50_000;
/// Expired and over-limit rows are removed once per this many written owners.
/// The size cap sorts the whole table, which used to run on every single write.
const PRUNE_INTERVAL_WRITES: u32 = 256;

pub struct OwnerCache {
    connection: Connection,
    writes_until_prune: u32,
}

impl OwnerCache {
    fn new(connection: Connection) -> rusqlite::Result<Self> {
        connection.busy_timeout(std::time::Duration::from_secs(2))?;
        // This is a rebuildable cache: write-ahead logging with normal sync
        // keeps a job's owner writes from waiting on a disk flush each time.
        let _ = connection
            .pragma_update_and_check(None, "journal_mode", "WAL", |row| row.get::<_, String>(0));
        let _ = connection.pragma_update(None, "synchronous", 1);
        connection.execute_batch(
            "CREATE TABLE IF NOT EXISTS asset_owners (
                asset_id TEXT PRIMARY KEY,
                creator_id TEXT NOT NULL,
                creator_type TEXT NOT NULL,
                creator_name TEXT,
                asset_name TEXT,
                checked_at INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS asset_owners_checked_at ON asset_owners(checked_at);",
        )?;
        Ok(Self { connection, writes_until_prune: 0 })
    }

    fn get(&self, asset_id: &str, now: i64) -> rusqlite::Result<Option<ResolverAsset>> {
        self.connection
            .query_row(
                "SELECT creator_id, creator_type, creator_name, asset_name FROM asset_owners
                 WHERE asset_id = ?1 AND checked_at > ?2 AND checked_at <= ?3",
                params![asset_id, now - OWNER_TTL_SECS, now],
                |row| {
                    Ok(ResolverAsset {
                        asset_id: asset_id.to_string(),
                        creator_id: Some(row.get(0)?),
                        creator_type: Some(row.get(1)?),
                        creator: row.get(2)?,
                        name: row.get(3)?,
                    })
                },
            )
            .optional()
    }

    fn put(&mut self, asset: &ResolverAsset, now: i64) -> rusqlite::Result<()> {
        self.put_many(std::slice::from_ref(asset), now)
    }

    /// Writes every valid owner in one transaction.
    fn put_many(&mut self, assets: &[ResolverAsset], now: i64) -> rusqlite::Result<()> {
        let valid: Vec<(&ResolverAsset, &'static str, &str)> = assets
            .iter()
            .filter_map(|asset| {
                valid_creator(asset)
                    .map(|(creator_type, creator_id)| (asset, creator_type, creator_id))
            })
            .collect();
        if valid.is_empty() {
            return Ok(());
        }
        let written = u32::try_from(valid.len()).unwrap_or(u32::MAX);
        let prune = self.writes_until_prune <= written;
        let transaction = self.connection.transaction()?;
        {
            let mut statement = transaction.prepare(
                "INSERT INTO asset_owners (asset_id, creator_id, creator_type, creator_name, asset_name, checked_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(asset_id) DO UPDATE SET
                    creator_id = excluded.creator_id,
                    creator_type = excluded.creator_type,
                    creator_name = COALESCE(excluded.creator_name, asset_owners.creator_name),
                    asset_name = COALESCE(excluded.asset_name, asset_owners.asset_name),
                    checked_at = excluded.checked_at",
            )?;
            for (asset, creator_type, creator_id) in valid {
                statement.execute(params![
                    asset.asset_id,
                    creator_id,
                    creator_type,
                    asset.creator,
                    asset.name,
                    now
                ])?;
            }
        }
        if prune {
            transaction.execute(
                "DELETE FROM asset_owners WHERE checked_at <= ?1",
                [now - OWNER_TTL_SECS],
            )?;
            transaction.execute(
                "DELETE FROM asset_owners WHERE asset_id IN (
                    SELECT asset_id FROM asset_owners ORDER BY checked_at DESC, asset_id DESC LIMIT -1 OFFSET ?1
                )",
                [MAX_OWNER_ENTRIES],
            )?;
        }
        transaction.commit()?;
        self.writes_until_prune =
            if prune { PRUNE_INTERVAL_WRITES } else { self.writes_until_prune - written };
        Ok(())
    }

    fn clear(&self) -> rusqlite::Result<()> {
        self.connection.execute("DELETE FROM asset_owners", [])?;
        Ok(())
    }
}

fn valid_creator(asset: &ResolverAsset) -> Option<(&'static str, &str)> {
    let creator_id = asset.creator_id.as_deref()?;
    if !valid_id(&asset.asset_id) || !valid_id(creator_id) {
        return None;
    }
    let creator_type = asset.creator_type.as_deref()?;
    if creator_type.eq_ignore_ascii_case("user") {
        Some(("User", creator_id))
    } else if creator_type.eq_ignore_ascii_case("group") {
        Some(("Group", creator_id))
    } else {
        None
    }
}

fn valid_id(value: &str) -> bool {
    value.parse::<u64>().is_ok_and(|id| id > 0) && value.bytes().all(|b| b.is_ascii_digit())
}

static CACHE: OnceLock<Mutex<OwnerCache>> = OnceLock::new();
static LOOKUP_LOCKS: OnceLock<Vec<Arc<AsyncMutex<()>>>> = OnceLock::new();

pub fn initialize(cache_dir: &Path) -> crate::error::Result<()> {
    if CACHE.get().is_some() {
        return Ok(());
    }
    std::fs::create_dir_all(cache_dir)?;
    let connection = Connection::open(cache_dir.join("asset_owners.sqlite3"))
        .map_err(|error| crate::error::AppError::Custom(error.to_string()))?;
    let cache = OwnerCache::new(connection)
        .map_err(|error| crate::error::AppError::Custom(error.to_string()))?;
    let _ = CACHE.set(Mutex::new(cache));
    Ok(())
}

pub async fn lookup_lock(asset_id: &str) -> OwnedMutexGuard<()> {
    let locks =
        LOOKUP_LOCKS.get_or_init(|| (0..128).map(|_| Arc::new(AsyncMutex::new(()))).collect());
    let index =
        asset_id.bytes().fold(0usize, |hash, byte| (hash * 31 + usize::from(byte)) % locks.len());
    Arc::clone(&locks[index]).lock_owned().await
}

pub fn get(asset_id: &str) -> Option<ResolverAsset> {
    CACHE.get()?.lock().ok()?.get(asset_id, chrono::Utc::now().timestamp()).ok().flatten()
}

pub fn put(asset: &ResolverAsset) {
    if let Some(cache) = CACHE.get() {
        if let Ok(mut cache) = cache.lock() {
            if let Err(error) = cache.put(asset, chrono::Utc::now().timestamp()) {
                log::warn!("Could not cache asset owner: {error}");
            }
        }
    }
}

pub fn put_many(assets: &[ResolverAsset]) {
    if assets.is_empty() {
        return;
    }
    if let Some(cache) = CACHE.get() {
        if let Ok(mut cache) = cache.lock() {
            if let Err(error) = cache.put_many(assets, chrono::Utc::now().timestamp()) {
                log::warn!("Could not cache asset owners: {error}");
            }
        }
    }
}

pub fn remember(asset_id: &str, creator_type: &str, creator_id: &str, name: Option<String>) {
    put(&ResolverAsset {
        asset_id: asset_id.to_string(),
        creator_id: Some(creator_id.to_string()),
        creator_type: Some(creator_type.to_string()),
        creator: Some(creator_id.to_string()),
        name,
    });
}

/// Batched [`remember`] for `(asset_id, creator_type, creator_id)` entries,
/// written in a single transaction.
pub fn remember_many<I>(entries: I)
where
    I: IntoIterator<Item = (String, String, String)>,
{
    let assets: Vec<ResolverAsset> = entries
        .into_iter()
        .map(|(asset_id, creator_type, creator_id)| ResolverAsset {
            asset_id,
            creator: Some(creator_id.clone()),
            creator_id: Some(creator_id),
            creator_type: Some(creator_type),
            name: None,
        })
        .collect();
    put_many(&assets);
}

pub fn clear() -> crate::error::Result<()> {
    if let Some(cache) = CACHE.get() {
        let cache =
            cache.lock().map_err(|error| crate::error::AppError::Custom(error.to_string()))?;
        cache.clear().map_err(|error| crate::error::AppError::Custom(error.to_string()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn owner() -> ResolverAsset {
        ResolverAsset {
            asset_id: "123456".into(),
            creator_id: Some("999".into()),
            creator_type: Some("group".into()),
            creator: Some("Group name".into()),
            name: Some("Animation".into()),
        }
    }

    #[test]
    fn expires_and_rejects_unknown_owners() {
        let mut cache =
            OwnerCache::new(Connection::open_in_memory().expect("database")).expect("cache");
        let mut asset = owner();
        cache.put(&asset, 100).expect("write");
        assert_eq!(
            cache.get("123456", 101).expect("read").expect("owner").creator_type.as_deref(),
            Some("Group")
        );
        assert!(cache.get("123456", 100 + OWNER_TTL_SECS).expect("read").is_none());
        asset.asset_id = "777".into();
        asset.creator_id = None;
        cache.put(&asset, 100).expect("unknown ignored");
        assert!(cache.get("777", 101).expect("read").is_none());
        cache.clear().expect("clear");
        assert!(cache.get("123456", 101).expect("read").is_none());
    }

    fn row_count(cache: &OwnerCache) -> i64 {
        cache
            .connection
            .query_row("SELECT COUNT(*) FROM asset_owners", [], |row| row.get(0))
            .expect("count owners")
    }

    #[test]
    fn batched_writes_skip_unknown_owners_and_prune_periodically() {
        let mut cache =
            OwnerCache::new(Connection::open_in_memory().expect("database")).expect("cache");
        cache.put(&owner(), 100).expect("first write");
        let later = 100 + OWNER_TTL_SECS + 1;
        let mut batch: Vec<ResolverAsset> = (1..=3)
            .map(|index| ResolverAsset { asset_id: (1000 + index).to_string(), ..owner() })
            .collect();
        batch.push(ResolverAsset {
            asset_id: "2000".into(),
            creator_type: Some("Place".into()),
            ..owner()
        });
        cache.put_many(&batch, later).expect("batch write");
        assert_eq!(row_count(&cache), 4, "the expired row waits for the next prune");
        assert!(cache.get("123456", later).expect("read").is_none());
        assert!(cache.get("1001", later).expect("read").is_some());
        assert!(cache.get("2000", later).expect("read").is_none());

        let filler: Vec<ResolverAsset> = (0..PRUNE_INTERVAL_WRITES)
            .map(|index| ResolverAsset { asset_id: (5000 + index).to_string(), ..owner() })
            .collect();
        cache.put_many(&filler, later).expect("filler write");
        assert_eq!(row_count(&cache), 3 + i64::from(PRUNE_INTERVAL_WRITES));
        assert!(cache.get("1003", later).expect("read").is_some());
    }

    #[test]
    fn persists_and_updates_creator_without_losing_name() {
        let path = std::env::temp_dir()
            .join(format!("trapspoofer-owners-{}.sqlite3", uuid::Uuid::new_v4()));
        {
            let mut cache =
                OwnerCache::new(Connection::open(&path).expect("database")).expect("cache");
            cache.put(&owner(), 100).expect("write");
        }
        {
            let mut cache =
                OwnerCache::new(Connection::open(&path).expect("database")).expect("cache");
            let mut asset = owner();
            asset.creator_type = Some("User".into());
            asset.creator_id = Some("888".into());
            asset.name = None;
            cache.put(&asset, 102).expect("update");
            let saved = cache.get("123456", 103).expect("read").expect("owner");
            assert_eq!(saved.creator_id.as_deref(), Some("888"));
            assert_eq!(saved.creator_type.as_deref(), Some("User"));
            assert_eq!(saved.name.as_deref(), Some("Animation"));
        }
        std::fs::remove_file(path).expect("cleanup");
    }
}
