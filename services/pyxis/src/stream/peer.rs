//! Peer candidates in `/stream` (D113).
//!
//! A member's verified copy plays only when this core has no verified local copy. Against a
//! provider candidate it ranks by quality: a better peer version is tried first and the
//! provider after it; a worse one is tried when the provider fails before its first byte
//! (the D88 chain: provider, local, peer).

use axum::http::{HeaderValue, StatusCode};
use axum::response::Response;

use crate::api::AppState;
use crate::db::store::AccountId;
use crate::media::{is_peer_candidate, PeerOffer, ResolvedCandidate};
use crate::rpc::contract::RpcFailure;

use super::{failure, format_matches_selected, serve_file};

pub(super) enum PeerOutcome {
    /// No member offers the track (or this core does not stream from peers).
    NoOffer,
    Served(Response),
    Failed(Response),
}

/// The best peer version of a track; with `wanted`, only that exact candidate.
pub(super) async fn offer(
    state: &AppState,
    account: &AccountId,
    track: &str,
    wanted: Option<&str>,
) -> Option<PeerOffer> {
    let media = state.media.clone();
    let (account, track) = (account.clone(), track.to_string());
    let offers = tokio::task::spawn_blocking(move || {
        media.peer_offers(&account, std::slice::from_ref(&track))
    })
    .await
    .ok()?;
    let offer = offers.into_values().next()?;
    match wanted {
        Some(id) if is_peer_candidate(id) && id != offer.id => None,
        _ => Some(offer),
    }
}

/// A peer version better than the provider candidate `chosen`, when no local copy exists.
pub(super) async fn better_than(
    state: &AppState,
    account: &AccountId,
    track: &str,
    chosen: &ResolvedCandidate,
) -> Option<PeerOffer> {
    let offer = offer(state, account, track, None).await?;
    if offer.fidelity <= chosen.fidelity {
        return None;
    }
    let (media, owned, track, failed) = (
        state.media.clone(),
        account.clone(),
        track.to_string(),
        chosen.clone(),
    );
    let local = tokio::task::spawn_blocking(move || media.fallback_local(&owned, &track, &failed))
        .await
        .ok()?
        .ok()?;
    local.is_none().then_some(offer)
}

/// Fetch, verify and serve one peer candidate.
pub(super) async fn serve(
    state: &AppState,
    account: &AccountId,
    offer: Option<PeerOffer>,
    selected_format: Option<&str>,
    range: Option<&HeaderValue>,
) -> PeerOutcome {
    let Some(offer) = offer else {
        return PeerOutcome::NoOffer;
    };
    if !format_matches_selected(offer.format.as_deref(), selected_format) {
        return PeerOutcome::NoOffer;
    }
    let Some(fetching) = state.media.peer_fetch(account, &offer.id) else {
        return PeerOutcome::NoOffer;
    };
    match fetching.await {
        Ok(file) => PeerOutcome::Served(
            serve_file(
                &file.path,
                file.format.as_deref(),
                &file.candidate_id,
                range,
            )
            .await,
        ),
        Err(error) => PeerOutcome::Failed(failure(
            StatusCode::BAD_GATEWAY,
            RpcFailure::retryable("peer.stream", error),
        )),
    }
}
