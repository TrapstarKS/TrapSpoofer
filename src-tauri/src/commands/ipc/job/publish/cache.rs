//! A bundle is one request. Its uncertain marker, operation path and final
//! receipt must each be committed for all participating hashes atomically.
use super::model::ModelMesh;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::Duration;

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct CachedUpload {
    #[serde(skip)]
    pub asset_id: Option<String>,
    #[serde(skip)]
    pub operation_path: Option<String>,
    #[serde(skip)]
    pub mesh_id: Option<String>,
    #[serde(skip)]
    pub image_id: Option<String>,
    #[serde(skip)]
    pub uncertain: bool,
    /// Present only when this key represents one member of a bundled upload.
    pub node: Option<String>,
    pub meshes: Vec<ModelMesh>,
    pub rejected: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub moderation_text: Option<String>,
}

impl CachedUpload {
    pub const fn occupied(&self) -> bool {
        self.asset_id.is_some()
            || self.operation_path.is_some()
            || self.uncertain
            || self.rejected.is_some()
    }
}

pub(super) fn cache_read(path: &Path, key: &str) -> Result<Option<CachedUpload>, String> {
    if !path.try_exists().map_err(|_| "Could not inspect local publish cache")? {
        return Ok(None);
    }
    let connection = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|_| "Could not open local publish cache")?;
    connection
        .busy_timeout(Duration::from_secs(5))
        .map_err(|_| "Could not configure publish cache")?;
    // Old caches can be inspected without updating their schema on a dry run.
    connection
        .query_row("SELECT * FROM publish_cache WHERE cache_key=?1", [key], |row| {
            let extra = match row.as_ref().column_index("details") {
                Ok(index) => row.get::<_, Option<String>>(index)?,
                Err(_) => None,
            };
            let mut receipt: CachedUpload = serde_json::from_str(extra.as_deref().unwrap_or("{}"))
                .map_err(|error| {
                    rusqlite::Error::FromSqlConversionFailure(
                        6,
                        rusqlite::types::Type::Text,
                        Box::new(error),
                    )
                })?;
            receipt.asset_id = row.get("asset_id")?;
            receipt.operation_path = row.get("operation_path")?;
            receipt.mesh_id = row.get("mesh_id")?;
            receipt.image_id = row.get("image_id")?;
            receipt.uncertain = row.get("uncertain")?;
            Ok(receipt)
        })
        .optional()
        .map_err(|_| "Could not read local publish cache".into())
}

pub(super) fn save<'a>(
    path: &Path,
    entries: impl IntoIterator<Item = (&'a str, CachedUpload)>,
) -> Result<(), String> {
    let mut db = Connection::open(path).map_err(|_| "Could not open local publish cache")?;
    db.busy_timeout(Duration::from_secs(5)).map_err(|_| "Could not configure publish cache")?;
    db.execute_batch("PRAGMA synchronous=FULL").map_err(|_| "Could not configure publish cache")?;
    let tx = db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|_| "Could not lock publish cache")?;
    let init = "Could not initialize local publish cache";
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS publish_cache (
        cache_key TEXT PRIMARY KEY, asset_id TEXT, operation_path TEXT, mesh_id TEXT,
        image_id TEXT, uncertain INTEGER NOT NULL DEFAULT 0, details TEXT
    )",
    )
    .map_err(|_| init)?;
    if !tx
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM pragma_table_info('publish_cache') WHERE name='details')",
            [],
            |row| row.get::<_, bool>(0),
        )
        .map_err(|_| init)?
    {
        tx.execute_batch("ALTER TABLE publish_cache ADD COLUMN details TEXT").map_err(|_| init)?;
    }
    let error = "Could not save upload receipt. Check Creator Hub before retrying";
    for (key, receipt) in entries {
        let details = serde_json::to_string(&receipt).map_err(|_| error)?;
        // Another job may have acquired this key since preparation. Never
        // overwrite a receipt when reserving a fresh POST.
        let changed = tx.execute("INSERT INTO publish_cache(cache_key,asset_id,operation_path,mesh_id,image_id,uncertain,details)
            VALUES(?1,?2,?3,?4,?5,?6,?7)
            ON CONFLICT(cache_key) DO UPDATE SET asset_id=excluded.asset_id,
            operation_path=excluded.operation_path,mesh_id=excluded.mesh_id,image_id=excluded.image_id,
            uncertain=excluded.uncertain,details=excluded.details
            WHERE excluded.uncertain=0 OR (publish_cache.uncertain=0 AND publish_cache.asset_id IS NULL
                AND publish_cache.operation_path IS NULL AND json_extract(publish_cache.details,'$.rejected') IS NULL)",
            params![key,receipt.asset_id,receipt.operation_path,receipt.mesh_id,receipt.image_id,receipt.uncertain,details]).map_err(|_|error)?;
        if changed != 1 {
            return Err("This upload already has a receipt. Retry to resume it safely".into());
        }
    }
    tx.commit().map_err(|_| error.into())
}

#[cfg(test)]
pub(super) fn cache_write(path: &Path, key: &str, value: &CachedUpload) -> Result<(), String> {
    save(path, [(key, value.clone())])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_rows_survive_migration_and_conflicting_claims_roll_back_the_whole_bundle() {
        let root = tempfile::tempdir().expect("tempdir");
        let path = root.path().join("receipts.db");
        let db = Connection::open(&path).expect("open");
        db.execute_batch(
            "CREATE TABLE publish_cache (cache_key TEXT PRIMARY KEY, asset_id TEXT,
             operation_path TEXT, mesh_id TEXT, image_id TEXT, uncertain INTEGER NOT NULL DEFAULT 0);
             INSERT INTO publish_cache VALUES ('old','41',NULL,'42',NULL,0)",
        ).expect("legacy cache");
        let read = |key| cache_read(&path, key).expect("read");
        assert_eq!(read("old").expect("legacy row").mesh_id.as_deref(), Some("42"));
        assert!(db.prepare("SELECT details FROM publish_cache").is_err());
        let claim = CachedUpload { uncertain: true, ..Default::default() };
        save(&path, [("busy", claim.clone())]).expect("upgrade");
        for key in ["old", "busy"] {
            assert!(save(&path, [("new", claim.clone()), (key, claim.clone())]).is_err());
            assert!(read("new").is_none());
        }
        assert!(read("busy").expect("owned").uncertain);
        assert_eq!(read("old").expect("migrated").asset_id.as_deref(), Some("41"));
    }
}
