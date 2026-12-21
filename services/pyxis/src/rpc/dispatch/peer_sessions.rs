//! RPC paths for sessions that a peer core hosts (D61–D63).
//!
//! A peer session is a read-only view. This core never applies a command to it, never
//! retires it and never drives its output. A console command against it is refused with
//! `Unreachable`; a handoff from it becomes a durable request to its host.

use super::*;
use crate::rpc::contract::{
    RpcContinuedRef, RpcPeerHost, RpcPeerSession, RpcStrandedQueue, SessionContinueOutcome,
    SessionHandoffCancelOutcome, SessionPeersListOutcome, SessionStrandedContinueOutcome,
    SessionStrandedListOutcome,
};
use crate::sessions::remote::RemoteHandoff;
use crate::sessions::settle::{CancelOutcome, PeerHost, StrandedContinue};
use crate::sessions::{book::Refusal, Effect, SessionEvents};

/// `session.state.get` for a session that is not hosted here.
pub(super) fn state_of_view(state: &AppState, auth: &AuthContext, id: &str) -> RpcResponse {
    RpcResponse::SessionStateGet(match state.sessions.view(auth, id) {
        Some(view) => SessionStateOutcome::Ready(Box::new(rpc_session(view))),
        None => SessionStateOutcome::Unknown,
    })
}

/// `session.command.send` against a peer view: refused explicitly, never applied here.
pub(super) fn refuse_view_command(
    state: &AppState,
    auth: &AuthContext,
    id: &str,
) -> Option<RpcResponse> {
    state
        .sessions
        .view(auth, id)
        .map(|_| RpcResponse::SessionCommandSend(SessionCommandSendOutcome::Unreachable))
}

/// `session.command.run` for a session this core does not host.
/// `session.command.run` for a session this core does not host. A device that queued
/// commands for a session another core hosts (a client rebound to this core) keeps them
/// queued while that core is a member; only its durable removal rejects them (D69).
pub(super) fn unknown_or_not_host(state: &AppState, auth: &AuthContext, id: &str) -> RpcResponse {
    let peer = state
        .sessions
        .peer_sessions(auth)
        .into_iter()
        .find(|peer| peer.session.id == id);
    RpcResponse::SessionCommandRun(match peer {
        None => SessionCommandOutcome::UnknownSession,
        Some(peer) if peer.state == PeerHost::Removed => {
            SessionCommandOutcome::Rejected(RpcFailure::permanent(
                "session.hostRemoved",
                "the core that hosts this session was removed from the account; continue from it with session.continue",
            ))
        }
        Some(peer) => SessionCommandOutcome::Unavailable(RpcFailure::retryable(
            "session.hostedElsewhere",
            format!(
                "core {} hosts this session; the command applies only there",
                peer.host
            ),
        )),
    })
}

/// `session.handoff` when either side is a peer view. `None`: both sides are local.
pub(super) fn handoff(
    state: &AppState,
    auth: &AuthContext,
    request: &crate::rpc::contract::SessionHandoffRequest,
) -> Option<RpcResponse> {
    let local = |id: &str| matches!(state.sessions.get(auth, id), Ok(Some(_)));
    let (source, target) = (&request.session_id, &request.target_session_id);
    if local(source) && state.sessions.view(auth, target).is_some() {
        return Some(RpcResponse::SessionHandoff(
            SessionHandoffOutcome::Unavailable(RpcFailure::permanent(
                "session.targetOnPeer",
                "the target session is hosted by another core; ask for the handoff there",
            )),
        ));
    }
    if local(source) || state.sessions.view(auth, source).is_none() {
        return None;
    }
    if source == target {
        return Some(RpcResponse::SessionHandoff(
            SessionHandoffOutcome::SameSession,
        ));
    }
    let outcome = match state.sessions.request_handoff(auth, source, target) {
        Ok((outcome, effects)) => {
            let events = RealtimeSessionEvents(state.clone());
            effects.into_iter().for_each(|effect| events.apply(effect));
            match outcome {
                RemoteHandoff::Pending => SessionHandoffOutcome::Pending,
                RemoteHandoff::Ready(target) => {
                    SessionHandoffOutcome::Ready(Box::new(rpc_session(*target)))
                }
                RemoteHandoff::Refused(Refusal::Superseded) => SessionHandoffOutcome::Superseded,
                RemoteHandoff::Refused(Refusal::SourceUnreachable) => {
                    SessionHandoffOutcome::SourceUnreachable
                }
                RemoteHandoff::Refused(Refusal::OutputUnsupported)
                | RemoteHandoff::OutputUnsupported => SessionHandoffOutcome::OutputUnsupported,
                RemoteHandoff::Refused(Refusal::UnknownSession | Refusal::Retired) => {
                    SessionHandoffOutcome::UnknownSession
                }
                RemoteHandoff::Refused(Refusal::HostRemoved) => SessionHandoffOutcome::HostRemoved,
                RemoteHandoff::Refused(Refusal::Cancelled) => {
                    SessionHandoffOutcome::Unavailable(RpcFailure::permanent(
                        "session.handoffCancelled",
                        "this request was cancelled; ask again to make a new one",
                    ))
                }
                RemoteHandoff::TargetBusy => SessionHandoffOutcome::TargetBusy,
                RemoteHandoff::TargetUnreachable => SessionHandoffOutcome::TargetUnreachable,
                RemoteHandoff::UnknownTarget => SessionHandoffOutcome::UnknownTarget,
            }
        }
        Err(SessionError::UnknownSession) => SessionHandoffOutcome::UnknownSession,
        Err(error) => SessionHandoffOutcome::Unavailable(session_failure(error)),
    };
    Some(RpcResponse::SessionHandoff(outcome))
}

/// Federated session effects, published after the store commit.
pub struct RealtimeSessionEvents(pub AppState);

impl SessionEvents for RealtimeSessionEvents {
    fn apply(&self, effect: Effect) {
        let state = &self.0;
        match effect {
            Effect::Changed(account, session) => state.realtime.publish(
                &account,
                RpcRealtimeTopic::Sessions,
                RpcRealtimeState::SessionState(rpc_session(session)),
            ),
            Effect::Retired(account, id) => {
                super::super::retirement::publish_retired(state, &account, &id)
            }
            // The released queue must stop where it was playing. The host may not
            // subscribe to anything, so tell it directly, as a local handoff does.
            Effect::StopHost(_, session) => {
                state.realtime.deliver(
                    &session.host_device_id,
                    directive(
                        &session.id,
                        RpcSessionCommand::Stop(Default::default()),
                        "federation",
                        None,
                        None,
                    ),
                );
            }
        }
    }
}

/// `session.handoff.cancel`: give up this core's waiting takeover.
pub(super) fn cancel(
    state: &AppState,
    auth: Option<AuthContext>,
    request: &crate::rpc::contract::SessionHandoffRequest,
) -> RpcResponse {
    let Some(auth) = auth else {
        return auth_required();
    };
    let outcome =
        match state
            .sessions
            .cancel_handoff(&auth, &request.session_id, &request.target_session_id)
        {
            Ok(CancelOutcome::Cancelled) => SessionHandoffCancelOutcome::Cancelled,
            Ok(CancelOutcome::Accepted(target)) => {
                SessionHandoffCancelOutcome::Accepted(Box::new(rpc_session(*target)))
            }
            Ok(CancelOutcome::NothingPending) => SessionHandoffCancelOutcome::NothingPending,
            Err(SessionError::UnknownSession) => SessionHandoffCancelOutcome::UnknownSession,
            Err(error) => SessionHandoffCancelOutcome::Unavailable(session_failure(error)),
        };
    RpcResponse::SessionHandoffCancel(outcome)
}

/// `session.continue`: a new local session seeded from a view (never a takeover).
pub(super) fn continue_from(
    state: &AppState,
    auth: Option<AuthContext>,
    request: &crate::rpc::contract::SessionContinueRequest,
) -> RpcResponse {
    let Some(auth) = auth else {
        return auth_required();
    };
    let outcome =
        match state
            .sessions
            .continue_from(&auth, &request.session_id, request.name.as_deref())
        {
            Ok(session) => {
                let session = rpc_session(session);
                publish_session(state, &auth, &session);
                SessionContinueOutcome::Ready(Box::new(session))
            }
            Err(SessionError::UnknownSession) => SessionContinueOutcome::UnknownSession,
            Err(SessionError::NotDevice) => SessionContinueOutcome::NotDevice,
            Err(error) => SessionContinueOutcome::Unavailable(session_failure(error)),
        };
    RpcResponse::SessionContinue(outcome)
}

/// `session.peers.list`: every view, with how this core sees its host.
pub(super) fn peers(state: &AppState, auth: Option<AuthContext>) -> RpcResponse {
    let Some(auth) = auth else {
        return auth_required();
    };
    let peers = state
        .sessions
        .peer_sessions(&auth)
        .into_iter()
        .map(|peer| RpcPeerSession {
            session: rpc_session(peer.session),
            host_core: peer.host,
            host: match peer.state {
                PeerHost::Reachable => RpcPeerHost::Reachable,
                PeerHost::Unreachable => RpcPeerHost::Unreachable,
                PeerHost::Removed => RpcPeerHost::Removed,
            },
        })
        .collect();
    RpcResponse::SessionPeersList(SessionPeersListOutcome::Ready(peers))
}

/// `session.stranded.list`: queues a cancelled handoff returned into a session that had
/// moved on. They are held here until a person continues them.
pub(super) fn stranded(state: &AppState, auth: Option<AuthContext>) -> RpcResponse {
    let Some(auth) = auth else {
        return auth_required();
    };
    let queues = state
        .sessions
        .stranded_queues(&auth)
        .into_iter()
        .map(|s| RpcStrandedQueue {
            id: s.id,
            source_session_id: s.source_session,
            cursor: s.carried.cursor.and_then(|c| u32::try_from(c).ok()),
            position_ms: u32::try_from(s.carried.position_ms).unwrap_or(u32::MAX),
            queue: s.carried.queue,
        })
        .collect();
    RpcResponse::SessionStrandedList(SessionStrandedListOutcome::Ready(queues))
}

/// `session.stranded.continue`: the held queue becomes a new session here, once.
pub(super) fn continue_stranded(
    state: &AppState,
    auth: Option<AuthContext>,
    request: &crate::rpc::contract::SessionStrandedContinueRequest,
) -> RpcResponse {
    let Some(auth) = auth else {
        return auth_required();
    };
    let id = &request.continue_id;
    if id.is_empty() || id.chars().count() > 128 {
        return RpcResponse::SessionStrandedContinue(SessionStrandedContinueOutcome::Invalid(
            RpcFailure::permanent(
                "session.invalidContinueId",
                "continueId must contain 1 to 128 characters",
            ),
        ));
    }
    let outcome = match state.sessions.continue_stranded(
        &auth,
        &request.stranded_id,
        id,
        request.name.as_deref(),
    ) {
        Ok(StrandedContinue::Created(session)) => {
            let session = rpc_session(*session);
            publish_session(state, &auth, &session);
            SessionStrandedContinueOutcome::Ready(Box::new(session))
        }
        Ok(StrandedContinue::AlreadyContinued(session_id)) => {
            SessionStrandedContinueOutcome::AlreadyContinued(RpcContinuedRef { session_id })
        }
        Ok(StrandedContinue::Unknown) => SessionStrandedContinueOutcome::UnknownStranded,
        Err(SessionError::NotDevice) => SessionStrandedContinueOutcome::NotDevice,
        Err(error) => SessionStrandedContinueOutcome::Unavailable(session_failure(error)),
    };
    RpcResponse::SessionStrandedContinue(outcome)
}
