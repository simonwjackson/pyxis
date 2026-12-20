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
        })
    }

    /// Retire the current-v2 placement field in one durable transaction. Its absence is
    /// the per-row completion guard, so reopen cannot re-add a tag the user later removes.
    fn convert_placement_tags(&self) -> Result<()> {
        let rows = self.collect(schema::ALBUMS)?;
        if !rows.iter().any(|row| row.get("placement").is_some()) {
            return Ok(());
        }
        self.runtime
            .mutate(move |database| {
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
                    let fields = row.as_object_mut().ok_or_else(|| {
                        operation("invalid-album", "album is not an object".into())
                    })?;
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
        self.runtime
            .mutate(move |database| {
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
        let mut write = Self::write(schema::FIDELITY_UPGRADE_JOBS, id, record)?;
        write.mode = WriteMode::FidelityUpgradeSnapshot;
        self.put_mixed_batch(account, &[write])
    }

    /// Write records across several collections as one durable ProseQL commit.
    pub fn put_mixed_batch(&self, account: &AccountId, writes: &[StoreWrite]) -> Result<()> {
        self.apply(account, writes, &[])
    }

    /// Write records and delete `(collection, id)` pairs as one durable ProseQL commit.
    /// Deletes run first. A delete of an absent id, or of another account's id, is skipped.
    pub fn apply(
        &self,
        account: &AccountId,
        writes: &[StoreWrite],
        deletes: &[(String, String)],
    ) -> Result<()> {
        if writes.is_empty() && deletes.is_empty() {
            return Ok(());
        }
        let deletes = deletes.to_vec();
        let account_id = account.as_str().to_string();
        let mut writes = writes.to_vec();
        for write in &mut writes {
            let Value::Object(fields) = &mut write.value else {
                unreachable!("store write is not an object")
            };
            fields.insert("id".into(), Value::String(write.id.clone()));
            fields.insert("accountId".into(), Value::String(account_id.clone()));
        }
        self.runtime
            .mutate(move |database| {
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
            .map_err(engine)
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
        let Some(value) = self.runtime.find_by_id(collection, id).map_err(engine)? else {
            return Ok(None);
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
        self.collect(collection)?
            .into_iter()
            .filter(|value| belongs_to(value, account))
            .map(|value| decode(collection, value))
            .collect()
    }

    /// Delete several account-scoped records as one durable ProseQL commit. Records that
    /// are already absent or belong to another account are ignored.
    pub fn delete_batch(&self, account: &AccountId, records: &[(String, String)]) -> Result<usize> {
        let account = account.clone();
        let records = records.to_vec();
        self.runtime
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
            .map_err(engine)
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
        self.runtime
            .mutate(move |db| {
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
        let collection_name = collection.to_string();
        let account_id = account.clone();
        let id = id.to_string();

        self.runtime
            .mutate(move |database| {
                let Some(existing) = database.find_by_id(&collection_name, &id)? else {
                    return Ok(false);
                };
                if !belongs_to(&existing, &account_id) {
                    return Ok(false);
                }
                database.delete(&collection_name, &id)?;
                Ok(true)
            })
            .map_err(engine)
    }

    // ---- internals ----------------------------------------------------------------

    fn upsert(&self, collection: &str, id: &str, value: Value) -> Result<()> {
        let collection_name = collection.to_string();
        let id = id.to_string();
        let account_id = value
            .get("accountId")
            .and_then(Value::as_str)
            .map(str::to_owned);

        self.runtime
            .mutate(move |database| {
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

fn belongs_to_id(value: &Value, account_id: &str) -> bool {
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
mod tests {
    use super::*;
    use serde::Deserialize;

    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct AlbumRecord {
        id: String,
        account_id: String,
        title: String,
        artist: String,
        normalized_title: String,
        normalized_artist: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        year: Option<u32>,
        added_at: String,
        revision: u64,
        updated_by: String,
        updated_at: String,
    }

    fn album(title: &str) -> AlbumRecord {
        AlbumRecord {
            id: String::new(),
            account_id: String::new(),
            title: title.to_string(),
            artist: "Boards of Canada".into(),
            normalized_title: title.to_lowercase(),
            normalized_artist: "boards of canada".into(),
            year: Some(1998),
            added_at: "2026-08-21T00:00:00Z".into(),
            revision: 1,
            updated_by: "device-a".into(),
            updated_at: "2026-08-21T00:00:00Z".into(),
        }
    }

    fn temp_store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().expect("temp dir");
        let store = Store::open(dir.path()).expect("open store");
        (dir, store)
    }

    #[test]
    fn writes_and_reads_back_within_one_account() {
        let (_dir, store) = temp_store();
        let account = AccountId::new("acct-1");

        store
            .put(
                schema::ALBUMS,
                &account,
                "album-1",
                &album("Music Has the Right"),
            )
            .expect("put");

        let found: Option<AlbumRecord> =
            store.get(schema::ALBUMS, &account, "album-1").expect("get");

        assert_eq!(found.expect("record").title, "Music Has the Right");
    }

    #[test]
    fn put_stamps_the_scope_so_callers_cannot_misfile_a_record() {
        let (_dir, store) = temp_store();
        let account = AccountId::new("acct-1");

        store
            .put(schema::ALBUMS, &account, "album-1", &album("Geogaddi"))
            .expect("put");

        let found: AlbumRecord = store
            .get(schema::ALBUMS, &account, "album-1")
            .expect("get")
            .expect("record");

        assert_eq!(found.account_id, "acct-1");
        assert_eq!(found.id, "album-1");
    }

    #[test]
    fn one_account_cannot_read_another_accounts_record_by_id() {
        let (_dir, store) = temp_store();
        let mine = AccountId::new("acct-1");
        let theirs = AccountId::new("acct-2");

        store
            .put(schema::ALBUMS, &mine, "album-1", &album("Geogaddi"))
            .expect("put");

        let leaked: Option<AlbumRecord> =
            store.get(schema::ALBUMS, &theirs, "album-1").expect("get");

        assert!(leaked.is_none());
    }

    #[test]
    fn scoped_writes_cannot_take_an_id_from_another_account() {
        let (_dir, store) = temp_store();
        let first = AccountId::new("acct-1");
        let second = AccountId::new("acct-2");
        store
            .put(schema::ALBUMS, &first, "shared-id", &album("Geogaddi"))
            .expect("first put");

        store
            .put(schema::ALBUMS, &second, "shared-id", &album("Stolen"))
            .expect_err("single put must reject cross-account id collision");
        store
            .put_batch(
                schema::ALBUMS,
                &second,
                &[("shared-id".into(), album("Stolen in batch"))],
            )
            .expect_err("batch put must reject cross-account id collision");

        let owner: AlbumRecord = store
            .get(schema::ALBUMS, &first, "shared-id")
            .expect("get owner")
            .expect("owner record");
        let thief: Option<AlbumRecord> = store
            .get(schema::ALBUMS, &second, "shared-id")
            .expect("get thief");
        assert_eq!(owner.title, "Geogaddi");
        assert!(thief.is_none());
    }

    #[test]
    fn identically_titled_albums_in_two_accounts_do_not_collide() {
        let (_dir, store) = temp_store();
        let first = AccountId::new("acct-1");
        let second = AccountId::new("acct-2");

        store
            .put(schema::ALBUMS, &first, "a", &album("Geogaddi"))
            .expect("put first");
        store
            .put(schema::ALBUMS, &second, "b", &album("Geogaddi"))
            .expect("put second");

        let first_albums: Vec<AlbumRecord> = store.list(schema::ALBUMS, &first).expect("list");
        let second_albums: Vec<AlbumRecord> = store.list(schema::ALBUMS, &second).expect("list");

        assert_eq!(first_albums.len(), 1);
        assert_eq!(second_albums.len(), 1);
        assert_eq!(first_albums[0].id, "a");
        assert_eq!(second_albums[0].id, "b");
    }

    #[test]
    fn deleting_another_accounts_record_is_a_no_op() {
        let (_dir, store) = temp_store();
        let mine = AccountId::new("acct-1");
        let theirs = AccountId::new("acct-2");

        store
            .put(schema::ALBUMS, &mine, "album-1", &album("Geogaddi"))
            .expect("put");

        let removed = store
            .delete(schema::ALBUMS, &theirs, "album-1")
            .expect("delete");
        let survivor: Option<AlbumRecord> =
            store.get(schema::ALBUMS, &mine, "album-1").expect("get");

        assert!(!removed);
        assert!(survivor.is_some());
    }

    #[test]
    fn records_survive_reopening_the_store() {
        let dir = tempfile::tempdir().expect("temp dir");
        let account = AccountId::new("acct-1");

        {
            let store = Store::open(dir.path()).expect("open");
            store
                .put(
                    schema::ALBUMS,
                    &account,
                    "album-1",
                    &album("Campfire Headphase"),
                )
                .expect("put");
            store.close().expect("close");
        }

        let reopened = Store::open(dir.path()).expect("reopen");
        let found: Option<AlbumRecord> = reopened
            .get(schema::ALBUMS, &account, "album-1")
            .expect("get");

        assert_eq!(found.expect("record").title, "Campfire Headphase");
    }

    #[test]
    fn store_created_before_later_collections_reopens_with_current_descriptors() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = Store::path_for(dir.path());
        std::fs::create_dir_all(path.parent().expect("db parent")).expect("db dir");
        let later = [
            schema::ALBUM_SOURCE_REFS,
            schema::ALBUM_TRACKS,
            schema::MATCH_OVERRIDES,
        ];
        let original = NativeRuntime::open(NativeRuntimeConfig {
            path: path.to_string_lossy().into_owned(),
            collections: schema::all()
                .into_iter()
                .filter(|descriptor| !later.contains(&descriptor.name.as_str()))
                .map(NativeCollectionConfig::new)
                .collect(),
        })
        .expect("open pre-library store");
        original.close().expect("close pre-library store");

        let reopened = Store::open(dir.path()).expect("reopen with current schema");
        for collection in later {
            let records: Vec<Value> = reopened
                .list(collection, &AccountId::new("acct-1"))
                .expect("list later collection");
            assert!(records.is_empty(), "{collection} must open empty");
        }
    }

    #[test]
    fn updating_an_existing_record_replaces_it_rather_than_duplicating() {
        let (_dir, store) = temp_store();
        let account = AccountId::new("acct-1");

        store
            .put(schema::ALBUMS, &account, "album-1", &album("Geogaddi"))
            .expect("first put");

        let mut revised = album("Geogaddi");
        revised.title = "Revised".into();
        revised.revision = 2;
        store
            .put(schema::ALBUMS, &account, "album-1", &revised)
            .expect("second put");

        let all: Vec<AlbumRecord> = store.list(schema::ALBUMS, &account).expect("list");

        assert_eq!(all.len(), 1);
        assert_eq!(all[0].title, "Revised");
        assert_eq!(all[0].revision, 2);
    }

    #[test]
    fn a_corrupt_record_surfaces_a_typed_decode_error_rather_than_panicking() {
        let (_dir, store) = temp_store();
        let account = AccountId::new("acct-1");

        store
            .put(schema::ALBUMS, &account, "album-1", &album("Geogaddi"))
            .expect("put");

        #[derive(Debug, Deserialize)]
        struct Incompatible {
            #[allow(dead_code)]
            title: u64,
        }

        let error = store
            .get::<Incompatible>(schema::ALBUMS, &account, "album-1")
            .expect_err("decode should fail");

        assert!(matches!(error, StoreError::Decode { .. }));
    }

    #[test]
    fn listing_an_empty_account_returns_no_records() {
        let (_dir, store) = temp_store();

        let all: Vec<AlbumRecord> = store
            .list(schema::ALBUMS, &AccountId::new("nobody"))
            .expect("list");

        assert!(all.is_empty());
    }
}
