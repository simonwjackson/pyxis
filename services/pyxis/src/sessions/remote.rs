//! Handoff across cores (D62–D64): the target asks, the source host releases durably
//! with a raised epoch, and the target accepts idempotently.
//!
//! 1. Target core T: `request_handoff` writes a request into the book. Its id is derived
//!    from its content, so a repeated call is the same request. The request names the
//!    source epoch T saw.
//! 2. Source host S: `decide_request` runs once per request id. At the named epoch, with
//!    the host device connected (so it can be told to stop), it writes the release
//!    (carried playback, epoch + 1) and an intent to empty the session in one durable
//!    book write, then empties the session. Otherwise it writes a refusal.
//! 3. T: `settle_release` accepts a release that names it: one durable book write with an
//!    intent to fill the target session, then the ProseQL write.
//!
//! No step trusts a timeout or a missing answer. While S has not decided, T reports
//! `Pending`; a request to an unreachable host waits for its durable release (partition
//! limit A). Two targets that ask for one epoch get one release; the other gets an
//! explicit refusal, because the release raised the epoch.

use super::book::{
    Accept, Decision, HandoffRequest, Intent, IntentAction, Outgoing, Refusal, Release,
    ReleaseOutcome, Request,
};
use super::federated::{carried, Effect, Projected};
use super::{Session, SessionError, SessionRecord, Sessions};
use crate::accounts::AuthContext;
use crate::db::schema;
use crate::db::store::AccountId;

/// Where a cross-core handoff stands for the caller on the target core.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteHandoff {
    /// The request is durable here; the source host has not answered.
    Pending,
    /// The target holds the playback.
    Ready(Box<Session>),
    Refused(Refusal),
    TargetBusy,
    TargetUnreachable,
    UnknownTarget,
    OutputUnsupported,
}

impl Sessions {
    /// Ask the host of the peer session `source` to release its playback to the local
    /// session `target`. Idempotent: a repeated call reports the same request.
    pub fn request_handoff(
        &self,
        auth: &AuthContext,
        source: &str,
        target: &str,
    ) -> Result<(RemoteHandoff, Vec<Effect>), SessionError> {
        let me = self.node().ok_or(SessionError::UnknownSession)?.to_string();
        let account = auth.account_id.as_str();
        let _guard = self.mutation.lock().expect("session mutation poisoned");
        let Some(view) = self
            .read_book(|d| {
                d.account(account)
                    .and_then(|b| b.views.get(source).cloned())
            })
            .flatten()
        else {
            return Err(SessionError::UnknownSession);
        };
        let Some(record) =
            self.store
                .get::<SessionRecord>(schema::SESSIONS, &auth.account_id, target)?
        else {
            return Ok((RemoteHandoff::UnknownTarget, Vec::new()));
        };
        if view.summary.output.is_some() || record.output_ref.is_some() {
            return Ok((RemoteHandoff::OutputUnsupported, Vec::new()));
        }
        // A removed host can never release durably again (its later records are evidence
        // only), so a takeover from it is refused at once (D69).
        if view.host_removed {
            return Ok((RemoteHandoff::Refused(Refusal::HostRemoved), Vec::new()));
        }
        let ours =
            |r: &Request| r.request.source_session == source && r.request.target_session == target;
        let open = self
            .read_book(|d| {
                d.account(account).and_then(|b| {
                    b.requests
                        .values()
                        .filter(|r| {
                            ours(r)
                                && !matches!(
                                    r.state,
                                    Outgoing::Reported { .. } | Outgoing::Cancelled
                                )
                        })
                        .max_by_key(|r| (r.request.epoch, r.request.attempt))
                        .cloned()
                })
            })
            .flatten();
        if let Some(open) = open {
            return self.report(&auth.account_id, open);
        }
        if !self.device_is_reachable(&record.host_device_id) {
            return Ok((RemoteHandoff::TargetUnreachable, Vec::new()));
        }
        if !record.queue.is_empty() {
            return Ok((RemoteHandoff::TargetBusy, Vec::new()));
        }
        let attempt = self
            .read_book(|d| {
                d.account(account).map(|b| {
                    b.requests
                        .values()
                        .filter(|r| ours(r) && r.request.epoch == view.summary.epoch)
                        .map(|r| r.request.attempt + 1)
                        .max()
                        .unwrap_or_default()
                })
            })
            .flatten()
            .unwrap_or_default();
        let request = HandoffRequest {
            source_host: view.summary.host.clone(),
            source_session: source.to_string(),
            epoch: view.summary.epoch,
            target_host: me,
            target_session: target.to_string(),
            attempt,
        };
        self.commit_book(|d| {
            d.account_mut(account).requests.insert(
                request.id(),
                Request {
                    request: request.clone(),
                    state: Outgoing::Pending,
                },
            );
        })?;
        Ok((RemoteHandoff::Pending, Vec::new()))
    }

    /// Report an existing request. A released but unaccepted one is accepted now if the
    /// target became idle; a refusal is reported once.
    fn report(
        &self,
        account: &AccountId,
        open: Request,
    ) -> Result<(RemoteHandoff, Vec<Effect>), SessionError> {
        let id = open.request.id();
        match open.state {
            Outgoing::Pending => Ok((RemoteHandoff::Pending, Vec::new())),
            Outgoing::Cancelled => Ok((RemoteHandoff::Refused(Refusal::Cancelled), Vec::new())),
            Outgoing::Accepted { .. } => {
                let target = self
                    .store
                    .get::<SessionRecord>(schema::SESSIONS, account, &open.request.target_session)?
                    .map(|r| self.session(r));
                Ok(match target {
                    Some(target) => (RemoteHandoff::Ready(Box::new(target)), Vec::new()),
                    None => (RemoteHandoff::UnknownTarget, Vec::new()),
                })
            }
            Outgoing::Released { epoch, carried } => {
                match self.accept(account, &open.request, epoch, carried)? {
                    Some(target) => Ok((
                        RemoteHandoff::Ready(Box::new(target.clone())),
                        vec![Effect::Changed(account.clone(), target)],
                    )),
                    None => Ok((RemoteHandoff::TargetBusy, Vec::new())),
                }
            }
            Outgoing::Refused { reason } | Outgoing::Reported { reason } => {
                self.commit_book(|d| {
                    if let Some(r) = d.account_mut(account.as_str()).requests.get_mut(&id) {
                        r.state = Outgoing::Reported { reason };
                    }
                })?;
                Ok((RemoteHandoff::Refused(reason), Vec::new()))
            }
        }
    }

    /// The source host decides on one request for a session it hosts, once per id.
    pub fn decide_request(
        &self,
        account: &AccountId,
        me: &str,
        request: &HandoffRequest,
    ) -> Result<(Projected, Vec<Effect>), SessionError> {
        if request.source_host != me {
            return Ok((Projected::Unchanged, Vec::new()));
        }
        let id = request.id();
        let _guard = self.mutation.lock().expect("session mutation poisoned");
        let book = self
            .read_book(|d| {
                let b = d.account(account.as_str());
                (
                    b.is_some_and(|b| b.decisions.contains_key(&id)),
                    b.map_or(0, |b| b.epoch(&request.source_session)),
                    b.is_some_and(|b| b.retired.contains_key(&request.source_session)),
                    b.is_some_and(|b| b.removed_hosts.contains(&request.target_host)),
                )
            })
            .ok_or_else(|| SessionError::Book("federation never started here".into()))?;
        let (decided, epoch, retired, target_removed) = book;
        if decided {
            return Ok((Projected::Unchanged, Vec::new()));
        }
        let record =
            self.store
                .get::<SessionRecord>(schema::SESSIONS, account, &request.source_session)?;
        let refusal = match &record {
            None if retired => Some(Refusal::Retired),
            None => Some(Refusal::UnknownSession),
            Some(_) if target_removed => Some(Refusal::HostRemoved),
            Some(r) if r.output_ref.is_some() => Some(Refusal::OutputUnsupported),
            Some(_) if epoch != request.epoch => Some(Refusal::Superseded),
            Some(r) if !self.device_is_reachable(&r.host_device_id) => {
                Some(Refusal::SourceUnreachable)
            }
            Some(_) => None,
        };
        let release = |epoch, outcome| Release {
            request: id.clone(),
            source_host: request.source_host.clone(),
            source_session: request.source_session.clone(),
            target_host: request.target_host.clone(),
            target_session: request.target_session.clone(),
            epoch,
            outcome,
        };
        let record = match (refusal, record) {
            (None, Some(record)) => record,
            (refusal, _) => {
                let reason = refusal.unwrap_or(Refusal::UnknownSession);
                let decision = Decision {
                    release: release(epoch, ReleaseOutcome::Refused { reason }),
                    accepted: false,
                    returned: None,
                };
                self.commit_book(|d| {
                    d.account_mut(account.as_str())
                        .decisions
                        .insert(id.clone(), decision);
                })?;
                return Ok((Projected::Applied, Vec::new()));
            }
        };
        let decision = Decision {
            release: release(
                epoch + 1,
                ReleaseOutcome::Released {
                    carried: carried(&record),
                },
            ),
            accepted: false,
            returned: None,
        };
        let intent = Intent {
            account: account.as_str().to_string(),
            session: request.source_session.clone(),
            from_revision: record.revision,
            action: IntentAction::Idle,
        };
        let source = self.run_intent(intent, |d| {
            let b = d.account_mut(account.as_str());
            b.epochs.insert(request.source_session.clone(), epoch + 1);
            b.decisions.insert(id.clone(), decision);
        })?;
        let effects = source
            .map(|s| {
                vec![
                    Effect::StopHost(account.clone(), s.clone()),
                    Effect::Changed(account.clone(), s),
                ]
            })
            .unwrap_or_default();
        Ok((Projected::Applied, effects))
    }

    /// The target learns the source host's answer to one of its requests. Idempotent.
    pub fn settle_release(
        &self,
        account: &AccountId,
        me: &str,
        release: &Release,
    ) -> Result<(Projected, Vec<Effect>), SessionError> {
        if release.target_host != me {
            return Ok((Projected::Unchanged, Vec::new()));
        }
        let _guard = self.mutation.lock().expect("session mutation poisoned");
        let Some(open) = self
            .read_book(|d| {
                d.account(account.as_str())
                    .and_then(|b| b.requests.get(&release.request).cloned())
            })
            .flatten()
        else {
            return Ok((Projected::Unchanged, Vec::new()));
        };
        match (&open.state, &release.outcome) {
            (Outgoing::Pending, ReleaseOutcome::Refused { reason }) => {
                let reason = *reason;
                self.commit_book(|d| {
                    if let Some(r) = d.account_mut(account.as_str()).requests.get_mut(&release.request) {
                        r.state = Outgoing::Refused { reason };
                    }
                })?;
                Ok((Projected::Applied, Vec::new()))
            }
            (Outgoing::Pending | Outgoing::Released { .. }, ReleaseOutcome::Released { carried }) => {
                match self.accept(account, &open.request, release.epoch, carried.clone())? {
                    Some(target) => Ok((
                        Projected::Applied,
                        vec![Effect::Changed(account.clone(), target)],
                    )),
                    None => Ok((
                        Projected::Conflict(format!(
                            "playback released to session {} waits: that session is busy or gone; retry the handoff once it is idle",
                            open.request.target_session
                        )),
                        Vec::new(),
                    )),
                }
            }
            _ => Ok((Projected::Unchanged, Vec::new())),
        }
    }

    /// Fill the target with released playback when it is idle, else keep the release
    /// waiting in the book. Callers hold the mutation guard.
    fn accept(
        &self,
        account: &AccountId,
        request: &HandoffRequest,
        epoch: u64,
        carried: super::book::Carried,
    ) -> Result<Option<Session>, SessionError> {
        let id = request.id();
        let target =
            self.store
                .get::<SessionRecord>(schema::SESSIONS, account, &request.target_session)?;
        let Some(target) = target.filter(|t| t.queue.is_empty() && t.output_ref.is_none()) else {
            self.commit_book(|d| {
                if let Some(r) = d.account_mut(account.as_str()).requests.get_mut(&id) {
                    r.state = Outgoing::Released { epoch, carried };
                }
            })?;
            return Ok(None);
        };
        let intent = Intent {
            account: account.as_str().to_string(),
            session: request.target_session.clone(),
            from_revision: target.revision,
            action: IntentAction::Carry { carried },
        };
        self.run_intent(intent, |d| {
            if let Some(r) = d.account_mut(account.as_str()).requests.get_mut(&id) {
                r.state = Outgoing::Accepted { epoch };
            }
        })
    }

    /// The source host learns that its release was accepted. Readiness only.
    pub fn note_accept(
        &self,
        account: &AccountId,
        accept: &Accept,
    ) -> Result<Projected, SessionError> {
        let open = self
            .read_book(|d| {
                d.account(account.as_str())
                    .and_then(|b| b.decisions.get(&accept.request))
                    .is_some_and(|decision| {
                        !decision.accepted && decision.release.target_host == accept.target_host
                    })
            })
            .unwrap_or_default();
        if !open {
            return Ok(Projected::Unchanged);
        }
        self.commit_book(|d| {
            if let Some(decision) = d
                .account_mut(account.as_str())
                .decisions
                .get_mut(&accept.request)
            {
                decision.accepted = true;
            }
        })?;
        Ok(Projected::Applied)
    }
}

#[cfg(test)]
#[path = "remote_tests.rs"]
mod tests;
