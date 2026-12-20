//! `account.conflicts.list`, `account.conflict.resolve` and `library.albums.snapshot`
//! (D58, D59).
//!
//! The list joins the federation engine's open conflicts for the caller's account with the
//! listen conflict evidence this core holds alone (federation off, or not exported yet).
//! A resolve goes through the engine when it holds the key, so the choice replicates; a
//! listen conflict this core alone knows is settled locally.

use std::collections::BTreeMap;

use serde_json::Value;

use super::{library_albums, library_failure, listen_failure};
use crate::accounts::AuthContext;
use crate::api::AppState;
use crate::federation::domain::alternative_id;
use crate::rpc::contract::{JournalEvent, RpcFailure, RpcResponse};
use crate::rpc::contract_federation::{
    ConflictResolveOutcome, ConflictResolveRequest, ConflictsListOutcome, LibrarySnapshotOutcome,
    RpcConflict, RpcConflictAlternative, RpcConflictResolution, RpcLibrarySnapshot, RpcRetiredId,
};

/// Where a listed conflict can be settled.
enum Seat {
    Engine(crate::federation::AccountKey),
    Local,
}

fn alternative(value: &[u8], author: Option<String>) -> RpcConflictAlternative {
    let json: Value = serde_json::from_slice(value)
        .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(value).into_owned()));
    RpcConflictAlternative {
        id: alternative_id(value),
        author,
        value: json.into(),
    }
}

fn open(state: &AppState, auth: &AuthContext) -> Result<Vec<(RpcConflict, Seat)>, RpcFailure> {
    let mut out: BTreeMap<(String, String), (RpcConflict, Seat)> = BTreeMap::new();
    if let Some(engine) = state.federation.get() {
        let account = engine.read(|s| {
            s.binding_for_local(auth.account_id.as_str())
                .map(|b| b.account)
        });
        if let Some(account) = account {
            let listed = engine.conflicts(&account);
            let mut heads: BTreeMap<(String, String), Vec<RpcConflictAlternative>> =
                BTreeMap::new();
            for entry in listed["conflicts"].as_array().into_iter().flatten() {
                let slot = (
                    entry["domain"].as_str().unwrap_or_default().to_string(),
                    entry["key"].as_str().unwrap_or_default().to_string(),
                );
                let alternatives = entry["heads"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|h| RpcConflictAlternative {
                        id: h["id"].as_str().unwrap_or_default().to_string(),
                        author: h["author"].as_str().map(str::to_owned),
                        value: h["value"].clone().into(),
                    })
                    .collect();
                heads.insert(slot, alternatives);
            }
            for entry in listed["projection"].as_array().into_iter().flatten() {
                let domain = entry["domain"].as_str().unwrap_or_default().to_string();
                let key = entry["key"].as_str().unwrap_or_default().to_string();
                let alternatives = heads
                    .remove(&(domain.clone(), key.clone()))
                    .unwrap_or_default();
                let conflict = RpcConflict {
                    domain: domain.clone(),
                    key: key.clone(),
                    reason: entry["reason"].as_str().unwrap_or_default().to_string(),
                    alternatives,
                };
                out.insert((domain, key), (conflict, Seat::Engine(account)));
            }
        }
    }
    let local = state
        .listen
        .open_conflicts(&auth.account_id)
        .map_err(listen_failure)?;
    for conflict in local {
        out.entry(("listen".into(), conflict.event_id.clone()))
            .or_insert_with(|| {
                (
                    RpcConflict {
                        domain: "listen".into(),
                        key: conflict.event_id.clone(),
                        reason: format!(
                            "event {}: a client sent other content for an event id this core holds",
                            conflict.event_id
                        ),
                        alternatives: conflict
                            .alternatives
                            .iter()
                            .map(|v| alternative(v, None))
                            .collect(),
                    },
                    Seat::Local,
                )
            });
    }
    Ok(out.into_values().collect())
}

pub(super) fn list(state: &AppState, auth: &AuthContext) -> RpcResponse {
    RpcResponse::AccountConflictsList(match open(state, auth) {
        Ok(open) => ConflictsListOutcome::Ready(open.into_iter().map(|(c, _)| c).collect()),
        Err(failure) => ConflictsListOutcome::Unavailable(failure),
    })
}

pub(super) fn resolve(
    state: &AppState,
    auth: &AuthContext,
    request: ConflictResolveRequest,
) -> RpcResponse {
    RpcResponse::AccountConflictResolve(resolve_outcome(state, auth, request))
}

fn resolve_outcome(
    state: &AppState,
    auth: &AuthContext,
    request: ConflictResolveRequest,
) -> ConflictResolveOutcome {
    let open = match open(state, auth) {
        Ok(open) => open,
        Err(failure) => return ConflictResolveOutcome::Unavailable(failure),
    };
    let Some((conflict, seat)) = open
        .into_iter()
        .find(|(c, _)| c.domain == request.domain && c.key == request.key)
    else {
        return ConflictResolveOutcome::Unknown;
    };
    let rejected = |message: String| {
        ConflictResolveOutcome::Rejected(RpcFailure::permanent("conflict.rejected", message))
    };
    let Some(chosen) = conflict
        .alternatives
        .iter()
        .find(|a| a.id == request.choice)
    else {
        return rejected("the choice names none of the alternatives; read them again".into());
    };
    let resolved = |resolved: String| {
        ConflictResolveOutcome::Resolved(RpcConflictResolution {
            domain: request.domain.clone(),
            key: request.key.clone(),
            resolved,
        })
    };
    match seat {
        Seat::Engine(account) => {
            let Some(engine) = state.federation.get() else {
                return ConflictResolveOutcome::Unknown;
            };
            match engine.resolve(&account, &request.domain, &request.key, &request.choice) {
                Ok(value) => resolved(value["resolved"].as_str().unwrap_or_default().to_string()),
                Err(message) => rejected(message),
            }
        }
        Seat::Local => {
            let value = serde_json::to_value(&chosen.value).unwrap_or(Value::Null);
            let Ok(event) = serde_json::from_value::<JournalEvent>(value) else {
                return rejected("the chosen value is not a journal event".into());
            };
            match state
                .listen
                .choose(&auth.account_id, &request.key, &event, auth.principal_id())
            {
                Ok(()) => resolved(chosen.id.clone()),
                Err(error) => ConflictResolveOutcome::Unavailable(listen_failure(error)),
            }
        }
    }
}

pub(super) fn snapshot(state: &AppState, auth: &AuthContext) -> RpcResponse {
    let outcome = (|| {
        let albums = state
            .library
            .list_albums(&auth.account_id)
            .map_err(library_failure)?;
        let albums = library_albums(state, auth, albums)?;
        let retired = state
            .library
            .retired(&auth.account_id)
            .map_err(library_failure)?
            .into_iter()
            .map(|r| RpcRetiredId {
                id: r.id,
                kind: r.kind,
                successor: r.successor,
                retired_at: r.retired_at,
            })
            .collect();
        let federated_account = state.federation.get().and_then(|engine| {
            engine.read(|s| {
                s.binding_for_local(auth.account_id.as_str())
                    .map(|b| b.account.hex())
            })
        });
        Ok(RpcLibrarySnapshot {
            albums,
            retired,
            federated_account,
        })
    })();
    RpcResponse::LibraryAlbumsSnapshot(match outcome {
        Ok(snapshot) => LibrarySnapshotOutcome::Ready(snapshot),
        Err(failure) => LibrarySnapshotOutcome::Unavailable(failure),
    })
}
