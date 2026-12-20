//! Session operations on this core and the wire shapes of sessions and their directives.

use super::*;
use crate::rpc::contract::{
    SessionCommandRequest, SessionContinueRequest, SessionCreateRequest, SessionHandoffRequest,
    SessionIdRequest, SessionListRequest, SessionStrandedContinueRequest,
};

/// `session.create`.
pub(super) fn session_create(
    state: &AppState,
    auth: Option<AuthContext>,
    request: SessionCreateRequest,
) -> RpcResponse {
    let Some(auth) = auth else {
        return auth_required();
    };
    match state.sessions.create(&auth, &request.name) {
        Ok(session) => {
            let session = rpc_session(session);
            publish_session(state, &auth, &session);
            RpcResponse::SessionCreate(SessionCreateOutcome::Ready(Box::new(session)))
        }
        Err(SessionError::NotDevice) => RpcResponse::SessionCreate(SessionCreateOutcome::NotDevice),
        Err(error) => {
            RpcResponse::SessionCreate(SessionCreateOutcome::Unavailable(session_failure(error)))
        }
    }
}

/// `session.retire`.
pub(super) fn session_retire(
    state: &AppState,
    auth: Option<AuthContext>,
    request: SessionIdRequest,
) -> RpcResponse {
    let Some(auth) = auth else {
        return auth_required();
    };
    RpcResponse::SessionRetire(crate::rpc::retirement::retire(
        state,
        &auth,
        &request.session_id,
    ))
}

/// `session.list`.
pub(super) fn session_list(
    state: &AppState,
    auth: Option<AuthContext>,
    request: SessionListRequest,
) -> RpcResponse {
    let Some(auth) = auth else {
        return auth_required();
    };
    // Output reconciliation runs in the serialized background monitor. A generic
    // session read must never wait on physical-output I/O: device-hosted workers pull
    // this snapshot before pushing renderer-confirmed commands.
    match state
        .sessions
        .list_with_views(&auth, request.include_unreachable)
    {
        Ok(sessions) => RpcResponse::SessionList(SessionListOutcome::Ready(
            sessions.into_iter().map(rpc_session).collect(),
        )),
        Err(error) => {
            RpcResponse::SessionList(SessionListOutcome::Unavailable(session_failure(error)))
        }
    }
}

/// `session.state.get`.
pub(super) fn session_state_get(
    state: &AppState,
    auth: Option<AuthContext>,
    request: SessionIdRequest,
) -> RpcResponse {
    let Some(auth) = auth else {
        return auth_required();
    };
    refresh_output_session(state, &auth, &request.session_id);
    match state.sessions.get(&auth, &request.session_id) {
        Ok(Some(session)) => {
            RpcResponse::SessionStateGet(SessionStateOutcome::Ready(Box::new(rpc_session(session))))
        }
        Ok(None) => peer_sessions::state_of_view(state, &auth, &request.session_id),
        Err(error) => {
            RpcResponse::SessionStateGet(SessionStateOutcome::Unavailable(session_failure(error)))
        }
    }
}

/// `session.command.run`.
pub(super) fn session_command_run(
    state: &AppState,
    auth: Option<AuthContext>,
    request: SessionCommandRequest,
) -> RpcResponse {
    let Some(auth) = auth else {
        return auth_required();
    };
    let command_fingerprint =
        serde_json::to_string(&request.command).expect("session command serializes");
    let command = domain_command(request.command);
    let command_receipt = request
        .command_id
        .as_deref()
        .map(|id| (id, command_fingerprint.as_str()));
    match state
        .sessions
        .host_command(&auth, &request.session_id, command, command_receipt)
    {
        Ok((session, retired)) => {
            let session = rpc_session(session);
            if retired {
                crate::rpc::retirement::publish_retired(state, &auth.account_id, &session.id);
            } else {
                publish_session(state, &auth, &session);
            }
            RpcResponse::SessionCommandRun(SessionCommandOutcome::Applied(Box::new(session)))
        }
        Err(SessionError::UnknownSession) => {
            peer_sessions::unknown_or_not_host(state, &auth, &request.session_id)
        }
        Err(SessionError::NotHost) => {
            RpcResponse::SessionCommandRun(SessionCommandOutcome::NotHost)
        }
        Err(SessionError::NotDevice) => {
            RpcResponse::SessionCommandRun(SessionCommandOutcome::NotDevice)
        }
        Err(SessionError::CommandIdConflict) => {
            RpcResponse::SessionCommandRun(SessionCommandOutcome::Rejected(RpcFailure::permanent(
                "session.commandIdConflict",
                "commandId was already used for different command content",
            )))
        }
        Err(SessionError::InvalidCommandId) => {
            RpcResponse::SessionCommandRun(SessionCommandOutcome::Rejected(RpcFailure::permanent(
                "session.invalidCommandId",
                "commandId must contain 1 to 128 characters",
            )))
        }
        Err(SessionError::Queue(error)) => {
            RpcResponse::SessionCommandRun(SessionCommandOutcome::Rejected(RpcFailure::permanent(
                "session.invalidQueueCommand",
                error.to_string(),
            )))
        }
        Err(SessionError::Machine(error)) => {
            RpcResponse::SessionCommandRun(SessionCommandOutcome::Rejected(RpcFailure::permanent(
                "session.invalidTransportCommand",
                error.to_string(),
            )))
        }
        Err(error) => RpcResponse::SessionCommandRun(SessionCommandOutcome::Unavailable(
            session_failure(error),
        )),
    }
}

/// `session.command.send`.
pub(super) fn session_command_send(
    state: &AppState,
    auth: Option<AuthContext>,
    request: SessionCommandRequest,
) -> RpcResponse {
    let Some(auth) = auth else {
        return auth_required();
    };
    let session = match state.sessions.get(&auth, &request.session_id) {
        Ok(session) => session,
        Err(error) => {
            return RpcResponse::SessionCommandSend(SessionCommandSendOutcome::Unavailable(
                session_failure(error),
            ))
        }
    };
    if !console::is_console_issuable(&request.command) {
        return RpcResponse::SessionCommandSend(SessionCommandSendOutcome::HostOnly);
    }
    if session.is_none() {
        if let Some(refused) = peer_sessions::refuse_view_command(state, &auth, &request.session_id)
        {
            return refused;
        }
    }
    if let Some(output_session) = session.as_ref().filter(|session| session.output.is_some()) {
        return dispatch_output_command(state, &auth, &request, output_session);
    }
    // --- sleep timer (U44): core owns intent, host owns the eventual Stop ---
    if matches!(
        request.command,
        RpcSessionCommand::SleepSet(_) | RpcSessionCommand::SleepCancel(_)
    ) {
        if session.as_ref().is_some_and(|s| !s.reachable) {
            return RpcResponse::SessionCommandSend(SessionCommandSendOutcome::Unreachable);
        }
        let fingerprint =
            serde_json::to_string(&request.command).expect("session command serializes");
        let receipt = request
            .command_id
            .as_deref()
            .map(|id| (id, fingerprint.as_str()));
        return RpcResponse::SessionCommandSend(
            match state.sessions.set_device_sleep(
                &auth,
                &request.session_id,
                domain_command(request.command),
                receipt,
            ) {
                Ok(session) => {
                    publish_session(state, &auth, &rpc_session(session));
                    SessionCommandSendOutcome::Dispatched
                }
                Err(SessionError::UnknownSession) => SessionCommandSendOutcome::UnknownSession,
                Err(error) => SessionCommandSendOutcome::Unavailable(output_session_failure(error)),
            },
        );
    }
    match console::route(session.as_ref()) {
        console::Route::UnknownSession => {
            RpcResponse::SessionCommandSend(SessionCommandSendOutcome::UnknownSession)
        }
        console::Route::Unreachable => {
            RpcResponse::SessionCommandSend(SessionCommandSendOutcome::Unreachable)
        }
        console::Route::ToHost { device_id } => {
            let mut expected_revision = session.as_ref().map(|session| session.revision);
            if let Some(command_id) = request.command_id.as_deref() {
                let fingerprint =
                    serde_json::to_string(&request.command).expect("session command serializes");
                match state.sessions.reserve_command(
                    &auth,
                    &request.session_id,
                    command_id,
                    &fingerprint,
                ) {
                    Ok(revision) => expected_revision = Some(revision),
                    Err(error) => {
                        let failure = match error {
                            SessionError::CommandIdConflict => RpcFailure::permanent(
                                "session.commandIdConflict",
                                "commandId was already used for different command content",
                            ),
                            SessionError::InvalidCommandId => RpcFailure::permanent(
                                "session.invalidCommandId",
                                "commandId must contain 1 to 128 characters",
                            ),
                            other => session_failure(other),
                        };
                        return RpcResponse::SessionCommandSend(
                            SessionCommandSendOutcome::Unavailable(failure),
                        );
                    }
                }
            }
            match state.realtime.deliver(
                &device_id,
                directive(
                    &request.session_id,
                    request.command.clone(),
                    auth.principal_id(),
                    request.command_id.as_deref(),
                    if matches!(request.command, RpcSessionCommand::Seek(_)) {
                        expected_revision
                            .map(|revision| u32::try_from(revision).unwrap_or(u32::MAX))
                    } else {
                        None
                    },
                ),
            ) {
                Delivery::Sent => {
                    RpcResponse::SessionCommandSend(SessionCommandSendOutcome::Dispatched)
                }
                // The host's socket closed between the reachability read and the
                // delivery attempt.
                Delivery::NoSocket => {
                    RpcResponse::SessionCommandSend(SessionCommandSendOutcome::Unreachable)
                }
                Delivery::Full => RpcResponse::SessionCommandSend(SessionCommandSendOutcome::Busy),
            }
        }
    }
}

/// `session.handoff.cancel`.
pub(super) fn session_handoff_cancel(
    state: &AppState,
    auth: Option<AuthContext>,
    request: SessionHandoffRequest,
) -> RpcResponse {
    peer_sessions::cancel(state, auth, &request)
}

/// `session.continue`.
pub(super) fn session_continue(
    state: &AppState,
    auth: Option<AuthContext>,
    request: SessionContinueRequest,
) -> RpcResponse {
    peer_sessions::continue_from(state, auth, &request)
}

/// `session.peers.list`.
pub(super) fn session_peers_list(
    state: &AppState,
    auth: Option<AuthContext>,
    _request: EmptyRequest,
) -> RpcResponse {
    peer_sessions::peers(state, auth)
}

/// `session.stranded.list`.
pub(super) fn session_stranded_list(
    state: &AppState,
    auth: Option<AuthContext>,
    _request: EmptyRequest,
) -> RpcResponse {
    peer_sessions::stranded(state, auth)
}

/// `session.stranded.continue`.
pub(super) fn session_stranded_continue(
    state: &AppState,
    auth: Option<AuthContext>,
    request: SessionStrandedContinueRequest,
) -> RpcResponse {
    peer_sessions::continue_stranded(state, auth, &request)
}

/// `session.handoff`.
pub(super) fn session_handoff(
    state: &AppState,
    auth: Option<AuthContext>,
    request: SessionHandoffRequest,
) -> RpcResponse {
    let Some(auth) = auth else {
        return auth_required();
    };
    if let Some(response) = peer_sessions::handoff(state, &auth, &request) {
        return response;
    }
    let source = state.sessions.get(&auth, &request.session_id);
    let target = state.sessions.get(&auth, &request.target_session_id);
    if matches!(source, Ok(Some(ref session)) if session.output.is_some())
        || matches!(target, Ok(Some(ref session)) if session.output.is_some())
    {
        return RpcResponse::SessionHandoff(SessionHandoffOutcome::OutputUnsupported);
    }
    match state
        .sessions
        .handoff(&auth, &request.session_id, &request.target_session_id)
    {
        Ok((source, target)) => {
            // Tell the source host directly, not only through the sessions topic.
            // A host is not required to subscribe to anything, and one that keeps
            // playing a queue the store has already moved is the exact failure
            // handoff exists to prevent.
            state.realtime.deliver(
                &source.host_device_id,
                directive(
                    &source.id,
                    RpcSessionCommand::Stop(Default::default()),
                    auth.principal_id(),
                    None,
                    None,
                ),
            );
            let source = rpc_session(source);
            let target = rpc_session(target);
            publish_session(state, &auth, &source);
            publish_session(state, &auth, &target);
            RpcResponse::SessionHandoff(SessionHandoffOutcome::Ready(Box::new(target)))
        }
        Err(SessionError::UnknownSession) => {
            RpcResponse::SessionHandoff(SessionHandoffOutcome::UnknownSession)
        }
        Err(SessionError::UnknownTarget) => {
            RpcResponse::SessionHandoff(SessionHandoffOutcome::UnknownTarget)
        }
        Err(SessionError::SourceUnreachable) => {
            RpcResponse::SessionHandoff(SessionHandoffOutcome::SourceUnreachable)
        }
        Err(SessionError::TargetUnreachable) => {
            RpcResponse::SessionHandoff(SessionHandoffOutcome::TargetUnreachable)
        }
        Err(SessionError::TargetBusy) => {
            RpcResponse::SessionHandoff(SessionHandoffOutcome::TargetBusy)
        }
        Err(SessionError::SameSession) => {
            RpcResponse::SessionHandoff(SessionHandoffOutcome::SameSession)
        }
        Err(error) => {
            RpcResponse::SessionHandoff(SessionHandoffOutcome::Unavailable(session_failure(error)))
        }
    }
}

/// One addressed command, uniquely identified so a host that reconnects mid-delivery can
/// discard a repeat instead of applying it twice.
pub(crate) fn directive(
    session_id: &str,
    command: RpcSessionCommand,
    issued_by: &str,
    directive_id: Option<&str>,
    expected_revision: Option<u32>,
) -> RealtimeServerMessage {
    RealtimeServerMessage::Command(RpcSessionDirective {
        expected_revision,
        session_id: session_id.to_string(),
        command,
        issued_by: issued_by.to_string(),
        directive_id: directive_id
            .map(str::to_string)
            .unwrap_or_else(|| crate::ambient::ulid().to_string()),
    })
}

/// Publish after the write succeeded, never before. A subscriber must not see state that
/// the store rejected.
pub(crate) fn publish_session(state: &AppState, auth: &AuthContext, session: &RpcSession) {
    state.sessions.with_current(auth, &session.id, |current| {
        state.realtime.publish(
            &auth.account_id,
            RpcRealtimeTopic::Sessions,
            RpcRealtimeState::SessionState(rpc_session(current)),
        )
    });
}

pub(crate) fn rpc_session(session: Session) -> RpcSession {
    let current_track_id = session.current_track_id().map(str::to_string);
    let stream_path = session.stream_path();
    RpcSession {
        sleep_timer: session
            .sleep_timer
            .map(|t| crate::rpc::contract::RpcSleepTimer {
                id: t.id,
                deadline: t
                    .deadline
                    .to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                fade_seconds: t.fade_seconds,
            })
            .map(Box::new),
        repeat: match session.repeat {
            crate::sessions::Repeat::Off => crate::rpc::contract::RpcRepeatMode::Off,
            crate::sessions::Repeat::All => crate::rpc::contract::RpcRepeatMode::All,
            crate::sessions::Repeat::One => crate::rpc::contract::RpcRepeatMode::One,
        },
        shuffle: session.shuffle,
        queue_order: Some(session.queue_order.clone()),
        id: session.id,
        name: session.name,
        host_device_id: session.host_device_id,
        queue: session.queue,
        cursor: session.cursor.and_then(|cursor| u32::try_from(cursor).ok()),
        current_track_id,
        stream_path,
        transport: match session.transport {
            Transport::Stopped => RpcTransport::Stopped,
            Transport::Playing => RpcTransport::Playing,
            Transport::Paused => RpcTransport::Paused,
            Transport::Ended => RpcTransport::Ended,
        },
        position_ms: u32::try_from(session.position_ms).unwrap_or(u32::MAX),
        duration_ms: session
            .duration_ms
            .map(|duration| u32::try_from(duration).unwrap_or(u32::MAX)),
        volume: session.volume,
        output: session.output.map(|output| RpcOutputBinding {
            plugin_id: output.plugin_id,
            target_id: output.target_id,
        }),
        reachable: session.reachable,
        revision: u32::try_from(session.revision).unwrap_or(u32::MAX),
        updated_at: session.updated_at,
    }
}

pub(super) fn domain_command(command: RpcSessionCommand) -> DomainSessionCommand {
    match command {
        RpcSessionCommand::QueueAdd(command) => DomainSessionCommand::QueueAdd {
            track_ids: command.track_ids,
            index: command
                .index
                .map(|index| usize::try_from(index).unwrap_or(usize::MAX)),
        },
        RpcSessionCommand::QueueRemove(command) => DomainSessionCommand::QueueRemove {
            index: usize::try_from(command.index).unwrap_or(usize::MAX),
        },
        RpcSessionCommand::QueueClear(_) => DomainSessionCommand::QueueClear,
        RpcSessionCommand::RepeatSet(command) => DomainSessionCommand::RepeatSet {
            mode: match command.mode {
                crate::rpc::contract::RpcRepeatMode::Off => crate::sessions::Repeat::Off,
                crate::rpc::contract::RpcRepeatMode::All => crate::sessions::Repeat::All,
                crate::rpc::contract::RpcRepeatMode::One => crate::sessions::Repeat::One,
            },
        },
        RpcSessionCommand::ShuffleSet(command) => DomainSessionCommand::ShuffleSet {
            enabled: command.enabled,
        },
        RpcSessionCommand::CursorJump(command) => DomainSessionCommand::CursorJump {
            index: usize::try_from(command.index).unwrap_or(usize::MAX),
        },
        RpcSessionCommand::Seek(command) => DomainSessionCommand::Seek {
            position_ms: u64::from(command.position_ms),
        },
        RpcSessionCommand::Play(_) => DomainSessionCommand::Play,
        RpcSessionCommand::Pause(_) => DomainSessionCommand::Pause,
        RpcSessionCommand::SleepSet(c) => {
            DomainSessionCommand::SleepSet(crate::sessions::sleep::SleepTimer::new(
                c.at.as_deref(),
                c.minutes,
                c.fade_seconds.unwrap_or_default(),
                crate::ambient::now(),
            ))
        }
        RpcSessionCommand::SleepCancel(_) => DomainSessionCommand::SleepCancel,
        RpcSessionCommand::Stop(c) if c.sleep_timer_id.is_some() => {
            DomainSessionCommand::SleepStop(c.sleep_timer_id.unwrap())
        }
        RpcSessionCommand::Stop(_) => DomainSessionCommand::Stop,
        RpcSessionCommand::TrackEnded(_) => DomainSessionCommand::TrackEnded,
        RpcSessionCommand::PositionReport(command) => DomainSessionCommand::PositionReport {
            position_ms: u64::from(command.position_ms),
            duration_ms: command.duration_ms.map(u64::from),
        },
        RpcSessionCommand::VolumeSet(command) => DomainSessionCommand::VolumeSet {
            volume: command.volume,
        },
    }
}
