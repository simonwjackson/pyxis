//! Listen journal operations: append, journal page and history.

use super::*;
use crate::rpc::contract::{JournalListRequest, ListenEventsAppendRequest, ListenHistoryRequest};

/// `listen.events.append`.
pub(super) fn listen_events_append(
    state: &AppState,
    auth: Option<AuthContext>,
    request: ListenEventsAppendRequest,
) -> RpcResponse {
    let Some(auth) = auth else {
        return auth_required();
    };
    let events: Vec<_> = request
        .events
        .into_iter()
        .map(|e| match e {
            ListenEventInput::Track(t) => JournalEvent::TrackPlayed(t),
            ListenEventInput::Journal(row) => row,
        })
        .collect();
    if let Principal::Device { id } = &auth.principal {
        if events.iter().any(|row|match row {JournalEvent::TrackPlayed(e)=>Some(&e.device_id),JournalEvent::StationSession(e)=>Some(&e.device_id),JournalEvent::Capture(e)=>e.device_id.as_ref()}!=Some(id)) {return RpcResponse::ListenEventsAppend(ListenAppendOutcome::Invalid(RpcFailure::permanent("listen.deviceMismatch","a device token can only append its own events")));}
    }
    match state
        .listen
        .append_from_client(&auth.account_id, events, auth.principal_id())
    {
        Ok(result) => {
            RpcResponse::ListenEventsAppend(ListenAppendOutcome::Ready(RpcListenAppendResult {
                accepted: u32::try_from(result.accepted).unwrap_or(u32::MAX),
                duplicates: u32::try_from(result.duplicates).unwrap_or(u32::MAX),
            }))
        }
        Err(ListenError::InvalidEventId(_) | ListenError::InvalidTime(_)) => {
            RpcResponse::ListenEventsAppend(ListenAppendOutcome::Invalid(RpcFailure::permanent(
                "listen.invalidEvent",
                "listen event is invalid",
            )))
        }
        Err(ListenError::EventIdConflict(id)) => {
            RpcResponse::ListenEventsAppend(ListenAppendOutcome::Conflict(RpcFailure::permanent(
                "listen.eventIdConflict",
                format!("event id '{id}' has different content"),
            )))
        }
        Err(error) => {
            RpcResponse::ListenEventsAppend(ListenAppendOutcome::Unavailable(listen_failure(error)))
        }
    }
}

/// `listen.journal.list`.
pub(super) fn listen_journal_list(
    state: &AppState,
    auth: Option<AuthContext>,
    request: JournalListRequest,
) -> RpcResponse {
    use crate::rpc::contract::{JournalListOutcome as Outcome, JournalPage};
    let Some(auth) = auth else {
        return auth_required();
    };
    let limit = request.limit.unwrap_or(100).clamp(1, 1000) as usize;
    RpcResponse::ListenJournalList(
        match state.listen.history_page(
            &auth.account_id,
            crate::listen::events::PageQuery {
                limit,
                from: request.from.as_deref(),
                to: request.to.as_deref(),
                cursor: request.cursor.as_deref(),
                kinds: request.kinds.as_deref(),
            },
        ) {
            Ok((events, next_cursor)) => Outcome::Ready(JournalPage {
                events,
                next_cursor,
            }),
            Err(error @ (ListenError::InvalidCursor | ListenError::InvalidTime(_))) => {
                Outcome::Invalid(RpcFailure::permanent(
                    "listen.invalidPage",
                    error.to_string(),
                ))
            }
            Err(error) => Outcome::Unavailable(listen_failure(error)),
        },
    )
}

/// `listen.history.list`.
pub(super) fn listen_history_list(
    state: &AppState,
    auth: Option<AuthContext>,
    request: ListenHistoryRequest,
) -> RpcResponse {
    {
        let Some(auth) = auth else {
            return auth_required();
        };
        let limit = usize::try_from(request.limit.unwrap_or(100).min(1000)).unwrap_or(1000);
        match state.listen.history(&auth.account_id, limit) {
            Ok(events) => RpcResponse::ListenHistoryList(ListenHistoryOutcome::Ready(
                events
                    .into_iter()
                    .map(|event| RpcListenEvent {
                        id: event.id,
                        track_id: event.track_id,
                        album_id: event.album_id,
                        device_id: event.device_id,
                        source_plugin_id: event.source_plugin_id,
                        listened_at: event.listened_at,
                        played_ms: event.played_ms,
                        completed: event.completed,
                        context: event.context,
                        context_id: event.context_id,
                    })
                    .collect(),
            )),
            Err(error) => RpcResponse::ListenHistoryList(ListenHistoryOutcome::Unavailable(
                listen_failure(error),
            )),
        }
    }
}
