//! RPC paths for sessions that a peer core hosts (D61–D63).
//!
//! A peer session is a read-only view. This core never applies a command to it, never
//! retires it and never drives its output. A console command against it is refused with
//! `Unreachable`; a handoff from it becomes a durable request to its host.

use super::*;
use crate::sessions::remote::RemoteHandoff;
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
pub(super) fn unknown_or_not_host(state: &AppState, auth: &AuthContext, id: &str) -> RpcResponse {
    RpcResponse::SessionCommandRun(match state.sessions.view(auth, id) {
        Some(_) => SessionCommandOutcome::NotHost,
        None => SessionCommandOutcome::UnknownSession,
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
