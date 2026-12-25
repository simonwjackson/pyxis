//! Account-scoped persistence over a single ProseQL runtime.
//!
//! One runtime owns the store file, and the engine documents that multiple runtimes over
//! one path are unsupported. The process-level instance lock in U4 is what enforces that;
//! this module assumes it.
//!
//! Account isolation is enforced here rather than left to callers. Every scoped read
//! checks the record's `accountId` against the requested scope, and every scoped list
//! filters by it. A caller holding an id from another account gets `None`, not a record.

use std::path::{Path, PathBuf};

use proseql_engine::errors::{EngineError, OperationError};
use proseql_native::{NativeCollectionConfig, NativeRuntime, NativeRuntimeConfig};
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{Map, Value};

use super::schema;

/// The account a scoped operation applies to. A newtype so an account id cannot be passed
/// where a record id is expected.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AccountId(String);

impl AccountId {
    pub fn new(id: impl Into<String>) -> Self {
        AccountId(id.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("store engine error: {0}")]
    Engine(String),
    #[error("record in collection '{collection}' could not be decoded: {message}")]
    Decode { collection: String, message: String },
    #[error("record in collection '{collection}' must be a JSON object")]
    NotAnObject { collection: String },
}

type Result<T> = std::result::Result<T, StoreError>;

fn engine(error: EngineError) -> StoreError {
    StoreError::Engine(error.to_string())
}

fn operation(reason: &str, message: String) -> EngineError {
    EngineError::Operation(OperationError {
        operation: "store".into(),
        reason: reason.into(),
        message,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WriteMode {
    Merge,
    SessionSnapshot,
    FidelityUpgradeSnapshot,
}

#[derive(Debug, Clone)]
pub struct StoreWrite {
    collection: String,
    id: String,
    value: Value,
    mode: WriteMode,
}

#[derive(Clone)]
pub struct Store {
    runtime: NativeRuntime,
    state_dir: PathBuf,
    /// Durable commits since open, shared by every clone. Each commit costs a write of
    /// the database, so a caller that commits per item pays per item.
    commits: std::sync::Arc<std::sync::atomic::AtomicU64>,
    /// Records accepted but not yet durable; every read sees them (`super::held`).
    pub(super) held: super::held::Held,
    /// Held while a write reads the held records it writes or replaces, commits and
    /// releases them, so no commit can land a held snapshot older than a durable write
    /// (`super::held`, order). Reads and holds never take it.
    writing: std::sync::Arc<std::sync::Mutex<()>>,
}

impl Store {
    /// Open the store beneath a state directory, creating it when absent.
    pub fn open(state_dir: &Path) -> Result<Self> {
        let path = Self::path_for(state_dir);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| StoreError::Engine(error.to_string()))?;
        }

        let store = Self::open_snapshot(state_dir)?;
        store.convert_placement_tags()?;
        Ok(store)
    }

    /// Open an existing snapshot without migrations or filesystem initialization.
    /// Drop rather than close this handle during a dry run: close always flushes.
    pub(crate) fn open_existing(state_dir: &Path) -> Result<Self> {
        if !Self::path_for(state_dir).is_file() {
            return Err(StoreError::Engine(
                "existing Pyxis database is required".into(),
            ));
        }
        Self::open_snapshot(state_dir)
    }

    fn open_snapshot(state_dir: &Path) -> Result<Self> {
        let path = Self::path_for(state_dir);
        let runtime = NativeRuntime::open(NativeRuntimeConfig {
            path: path.to_string_lossy().into_owned(),
            collections: schema::all()
                .into_iter()
                .map(NativeCollectionConfig::new)
                .collect(),
        })
        .map_err(engine)?;

        Ok(Store {
            runtime,
            state_dir: state_dir.to_path_buf(),
            commits: Default::default(),
            held: Default::default(),
            writing: Default::default(),
        })
    }

    /// The write lock over held records and the commits that write or replace them.
    fn writing(&self) -> std::sync::MutexGuard<'_, ()> {
        self.writing
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Retire the current-v2 placement field in one durable transaction. Its absence is
    /// the per-row completion guard, so reopen cannot re-add a tag the user later removes.
    fn convert_placement_tags(&self) -> Result<()> {
        let rows = self.collect(schema::ALBUMS)?;
        if !rows.iter().any(|row| row.get("placement").is_some()) {
            return Ok(());
        }
        self.mutate(move |database| {
            for mut row in rows {
                let Some(placement) = row.get("placement").and_then(Value::as_str) else {
                    continue;
                };
                if !["discovery", "collection", "archive", "dismissed"].contains(&placement) {
                    return Err(operation(
                        "invalid-placement",
                        "cannot preserve unknown album placement".into(),
                    ));
                }
                let tag = Value::String(format!("placement:{placement}"));
                let mut tags = row
                    .get("tags")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                if !tags.contains(&tag) {
                    tags.push(tag);
                }
                tags.sort_by(|left, right| left.as_str().cmp(&right.as_str()));
                tags.dedup();
                let revision = row
                    .get("revision")
                    .and_then(Value::as_u64)
                    .and_then(|revision| revision.checked_add(1))
                    .ok_or_else(|| {
                        operation("invalid-revision", "album revision cannot advance".into())
                    })?;
                let id = row
                    .get("id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| operation("missing-id", "album has no id".into()))?
                    .to_string();
                let fields = row
                    .as_object_mut()
                    .ok_or_else(|| operation("invalid-album", "album is not an object".into()))?;
                fields.remove("placement");
                fields.remove("placementUpdatedAt");
                fields.insert("tags".into(), Value::Array(tags));
                fields.insert("revision".into(), Value::from(revision));
                fields.insert("updatedBy".into(), Value::from("placement-tags-conversion"));
                // Native update merges fields. Replace inside this atomic commit to remove
                // obsolete keys; domain addedAt and all relationship ids stay unchanged.
                database.delete(schema::ALBUMS, &id)?;
                database.create(schema::ALBUMS, row)?;
            }
            Ok(())
        })
        .map_err(engine)
    }

    /// Every durable ProseQL commit goes through here, so a deterministic run can stop the
    /// process before any of them (`crate::ambient::durable`).
    fn mutate<R>(
        &self,
        f: impl FnOnce(&mut proseql_native::NativeMutation<'_>) -> std::result::Result<R, EngineError>,
    ) -> std::result::Result<R, EngineError> {
        crate::ambient::durable(&self.state_dir)
            .map_err(|error| operation("stopped", error.to_string()))?;
        self.commits
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.runtime.mutate(f)
    }

    /// Durable commits made through this store since it opened.
    pub fn commits(&self) -> u64 {
        self.commits.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn state_dir(&self) -> &Path {
        &self.state_dir
    }

    pub fn path_for(state_dir: &Path) -> PathBuf {
        state_dir.join("db").join("pyxis.yaml")
    }

    pub fn close(&self) -> Result<()> {
        self.runtime.close().map_err(engine)
    }

    // ---- unscoped: accounts only -------------------------------------------------

    pub fn put_account<T: Serialize>(&self, id: &str, record: &T) -> Result<()> {
        let value = to_object(schema::ACCOUNTS, record)?;
        self.upsert(schema::ACCOUNTS, id, value)
    }

    pub fn get_account<T: DeserializeOwned>(&self, id: &str) -> Result<Option<T>> {
        let found = self
            .runtime
            .find_by_id(schema::ACCOUNTS, id)
            .map_err(engine)?;
        found
            .map(|value| decode(schema::ACCOUNTS, value))
            .transpose()
    }

    pub fn list_accounts<T: DeserializeOwned>(&self) -> Result<Vec<T>> {
        self.collect(schema::ACCOUNTS)?
            .into_iter()
            .map(|value| decode(schema::ACCOUNTS, value))
            .collect()
    }

    pub fn delete_account(&self, id: &str) -> Result<bool> {
        let id = id.to_string();
        self.mutate(move |database| {
            if database.find_by_id(schema::ACCOUNTS, &id)?.is_none() {
                return Ok(false);
            }
            database.delete(schema::ACCOUNTS, &id)?;
            Ok(true)
        })
        .map_err(engine)
    }

    // ---- scoped: every other collection ------------------------------------------

    /// Write a record into an account's scope. The `accountId` field is set here, so a
    /// caller cannot write a record into the wrong account by forgetting it.
    pub fn put<T: Serialize>(
        &self,
        collection: &str,
        account: &AccountId,
        id: &str,
        record: &T,
    ) -> Result<()> {
        let mut value = to_object(collection, record)?;
        if let Value::Object(fields) = &mut value {
            fields.insert("id".into(), Value::String(id.to_string()));
            fields.insert("accountId".into(), Value::String(account.as_str().into()));
        }
        self.upsert(collection, id, value)
    }

    pub fn write<T: Serialize>(
        collection: &str,
        id: impl Into<String>,
        record: &T,
    ) -> Result<StoreWrite> {
        Ok(StoreWrite {
            collection: collection.into(),
            id: id.into(),
            value: to_object(collection, record)?,
            mode: WriteMode::Merge,
        })
    }

    /// Sessions have no createdAt or relationships. Replace their omitted optional fields
    /// inside the receipt/handoff transaction; do not extend this to other collections.
    pub fn session_snapshot<T: Serialize>(id: impl Into<String>, record: &T) -> Result<StoreWrite> {
        let mut write = Self::write(schema::SESSIONS, id, record)?;
        write.mode = WriteMode::SessionSnapshot;
        Ok(write)
    }

    pub fn put_session_snapshot<T: Serialize>(
        &self,
        account: &AccountId,
        id: &str,
        record: &T,
    ) -> Result<()> {
        self.put_mixed_batch(account, &[Self::session_snapshot(id, record)?])
    }

    /// Jobs are complete server-owned snapshots. Atomic replacement clears an old
    /// lease/error without persisting nulls that older core schemas cannot read.
    pub(crate) fn put_fidelity_upgrade_job<T: Serialize>(
        &self,
        account: &AccountId,
        id: &str,
        record: &T,
    ) -> Result<()> {
        self.put_mixed_batch(account, &[Self::upgrade_snapshot(id, record)?])
    }

    pub(crate) fn upgrade_snapshot<T: Serialize>(id: &str, record: &T) -> Result<StoreWrite> {
        let mut write = Self::write(schema::FIDELITY_UPGRADE_JOBS, id, record)?;
        write.mode = WriteMode::FidelityUpgradeSnapshot;
        Ok(write)
    }

    /// Write records across several collections as one durable ProseQL commit.
    pub fn put_mixed_batch(&self, account: &AccountId, writes: &[StoreWrite]) -> Result<()> {
        self.apply(account, writes, &[])
    }

    /// Accept records without a commit: every `get` and `list` sees them at once, and
    /// `commit_held` makes them durable. Only for rows a crash may lose (rebuildable).
    pub fn hold_batch<T: Serialize>(
        &self,
        collection: &str,
        account: &AccountId,
        records: &[(String, T)],
    ) -> Result<()> {
        for (id, record) in records {
            let mut value = to_object(collection, record)?;
            if let Value::Object(fields) = &mut value {
                fields.insert("id".into(), Value::String(id.clone()));
                fields.insert("accountId".into(), Value::String(account.as_str().into()));
            }
            self.held.hold(collection, id, value);
        }
        Ok(())
    }

    /// Commit an account's held records of a collection in one durable commit. A record
    /// held again meanwhile stays held for the next call. Returns how many were written.
    pub fn commit_held(&self, collection: &str, account: &AccountId) -> Result<usize> {
        // The snapshot is taken under the write lock: a durable write or delete of one of
        // these ids either released it before (and the snapshot leaves it out) or waits.
        let _writing = self.writing();
        let writes = self
            .held
            .snapshot(collection, account.as_str())
            .into_iter()
            .map(|(id, value)| Store::write(collection, id, &value))
            .collect::<Result<Vec<_>>>()?;
        let count = writes.len();
        self.apply_inner(account, &writes, &[], true)?;
        Ok(count)
    }

    /// Held records of a collection not yet committed.
    pub fn held_count(&self, collection: &str) -> usize {
        self.held.count(collection)
    }

    /// Write records and delete `(collection, id)` pairs as one durable ProseQL commit.
    /// Deletes run first. A delete of an absent id, or of another account's id, is skipped.
    pub fn apply(
        &self,
        account: &AccountId,
        writes: &[StoreWrite],
        deletes: &[(String, String)],
    ) -> Result<()> {
        let _writing = self.writing();
        self.apply_inner(account, writes, deletes, false)
    }

    /// `apply` under the write lock, folding held records under the writes to their ids.
    /// Afterwards the held records written or deleted are released, each only if it was
    /// not held again while the commit ran; with `committing_held` the writes are the
    /// held records themselves.
    fn apply_inner(
        &self,
        account: &AccountId,
        writes: &[StoreWrite],
        deletes: &[(String, String)],
        committing_held: bool,
    ) -> Result<()> {
        if writes.is_empty() && deletes.is_empty() {
            return Ok(());
        }
        let deletes = deletes.to_vec();
        let account_id = account.as_str().to_string();
        let mut writes = writes.to_vec();
        let mut released = Vec::new();
        for write in &mut writes {
            let base = match write.mode {
                WriteMode::Merge if !committing_held => {
                    self.held
                        .fold(&write.collection, &write.id, &mut write.value)
                }
                _ => self.held.get(&write.collection, &write.id),
            };
            let Value::Object(fields) = &mut write.value else {
                unreachable!("store write is not an object")
            };
            fields.insert("id".into(), Value::String(write.id.clone()));
            fields.insert("accountId".into(), Value::String(account_id.clone()));
            // A held commit writes exactly the snapshot; a record held after it is newer.
            let base = if committing_held {
                Some(write.value.clone())
            } else {
                base
            };
            if let Some(base) = base {
                released.push((write.collection.clone(), write.id.clone(), base));
            }
        }
        for (collection, id) in &deletes {
            if let Some(base) = self.held.get(collection, id) {
                released.push((collection.clone(), id.clone(), base));
            }
        }
        self.mutate(move |database| {
            for (collection, id) in &deletes {
                if database
                    .find_by_id(collection, id)?
                    .is_some_and(|row| belongs_to_id(&row, &account_id))
                {
                    database.delete(collection, id)?;
                }
            }
            for write in writes {
                let existing = database.find_by_id(&write.collection, &write.id)?;
                if let Some(existing) = &existing {
                    if !belongs_to_id(existing, &account_id) {
                        return Err(operation(
                            "scope-collision",
                            format!(
                                "record '{}' in collection '{}' belongs to another account",
                                write.id, write.collection
                            ),
                        ));
                    }
                }
                if matches!(
                    write.mode,
                    WriteMode::SessionSnapshot | WriteMode::FidelityUpgradeSnapshot
                ) {
                    let updated_at = write.value.get("updatedAt").cloned();
                    // NativeRuntime::mutate commits or rolls back this entire batch.
                    // No reader or durable file can observe the intermediate deletion.
                    if existing.is_some() {
                        database.delete(&write.collection, &write.id)?;
                    }
                    database.create(&write.collection, write.value)?;
                    // Native create overwrites timestamps; retain the session's own
                    // timestamp so the domain result and a fresh read agree.
                    if let Some(updated_at) = updated_at {
                        database.update(
                            &write.collection,
                            &write.id,
                            serde_json::json!({ "updatedAt": updated_at }),
                        )?;
                    }
                } else if existing.is_some() {
                    let Value::Object(mut updates) = write.value else {
                        unreachable!("store write is not an object")
                    };
                    updates.remove("id");
                    updates.remove("createdAt");
                    database.update(&write.collection, &write.id, Value::Object(updates))?;
                } else {
                    database.create(&write.collection, write.value)?;
                }
            }
            Ok(())
        })
        .map_err(engine)?;
        for (collection, id, base) in &released {
            self.held.release_if(collection, id, base);
        }
        Ok(())
    }

    /// Write several records in one collection as one durable ProseQL commit.
    pub fn put_batch<T: Serialize>(
        &self,
        collection: &str,
        account: &AccountId,
        records: &[(String, T)],
    ) -> Result<()> {
        let writes = records
            .iter()
            .map(|(id, record)| Store::write(collection, id.clone(), record))
            .collect::<Result<Vec<_>>>()?;
        self.put_mixed_batch(account, &writes)
    }

    /// Read a record from an account's scope. A record belonging to another account reads
    /// as absent rather than leaking across the boundary.
    pub fn get<T: DeserializeOwned>(
        &self,
        collection: &str,
        account: &AccountId,
        id: &str,
    ) -> Result<Option<T>> {
        let value = match self.held.get(collection, id) {
            Some(held) => held,
            None => match self.runtime.find_by_id(collection, id).map_err(engine)? {
                Some(stored) => stored,
                None => return Ok(None),
            },
        };
        if !belongs_to(&value, account) {
            return Ok(None);
        }
        Ok(Some(decode(collection, value)?))
    }

    pub fn list<T: DeserializeOwned>(
        &self,
        collection: &str,
        account: &AccountId,
    ) -> Result<Vec<T>> {
        super::held::overlay(self.collect(collection)?, self.held.of(collection))
            .into_iter()
            .filter(|value| belongs_to(value, account))
            .map(|value| decode(collection, value))
            .collect()
    }

    /// Delete several account-scoped records as one durable ProseQL commit. Records that
    /// are already absent or belong to another account are ignored.
    pub fn delete_batch(&self, account: &AccountId, records: &[(String, String)]) -> Result<usize> {
        let _writing = self.writing();
        let released: Vec<_> = records
            .iter()
            .filter_map(|(collection, id)| {
                let held = self.held_by(collection, account, id)?;
                Some((collection.clone(), id.clone(), held))
            })
            .collect();
        let held = released.len();
        let account = account.clone();
        let records = records.to_vec();
        let stored = self
            .mutate(move |database| {
                let mut removed = 0;
                for (collection, id) in &records {
                    let Some(existing) = database.find_by_id(collection, id)? else {
                        continue;
                    };
                    if !belongs_to(&existing, &account) {
                        continue;
                    }
                    database.delete(collection, id)?;
                    removed += 1;
                }
                Ok(removed)
            })
            .map_err(engine)?;
        for (collection, id, base) in &released {
            self.held.release_if(collection, id, base);
        }
        // A record both held and stored counts once.
        Ok(stored.max(held))
    }

    /// The record held for this id in this account, if any.
    fn held_by(&self, collection: &str, account: &AccountId, id: &str) -> Option<Value> {
        self.held
            .get(collection, id)
            .filter(|value| belongs_to(value, account))
    }

    /// Host command receipts have no meaning once the addressed session is gone.
    pub(crate) fn retire_session(&self, account: &AccountId, id: &str) -> Result<()> {
        // The session mutation guard fences receipt creation across this read and commit.
        let receipts = self
            .list::<Value>(schema::SESSION_COMMAND_RECEIPTS, account)?
            .into_iter()
            .filter(|row| row["sessionId"].as_str() == Some(id))
            .filter_map(|row| row["id"].as_str().map(str::to_owned))
            .collect::<Vec<_>>();
        let account = account.clone();
        let id = id.to_owned();
        self.mutate(move |db| {
            if !db
                .find_by_id(schema::SESSIONS, &id)?
                .is_some_and(|row| belongs_to(&row, &account))
            {
                return Ok(());
            }
            for receipt in receipts {
                db.delete(schema::SESSION_COMMAND_RECEIPTS, &receipt)?;
            }
            db.delete(schema::SESSIONS, &id)?;
            Ok(())
        })
        .map_err(engine)
    }

    /// Delete a record from an account's scope. Deleting another account's id is a no-op.
    pub fn delete(&self, collection: &str, account: &AccountId, id: &str) -> Result<bool> {
        let _writing = self.writing();
        let held = self.held_by(collection, account, id);
        let collection_name = collection.to_string();
        let account_id = account.clone();
        let key = id.to_string();

        let stored = self
            .mutate(move |database| {
                let Some(existing) = database.find_by_id(&collection_name, &key)? else {
                    return Ok(false);
                };
                if !belongs_to(&existing, &account_id) {
                    return Ok(false);
                }
                database.delete(&collection_name, &key)?;
                Ok(true)
            })
            .map_err(engine)?;
        if let Some(base) = &held {
            self.held.release_if(collection, id, base);
        }
        Ok(stored || held.is_some())
    }

    // ---- internals ----------------------------------------------------------------

    fn upsert(&self, collection: &str, id: &str, mut value: Value) -> Result<()> {
        let _writing = self.writing();
        let base = self.held.fold(collection, id, &mut value);
        self.upsert_stored(collection, id, value)?;
        if let Some(base) = base {
            self.held.release_if(collection, id, &base);
        }
        Ok(())
    }

    fn upsert_stored(&self, collection: &str, id: &str, value: Value) -> Result<()> {
        let collection_name = collection.to_string();
        let id = id.to_string();
        let account_id = value
            .get("accountId")
            .and_then(Value::as_str)
            .map(str::to_owned);

        self.mutate(move |database| {
                if let Some(existing) = database.find_by_id(&collection_name, &id)? {
                    if account_id
                        .as_deref()
                        .is_some_and(|account_id| !belongs_to_id(&existing, account_id))
                    {
                        return Err(operation(
                            "scope-collision",
                            format!(
                                "record '{id}' in collection '{collection_name}' belongs to another account"
                            ),
                        ));
                    }
                    let updates = match &value {
                        Value::Object(fields) => {
                            let mut updates = fields.clone();
                            updates.remove("id");
                            // ProseQL treats createdAt as an engine-level immutable field.
                            // Generic upsert must not resend it when replacing a record.
                            updates.remove("createdAt");
                            Value::Object(updates)
                        }
                        other => other.clone(),
                    };
                    database.update(&collection_name, &id, updates)?;
                } else {
                    let mut fields = match value {
                        Value::Object(fields) => fields,
                        _ => Map::new(),
                    };
                    fields.insert("id".into(), Value::String(id.clone()));
                    database.create(&collection_name, Value::Object(fields))?;
                }
                Ok(())
            })
            .map_err(engine)
    }

    fn collect(&self, collection: &str) -> Result<Vec<Value>> {
        let name = collection.to_string();
        self.runtime
            .read(move |database| {
                let handle = database.collection(&name).ok_or_else(|| {
                    operation("unknown-collection", format!("unknown collection '{name}'"))
                })?;
                Ok(handle.list().into_iter().cloned().collect::<Vec<_>>())
            })
            .map_err(engine)
    }
}

fn belongs_to(value: &Value, account: &AccountId) -> bool {
    belongs_to_id(value, account.as_str())
}

pub(super) fn belongs_to_id(value: &Value, account_id: &str) -> bool {
    value
        .get("accountId")
        .and_then(Value::as_str)
        .is_some_and(|id| id == account_id)
}

fn to_object<T: Serialize>(collection: &str, record: &T) -> Result<Value> {
    let value = serde_json::to_value(record).map_err(|error| StoreError::Decode {
        collection: collection.to_string(),
        message: error.to_string(),
    })?;
    if !value.is_object() {
        return Err(StoreError::NotAnObject {
            collection: collection.to_string(),
        });
    }
    Ok(value)
}

fn decode<T: DeserializeOwned>(collection: &str, value: Value) -> Result<T> {
    serde_json::from_value(value).map_err(|error| StoreError::Decode {
        collection: collection.to_string(),
        message: error.to_string(),
    })
}

#[cfg(test)]
#[path = "store_tests.rs"]
mod tests;
