use chrono::SecondsFormat;
use serde::{Deserialize, Serialize};

use crate::db::schema;
use crate::db::store::{AccountId, Store, StoreError, StoreWrite};
use crate::library::rows::{self, OverrideFact, Register, OVERRIDE_PREFIX};
use crate::replica::Replica;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum OverrideDecision {
    Merge,
    Split,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OverrideRecord {
    id: String,
    account_id: String,
    left_id: String,
    right_id: String,
    decision: OverrideDecision,
    created_at: String,
    revision: u64,
    updated_by: String,
    updated_at: String,
}

#[derive(Clone)]
pub struct Overrides {
    store: Store,
    /// Basis capture for override registers (D54, D57).
    replica: Replica,
}

impl Overrides {
    pub fn new(store: Store) -> Self {
        Self::with_replica(store.clone(), Replica::new(store))
    }

    pub fn with_replica(store: Store, replica: Replica) -> Self {
        Overrides { store, replica }
    }

    pub fn get(
        &self,
        account: &AccountId,
        left_id: &str,
        right_id: &str,
    ) -> Result<Option<OverrideDecision>, StoreError> {
        Ok(self
            .store
            .get::<OverrideRecord>(
                schema::MATCH_OVERRIDES,
                account,
                &override_id(account, left_id, right_id),
            )?
            .map(|record| record.decision))
    }

    pub fn set(
        &self,
        account: &AccountId,
        left_id: &str,
        right_id: &str,
        decision: OverrideDecision,
        updated_by: &str,
    ) -> Result<(), StoreError> {
        let (left_id, right_id) = canonical_pair(left_id, right_id);
        let id = override_id(account, &left_id, &right_id);
        let _replica = self.replica.lock();
        let existing = self
            .store
            .get::<OverrideRecord>(schema::MATCH_OVERRIDES, account, &id)?;
        let timestamp = now();
        let record = OverrideRecord {
            id: id.clone(),
            account_id: String::new(),
            left_id,
            right_id,
            decision,
            created_at: existing
                .as_ref()
                .map_or_else(|| timestamp.clone(), |record| record.created_at.clone()),
            revision: existing.map_or(1, |record| record.revision + 1),
            updated_by: updated_by.into(),
            updated_at: timestamp,
        };
        let value = override_value(&record.left_id, &record.right_id, Some(decision));
        let mut writes = vec![Store::write(schema::MATCH_OVERRIDES, id, &record)?];
        writes.extend(self.replica.capture(
            account,
            &override_key(&record.left_id, &record.right_id),
            &value,
            updated_by,
        )?);
        self.store.put_mixed_batch(account, &writes)
    }

    pub fn remove(
        &self,
        account: &AccountId,
        left_id: &str,
        right_id: &str,
    ) -> Result<bool, StoreError> {
        let (left_id, right_id) = canonical_pair(left_id, right_id);
        let id = override_id(account, &left_id, &right_id);
        let _replica = self.replica.lock();
        if self
            .store
            .get::<OverrideRecord>(schema::MATCH_OVERRIDES, account, &id)?
            .is_none()
        {
            return Ok(false);
        }
        let value = override_value(&left_id, &right_id, None);
        let writes: Vec<_> = self
            .replica
            .capture(
                account,
                &override_key(&left_id, &right_id),
                &value,
                "matching",
            )?
            .into_iter()
            .collect();
        self.store
            .apply(account, &writes, &[(schema::MATCH_OVERRIDES.into(), id)])?;
        Ok(true)
    }
}

fn canonical_pair(left_id: &str, right_id: &str) -> (String, String) {
    if left_id <= right_id {
        (left_id.into(), right_id.into())
    } else {
        (right_id.into(), left_id.into())
    }
}

fn override_id(account: &AccountId, left_id: &str, right_id: &str) -> String {
    let (left_id, right_id) = canonical_pair(left_id, right_id);
    blake3::hash(
        format!(
            "match-override\0{}\0{left_id}\0{right_id}",
            account.as_str()
        )
        .as_bytes(),
    )
    .to_hex()[..26]
        .to_string()
}

fn now() -> String {
    crate::ambient::now().to_rfc3339_opts(SecondsFormat::Nanos, true)
}

/// The federated key of an override: the canonical pair, without the local account.
pub(crate) fn override_key(left_id: &str, right_id: &str) -> String {
    let (left_id, right_id) = canonical_pair(left_id, right_id);
    let hash = blake3::hash(format!("pyxis/match-override\0{left_id}\0{right_id}").as_bytes());
    format!("{OVERRIDE_PREFIX}{}", &hash.to_hex()[..32])
}

/// The replicated value of an override, or of its removal (`decision: "removed"`, which
/// keeps the pair so every core can find its row).
pub(crate) fn override_value(
    left_id: &str,
    right_id: &str,
    decision: Option<OverrideDecision>,
) -> Vec<u8> {
    let (left_id, right_id) = canonical_pair(left_id, right_id);
    let decision = match decision {
        Some(OverrideDecision::Merge) => "merge",
        Some(OverrideDecision::Split) => "split",
        None => "removed",
    };
    rows::bytes(&Register::Live(
        serde_json::to_value(OverrideFact {
            left_id,
            right_id,
            decision: decision.into(),
        })
        .expect("override serializes"),
    ))
}

/// `(key, value)` of every override row of the account.
pub(crate) fn local_values(
    store: &Store,
    account: &AccountId,
) -> Result<Vec<(String, Vec<u8>)>, StoreError> {
    Ok(store
        .list::<OverrideRecord>(schema::MATCH_OVERRIDES, account)?
        .into_iter()
        .map(|r| {
            (
                override_key(&r.left_id, &r.right_id),
                override_value(&r.left_id, &r.right_id, Some(r.decision)),
            )
        })
        .collect())
}

/// Row writes, then `(collection, id)` deletes.
pub(crate) type RowChanges = (Vec<StoreWrite>, Vec<(String, String)>);

/// The row writes and deletes of one merged override value.
pub(crate) fn projected(
    store: &Store,
    account: &AccountId,
    merged: &[u8],
) -> Result<RowChanges, StoreError> {
    let Ok(Register::Live(content)) = serde_json::from_slice::<Register>(merged) else {
        return Ok((vec![], vec![]));
    };
    let Ok(fact) = serde_json::from_value::<OverrideFact>(content) else {
        return Ok((vec![], vec![]));
    };
    let id = override_id(account, &fact.left_id, &fact.right_id);
    let decision = match fact.decision.as_str() {
        "merge" => OverrideDecision::Merge,
        "split" => OverrideDecision::Split,
        _ => return Ok((vec![], vec![(schema::MATCH_OVERRIDES.into(), id)])),
    };
    let existing = store.get::<OverrideRecord>(schema::MATCH_OVERRIDES, account, &id)?;
    let at = now();
    let record = OverrideRecord {
        id: id.clone(),
        account_id: String::new(),
        left_id: fact.left_id,
        right_id: fact.right_id,
        decision,
        created_at: existing
            .as_ref()
            .map_or_else(|| at.clone(), |r| r.created_at.clone()),
        revision: existing.map_or(1, |r| r.revision + 1),
        updated_by: "federation".into(),
        updated_at: at,
    };
    Ok((
        vec![Store::write(schema::MATCH_OVERRIDES, id, &record)?],
        vec![],
    ))
}
