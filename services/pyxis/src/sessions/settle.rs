//! Ways forward from a session another core hosts (D68, D69), for when that core is cut
//! off or gone for good. None of them makes this core a host of the other core's session.
//!
//! - Cancel a waiting takeover. The target writes a durable cancel and never accepts
//!   afterwards. A source host that sees the cancel before it decides refuses; one that
//!   already released returns the playback into its own session when that session is
//!   still empty at the release epoch, else keeps it listed as stranded.
//! - Continue from a view: a new session hosted here, seeded with a copy of the view's
//!   queue, cursor and position. The view stays a view; the old host keeps its session.
//! - Settle views of a removed host. Only durable membership evidence (an effective
//!   removal) marks a view `host removed` and refuses takeovers to or from that core.
//!   A timeout or an unreachable peer never does.

use std::collections::BTreeSet;
use std::time::Instant;

use super::book::{
    Cancel, Decision, HandoffRequest, Intent, IntentAction, Outgoing, Refusal, Release,
    ReleaseOutcome, Request, Returned, View,
};
use super::federated::{Effect, Projected};
use super::{device_id, Session, SessionError, SessionRecord, Sessions, Transport};
use crate::accounts::AuthContext;
use crate::db::schema;
use crate::db::store::AccountId;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CancelOutcome {
    Cancelled,
    /// Too late: the target already holds the playback.
    Accepted(Box<Session>),
    /// No request is waiting for this pair.
    NothingPending,
}

/// How this core sees the host of a view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerHost {
    /// A sync round with the host core completed recently. Not a promise.
    Reachable,
    Unreachable,
    /// The host core was removed from the account.
    Removed,
}

/// A queue that a cancelled handoff returned into a session that had moved on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stranded {
    pub id: String,
    pub source_session: String,
    pub carried: super::book::Carried,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StrandedContinue {
    /// The new session (also on a repeat with the same continue id).
    Created(Box<Session>),
    /// Another continue already took it, into this session id.
    AlreadyContinued(String),
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerSession {
    pub session: Session,
    pub host: String,
    pub state: PeerHost,
}

fn open_for(
    requests: &std::collections::BTreeMap<String, Request>,
    keep: impl Fn(&HandoffRequest) -> bool,
) -> Vec<(String, Request)> {
    requests
        .iter()
        .filter(|(_, r)| keep(&r.request))
        .filter(|(_, r)| matches!(r.state, Outgoing::Pending | Outgoing::Released { .. }))
        .map(|(id, r)| (id.clone(), r.clone()))
        .collect()
}

impl Sessions {
    /// Cancel this core's waiting takeover of `source` into `target`.
    pub fn cancel_handoff(
        &self,
        auth: &AuthContext,
        source: &str,
        target: &str,
    ) -> Result<CancelOutcome, SessionError> {
        let account = auth.account_id.as_str();
        let _guard = self.mutation.lock().expect("session mutation poisoned");
        let pair = |r: &HandoffRequest| r.source_session == source && r.target_session == target;
        let (accepted, open) = self
            .read_book(|d| {
                d.account(account).map_or((false, Vec::new()), |b| {
                    let accepted = b
                        .requests
                        .values()
                        .any(|r| pair(&r.request) && matches!(r.state, Outgoing::Accepted { .. }));
                    (accepted, open_for(&b.requests, pair))
                })
            })
            .unwrap_or_default();
        if !open.is_empty() {
            self.commit_book(|d| {
                let book = d.account_mut(account);
                for (id, _) in &open {
                    if let Some(r) = book.requests.get_mut(id) {
                        r.state = Outgoing::Cancelled;
                    }
                }
            })?;
            return Ok(CancelOutcome::Cancelled);
        }
        if accepted {
            if let Some(row) =
                self.store
                    .get::<SessionRecord>(schema::SESSIONS, &auth.account_id, target)?
            {
                return Ok(CancelOutcome::Accepted(Box::new(self.session(row))));
            }
        }
        let known = self.view(auth, source).is_some()
            || self
                .store
                .get::<SessionRecord>(schema::SESSIONS, &auth.account_id, source)?
                .is_some();
        if known {
            Ok(CancelOutcome::NothingPending)
        } else {
            Err(SessionError::UnknownSession)
        }
    }

    /// The source host learns that a target cancelled one of its requests.
    pub fn note_cancel(
        &self,
        account: &AccountId,
        me: &str,
        cancel: &Cancel,
    ) -> Result<(Projected, Vec<Effect>), SessionError> {
        let request = &cancel.request;
        if request.source_host != me {
            return Ok((Projected::Unchanged, Vec::new()));
        }
        let id = request.id();
        let _guard = self.mutation.lock().expect("session mutation poisoned");
        let (decision, epoch) = self
            .read_book(|d| {
                let b = d.account(account.as_str());
                (
                    b.and_then(|b| b.decisions.get(&id).cloned()),
                    b.map_or(0, |b| b.epoch(&request.source_session)),
                )
            })
            .unwrap_or_default();
        let Some(decision) = decision else {
            let refusal = Decision {
                release: Release {
                    request: id.clone(),
                    source_host: request.source_host.clone(),
                    source_session: request.source_session.clone(),
                    target_host: request.target_host.clone(),
                    target_session: request.target_session.clone(),
                    epoch,
                    outcome: ReleaseOutcome::Refused {
                        reason: Refusal::Cancelled,
                    },
                },
                accepted: false,
                returned: None,
            };
            self.commit_book(|d| {
                d.account_mut(account.as_str())
                    .decisions
                    .insert(id.clone(), refusal);
            })?;
            return Ok((Projected::Applied, Vec::new()));
        };
        match (
            &decision.release.outcome,
            decision.returned,
            decision.accepted,
        ) {
            (_, Some(Returned::Stranded), _) => Ok((stranded(&request.source_session), Vec::new())),
            (ReleaseOutcome::Released { carried }, None, false) => {
                self.return_release(account, &id, &decision.release, carried.clone())
            }
            _ => Ok((Projected::Unchanged, Vec::new())),
        }
    }

    /// Put a cancelled release back into its source session, when that session is still
    /// empty at the release epoch. Callers hold the mutation guard.
    fn return_release(
        &self,
        account: &AccountId,
        id: &str,
        release: &Release,
        mut carried: super::book::Carried,
    ) -> Result<(Projected, Vec<Effect>), SessionError> {
        let source = &release.source_session;
        let epoch = self
            .read_book(|d| d.account(account.as_str()).map_or(0, |b| b.epoch(source)))
            .unwrap_or_default();
        let row = self
            .store
            .get::<SessionRecord>(schema::SESSIONS, account, source)?
            .filter(|r| r.queue.is_empty() && r.output_ref.is_none() && epoch == release.epoch);
        let Some(row) = row else {
            self.commit_book(|d| {
                if let Some(decision) = d.account_mut(account.as_str()).decisions.get_mut(id) {
                    decision.returned = Some(Returned::Stranded);
                }
            })?;
            return Ok((stranded(source), Vec::new()));
        };
        // The host device was told to stop when the playback left; it comes back paused.
        if carried.transport == Transport::Playing {
            carried.transport = Transport::Paused;
        }
        let intent = Intent {
            account: account.as_str().to_string(),
            session: source.clone(),
            from_revision: row.revision,
            action: IntentAction::Carry { carried },
        };
        let restored = self.run_intent(intent, |d| {
            let book = d.account_mut(account.as_str());
            *book.epochs.entry(source.clone()).or_default() += 1;
            if let Some(decision) = book.decisions.get_mut(id) {
                decision.returned = Some(Returned::Restored);
            }
        })?;
        let effects = restored
            .map(|s| vec![Effect::Changed(account.clone(), s)])
            .unwrap_or_default();
        Ok((Projected::Applied, effects))
    }

    /// Membership says which cores are removed from the account. Mark their views and
    /// refuse this core's waiting takeovers from them. Idempotent; called after every
    /// membership change and at start.
    pub fn settle_removed(
        &self,
        account: &AccountId,
        removed: &BTreeSet<String>,
    ) -> Result<Vec<Effect>, SessionError> {
        let _guard = self.mutation.lock().expect("session mutation poisoned");
        let stale = self
            .read_book(|d| {
                d.account(account.as_str())
                    .map_or(!removed.is_empty(), |b| {
                        b.removed_hosts != *removed
                            || b.views
                                .values()
                                .any(|v| v.host_removed != removed.contains(&v.summary.host))
                            || !open_for(&b.requests, |r| removed.contains(&r.source_host))
                                .is_empty()
                    })
            })
            .unwrap_or_default();
        if !stale {
            return Ok(Vec::new());
        }
        let flipped = self.commit_book(|d| {
            let book = d.account_mut(account.as_str());
            book.removed_hosts = removed.clone();
            for (id, _) in open_for(&book.requests, |r| removed.contains(&r.source_host)) {
                if let Some(r) = book.requests.get_mut(&id) {
                    r.state = Outgoing::Refused {
                        reason: Refusal::HostRemoved,
                    };
                }
            }
            let mut flipped: Vec<View> = Vec::new();
            for view in book.views.values_mut() {
                let gone = removed.contains(&view.summary.host);
                if view.host_removed != gone {
                    view.host_removed = gone;
                    view.revision += 1;
                    flipped.push(view.clone());
                }
            }
            flipped
        })?;
        Ok(flipped
            .unwrap_or_default()
            .iter()
            .map(|view| Effect::Changed(account.clone(), super::federated::view_session(view)))
            .collect())
    }

    /// A new session hosted by the caller's device, seeded with a copy of the view's
    /// queue, cursor and position. It gives up this core's waiting takeovers of that view,
    /// so the old host's later release cannot put the same music in a second place.
    pub fn continue_from(
        &self,
        auth: &AuthContext,
        view_id: &str,
        name: Option<&str>,
    ) -> Result<Session, SessionError> {
        let host = device_id(auth)?.to_string();
        let account = auth.account_id.as_str();
        let _guard = self.mutation.lock().expect("session mutation poisoned");
        let Some(view) = self
            .read_book(|d| {
                d.account(account)
                    .and_then(|b| b.views.get(view_id).cloned())
            })
            .flatten()
        else {
            return Err(SessionError::UnknownSession);
        };
        self.commit_book(|d| {
            let book = d.account_mut(account);
            for (id, _) in open_for(&book.requests, |r| r.source_session == view_id) {
                if let Some(r) = book.requests.get_mut(&id) {
                    r.state = Outgoing::Cancelled;
                }
            }
        })?;
        let summary = &view.summary;
        let carried = super::book::Carried {
            repeat: summary.repeat,
            shuffle: summary.shuffle,
            queue_order: (0..summary.queue.len() as u32).collect(),
            queue: summary.queue.clone(),
            cursor: summary.cursor,
            position_ms: summary.position_ms,
            duration_ms: None,
            transport: Transport::Paused,
            sleep_timer: None,
        };
        let record = seeded_record(
            &crate::ambient::ulid().to_string(),
            name.unwrap_or(&summary.name),
            &host,
            &carried,
            auth.principal_id(),
            self.timestamp(),
        );
        self.store
            .put_session_snapshot(&auth.account_id, &record.id, &record)?;
        Ok(self.session(record))
    }

    /// Queues that came back from a cancelled handoff into a session that had moved on.
    pub fn stranded_queues(&self, auth: &AuthContext) -> Vec<Stranded> {
        self.read_book(|d| {
            d.account(auth.account_id.as_str())
                .map(|b| {
                    b.decisions
                        .iter()
                        .filter(|(_, d)| d.returned == Some(Returned::Stranded))
                        .filter_map(|(id, d)| match &d.release.outcome {
                            ReleaseOutcome::Released { carried } => Some(Stranded {
                                id: id.clone(),
                                source_session: d.release.source_session.clone(),
                                carried: carried.clone(),
                            }),
                            ReleaseOutcome::Refused { .. } => None,
                        })
                        .collect()
                })
                .unwrap_or_default()
        })
        .unwrap_or_default()
    }

    /// Continue a stranded queue into a new session hosted by the caller's device. The
    /// settlement and the new session are one durable book write (an intent that start
    /// finishes), so the entry settles exactly once. A repeat with the same continue id
    /// returns that session; any other continue is refused.
    pub fn continue_stranded(
        &self,
        auth: &AuthContext,
        id: &str,
        continue_id: &str,
        name: Option<&str>,
    ) -> Result<StrandedContinue, SessionError> {
        let host = device_id(auth)?.to_string();
        let account = auth.account_id.as_str();
        let _guard = self.mutation.lock().expect("session mutation poisoned");
        let Some(decision) = self
            .read_book(|d| {
                d.account(account)
                    .and_then(|b| b.decisions.get(id).cloned())
            })
            .flatten()
        else {
            return Ok(StrandedContinue::Unknown);
        };
        let carried = match (&decision.returned, &decision.release.outcome) {
            (
                Some(Returned::Continued {
                    session,
                    continue_id: done,
                }),
                _,
            ) => {
                let existing = self
                    .store
                    .get::<SessionRecord>(schema::SESSIONS, &auth.account_id, session)?
                    .map(|r| self.session(r));
                return Ok(if done == continue_id {
                    existing.map_or(StrandedContinue::Unknown, |s| {
                        StrandedContinue::Created(Box::new(s))
                    })
                } else {
                    StrandedContinue::AlreadyContinued(session.clone())
                });
            }
            (Some(Returned::Stranded), ReleaseOutcome::Released { carried }) => carried.clone(),
            _ => return Ok(StrandedContinue::Unknown),
        };
        let mut carried = carried;
        if carried.transport == Transport::Playing {
            carried.transport = Transport::Paused;
        }
        // A timer set for music that stopped long ago would stop the new session at once.
        carried.sleep_timer = None;
        let session = crate::ambient::ulid().to_string();
        let intent = Intent {
            account: account.to_string(),
            session: session.clone(),
            from_revision: 0,
            action: IntentAction::Create {
                name: name.unwrap_or("Continued").to_string(),
                host_device: host,
                carried,
            },
        };
        let created = self.run_intent(intent, |d| {
            if let Some(decision) = d.account_mut(account).decisions.get_mut(id) {
                decision.returned = Some(Returned::Continued {
                    session: session.clone(),
                    continue_id: continue_id.to_string(),
                });
            }
        })?;
        Ok(created.map_or(StrandedContinue::Unknown, |s| {
            StrandedContinue::Created(Box::new(s))
        }))
    }

    /// A sync hello from `node` completed; it counts as reachable until `until`.
    pub fn note_contact(&self, node: &str, until: Instant) {
        self.contacts
            .write()
            .expect("session contacts poisoned")
            .insert(node.to_string(), until);
    }

    /// Every view, with how this core sees its host. Empty without federation.
    pub fn peer_sessions(&self, auth: &AuthContext) -> Vec<PeerSession> {
        if self.node().is_none() {
            return Vec::new();
        }
        let now = crate::ambient::instant();
        let contacts = self
            .contacts
            .read()
            .expect("session contacts poisoned")
            .clone();
        self.read_book(|d| {
            d.account(auth.account_id.as_str())
                .map(|b| {
                    b.views
                        .values()
                        .map(|view| {
                            let host = view.summary.host.clone();
                            let state = if view.host_removed {
                                PeerHost::Removed
                            } else if contacts.get(&host).is_some_and(|until| *until > now) {
                                PeerHost::Reachable
                            } else {
                                PeerHost::Unreachable
                            };
                            PeerSession {
                                session: super::federated::view_session(view),
                                host,
                                state,
                            }
                        })
                        .collect()
                })
                .unwrap_or_default()
        })
        .unwrap_or_default()
    }
}

/// A new session record hosted by `host`, filled with `carried`.
pub(super) fn seeded_record(
    id: &str,
    name: &str,
    host: &str,
    carried: &super::book::Carried,
    by: &str,
    at: String,
) -> SessionRecord {
    let cued = carried.cursor.is_some_and(|c| c < carried.queue.len());
    SessionRecord {
        sleep_timer: carried.sleep_timer.clone(),
        fading: false,
        pending_restore: None,
        stream_digest: None,
        retire_command_id: None,
        repeat: carried.repeat,
        shuffle: carried.shuffle,
        queue_order: carried.queue_order.clone(),
        id: id.to_string(),
        account_id: String::new(),
        name: name.to_string(),
        host_device_id: host.to_string(),
        transport: if cued {
            carried.transport
        } else {
            Transport::Stopped
        },
        position_ms: if cued { carried.position_ms } else { 0 },
        duration_ms: carried.duration_ms.filter(|_| cued),
        volume: 100,
        cursor: carried.cursor.filter(|_| cued),
        output_ref: None,
        queue: carried.queue.clone(),
        revision: 1,
        updated_by: by.to_string(),
        updated_at: at,
    }
}

fn stranded(source: &str) -> Projected {
    Projected::Conflict(format!(
        "playback released from session {} came back from a cancelled handoff, but that \
         session moved on; it stays in the session book",
        source
    ))
}

#[cfg(test)]
#[path = "settle_tests.rs"]
mod tests;
