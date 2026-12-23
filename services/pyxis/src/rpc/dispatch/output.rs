//! Output targets and sessions: discovery, commands to speaker plugins and reconciliation.

use super::*;
use crate::rpc::contract::{
    OutputGroupSetRequest, OutputSessionCreateRequest, OutputTargetsListRequest,
};

/// `output.targets.list`.
pub(super) fn output_targets_list(
    state: &AppState,
    auth: Option<AuthContext>,
    request: OutputTargetsListRequest,
) -> RpcResponse {
    let Some(auth) = auth else {
        return auth_required();
    };
    match state.outputs.discover(&auth, &request.plugin_id) {
        Ok(topology) => {
            state.sessions.replace_output_reachability(
                &auth.account_id,
                &request.plugin_id,
                safe_output_target_ids(state, &request.plugin_id, &topology),
            );
            publish_output_plugin_sessions(state, &auth, &request.plugin_id);
            RpcResponse::OutputTargetsList(OutputTargetsListOutcome::Ready(rpc_output_topology(
                state,
                request.plugin_id,
                topology,
            )))
        }
        Err(error) => {
            state.sessions.replace_output_reachability(
                &auth.account_id,
                &request.plugin_id,
                Vec::new(),
            );
            publish_output_plugin_sessions(state, &auth, &request.plugin_id);
            RpcResponse::OutputTargetsList(OutputTargetsListOutcome::Unavailable(output_failure(
                error,
            )))
        }
    }
}

/// `output.session.create`.
pub(super) fn output_session_create(
    state: &AppState,
    auth: Option<AuthContext>,
    request: OutputSessionCreateRequest,
) -> RpcResponse {
    let Some(auth) = auth else {
        return auth_required();
    };
    let plugin_id = request.plugin_id.clone();
    state.outputs.serialize_plugin(&plugin_id, || {
        match state.outputs.discover(&auth, &request.plugin_id) {
            Ok(topology) => {
                state.sessions.replace_output_reachability(
                    &auth.account_id,
                    &request.plugin_id,
                    safe_output_target_ids(state, &request.plugin_id, &topology),
                );
                publish_output_plugin_sessions(state, &auth, &request.plugin_id);
                let Some(group) = topology
                    .groups
                    .iter()
                    .find(|group| group.rooms.iter().any(|room| room.id == request.target_id))
                else {
                    return RpcResponse::OutputSessionCreate(
                        OutputSessionCreateOutcome::UnknownTarget,
                    );
                };
                let output = OutputBinding {
                    plugin_id: request.plugin_id,
                    target_id: group.coordinator_id.clone(),
                };
                let room_ids = group
                    .rooms
                    .iter()
                    .map(|room| room.id.as_str())
                    .collect::<std::collections::HashSet<_>>();
                let existing_sessions = match state.sessions.all_output_sessions() {
                    Ok(sessions) => sessions,
                    Err(error) => {
                        return RpcResponse::OutputSessionCreate(
                            OutputSessionCreateOutcome::Unavailable(session_failure(error)),
                        );
                    }
                };
                let mut occupant = None;
                for (account_id, session) in existing_sessions {
                    if session.output.as_ref().is_some_and(|binding| {
                        binding.plugin_id == output.plugin_id
                            && room_ids.contains(binding.target_id.as_str())
                    }) {
                        if account_id != auth.account_id {
                            return RpcResponse::OutputSessionCreate(
                                OutputSessionCreateOutcome::Unavailable(output_failure(
                                    OutputError::TargetInUse(account_id.as_str().to_string()),
                                )),
                            );
                        }
                        occupant = Some(session);
                    }
                }
                if let Some(existing) = occupant {
                    return RpcResponse::OutputSessionCreate(OutputSessionCreateOutcome::Ready(
                        Box::new(rpc_session(existing)),
                    ));
                }
                let newly_claimed = match state.outputs.claim_target(&auth.account_id, &output) {
                    Ok(newly_claimed) => newly_claimed,
                    Err(error) => {
                        return RpcResponse::OutputSessionCreate(
                            OutputSessionCreateOutcome::Unavailable(output_failure(error)),
                        );
                    }
                };
                match state
                    .sessions
                    .create_output(&auth, &request.name, output.clone())
                {
                    Ok(session) => {
                        let session = rpc_session(session);
                        publish_session(state, &auth, &session);
                        RpcResponse::OutputSessionCreate(OutputSessionCreateOutcome::Ready(
                            Box::new(session),
                        ))
                    }
                    Err(error) => {
                        if newly_claimed {
                            state.outputs.release_target(&auth.account_id, &output);
                        }
                        RpcResponse::OutputSessionCreate(OutputSessionCreateOutcome::Unavailable(
                            session_failure(error),
                        ))
                    }
                }
            }
            Err(error) => {
                state.sessions.replace_output_reachability(
                    &auth.account_id,
                    &request.plugin_id,
                    Vec::new(),
                );
                publish_output_plugin_sessions(state, &auth, &request.plugin_id);
                RpcResponse::OutputSessionCreate(OutputSessionCreateOutcome::Unavailable(
                    output_failure(error),
                ))
            }
        }
    })
}

/// `output.group.set`.
pub(super) fn output_group_set(
    state: &AppState,
    auth: Option<AuthContext>,
    request: OutputGroupSetRequest,
) -> RpcResponse {
    let Some(auth) = auth else {
        return auth_required();
    };
    let plugin_id = request.plugin_id.clone();
    state.outputs.serialize_plugin(&plugin_id, || {
        let current_topology = match state.outputs.discover(&auth, &request.plugin_id) {
            Ok(topology) => topology,
            Err(error) => {
                return RpcResponse::OutputGroupSet(OutputGroupSetOutcome::Unavailable(
                    output_failure(error),
                ));
            }
        };
        let desired_rooms = request
            .member_ids
            .iter()
            .chain(std::iter::once(&request.coordinator_id))
            .collect::<std::collections::HashSet<_>>();
        if !current_topology.authoritative
            || desired_rooms
                .iter()
                .any(|room| current_topology.coordinator_of(room).is_none())
        {
            return RpcResponse::OutputGroupSet(OutputGroupSetOutcome::Unavailable(
                RpcFailure::retryable(
                    "output.groupNotConverged",
                    "discovery did not confirm all requested rooms",
                ),
            ));
        }
        let affected_room_ids = current_topology
            .groups
            .iter()
            .filter(|group| {
                group
                    .rooms
                    .iter()
                    .any(|room| desired_rooms.contains(&room.id))
            })
            .flat_map(|group| group.rooms.iter().map(|room| room.id.as_str()))
            .collect::<std::collections::HashSet<_>>();
        let existing_sessions = match state.sessions.all_output_sessions() {
            Ok(sessions) => sessions,
            Err(error) => {
                return RpcResponse::OutputGroupSet(OutputGroupSetOutcome::Unavailable(
                    session_failure(error),
                ));
            }
        };
        let next_coordinators = current_topology
            .coordinators_after_group_set(&request.coordinator_id, &request.member_ids);
        let mut moved = Vec::new();
        for (account_id, session) in existing_sessions {
            let Some(output) = session.output else {
                continue;
            };
            if output.plugin_id != request.plugin_id
                || !affected_room_ids.contains(output.target_id.as_str())
            {
                continue;
            }
            if account_id != auth.account_id {
                return RpcResponse::OutputGroupSet(OutputGroupSetOutcome::Unavailable(
                    RpcFailure::permanent(
                        "output.groupBusy",
                        "another account owns a room in the affected group",
                    ),
                ));
            }
            let next = next_coordinators.get(&output.target_id).map(String::as_str);
            if current_topology.coordinator_of(&output.target_id) != next
                && next != Some(output.target_id.as_str())
            {
                moved.push((session.id, output));
            }
        }
        match state.outputs.set_group(
            &auth,
            &request.plugin_id,
            &request.coordinator_id,
            &request.member_ids,
        ) {
            Ok(topology) => {
                let confirmed = group_confirmed(
                    &topology,
                    &request.coordinator_id,
                    &desired_rooms,
                    &affected_room_ids,
                    &next_coordinators,
                );
                if !confirmed {
                    return RpcResponse::OutputGroupSet(OutputGroupSetOutcome::Unavailable(
                        RpcFailure::retryable(
                            "output.groupNotConverged",
                            "plugin topology did not confirm the requested group",
                        ),
                    ));
                }
                // Joining the coordinator already switched the renderer. A physical
                // Stop here would silence the new group, not the released session.
                match state.sessions.release_outputs(&auth, &moved) {
                    Ok(released) => {
                        for (session, (_, output)) in released.into_iter().zip(&moved) {
                            state.outputs.release_target(&auth.account_id, output);
                            publish_session(state, &auth, &rpc_session(session));
                        }
                    }
                    Err(error) => {
                        return RpcResponse::OutputGroupSet(OutputGroupSetOutcome::Unavailable(
                            session_failure(error),
                        ))
                    }
                }
                state.sessions.replace_output_reachability(
                    &auth.account_id,
                    &request.plugin_id,
                    safe_output_target_ids(state, &request.plugin_id, &topology),
                );
                publish_output_plugin_sessions(state, &auth, &request.plugin_id);
                RpcResponse::OutputGroupSet(OutputGroupSetOutcome::Ready(rpc_output_topology(
                    state,
                    request.plugin_id,
                    topology,
                )))
            }
            Err(error) => {
                if output_error_marks_unreachable(&error) {
                    state.sessions.replace_output_reachability(
                        &auth.account_id,
                        &request.plugin_id,
                        Vec::new(),
                    );
                    publish_output_plugin_sessions(state, &auth, &request.plugin_id);
                }
                RpcResponse::OutputGroupSet(OutputGroupSetOutcome::Unavailable(output_failure(
                    error,
                )))
            }
        }
    })
}

/// The plugin's topology after a group set shows exactly the requested group: every
/// requested room under the coordinator, every other affected room under its expected
/// coordinator, and no room in the coordinator's group that was not requested.
fn group_confirmed(
    topology: &OutputTopology,
    coordinator_id: &str,
    desired_rooms: &std::collections::HashSet<&String>,
    affected_room_ids: &std::collections::HashSet<&str>,
    next_coordinators: &std::collections::HashMap<String, String>,
) -> bool {
    topology.authoritative
        && desired_rooms
            .iter()
            .all(|room| topology.coordinator_of(room) == Some(coordinator_id))
        && affected_room_ids.iter().all(|room| {
            topology.coordinator_of(room) == next_coordinators.get(*room).map(String::as_str)
        })
        && topology
            .groups
            .iter()
            .filter(|group| group.coordinator_id == coordinator_id)
            .flat_map(|g| &g.rooms)
            .all(|room| desired_rooms.contains(&room.id))
}

pub(super) fn dispatch_output_command(
    state: &AppState,
    auth: &AuthContext,
    request: &SessionCommandRequest,
    session: &Session,
) -> RpcResponse {
    let output = session.output.as_ref().expect("output session has binding");
    state.outputs.serialize_plugin(&output.plugin_id, || {
        checked_output_command(state, auth, request, output)
    })
}

/// Caller holds the plugin lock, which fences topology discovery, the effect and its commit.
pub(crate) fn checked_output_command(
    state: &AppState,
    auth: &AuthContext,
    request: &SessionCommandRequest,
    output: &OutputBinding,
) -> RpcResponse {
    match state.sessions.get(auth, &request.session_id) {
        Ok(Some(current)) if current.output.as_ref() == Some(output) => {}
        Ok(Some(_)) => {
            return RpcResponse::SessionCommandSend(SessionCommandSendOutcome::Unreachable)
        }
        Ok(None) => {
            return RpcResponse::SessionCommandSend(SessionCommandSendOutcome::UnknownSession)
        }
        Err(e) => {
            return RpcResponse::SessionCommandSend(SessionCommandSendOutcome::Unavailable(
                session_failure(e),
            ))
        }
    }
    if let Err(error) = state.outputs.claim_target(&auth.account_id, output) {
        return RpcResponse::SessionCommandSend(SessionCommandSendOutcome::Unavailable(
            output_failure(error),
        ));
    }
    let topology = match state.outputs.discover(auth, &output.plugin_id) {
        Ok(topology) => topology,
        Err(error) => {
            state.sessions.replace_output_reachability(
                &auth.account_id,
                &output.plugin_id,
                Vec::new(),
            );
            publish_output_session(state, auth, &request.session_id);
            return RpcResponse::SessionCommandSend(SessionCommandSendOutcome::Unavailable(
                output_failure(error),
            ));
        }
    };
    let reachable = safe_output_target_ids(state, &output.plugin_id, &topology);
    state.sessions.replace_output_reachability(
        &auth.account_id,
        &output.plugin_id,
        reachable.clone(),
    );
    if !reachable.iter().any(|target| target == &output.target_id) {
        publish_output_session(state, auth, &request.session_id);
        return RpcResponse::SessionCommandSend(SessionCommandSendOutcome::Unreachable);
    }
    state.outputs.serialize_target(output, || {
        dispatch_output_command_locked(state, auth, request)
    })
}

pub(super) fn dispatch_output_command_locked(
    state: &AppState,
    auth: &AuthContext,
    request: &SessionCommandRequest,
) -> RpcResponse {
    let command_id = request
        .command_id
        .clone()
        .unwrap_or_else(|| crate::ambient::ulid().to_string());
    let fingerprint = serde_json::to_string(&request.command).expect("session command serializes");
    let command = domain_command(request.command.clone());
    let prepared = match state.sessions.prepare_output_command(
        auth,
        &request.session_id,
        &command,
        &command_id,
        &fingerprint,
    ) {
        Ok(prepared) => prepared,
        Err(SessionError::UnknownSession) => {
            return RpcResponse::SessionCommandSend(SessionCommandSendOutcome::UnknownSession)
        }
        Err(error) => {
            return RpcResponse::SessionCommandSend(SessionCommandSendOutcome::Unavailable(
                output_session_failure(error),
            ))
        }
    };
    let PreparedOutputCommand::Ready {
        current,
        next,
        output,
    } = prepared
    else {
        return RpcResponse::SessionCommandSend(SessionCommandSendOutcome::Dispatched);
    };
    if !current.reachable {
        return RpcResponse::SessionCommandSend(SessionCommandSendOutcome::Unreachable);
    }
    let effect = match state.outputs.apply_effect(
        auth,
        &request.session_id,
        &output,
        &current,
        &next,
        &command,
    ) {
        Ok(effect) => effect,
        Err(error) => {
            if output_error_marks_unreachable(&error) {
                state
                    .sessions
                    .set_output_reachable(&auth.account_id, &output, false);
                publish_output_session(state, auth, &request.session_id);
            }
            return RpcResponse::SessionCommandSend(SessionCommandSendOutcome::Unavailable(
                output_failure(error),
            ));
        }
    };
    match state.sessions.commit_output_command(
        auth,
        &request.session_id,
        &command,
        &command_id,
        &fingerprint,
        OutputConfirmation {
            stream_digest: state.outputs.stream_digest(&current.id, &output),
            position_ms: effect.commit_position_ms,
            duration_ms: effect.commit_duration_ms,
        },
    ) {
        Ok(session) => {
            state
                .sessions
                .set_output_reachable(&auth.account_id, &output, true);
            if let Err(error) = sleep::restore_pending(state, auth, &session, &output) {
                tracing::warn!(session_id=%session.id,%error,"volume restore pending after confirmed command");
            }
            let session = rpc_session(session);
            publish_session(state, auth, &session);
            RpcResponse::SessionCommandSend(SessionCommandSendOutcome::Dispatched)
        }
        Err(error) => {
            let failure = output_session_failure(error);
            if effect.physical {
                let mut rollback_session = (*current).clone();
                if let Some(transport) = effect.rollback_transport {
                    rollback_session.transport = transport;
                }
                if let Some(position_ms) = effect.rollback_position_ms {
                    rollback_session.position_ms = position_ms;
                }
                if effect.rollback_duration_ms.is_some() {
                    rollback_session.duration_ms = effect.rollback_duration_ms;
                }
                if let Err(rollback) = state.outputs.restore_session(
                    auth,
                    &request.session_id,
                    &output,
                    &rollback_session,
                ) {
                    return RpcResponse::SessionCommandSend(
                        SessionCommandSendOutcome::Unavailable(RpcFailure::retryable(
                            "output.rollbackFailed",
                            format!("{}; speaker rollback failed: {rollback}", failure.message),
                        )),
                    );
                }
            }
            RpcResponse::SessionCommandSend(SessionCommandSendOutcome::Unavailable(failure))
        }
    }
}

pub(super) fn output_session_failure(error: SessionError) -> RpcFailure {
    match error {
        SessionError::CommandIdConflict => RpcFailure::permanent(
            "session.commandIdConflict",
            "commandId was already used for different command content",
        ),
        SessionError::InvalidCommandId => RpcFailure::permanent(
            "session.invalidCommandId",
            "commandId must contain 1 to 128 characters",
        ),
        SessionError::Queue(error) => {
            RpcFailure::permanent("session.invalidQueueCommand", error.to_string())
        }
        SessionError::Machine(error) => {
            RpcFailure::permanent("session.invalidTransportCommand", error.to_string())
        }
        other => session_failure(other),
    }
}

pub(super) fn output_error_marks_unreachable(error: &OutputError) -> bool {
    use crate::plugins::host::PluginCallError;

    match error {
        OutputError::Plugin(
            PluginCallError::Unavailable { .. }
            | PluginCallError::ProcessExited { .. }
            | PluginCallError::Timeout { .. },
        ) => true,
        OutputError::Plugin(PluginCallError::Plugin {
            code, retryable, ..
        }) => *retryable && code == "sonos.targetUnavailable",
        _ => false,
    }
}

pub(super) fn safe_output_target_ids(
    state: &AppState,
    plugin_id: &str,
    topology: &OutputTopology,
) -> Vec<String> {
    let Ok(sessions) = state.sessions.all_output_sessions() else {
        return Vec::new();
    };
    let bindings = sessions
        .into_iter()
        .filter_map(|(_, session)| session.output)
        .filter(|output| output.plugin_id == plugin_id)
        .collect::<Vec<_>>();
    topology
        .groups
        .iter()
        .filter(|group| {
            let room_ids = group
                .rooms
                .iter()
                .map(|room| room.id.as_str())
                .collect::<std::collections::HashSet<_>>();
            bindings
                .iter()
                .filter(|output| room_ids.contains(output.target_id.as_str()))
                .count()
                <= 1
        })
        .flat_map(|group| group.rooms.iter().map(|room| room.id.clone()))
        .collect()
}

pub(crate) fn reconcile_all_output_sessions(state: &AppState) {
    let Ok(sessions) = state.sessions.all_output_sessions() else {
        return;
    };
    reconcile_output_scan(state, sessions);
}

pub(crate) fn reconcile_output_scan(
    state: &AppState,
    sessions: Vec<(crate::db::store::AccountId, Session)>,
) {
    let mut groups = std::collections::HashMap::<_, Vec<Session>>::new();
    for (account_id, session) in sessions {
        let Some(output) = &session.output else {
            continue;
        };
        groups
            .entry((account_id, output.plugin_id.clone()))
            .or_default()
            .push(session);
    }
    for ((account_id, plugin_id), sessions) in groups {
        let auth = AuthContext {
            account_id,
            principal: Principal::ApiToken {
                id: "core-output-monitor".into(),
                scopes: Vec::new(),
            },
        };
        state.outputs.serialize_plugin(&plugin_id, || {
            let target_ids = match state.outputs.discover(&auth, &plugin_id) {
                Ok(topology) => safe_output_target_ids(state, &plugin_id, &topology),
                Err(_) => Vec::new(),
            };
            state
                .sessions
                .replace_output_reachability(&auth.account_id, &plugin_id, target_ids);
            for session in sessions {
                if let Ok(Some(current)) = state.sessions.get(&auth, &session.id) {
                    if current.output != session.output {
                        continue;
                    }
                    if let Some(output) = current.output.clone() {
                        if current.reachable
                            && state
                                .outputs
                                .claim_target(&auth.account_id, &output)
                                .is_ok()
                        {
                            refresh_one_output_session_locked(state, &auth, &current, &output);
                        }
                    }
                    publish_output_session(state, &auth, &session.id);
                }
            }
        });
    }
}

pub(super) fn refresh_output_session(state: &AppState, auth: &AuthContext, session_id: &str) {
    if let Ok(Some(session)) = state.sessions.get(auth, session_id) {
        if session.output.is_some() {
            refresh_one_output_session(state, auth, session);
        }
    }
}

pub(super) fn refresh_one_output_session(state: &AppState, auth: &AuthContext, session: Session) {
    let Some(output) = session.output.clone() else {
        return;
    };
    state.outputs.serialize_plugin(&output.plugin_id, || {
        if let Ok(Some(current)) = state.sessions.get(auth, &session.id) {
            if current.reachable
                && current.output.as_ref() == Some(&output)
                && state
                    .outputs
                    .claim_target(&auth.account_id, &output)
                    .is_ok()
            {
                refresh_one_output_session_locked(state, auth, &current, &output);
            }
        }
    });
}

pub(super) fn refresh_one_output_session_locked(
    state: &AppState,
    auth: &AuthContext,
    session: &Session,
    output: &OutputBinding,
) {
    state.outputs.serialize_target(output, || {
        let Ok(Some(session)) = state.sessions.get(auth, &session.id) else {
            return;
        };
        let physical = match state.outputs.state(auth, output) {
            Ok(physical) => physical,
            Err(_) => {
                state
                    .sessions
                    .set_output_reachable(&auth.account_id, output, false);
                publish_output_session(state, auth, &session.id);
                return;
            }
        };
        let owns_stream =
            state
                .outputs
                .stream_belongs_to(&session.id, output, physical.stream_url.as_deref());
        let (transport, position_ms, duration_ms) = if !owns_stream {
            (Transport::Stopped, Some(0), session.duration_ms)
        } else {
            match physical.state.as_str() {
                "PLAYING" => (
                    Transport::Playing,
                    physical.position_ms,
                    physical.duration_ms,
                ),
                "PAUSED_PLAYBACK" => (
                    Transport::Paused,
                    physical.position_ms,
                    physical.duration_ms,
                ),
                "STOPPED"
                    if session.transport == Transport::Playing
                        && physical.position_ms.zip(physical.duration_ms).is_some_and(
                            |(position, duration)| position.saturating_add(2_000) >= duration,
                        ) =>
                {
                    let request = SessionCommandRequest {
                        session_id: session.id.clone(),
                        command_id: Some(format!("track-ended-{}", session.revision)),
                        command: RpcSessionCommand::TrackEnded(EmptyRequest {}),
                    };
                    let result = dispatch_output_command_locked(state, auth, &request);
                    if !matches!(
                        result,
                        RpcResponse::SessionCommandSend(SessionCommandSendOutcome::Dispatched)
                    ) {
                        state
                            .sessions
                            .set_output_reachable(&auth.account_id, output, false);
                        publish_output_session(state, auth, &session.id);
                    }
                    return;
                }
                "STOPPED" => (Transport::Stopped, Some(0), physical.duration_ms),
                _ => return,
            }
        };
        if let Ok(updated) = state.sessions.reconcile_output_state(
            auth,
            &session.id,
            transport,
            position_ms,
            duration_ms,
            physical
                .volume
                .filter(|_| !session.fading && session.pending_restore.is_none()),
        ) {
            if updated.revision != session.revision {
                publish_session(state, auth, &rpc_session(updated));
            }
        }
    });
}

pub(super) fn publish_output_plugin_sessions(
    state: &AppState,
    auth: &AuthContext,
    plugin_id: &str,
) {
    if let Ok(sessions) = state.sessions.list(auth, true) {
        for session in sessions.into_iter().filter(|session| {
            session
                .output
                .as_ref()
                .is_some_and(|output| output.plugin_id == plugin_id)
        }) {
            publish_session(state, auth, &rpc_session(session));
        }
    }
}

pub(super) fn publish_output_session(state: &AppState, auth: &AuthContext, session_id: &str) {
    if let Ok(Some(session)) = state.sessions.get(auth, session_id) {
        publish_session(state, auth, &rpc_session(session));
    }
}

pub(super) fn output_failure(error: OutputError) -> RpcFailure {
    use crate::plugins::host::PluginCallError;

    match error {
        OutputError::Plugin(plugin_error) => match plugin_error {
            PluginCallError::Plugin {
                code,
                message,
                retryable,
                ..
            } => RpcFailure {
                code,
                message,
                retryable,
            },
            PluginCallError::CapabilityUnavailable { .. } | PluginCallError::Protocol { .. } => {
                RpcFailure::permanent("output.unavailable", plugin_error.to_string())
            }
            PluginCallError::Unavailable { .. }
            | PluginCallError::ProcessExited { .. }
            | PluginCallError::Timeout { .. } => {
                RpcFailure::retryable("output.unavailable", plugin_error.to_string())
            }
        },
        OutputError::StreamToken(error) => {
            RpcFailure::retryable("output.unavailable", error.to_string())
        }
        OutputError::RollbackFailed(message) => {
            RpcFailure::retryable("output.rollbackFailed", message)
        }
        OutputError::InvalidOutput(message) => {
            RpcFailure::permanent("output.invalidResponse", message)
        }
        OutputError::UnknownTarget(target) => RpcFailure::permanent("output.unknownTarget", target),
        OutputError::TargetInUse(account) => RpcFailure::permanent(
            "output.targetInUse",
            format!("output target is already owned by account '{account}'"),
        ),
        OutputError::RendererOwnershipLost => RpcFailure::permanent(
            "output.rendererOwnershipLost",
            "the renderer is playing a different stream; press Play to take it over explicitly",
        ),
        OutputError::LanUrlRequired => RpcFailure::permanent(
            "output.lanUrlRequired",
            "PYXIS_LAN_STREAM_PORT (or PYXIS_LAN_BASE_URL) must be set before an output can play",
        ),
        OutputError::LanStreamUnavailable(reason) => {
            RpcFailure::retryable("output.lanStreamUnavailable", reason)
        }
        OutputError::Credentials(error) => {
            RpcFailure::retryable("output.configUnavailable", error.to_string())
        }
        OutputError::Library(error) => {
            RpcFailure::retryable("output.libraryUnavailable", error.to_string())
        }
        OutputError::Media(error) => {
            RpcFailure::retryable("output.mediaUnavailable", error.to_string())
        }
    }
}

pub(super) fn rpc_output_topology(
    state: &AppState,
    plugin_id: String,
    topology: OutputTopology,
) -> RpcOutputTopology {
    RpcOutputTopology {
        plugin_id,
        stream_unavailable: state.outputs.lan_stream().status().unavailable_reason(),
        groups: topology
            .groups
            .into_iter()
            .map(|group| RpcOutputGroup {
                id: group.id,
                coordinator_id: group.coordinator_id,
                coordinator_name: group.coordinator_name,
                rooms: group
                    .rooms
                    .into_iter()
                    .map(|room| RpcOutputRoom {
                        id: room.id,
                        name: room.name,
                        model: room.model,
                        address: room.address,
                        location_url: room.location_url,
                        coordinator: room.coordinator,
                    })
                    .collect(),
            })
            .collect(),
        refreshed_at: topology.refreshed_at as f64,
        authoritative: topology.authoritative,
    }
}
