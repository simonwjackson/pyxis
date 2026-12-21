//! Track matching evaluation and overrides.

use super::*;
use crate::rpc::contract::{
    MatchingEvaluateRequest, MatchingOverrideRemoveRequest, MatchingOverrideSetRequest,
};

/// `matching.evaluate`.
pub(super) fn matching_evaluate(
    state: &AppState,
    auth: Option<AuthContext>,
    request: MatchingEvaluateRequest,
) -> RpcResponse {
    let Some(auth) = auth else {
        return auth_required();
    };
    match state.matcher.decide(
        &auth.account_id,
        &match_item(request.left),
        &match_item(request.right),
    ) {
        Ok(result) => {
            RpcResponse::MatchingEvaluate(MatchingEvaluateOutcome::Ready(RpcMatchResult {
                decision: match result.decision {
                    Decision::AutoMerge => RpcMatchDecision::AutoMerge,
                    Decision::Review => RpcMatchDecision::Review,
                    Decision::Reject => RpcMatchDecision::Reject,
                    Decision::ManualMerge => RpcMatchDecision::ManualMerge,
                    Decision::ManualSplit => RpcMatchDecision::ManualSplit,
                },
                score: RpcMatchScore {
                    overall: result.score.overall,
                    artist: result.score.artist,
                    title: result.score.title,
                    album: result.score.album,
                    duration: result.score.duration,
                    year: result.score.year,
                    coverage: result.score.coverage,
                    variant_conflict: result.score.variant_conflict,
                },
            }))
        }
        Err(error) => RpcResponse::MatchingEvaluate(MatchingEvaluateOutcome::Unavailable(
            RpcFailure::retryable("matching.unavailable", error.to_string()),
        )),
    }
}

/// `matching.override.set`.
pub(super) fn matching_override_set(
    state: &AppState,
    auth: Option<AuthContext>,
    request: MatchingOverrideSetRequest,
) -> RpcResponse {
    let Some(auth) = auth else {
        return auth_required();
    };
    let decision = match request.decision {
        RpcOverrideDecision::Merge => OverrideDecision::Merge,
        RpcOverrideDecision::Split => OverrideDecision::Split,
    };
    match state.matcher.set_override(
        &auth.account_id,
        &request.left_id,
        &request.right_id,
        decision,
        auth.principal_id(),
    ) {
        Ok(()) => RpcResponse::MatchingOverrideSet(CommandOutcome::Succeeded),
        Err(error) => RpcResponse::MatchingOverrideSet(CommandOutcome::Unavailable(
            RpcFailure::retryable("matching.unavailable", error.to_string()),
        )),
    }
}

/// `matching.override.remove`.
pub(super) fn matching_override_remove(
    state: &AppState,
    auth: Option<AuthContext>,
    request: MatchingOverrideRemoveRequest,
) -> RpcResponse {
    let Some(auth) = auth else {
        return auth_required();
    };
    match state
        .matcher
        .remove_override(&auth.account_id, &request.left_id, &request.right_id)
    {
        Ok(true) => RpcResponse::MatchingOverrideRemove(CommandOutcome::Succeeded),
        Ok(false) => RpcResponse::MatchingOverrideRemove(CommandOutcome::Unknown),
        Err(error) => RpcResponse::MatchingOverrideRemove(CommandOutcome::Unavailable(
            RpcFailure::retryable("matching.unavailable", error.to_string()),
        )),
    }
}

pub(super) fn match_item(item: RpcMatchItem) -> MatchItem {
    MatchItem {
        id: item.id,
        artist: item.artist,
        title: item.title,
        album: item.album,
        duration_ms: item.duration_ms,
        year: item.year,
    }
}
