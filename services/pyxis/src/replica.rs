//! Basis capture for replicated registers (D54).
//!
//! A register is one replicated key whose value a local edit replaces, such as an album's
//! facts and tags, a playlist or the account settings. A local edit must name the heads
//! it was made on, and it must name them in the same commit as the edit: a peer's head
//! can arrive between the edit and the export, and an edit that claimed to supersede it
//! would erase it.
//!
//! So every register write commits, with its rows, a pending row: the new value, the
//! opaque versions of the basis it was made on, and the hashes of earlier values of the
//! same unexported run of edits (the chain). Projection commits, with its rows, a basis
//! row: the value it projected and the versions of every head it merged. The federation
//! domain exports a pending row exactly as captured and decides when it is settled.
//!
//! This module knows nothing about versions: they are an opaque string owned by the
//! federation domain. Only the running engine enables capture for its bindings (D130).

use std::sync::{Arc, Mutex, MutexGuard};

use serde::{Deserialize, Serialize};

use crate::db::schema;
use crate::db::store::{AccountId, Store, StoreError, StoreWrite};

/// Opaque versions of an empty basis: a value written without knowledge of any head.
pub const NO_BASIS: &str = "[]";
const ORIGIN_KEY: &str = "@origin";
/// Earlier values kept per unexported run. A longer run only costs a spurious self-
/// conflict, which a person can resolve; it never erases a peer's edit.
const MAX_CHAIN: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Basis {
    pub key: String,
    pub versions: String,
    pub value: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pending {
    pub key: String,
    /// The versions captured at commit time.
    pub basis: String,
    pub value: Vec<u8>,
    /// Hashes ([`value_hash`]) of earlier values of this unexported run.
    pub chain: Vec<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BasisRecord {
    key: String,
    versions: String,
    value: String,
    revision: u64,
    updated_by: String,
    updated_at: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PendingRecord {
    key: String,
    basis: String,
    value: String,
    chain: Vec<String>,
    revision: u64,
    updated_by: String,
    updated_at: String,
}

/// The hash a chain entry holds: hex of the first 16 bytes of BLAKE3.
pub fn value_hash(value: &[u8]) -> String {
    blake3::hash(value).to_hex()[..32].to_string()
}

fn row_id(account: &AccountId, key: &str) -> String {
    blake3::hash(format!("replica\0{}\0{key}", account.as_str()).as_bytes()).to_hex()[..26]
        .to_string()
}

fn text(value: &[u8]) -> Result<String, StoreError> {
    String::from_utf8(value.to_vec()).map_err(|_| StoreError::Decode {
        collection: schema::REPLICA_PENDING.into(),
        message: "register values are UTF-8 JSON".into(),
    })
}

fn now() -> String {
    crate::ambient::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true)
}

/// Basis and pending rows of one store. Clone shares the lock.
#[derive(Clone)]
pub struct Replica {
    store: Store,
    bound: Arc<Mutex<std::collections::HashSet<AccountId>>>,
    /// Held by every register writer and by projection across read, capture and commit.
    lock: Arc<Mutex<()>>,
    /// A random id of this start, made at first use (D123).
    start: Arc<std::sync::OnceLock<String>>,
}

impl Replica {
    pub fn new(store: Store) -> Self {
        Replica {
            store,
            lock: Arc::default(),
            bound: Arc::default(),
            start: Arc::default(),
        }
    }

    /// Bindings only grow. On restart the engine restores them from durable state.
    pub(crate) fn bind(&self, account: &AccountId) {
        self.bound.lock().unwrap().insert(account.clone());
    }

    fn captures(&self, account: &AccountId) -> bool {
        self.bound.lock().unwrap().contains(account)
    }

    /// Whether the engine has bound this account, so its register edits replicate.
    pub fn is_bound(&self, account: &AccountId) -> bool {
        self.captures(account)
    }

    /// The origin of add identities (tag dots) this start writes: the stored origin plus
    /// an id of this start. A disk restored from an older copy keeps the stored origin and
    /// its counters, so with the stored origin alone it would hand out again a dot it had
    /// already given another add, and a peer that saw the forgotten add would read the new
    /// one as already removed (D123, the same cause as limit G).
    pub fn edit_origin(&self, account: &AccountId) -> Result<String, StoreError> {
        if !self.captures(account) {
            return Ok(String::new());
        }
        let start = self
            .start
            .get_or_init(|| crate::ambient::ulid().to_string());
        Ok(format!("{}~{start}", self.origin(account)?))
    }

    pub fn lock(&self) -> MutexGuard<'_, ()> {
        self.lock.lock().expect("replica lock poisoned")
    }

    pub fn basis(&self, account: &AccountId, key: &str) -> Result<Option<Basis>, StoreError> {
        Ok(self
            .store
            .get::<BasisRecord>(schema::REPLICA_BASIS, account, &row_id(account, key))?
            .map(|r| Basis {
                key: r.key,
                versions: r.versions,
                value: r.value.into_bytes(),
            }))
    }

    pub fn pending(&self, account: &AccountId, key: &str) -> Result<Option<Pending>, StoreError> {
        Ok(self
            .store
            .get::<PendingRecord>(schema::REPLICA_PENDING, account, &row_id(account, key))?
            .map(pending))
    }

    /// Every pending row of one account, in key order.
    pub fn all_pending(&self, account: &AccountId) -> Result<Vec<Pending>, StoreError> {
        let mut rows: Vec<Pending> = self
            .store
            .list::<PendingRecord>(schema::REPLICA_PENDING, account)?
            .into_iter()
            .map(pending)
            .collect();
        rows.sort_by(|a, b| a.key.cmp(&b.key));
        Ok(rows)
    }

    /// Every key with a basis row whose key starts with `prefix`.
    pub fn basis_keys(&self, account: &AccountId, prefix: &str) -> Result<Vec<String>, StoreError> {
        Ok(self
            .store
            .list::<BasisRecord>(schema::REPLICA_BASIS, account)?
            .into_iter()
            .map(|r| r.key)
            .filter(|key| key.starts_with(prefix))
            .collect())
    }

    /// The value a local edit of `key` starts from: the unexported edit, else the value
    /// last projected. `None`: this core never held the key.
    pub fn base(&self, account: &AccountId, key: &str) -> Result<Option<Vec<u8>>, StoreError> {
        if !self.captures(account) {
            return Ok(None);
        }
        if let Some(pending) = self.pending(account, key)? {
            return Ok(Some(pending.value));
        }
        Ok(self.basis(account, key)?.map(|b| b.value))
    }

    /// The pending row for an edit of `key` to `value`, to commit with the edit's rows.
    /// Its basis is the one the current base was made on. `None` when `value` equals the
    /// base, so an edit that changes nothing exports nothing. Call under [`Self::lock`].
    pub fn capture(
        &self,
        account: &AccountId,
        key: &str,
        value: &[u8],
        updated_by: &str,
    ) -> Result<Option<StoreWrite>, StoreError> {
        if !self.captures(account) {
            return Ok(None);
        }
        let (basis, chain) = match self.pending(account, key)? {
            Some(pending) if pending.value == value => return Ok(None),
            Some(pending) => {
                let mut chain = pending.chain;
                chain.push(value_hash(&pending.value));
                if chain.len() > MAX_CHAIN {
                    chain.remove(0);
                }
                (pending.basis, chain)
            }
            None => match self.basis(account, key)? {
                Some(basis) if basis.value == value => return Ok(None),
                Some(basis) => (basis.versions, Vec::new()),
                None => (NO_BASIS.to_string(), Vec::new()),
            },
        };
        self.pending_write(account, key, &basis, value, chain, updated_by)
            .map(Some)
    }

    /// Replace a pending row (the domain folds an own exported ancestor into its basis).
    pub fn pending_write(
        &self,
        account: &AccountId,
        key: &str,
        basis: &str,
        value: &[u8],
        chain: Vec<String>,
        updated_by: &str,
    ) -> Result<StoreWrite, StoreError> {
        Store::write(
            schema::REPLICA_PENDING,
            row_id(account, key),
            &PendingRecord {
                key: key.into(),
                basis: basis.into(),
                value: text(value)?,
                chain,
                revision: 1,
                updated_by: updated_by.into(),
                updated_at: now(),
            },
        )
    }

    /// The basis row a projection commits with its rows.
    pub fn basis_write(
        &self,
        account: &AccountId,
        key: &str,
        versions: &str,
        value: &[u8],
    ) -> Result<StoreWrite, StoreError> {
        Store::write(
            schema::REPLICA_BASIS,
            row_id(account, key),
            &BasisRecord {
                key: key.into(),
                versions: versions.into(),
                value: text(value)?,
                revision: 1,
                updated_by: "federation".into(),
                updated_at: now(),
            },
        )
    }

    /// The delete that settles a pending row once its value is a head.
    pub fn pending_delete(account: &AccountId, key: &str) -> (String, String) {
        (schema::REPLICA_PENDING.into(), row_id(account, key))
    }

    /// This core's stable random origin for one account: names the add of a set member
    /// (an album tag) so concurrent adds and removes merge without a clock.
    pub fn origin(&self, account: &AccountId) -> Result<String, StoreError> {
        if !self.captures(account) {
            return Ok(String::new());
        }
        let _guard = self.lock();
        if let Some(basis) = self.basis(account, ORIGIN_KEY)? {
            return Ok(String::from_utf8_lossy(&basis.value).into_owned());
        }
        let origin = crate::ambient::ulid().to_string();
        let write = self.basis_write(account, ORIGIN_KEY, NO_BASIS, origin.as_bytes())?;
        self.store.put_mixed_batch(account, &[write])?;
        Ok(origin)
    }
}

fn pending(r: PendingRecord) -> Pending {
    Pending {
        key: r.key,
        basis: r.basis,
        value: r.value.into_bytes(),
        chain: r.chain,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn replica() -> (tempfile::TempDir, Replica, AccountId) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let replica = Replica::new(store);
        let account = AccountId::new("acct");
        replica.bind(&account);
        (dir, replica, account)
    }

    fn commit(replica: &Replica, account: &AccountId, write: Option<StoreWrite>) {
        replica
            .store
            .put_mixed_batch(account, &[write.unwrap()])
            .unwrap();
    }

    #[test]
    fn an_edit_keeps_the_basis_it_was_made_on_through_a_run_of_edits() {
        let (_dir, replica, account) = replica();
        let basis = replica
            .basis_write(&account, "k", "[v1]", b"\"a\"")
            .unwrap();
        replica.store.put_mixed_batch(&account, &[basis]).unwrap();
        assert_eq!(replica.base(&account, "k").unwrap().unwrap(), b"\"a\"");
        // Equal to the base: nothing to export.
        assert!(replica
            .capture(&account, "k", b"\"a\"", "t")
            .unwrap()
            .is_none());

        commit(
            &replica,
            &account,
            replica.capture(&account, "k", b"\"b\"", "t").unwrap(),
        );
        // A later projection must not move the captured basis of an unexported edit.
        let moved = replica
            .basis_write(&account, "k", "[v2]", b"\"p\"")
            .unwrap();
        replica.store.put_mixed_batch(&account, &[moved]).unwrap();
        commit(
            &replica,
            &account,
            replica.capture(&account, "k", b"\"c\"", "t").unwrap(),
        );

        let pending = replica.pending(&account, "k").unwrap().unwrap();
        assert_eq!(pending.basis, "[v1]");
        assert_eq!(pending.value, b"\"c\"");
        assert_eq!(pending.chain, vec![value_hash(b"\"b\"")]);
    }

    #[test]
    fn a_first_edit_has_no_basis_and_the_origin_is_stable() {
        let (_dir, replica, account) = replica();
        commit(
            &replica,
            &account,
            replica.capture(&account, "k", b"1", "t").unwrap(),
        );
        assert_eq!(
            replica.pending(&account, "k").unwrap().unwrap().basis,
            NO_BASIS
        );
        let origin = replica.origin(&account).unwrap();
        assert_eq!(replica.origin(&account).unwrap(), origin);
        let other = AccountId::new("other");
        assert!(replica.capture(&other, "k", b"1", "t").unwrap().is_none());
        replica.bind(&other);
        assert_ne!(replica.origin(&other).unwrap(), origin);
    }

    /// A restart, or a disk restored from a copy, keeps the stored origin; add identities
    /// get a fresh origin per start, so no start reissues a dot another start gave out.
    #[test]
    fn every_start_gives_out_add_identities_under_its_own_origin() {
        let (_dir, replica, account) = replica();
        let first = replica.edit_origin(&account).unwrap();
        assert_eq!(replica.clone().edit_origin(&account).unwrap(), first);
        assert!(first.starts_with(&replica.origin(&account).unwrap()));
        let restarted = Replica::new(replica.store.clone());
        restarted.bind(&account);
        let second = restarted.edit_origin(&account).unwrap();
        assert_eq!(
            restarted.origin(&account).unwrap(),
            replica.origin(&account).unwrap()
        );
        assert_ne!(second, first);
    }
}

#[cfg(test)]
#[path = "replica_off_tests.rs"]
mod off_tests;
