//! Device identity that follows the account (D59).
//!
//! A device record (id, name, revocation, the cores that continued it) replicates as an
//! account fact; its token never does. A device whose core was switched off for good can
//! continue on a surviving core: a person issues a pairing code there, as for any new
//! device, and redeems it with "continue as device X". The survivor then issues its own
//! token for the same device id, so the listens the device queued drain unchanged.
//!
//! Allowed only for a replicated, unrevoked device of this account that no core has
//! continued yet; a second continuation, a revoked device and a device of another account
//! are refused.

use serde_json::Value;

use super::pairing::RedeemOutcome;
use super::tokens::{issue, TokenKind};
use super::{now, Account, AccountError, Accounts, AuthContext, AuthGrant, Device, DeviceRecord};
use crate::db::schema;
use crate::db::store::{AccountId, Store, StoreError, StoreWrite};
use crate::library::rows::{self, DeviceFact, DEVICE_PREFIX};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContinueOutcome {
    Ready(AuthGrant),
    InvalidCode,
    Expired,
    /// No replicated device of this account has that id.
    UnknownDevice,
    Revoked,
    /// This core, or a peer, already continued the device.
    AlreadyContinued,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RevokeOutcome {
    /// Revoked here; every core of the account refuses the device once the fact arrives.
    Revoked,
    /// Revoked on this core only: the account is federated, but federation is off or did
    /// not start, so no fact reaches the other cores (D157).
    HereOnly,
    /// No device with that id.
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenameOutcome {
    Renamed,
    /// This core holds no device row with that id for the account.
    Unknown,
}

pub fn device_key(device_id: &str) -> String {
    format!("{DEVICE_PREFIX}{device_id}")
}

fn fresh(name: &str) -> DeviceFact {
    DeviceFact {
        name: name.into(),
        revoked_at: None,
        continued_on: Vec::new(),
    }
}

impl Accounts {
    /// The pending row of a device fact. Call under the replica lock until the commit.
    pub(super) fn capture_device(
        &self,
        account: &AccountId,
        device_id: &str,
        fact: &DeviceFact,
        by: &str,
    ) -> Result<Option<StoreWrite>, StoreError> {
        self.replica
            .capture(account, &device_key(device_id), &rows::bytes(fact), by)
    }

    /// Write a new device row and its replicated fact in one commit.
    pub(super) fn store_new_device(
        &self,
        account: &Account,
        record: &DeviceRecord,
    ) -> Result<(), StoreError> {
        let account_id = AccountId::new(&account.id);
        let _replica = self.replica.lock();
        let mut writes = vec![Store::write(schema::DEVICES, record.id.clone(), record)?];
        writes.extend(self.capture_device(
            &account_id,
            &record.id,
            &fresh(&record.name),
            &record.id,
        )?);
        self.store.put_mixed_batch(&account_id, &writes)
    }

    pub fn continue_device(
        &self,
        code: &str,
        device_id: &str,
        name: Option<&str>,
    ) -> Result<ContinueOutcome, AccountError> {
        let account_id = match self.pairings.redeem(code) {
            RedeemOutcome::Invalid => return Ok(ContinueOutcome::InvalidCode),
            RedeemOutcome::Expired => return Ok(ContinueOutcome::Expired),
            RedeemOutcome::Ready(account_id) => account_id,
        };
        let account = self
            .store
            .get_account::<Account>(account_id.as_str())?
            .ok_or_else(|| AccountError::UnknownAccount(account_id.as_str().into()))?;
        let origin = self.replica.origin(&account_id)?;
        let _replica = self.replica.lock();
        if self
            .store
            .get::<Value>(schema::DEVICES, &account_id, device_id)?
            .is_some()
        {
            return Ok(ContinueOutcome::AlreadyContinued);
        }
        let Some(fact) = self
            .replica
            .base(&account_id, &device_key(device_id))?
            .and_then(|value| serde_json::from_slice::<DeviceFact>(&value).ok())
        else {
            return Ok(ContinueOutcome::UnknownDevice);
        };
        if fact.revoked_at.is_some() {
            return Ok(ContinueOutcome::Revoked);
        }
        if !fact.continued_on.is_empty() {
            return Ok(ContinueOutcome::AlreadyContinued);
        }
        let issued = issue(TokenKind::Device);
        let timestamp = now();
        let name = name.map_or_else(|| fact.name.clone(), str::to_owned);
        let record = DeviceRecord {
            id: device_id.into(),
            account_id: String::new(),
            name: name.clone(),
            token_hash: issued.hash,
            last_seen_at: Some(timestamp.clone()),
            revision: 1,
            updated_by: device_id.into(),
            updated_at: timestamp,
        };
        let continued = DeviceFact {
            continued_on: vec![origin],
            ..fact
        };
        let mut writes = vec![Store::write(schema::DEVICES, device_id, &record)?];
        writes.extend(self.capture_device(&account_id, device_id, &continued, device_id)?);
        match self.store.put_mixed_batch(&account_id, &writes) {
            Ok(()) => {}
            Err(StoreError::Engine(message)) if message.contains("scope-collision") => {
                return Ok(ContinueOutcome::UnknownDevice)
            }
            Err(error) => return Err(error.into()),
        }
        Ok(ContinueOutcome::Ready(AuthGrant {
            account,
            device: Device {
                id: device_id.into(),
                name,
            },
            bearer_token: issued.bearer,
        }))
    }

    /// Rename a device of the caller's account. The local row and the replicated fact
    /// change in one commit, so every core of the account learns the new name.
    pub fn rename_device(
        &self,
        auth: &AuthContext,
        device_id: &str,
        name: &str,
    ) -> Result<RenameOutcome, AccountError> {
        let account = &auth.account_id;
        let _replica = self.replica.lock();
        let base = self
            .replica
            .base(account, &device_key(device_id))?
            .and_then(|value| serde_json::from_slice::<DeviceFact>(&value).ok());
        let Some(mut record) =
            self.store
                .get::<DeviceRecord>(schema::DEVICES, account, device_id)?
        else {
            // A device another core issued its token (D152): only the replicated name.
            return match base {
                Some(fact) if fact.revoked_at.is_none() => {
                    let renamed = DeviceFact {
                        name: name.into(),
                        ..fact
                    };
                    let writes: Vec<StoreWrite> = self
                        .capture_device(account, device_id, &renamed, auth.principal_id())?
                        .into_iter()
                        .collect();
                    if !writes.is_empty() {
                        self.store.put_mixed_batch(account, &writes)?;
                    }
                    Ok(RenameOutcome::Renamed)
                }
                _ => Ok(RenameOutcome::Unknown),
            };
        };
        let fact = base.unwrap_or_else(|| fresh(&record.name));
        if record.name == name && fact.name == name {
            return Ok(RenameOutcome::Renamed);
        }
        record.name = name.into();
        record.revision += 1;
        record.updated_by = auth.principal_id().into();
        record.updated_at = now();
        let renamed = DeviceFact {
            name: name.into(),
            ..fact
        };
        let mut writes = vec![Store::write(schema::DEVICES, device_id, &record)?];
        writes.extend(self.capture_device(account, device_id, &renamed, auth.principal_id())?);
        self.store.put_mixed_batch(account, &writes)?;
        Ok(RenameOutcome::Renamed)
    }

    /// Revoke a device of the caller's account on every core: its local token stops
    /// working here at once, and a peer drops its own token for it when the fact arrives.
    pub fn revoke_device(
        &self,
        auth: &AuthContext,
        device_id: &str,
    ) -> Result<RevokeOutcome, AccountError> {
        let account = &auth.account_id;
        let _replica = self.replica.lock();
        // A federated account whose binding the engine has not opened yet captures no fact:
        // the token would die here and stay valid on every other core (D152). Wait only
        // while the engine is still opening; with federation off or failed, revoke here.
        let unbound = crate::federation::guard::is_marked(self.store.state_dir(), account.as_str())
            && !self.replica.is_bound(account);
        if unbound && self.peers.get().is_some_and(|p| p.opening()) {
            return Err(AccountError::FederationStarting);
        }
        if unbound {
            tracing::warn!(
                device = device_id,
                "federation is off or did not start: this revocation stays on this core"
            );
        }
        let local = self
            .store
            .get::<DeviceRecord>(schema::DEVICES, account, device_id)?;
        let base = self
            .replica
            .base(account, &device_key(device_id))?
            .and_then(|value| serde_json::from_slice::<DeviceFact>(&value).ok());
        let fact = match (base, &local) {
            (Some(fact), _) => fact,
            (None, Some(record)) => fresh(&record.name),
            (None, None) => return Ok(RevokeOutcome::Unknown),
        };
        let done = if unbound {
            RevokeOutcome::HereOnly
        } else {
            RevokeOutcome::Revoked
        };
        if fact.revoked_at.is_some() && local.is_none() {
            return Ok(done);
        }
        let revoked = DeviceFact {
            revoked_at: Some(fact.revoked_at.clone().unwrap_or_else(now)),
            ..fact
        };
        let writes: Vec<StoreWrite> = self
            .capture_device(account, device_id, &revoked, auth.principal_id())?
            .into_iter()
            .collect();
        self.store.apply(
            account,
            &writes,
            &[(schema::DEVICES.into(), device_id.into())],
        )?;
        Ok(done)
    }
}

/// `(key, value)` of every local device row, for a first export.
pub(crate) fn local_values(
    store: &Store,
    account: &AccountId,
) -> Result<Vec<(String, Vec<u8>)>, StoreError> {
    Ok(store
        .list::<DeviceRecord>(schema::DEVICES, account)?
        .into_iter()
        .map(|r| (device_key(&r.id), rows::bytes(&fresh(&r.name))))
        .collect())
}

/// `(device id, token hash)` of every device this core issued a token to, for the
/// verifiers the federation `access` domain publishes (D152).
pub(crate) fn local_verifiers(
    store: &Store,
    account: &AccountId,
) -> Result<Vec<(String, String)>, StoreError> {
    Ok(store
        .list::<DeviceRecord>(schema::DEVICES, account)?
        .into_iter()
        .map(|r| (r.id, r.token_hash))
        .collect())
}

/// What a merged device fact does to local rows: a revoked device loses its token here.
pub(crate) fn projected_deletes(
    store: &Store,
    account: &AccountId,
    key: &str,
    merged: &[u8],
) -> Result<Vec<(String, String)>, StoreError> {
    let Some(id) = key.strip_prefix(DEVICE_PREFIX) else {
        return Ok(Vec::new());
    };
    let revoked =
        serde_json::from_slice::<DeviceFact>(merged).is_ok_and(|f| f.revoked_at.is_some());
    if revoked && store.get::<Value>(schema::DEVICES, account, id)?.is_some() {
        return Ok(vec![(schema::DEVICES.into(), id.into())]);
    }
    Ok(Vec::new())
}
