//! Playback sessions as a replicated domain (D60–D66).
//!
//! Keys and the only author each may have:
//! - `session/<session id>`: the host's summary of a session it hosts, or its tombstone.
//!   Author: the host named in the value. Basis `OwnLatest`, one chain per host.
//! - `handoff/<request id>`: a target core asks the source host for a session's
//!   playback. Author: the target core. The id is the hash of the request.
//! - `release/<request id>`: the source host's one durable answer, a release with the
//!   carried playback and the raised epoch, or a refusal. Author: the source host.
//! - `accept/<request id>`: the target holds the released playback. Author: the target.
//! - `cancel/<request id>`: the target gave up the request and will never accept it.
//!   Author: the target.
//!
//! A record by any other author is ignored (`authorize`), so a peer's view of a session
//! can only come from its host, and only the host can release it. Projection never
//! waits on the network; its effects (publish, stop a host device) go through
//! [`SessionEvents`] after the store commit.

use std::sync::Arc;

use serde::{de::DeserializeOwned, Serialize};

use crate::db::store::AccountId;
use crate::sessions::book::{Accept, Cancel, HandoffRequest, Release, Summary};
use crate::sessions::federated::Projected;
use crate::sessions::{SessionError, SessionEvents, Sessions};

use super::domain::{Basis, Domain, DomainError, Export, Head, NodeId, Projection};

pub const DOMAIN: &str = "sessions";

pub struct SessionDomain {
    sessions: Sessions,
    me: String,
    events: Arc<dyn SessionEvents>,
}

impl SessionDomain {
    /// `me` is this core's node id. Starts the sessions side of federation (creates the
    /// book) before the engine projects anything.
    pub fn new(
        sessions: Sessions,
        me: NodeId,
        events: Arc<dyn SessionEvents>,
    ) -> Result<Self, SessionError> {
        let me = me.to_string();
        sessions.federate(&me)?;
        Ok(SessionDomain {
            sessions,
            me,
            events,
        })
    }
}

/// One parsed value, by key prefix.
enum Value {
    Summary(Summary),
    Request(HandoffRequest),
    Release(Release),
    Accept(Accept),
    Cancel(Cancel),
}

fn canonical<T: Serialize>(value: &T) -> Vec<u8> {
    serde_json::to_vec(value).expect("session value serializes")
}

fn parse<T: Serialize + DeserializeOwned>(bytes: &[u8]) -> Result<T, DomainError> {
    let value: T = serde_json::from_slice(bytes)
        .map_err(|e| DomainError::new(format!("session value: {e}")))?;
    if canonical(&value) != bytes {
        return Err(DomainError::new("session value is not canonical"));
    }
    Ok(value)
}

fn node(text: &str) -> Result<(), DomainError> {
    text.parse::<NodeId>()
        .map(|_| ())
        .map_err(|_| DomainError::new("session value names an invalid node"))
}

fn decode(key: &str, bytes: &[u8]) -> Result<Value, DomainError> {
    let (kind, id) = key
        .split_once('/')
        .ok_or_else(|| DomainError::new("session key has no kind"))?;
    let value = match kind {
        "session" => {
            let summary: Summary = parse(bytes)?;
            node(&summary.host)?;
            (summary.session == id).then_some(Value::Summary(summary))
        }
        "handoff" => {
            let request: HandoffRequest = parse(bytes)?;
            node(&request.source_host)?;
            node(&request.target_host)?;
            (request.id() == id).then_some(Value::Request(request))
        }
        "release" => {
            let release: Release = parse(bytes)?;
            node(&release.source_host)?;
            node(&release.target_host)?;
            (release.request == id).then_some(Value::Release(release))
        }
        "accept" => {
            let accept: Accept = parse(bytes)?;
            node(&accept.target_host)?;
            (accept.request == id).then_some(Value::Accept(accept))
        }
        "cancel" => {
            let cancel: Cancel = parse(bytes)?;
            node(&cancel.request.source_host)?;
            node(&cancel.request.target_host)?;
            (cancel.request.id() == id).then_some(Value::Cancel(cancel))
        }
        _ => return Err(DomainError::new("unknown session key kind")),
    };
    value.ok_or_else(|| DomainError::new("session key does not match its value"))
}

fn failure(error: SessionError) -> DomainError {
    DomainError::new(error.to_string())
}

impl Domain for SessionDomain {
    fn name(&self) -> &'static str {
        DOMAIN
    }

    fn export(
        &self,
        account: &AccountId,
        _members: &[super::NodeId],
    ) -> Result<Vec<Export>, DomainError> {
        let exported = self
            .sessions
            .federated_export(account, &self.me)
            .map_err(failure)?;
        let mut out = Vec::new();
        for summary in exported.summaries {
            out.push(Export {
                key: format!("session/{}", summary.session),
                value: canonical(&summary),
                basis: Basis::OwnLatest,
            });
        }
        for request in exported.requests {
            out.push(Export {
                key: format!("handoff/{}", request.id()),
                value: canonical(&request),
                basis: Basis::Independent,
            });
        }
        for release in exported.releases {
            out.push(Export {
                key: format!("release/{}", release.request),
                value: canonical(&release),
                basis: Basis::Independent,
            });
        }
        for accept in exported.accepts {
            out.push(Export {
                key: format!("accept/{}", accept.request),
                value: canonical(&accept),
                basis: Basis::Independent,
            });
        }
        for cancel in exported.cancels {
            out.push(Export {
                key: format!("cancel/{}", cancel.request.id()),
                value: canonical(&cancel),
                basis: Basis::Independent,
            });
        }
        Ok(out)
    }

    fn validate(&self, key: &str, value: &[u8]) -> Result<(), DomainError> {
        decode(key, value).map(|_| ())
    }

    /// Only the core a value names as its writer may write it.
    fn authorize(&self, author: &NodeId, key: &str, value: &[u8]) -> bool {
        let author = author.to_string();
        match decode(key, value) {
            Ok(Value::Summary(s)) => s.host == author,
            Ok(Value::Request(r)) => r.target_host == author,
            Ok(Value::Release(r)) => r.source_host == author,
            Ok(Value::Accept(a)) => a.target_host == author,
            Ok(Value::Cancel(c)) => c.request.target_host == author,
            Err(_) => false,
        }
    }

    fn project(
        &self,
        account: &AccountId,
        key: &str,
        heads: &[Head],
    ) -> Result<Projection, DomainError> {
        let mut values: Vec<&[u8]> = heads.iter().map(|h| h.value.as_slice()).collect();
        values.sort();
        values.dedup();
        let Some(first) = values.first() else {
            return Ok(Projection::Unchanged);
        };
        if values.len() > 1 {
            // One writer per key: two heads mean two cores claim one fact. Nothing is
            // applied until a person resolves it.
            return Ok(Projection::Conflict(format!(
                "{key} has {} competing claims",
                values.len()
            )));
        }
        let me = &self.me;
        let (projected, effects) = match decode(key, first)? {
            Value::Summary(summary) => self.sessions.apply_summary(account, me, summary),
            Value::Request(request) => self.sessions.decide_request(account, me, &request),
            Value::Release(release) => self.sessions.settle_release(account, me, &release),
            Value::Accept(accept) => self
                .sessions
                .note_accept(account, &accept)
                .map(|p| (p, Vec::new())),
            Value::Cancel(cancel) => self.sessions.note_cancel(account, me, &cancel),
        }
        .map_err(failure)?;
        for effect in effects {
            self.events.apply(effect);
        }
        Ok(match projected {
            Projected::Applied => Projection::Applied,
            Projected::Unchanged => Projection::Unchanged,
            Projected::Conflict(reason) => Projection::Conflict(reason),
        })
    }

    /// Removal is durable membership evidence: mark the removed cores' views and refuse
    /// takeovers to or from them (D69).
    fn membership(&self, account: &AccountId, removed: &[NodeId]) {
        let removed = removed.iter().map(ToString::to_string).collect();
        match self.sessions.settle_removed(account, &removed) {
            Ok(effects) => effects.into_iter().for_each(|e| self.events.apply(e)),
            Err(error) => tracing::warn!(%error, "session views of removed cores not settled"),
        }
    }

    /// Two summaries of one session by two cores: keep the chosen one. The resolution is
    /// written by this core, so it is only accepted when this core is the chosen host
    /// (`authorize`); another core resolves its own claim the same way.
    fn resolve(
        &self,
        _account: &AccountId,
        _key: &str,
        heads: &[Head],
        choice: &str,
    ) -> Result<Vec<u8>, DomainError> {
        heads
            .iter()
            .find(|h| super::domain::alternative_id(&h.value) == choice)
            .filter(|h| h.author.to_string() == self.me)
            .map(|h| h.value.clone())
            .ok_or_else(|| {
                DomainError::new(
                    "choose this core's own claim; a session is resolved by its chosen host",
                )
            })
    }
}

#[cfg(test)]
#[path = "session_domain_tests.rs"]
mod tests;
