//! Read preferences at resolution time: changing the order affects already known copies.
//!
//! The account settings row is a replicated register (D57, key `settings/account`). An
//! edit checks its expected revision and captures its basis under the replica lock, so a
//! projected peer edit can never slip between the check and the commit.
use super::{Accounts, AuthContext};
use crate::db::{
    schema,
    store::{AccountId, Store, StoreError, StoreWrite},
};
use crate::library::rows::{self, Register, SettingsFact, SETTINGS_KEY};
use crate::rpc::contract::RpcAccountSettings;
use serde::Deserialize;
use std::collections::HashSet;

#[derive(Debug)]
pub enum SetError {
    Conflict(RpcAccountSettings),
    Invalid,
    Store(StoreError),
}

#[derive(Deserialize)]
struct Record {
    revision: u32,
    value: String,
}

pub(crate) fn read(store: &Store, account: &AccountId) -> Result<RpcAccountSettings, StoreError> {
    let row = store.get::<Record>(schema::SETTINGS, account, &key(account))?;
    match row {
        None => Ok(RpcAccountSettings {
            revision: 0,
            source_priority: vec![],
        }),
        Some(row) => Ok(RpcAccountSettings {
            revision: row.revision,
            source_priority: serde_json::from_str(&row.value).map_err(|e| StoreError::Decode {
                collection: schema::SETTINGS.into(),
                message: e.to_string(),
            })?,
        }),
    }
}
fn key(account: &AccountId) -> String {
    format!("account-settings:{}", account.as_str())
}

/// The replicated value of a settings state.
pub(crate) fn value(source_priority: &[String]) -> Vec<u8> {
    rows::bytes(&Register::Live(
        serde_json::to_value(SettingsFact {
            source_priority: source_priority.to_vec(),
        })
        .expect("settings serialize"),
    ))
}

fn row_write(
    account: &AccountId,
    revision: u32,
    source_priority: &[String],
    by: &str,
) -> Result<StoreWrite, StoreError> {
    Store::write(
        schema::SETTINGS,
        key(account),
        &serde_json::json!({
            "scope": "account",
            "value": serde_json::to_string(source_priority).expect("string list serializes"),
            "revision": revision,
            "updatedAt": super::now(),
            "updatedBy": by,
        }),
    )
}

/// The value the local row holds, if the account has a settings row.
pub(crate) fn local_value(
    store: &Store,
    account: &AccountId,
) -> Result<Option<Vec<u8>>, StoreError> {
    if store
        .get::<Record>(schema::SETTINGS, account, &key(account))?
        .is_none()
    {
        return Ok(None);
    }
    Ok(Some(value(&read(store, account)?.source_priority)))
}

/// The row a merged settings value projects to. Its revision advances, so a client that
/// holds the old revision gets a conflict instead of overwriting the peer's order.
pub(crate) fn projected_write(
    store: &Store,
    account: &AccountId,
    merged: &[u8],
) -> Result<Option<StoreWrite>, StoreError> {
    let Ok(Register::Live(content)) = serde_json::from_slice::<Register>(merged) else {
        return Ok(None);
    };
    let Ok(fact) = serde_json::from_value::<SettingsFact>(content) else {
        return Ok(None);
    };
    let current = read(store, account)?;
    if current.source_priority == fact.source_priority && current.revision > 0 {
        return Ok(None);
    }
    row_write(
        account,
        current.revision.saturating_add(1),
        &fact.source_priority,
        "federation",
    )
    .map(Some)
}

impl Accounts {
    pub fn settings(&self, account: &AccountId) -> Result<RpcAccountSettings, StoreError> {
        read(&self.store, account)
    }
    pub fn set_settings(
        &self,
        auth: &AuthContext,
        expected_revision: u32,
        source_priority: Vec<String>,
    ) -> Result<RpcAccountSettings, SetError> {
        let mut seen = HashSet::new();
        if source_priority.len() > 256
            || source_priority.iter().any(|id| {
                id.is_empty()
                    || id.len() > 256
                    || id.trim() != id
                    || id.chars().any(char::is_control)
                    || !seen.insert(id)
            })
        {
            return Err(SetError::Invalid);
        }
        let _guard = self
            .settings_mutation
            .lock()
            .expect("settings mutation poisoned");
        let _replica = self.replica.lock();
        let current = self.settings(&auth.account_id).map_err(SetError::Store)?;
        if current.revision != expected_revision {
            return Err(SetError::Conflict(current));
        }
        let revision = current.revision.checked_add(1).ok_or(SetError::Invalid)?;
        let mut writes = vec![row_write(
            &auth.account_id,
            revision,
            &source_priority,
            auth.principal_id(),
        )
        .map_err(SetError::Store)?];
        writes.extend(
            self.replica
                .capture(
                    &auth.account_id,
                    SETTINGS_KEY,
                    &value(&source_priority),
                    auth.principal_id(),
                )
                .map_err(SetError::Store)?,
        );
        self.store
            .put_mixed_batch(&auth.account_id, &writes)
            .map_err(SetError::Store)?;
        Ok(RpcAccountSettings {
            revision,
            source_priority,
        })
    }
}
