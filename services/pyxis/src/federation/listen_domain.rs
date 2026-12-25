//! The listen journal as a replicated domain (D48).
//!
//! Key: the public event id (a client ULID). Value: the canonical JSON of the
//! `JournalEvent`, which holds every content field and none of the ingest fields
//! (`revision`, `updatedBy`, `updatedAt`, `accountId`), so the same listen accepted on
//! two cores is byte-identical. Every local event is exported with an independent basis.
//!
//! Projection: equal payloads are one event, counted once. Different payloads for one id
//! are a conflict; the journal keeps the payload this core committed first and the
//! conflict lists all of them. An id that another local account already uses is never
//! imported; the store refuses cross-account ids and the conflict does not name the
//! other account.

use crate::db::store::{AccountId, StoreError};
use crate::listen::events::check_event;
use crate::listen::{ListenError, ListenLog};
use crate::rpc::contract::JournalEvent;

use super::domain::{Basis, Domain, DomainError, Export, Head, Projection};

pub const DOMAIN: &str = "listen";
/// The `updatedBy` of every journal row the projector writes.
const PROJECTOR: &str = "federation";

/// A person's choice among the payloads of one event id (D58): a successor of every head.
/// It never adds a journal row, so the count for the id stays one.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Resolution {
    pub resolved: JournalEvent,
}

pub struct ListenDomain {
    log: ListenLog,
}

impl ListenDomain {
    pub fn new(log: ListenLog) -> Self {
        ListenDomain { log }
    }
}

pub fn canonical(event: &JournalEvent) -> Vec<u8> {
    serde_json::to_vec(event).expect("journal event serializes")
}

fn event_id(event: &JournalEvent) -> &str {
    match event {
        JournalEvent::TrackPlayed(e) => &e.id,
        JournalEvent::StationSession(e) => &e.id,
        JournalEvent::Capture(e) => &e.id,
    }
}

fn failure(error: ListenError) -> DomainError {
    DomainError::new(error.to_string())
}

impl Domain for ListenDomain {
    fn name(&self) -> &'static str {
        DOMAIN
    }

    fn export(
        &self,
        account: &AccountId,
        _members: &[super::NodeId],
    ) -> Result<Vec<Export>, DomainError> {
        // Only what a principal of this core wrote: a projected row is already carried by
        // the record it came from, and a row projected from a record whose author was later
        // removed must not be re-authored here (D101).
        let mut out: Vec<Export> = self
            .log
            .events_not_written_by(account, PROJECTOR)
            .map_err(failure)?
            .iter()
            .map(|event| Export {
                key: event_id(event).to_string(),
                value: canonical(event),
                basis: Basis::Independent,
            })
            .collect();
        // A client payload the core refused is evidence every member should see.
        for (key, value) in self.log.evidence(account).map_err(failure)? {
            out.push(Export {
                key,
                value,
                basis: Basis::Independent,
            });
        }
        Ok(out)
    }

    fn validate(&self, key: &str, value: &[u8]) -> Result<(), DomainError> {
        if let Ok(resolution) = serde_json::from_slice::<Resolution>(value) {
            if serde_json::to_vec(&resolution).expect("resolution serializes") != value {
                return Err(DomainError::new("listen resolution is not canonical"));
            }
            return self.validate(key, &canonical(&resolution.resolved));
        }
        let event: JournalEvent = serde_json::from_slice(value)
            .map_err(|_| DomainError::new("listen value is not a journal event"))?;
        if canonical(&event) != value {
            return Err(DomainError::new("listen value is not canonical"));
        }
        if event_id(&event) != key {
            return Err(DomainError::new("listen key is not the event id"));
        }
        check_event(&event).map_err(failure)
    }

    fn project(
        &self,
        account: &AccountId,
        key: &str,
        heads: &[Head],
    ) -> Result<Projection, DomainError> {
        if let Some(outcome) = self.project_resolution(account, key, heads)? {
            return Ok(outcome);
        }
        let mut values: Vec<&[u8]> = heads.iter().map(|head| head.value.as_slice()).collect();
        values.sort();
        values.dedup();
        let Some(first) = values.first() else {
            return Ok(Projection::Unchanged);
        };
        let conflict = values.len() > 1;
        if let Some(local) = self.log.event(account, key).map_err(failure)? {
            let local = canonical(&local);
            return Ok(if !values.contains(&local.as_slice()) {
                Projection::Conflict(format!(
                    "event {key}: the local payload differs from the peer payload"
                ))
            } else if conflict {
                Projection::Conflict(format!("event {key} has different payloads"))
            } else {
                Projection::Unchanged
            });
        }
        let event: JournalEvent = serde_json::from_slice(first)
            .map_err(|_| DomainError::new("stored listen value does not decode"))?;
        self.append_one(account, key, event, conflict)
    }

    /// One ProseQL commit for every key that is new here and has one payload; the rest,
    /// and a batch the store refuses, go through `project` one by one.
    fn project_batch(
        &self,
        account: &AccountId,
        items: &[(String, Vec<Head>)],
    ) -> Vec<Result<Projection, DomainError>> {
        let mut fresh = Vec::new();
        for (index, (key, heads)) in items.iter().enumerate() {
            let mut values: Vec<&[u8]> = heads.iter().map(|h| h.value.as_slice()).collect();
            values.sort();
            values.dedup();
            if values.len() != 1 || !matches!(self.log.event(account, key), Ok(None)) {
                continue;
            }
            if let Ok(event) = serde_json::from_slice::<JournalEvent>(values[0]) {
                fresh.push((index, event));
            }
        }
        let batch: Vec<JournalEvent> = fresh.iter().map(|(_, e)| e.clone()).collect();
        let applied =
            !batch.is_empty() && self.log.append_events(account, batch, PROJECTOR).is_ok();
        items
            .iter()
            .enumerate()
            .map(|(index, (key, heads))| {
                if applied && fresh.iter().any(|(i, _)| *i == index) {
                    Ok(Projection::Applied)
                } else {
                    self.project(account, key, heads)
                }
            })
            .collect()
    }
    fn resolve(
        &self,
        _account: &AccountId,
        _key: &str,
        heads: &[Head],
        choice: &str,
    ) -> Result<Vec<u8>, DomainError> {
        let chosen = heads
            .iter()
            .find(|h| super::domain::alternative_id(&h.value) == choice)
            .ok_or_else(|| DomainError::new("no such alternative"))?;
        if serde_json::from_slice::<Resolution>(&chosen.value).is_ok() {
            return Ok(chosen.value.clone());
        }
        let resolved: JournalEvent = serde_json::from_slice(&chosen.value)
            .map_err(|_| DomainError::new("listen value is not a journal event"))?;
        Ok(serde_json::to_vec(&Resolution { resolved }).expect("resolution serializes"))
    }
}

impl ListenDomain {
    /// A resolution head settles the id on its payload: the journal keeps its one row and
    /// reads show the chosen payload. `None`: no resolution among the heads.
    fn project_resolution(
        &self,
        account: &AccountId,
        key: &str,
        heads: &[Head],
    ) -> Result<Option<Projection>, DomainError> {
        let mut chosen: Vec<JournalEvent> = heads
            .iter()
            .filter_map(|h| serde_json::from_slice::<Resolution>(&h.value).ok())
            .map(|r| r.resolved)
            .collect();
        chosen.sort_by_key(canonical);
        chosen.dedup();
        let Some(first) = chosen.first().cloned() else {
            return Ok(None);
        };
        if self.log.event(account, key).map_err(failure)?.is_some() {
            self.log
                .choose(account, key, &first, PROJECTOR)
                .map_err(failure)?;
        } else if let conflict @ Projection::Conflict(_) =
            self.append_one(account, key, first, false)?
        {
            // An id another local account holds stays listed: no choice can import it (D102).
            return Ok(Some(conflict));
        }
        Ok(Some(if chosen.len() > 1 {
            Projection::Conflict(format!("event {key} was resolved differently on two cores"))
        } else {
            Projection::Applied
        }))
    }
}

impl ListenDomain {
    fn append_one(
        &self,
        account: &AccountId,
        key: &str,
        event: JournalEvent,
        conflict: bool,
    ) -> Result<Projection, DomainError> {
        let conflicted = || Projection::Conflict(format!("event {key} has different payloads"));
        match self.log.append_events(account, vec![event], PROJECTOR) {
            Ok(_) if conflict => Ok(conflicted()),
            Ok(_) => Ok(Projection::Applied),
            Err(ListenError::EventIdConflict(_)) => Ok(conflicted()),
            Err(ListenError::Store(StoreError::Engine(message)))
                if message.contains("scope-collision") =>
            {
                Ok(Projection::Conflict(format!(
                    "event {key} is already used by another local account"
                )))
            }
            Err(error) => Err(failure(error)),
        }
    }
}

#[cfg(test)]
#[path = "listen_domain_tests.rs"]
mod tests;
