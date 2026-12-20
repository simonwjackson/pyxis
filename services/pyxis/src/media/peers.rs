//! Streaming from a peer (D113): a member's verified copy as a remote candidate.
//!
//! The media module does not know federation. Federation registers a [`PeerSource`] once
//! its engine opens; with federation off nothing is registered and no peer is ever asked.
//! A peer candidate is used only when this core has no verified local copy of the track, so
//! held music never waits on a peer. Against provider candidates it ranks by quality, as
//! D88 orders them, and it joins the same fallback chain.
//!
//! Its candidate id is `peer:<origin node>:<version>`: an output ticket can name it, and the
//! `x-pyxis-candidate-id` header says it was served. A fetch lands as a local copy when this
//! core holds media and has room; then the header names that copy's candidate instead.

use std::collections::BTreeMap;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;

use crate::db::store::AccountId;

use super::fidelity::Fidelity;

pub const PEER_PREFIX: &str = "peer:";

/// A version a member can stream to this core.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerOffer {
    /// `peer:<origin node>:<version>`.
    pub id: String,
    pub track_id: String,
    /// The format the origin's signed manifest states.
    pub format: Option<String>,
    pub fidelity: Fidelity,
}

/// A verified file fetched from a member, ready to serve.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerFile {
    /// The candidate that was served: the new local copy's, or the peer candidate's.
    pub candidate_id: String,
    pub path: PathBuf,
    pub format: Option<String>,
}

pub type PeerFetch = Pin<Box<dyn Future<Output = Result<PeerFile, String>> + Send>>;

pub trait PeerSource: Send + Sync + 'static {
    /// The best version of each track a member can stream here now, from local state only:
    /// never waits on a peer.
    fn offers(&self, account: &AccountId, track_ids: &[String]) -> BTreeMap<String, PeerOffer>;

    /// Fetch the version named by `offer_id` from a member and verify it against its signed
    /// digest before any byte is served.
    fn fetch(&self, account: AccountId, offer_id: String) -> PeerFetch;
}

pub fn is_peer_candidate(id: &str) -> bool {
    id.starts_with(PEER_PREFIX)
}
