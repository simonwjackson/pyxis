//! Listen conflict evidence and explicit resolutions (D58).
//!
//! A client can send an event id that this core already holds with different content
//! (a peer's payload arrived first, or the client replays a changed event). The append is
//! still refused with `listen.eventIdConflict`, but the client's payload is first kept
//! here as durable evidence, so dropping it from the client's queue loses nothing.
//!
//! A resolution never adds or removes a journal row, so it never changes the count for
//! an event id. It writes a `chosen` row; journal reads show the chosen payload in place
//! of the committed one. Evidence rows stay, marked `settled`.

use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};

use super::events::{event_of, JournalRecord, ListenError, ListenLog};
use super::AppendResult;
use crate::db::schema;
use crate::db::store::{AccountId, Store};
use crate::rpc::contract::JournalEvent;

const EVIDENCE: &str = "evidence";
const SETTLED: &str = "settled";
const CHOSEN: &str = "chosen";
/// A payload equal to the held row that a local principal sent again (D101).
const VOUCHED: &str = "vouched";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConflictRecord {
    id: String,
    account_id: String,
    event_id: String,
    kind: String,
    payload: String,
    received_at: String,
    revision: u64,
    updated_by: String,
    updated_at: String,
}

/// One event id whose payloads differ, as this core alone knows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalConflict {
    pub event_id: String,
    /// The committed payload first, then every unsettled client payload. Canonical JSON.
    pub alternatives: Vec<Vec<u8>>,
}

fn bytes(event: &JournalEvent) -> Vec<u8> {
    serde_json::to_vec(event).expect("journal event serializes")
}

fn row_id(account: &AccountId, kind: &str, event_id: &str, payload: &[u8]) -> String {
    let hash = blake3::hash(payload).to_hex();
    let part = if kind == CHOSEN { "" } else { &hash[..32] };
    blake3::hash(
        format!(
            "listen-conflict\0{}\0{kind}\0{event_id}\0{part}",
            account.as_str()
        )
        .as_bytes(),
    )
    .to_hex()[..26]
        .to_string()
}

fn now() -> String {
    crate::ambient::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true)
}

impl ListenLog {
    /// `append_events` for a client. When an id is held with different content, every
    /// such payload of the batch is kept as evidence in one commit, then the append is
    /// refused exactly as before.
    pub fn append_from_client(
        &self,
        account: &AccountId,
        events: Vec<JournalEvent>,
        updated_by: &str,
    ) -> Result<AppendResult, ListenError> {
        match self.append_events(account, events.clone(), updated_by) {
            Err(ListenError::EventIdConflict(first)) => {
                self.keep_evidence(account, &events, updated_by)?;
                Err(ListenError::EventIdConflict(first))
            }
            Ok(result) => {
                self.vouch(account, &events, updated_by)?;
                Ok(result)
            }
            other => other,
        }
    }

    /// A principal that sends an event this core already holds, written by another actor,
    /// with equal content, vouches for it (D101): a `vouched` row keeps the payload, and
    /// export sends it like evidence. A row the projector wrote from a record whose author
    /// was then removed is otherwise never exported, so a client's resend to a current
    /// member would be acknowledged and reach no peer. The journal is append-only, so the
    /// vouch lives beside it.
    fn vouch(
        &self,
        account: &AccountId,
        events: &[JournalEvent],
        by: &str,
    ) -> Result<(), ListenError> {
        let mut writes = Vec::new();
        for event in events {
            let id = super::events::id_of(event);
            let Some(row) =
                self.store()
                    .get::<JournalRecord>(schema::LISTEN_EVENTS, account, id)?
            else {
                continue;
            };
            if row.updated_by == by || event_of(&row).as_ref() != Some(event) {
                continue;
            }
            let payload = bytes(event);
            let key = row_id(account, VOUCHED, id, &payload);
            if self
                .store()
                .get::<ConflictRecord>(schema::LISTEN_CONFLICTS, account, &key)?
                .is_some()
            {
                continue;
            }
            writes.push(Store::write(
                schema::LISTEN_CONFLICTS,
                key.clone(),
                &record(key, id, VOUCHED, &payload, by),
            )?);
        }
        Ok(self.store().put_mixed_batch(account, &writes)?)
    }

    fn keep_evidence(
        &self,
        account: &AccountId,
        events: &[JournalEvent],
        by: &str,
    ) -> Result<(), ListenError> {
        let mut writes = Vec::new();
        for event in events {
            let id = super::events::id_of(event);
            let Some(held) = self.event(account, id)? else {
                continue;
            };
            let payload = bytes(event);
            if bytes(&held) == payload {
                continue;
            }
            let row = row_id(account, EVIDENCE, id, &payload);
            if self
                .store()
                .get::<ConflictRecord>(schema::LISTEN_CONFLICTS, account, &row)?
                .is_some()
                || self
                    .store()
                    .get::<ConflictRecord>(
                        schema::LISTEN_CONFLICTS,
                        account,
                        &row_id(account, SETTLED, id, &payload),
                    )?
                    .is_some()
            {
                continue;
            }
            writes.push(Store::write(
                schema::LISTEN_CONFLICTS,
                row.clone(),
                &record(row, id, EVIDENCE, &payload, by),
            )?);
        }
        Ok(self.store().put_mixed_batch(account, &writes)?)
    }

    fn rows(&self, account: &AccountId) -> Result<Vec<ConflictRecord>, ListenError> {
        let mut rows = self
            .store()
            .list::<ConflictRecord>(schema::LISTEN_CONFLICTS, account)?;
        rows.sort_by(|a, b| {
            (&a.event_id, &a.received_at, &a.id).cmp(&(&b.event_id, &b.received_at, &b.id))
        });
        Ok(rows)
    }

    /// Every client payload kept as evidence (settled or not): federation exports each
    /// one as an independent record of its event id.
    pub fn evidence(&self, account: &AccountId) -> Result<Vec<(String, Vec<u8>)>, ListenError> {
        Ok(self
            .rows(account)?
            .into_iter()
            .filter(|r| r.kind != CHOSEN)
            .map(|r| (r.event_id, r.payload.into_bytes()))
            .collect())
    }

    /// Event ids with unsettled evidence, each with its alternatives.
    pub fn open_conflicts(&self, account: &AccountId) -> Result<Vec<LocalConflict>, ListenError> {
        let mut open: BTreeMap<String, Vec<Vec<u8>>> = BTreeMap::new();
        for row in self
            .rows(account)?
            .into_iter()
            .filter(|r| r.kind == EVIDENCE)
        {
            open.entry(row.event_id)
                .or_default()
                .push(row.payload.into_bytes());
        }
        let mut out = Vec::new();
        for (event_id, evidence) in open {
            let Some(held) = self.event(account, &event_id)? else {
                continue;
            };
            let committed = bytes(&held);
            let mut alternatives = vec![committed.clone()];
            alternatives.extend(evidence.into_iter().filter(|p| *p != committed));
            out.push(LocalConflict {
                event_id,
                alternatives,
            });
        }
        Ok(out)
    }

    /// Settle one event id on `chosen`. The journal keeps exactly one row for the id.
    pub fn choose(
        &self,
        account: &AccountId,
        event_id: &str,
        chosen: &JournalEvent,
        by: &str,
    ) -> Result<(), ListenError> {
        let Some(held) = self.event(account, event_id)? else {
            return Ok(());
        };
        let payload = bytes(chosen);
        let mut writes = Vec::new();
        let mut deletes = Vec::new();
        let chosen_row = row_id(account, CHOSEN, event_id, b"");
        if bytes(&held) == payload {
            deletes.push((schema::LISTEN_CONFLICTS.to_string(), chosen_row));
        } else {
            writes.push(Store::write(
                schema::LISTEN_CONFLICTS,
                chosen_row.clone(),
                &record(chosen_row, event_id, CHOSEN, &payload, by),
            )?);
        }
        for row in self
            .rows(account)?
            .into_iter()
            .filter(|r| r.event_id == event_id && r.kind == EVIDENCE)
        {
            let settled = row_id(account, SETTLED, event_id, row.payload.as_bytes());
            deletes.push((schema::LISTEN_CONFLICTS.to_string(), row.id));
            writes.push(Store::write(
                schema::LISTEN_CONFLICTS,
                settled.clone(),
                &record(settled, event_id, SETTLED, row.payload.as_bytes(), by),
            )?);
        }
        Ok(self.store().apply(account, &writes, &deletes)?)
    }

    /// Chosen payloads per event id, for journal reads.
    pub(crate) fn chosen(
        &self,
        account: &AccountId,
    ) -> Result<HashMap<String, JournalEvent>, ListenError> {
        Ok(self
            .rows(account)?
            .into_iter()
            .filter(|r| r.kind == CHOSEN)
            .filter_map(|r| {
                serde_json::from_str(&r.payload)
                    .ok()
                    .map(|e| (r.event_id, e))
            })
            .collect())
    }

    /// The payload a read shows for one committed row.
    pub(crate) fn shown(
        chosen: &HashMap<String, JournalEvent>,
        row: &JournalRecord,
    ) -> Option<JournalEvent> {
        chosen.get(&row.id).cloned().or_else(|| event_of(row))
    }
}

fn record(id: String, event_id: &str, kind: &str, payload: &[u8], by: &str) -> ConflictRecord {
    let at = now();
    ConflictRecord {
        id,
        account_id: String::new(),
        event_id: event_id.into(),
        kind: kind.into(),
        payload: String::from_utf8_lossy(payload).into_owned(),
        received_at: at.clone(),
        revision: 1,
        updated_by: by.into(),
        updated_at: at,
    }
}

#[cfg(test)]
#[path = "conflicts_tests.rs"]
mod tests;
