//! Streaming from a peer (D113), federation's side of `media::peers`.
//!
//! Built: authenticated, verify before the first byte. The member is authenticated by its
//! node key on the byte channel and is checked against membership per request; the bytes go
//! into the version's partial file (resuming any earlier transfer), and only when their
//! length and blake3 match the origin's signed manifest are they published (as a copy, when
//! this core holds media and has room) or kept as a verified stream file and served. A
//! mismatch discards them, skips that holder, and tries the next. Not built: blake3
//! verified streaming (bao), which would serve bytes as they arrive; it needs an outboard
//! tree from every holder, which the channel does not carry yet. Cost: the first byte waits
//! for the whole file.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Weak};

use crate::db::store::AccountId;
use crate::federation::engine::Engine;
use crate::federation::records::{AccountKey, NodeId};
use crate::federation::transport::Dialer;
use crate::media::peers::{PeerFetch, PeerOffer, PeerSource, PEER_PREFIX};
use crate::media::{MediaFileStatus, PeerFile, Provenance};

use super::fetch::{fetch, Fetched};
use super::plan::{Offer, Plan};

/// The engine as a peer source, dialing through `D`; registered on the media handle when
/// the engine opens. Production dials over iroh (`Federation::start`); the federation fault
/// campaign over its simulated network, so peer playback there runs the same code.
pub(crate) struct EnginePeers<D: Dialer> {
    engine: Weak<Engine>,
    dialer: Arc<D>,
}

impl<D: Dialer> EnginePeers<D> {
    pub(crate) fn new(engine: Weak<Engine>, dialer: D) -> Self {
        EnginePeers {
            engine,
            dialer: Arc::new(dialer),
        }
    }
}

fn offer_id(offer: &Offer) -> String {
    format!("{PEER_PREFIX}{}:{}", offer.origin, offer.manifest.version)
}

impl Engine {
    fn media_account(&self, local: &str) -> Option<AccountKey> {
        self.read(|s| s.binding_for_local(local).map(|b| b.account))
    }

    /// Members that serve this version to this core, origin first.
    fn peer_sources(&self, plan: &Plan, offer: &Offer) -> Vec<NodeId> {
        let me = self.id();
        let id = (offer.origin, offer.manifest.version.clone());
        let mut sources = vec![offer.origin];
        for (holder, _) in plan.holders.get(&id).into_iter().flatten() {
            if !sources.contains(holder) {
                sources.push(*holder);
            }
        }
        sources.retain(|n| *n != me && plan.serves(n));
        sources
    }

    /// The best current version per track that a serving member can stream here.
    pub(crate) fn peer_offers(&self, local: &str, tracks: &[String]) -> BTreeMap<String, Offer> {
        let Some(mirror) = self.mirror() else {
            return BTreeMap::new();
        };
        if !mirror.capabilities.streams_from_peers || self.paused() {
            return BTreeMap::new();
        }
        let Some(account) = self.media_account(local) else {
            return BTreeMap::new();
        };
        let (plan, members) = self.media_plan(&account);
        let me = self.id();
        let mut best: BTreeMap<String, Offer> = BTreeMap::new();
        for offer in plan.current.values().filter(|o| o.origin != me) {
            if !tracks.contains(&offer.manifest.track) {
                continue;
            }
            let sources = self.peer_sources(&plan, offer);
            if !sources.iter().any(|s| members.contains(s)) {
                continue;
            }
            let better = best
                .get(&offer.manifest.track)
                .is_none_or(|b| offer.manifest.fidelity() > b.manifest.fidelity());
            if better {
                best.insert(offer.manifest.track.clone(), offer.clone());
            }
        }
        best
    }

    /// Fetch, verify and keep one peer candidate (see the module comment).
    pub(crate) async fn peer_file<D: Dialer>(
        self: Arc<Engine>,
        dialer: Arc<D>,
        local: String,
        wanted: String,
    ) -> Result<PeerFile, String> {
        let mirror = self.mirror().ok_or("no media mirror")?.clone();
        let account = self.media_account(&local).ok_or("not federated")?;
        let (plan, members) = self.media_plan(&account);
        let offer = plan
            .current
            .values()
            .find(|o| offer_id(o) == wanted)
            .cloned()
            .ok_or("that version is no longer offered")?;
        let local_id = AccountId::new(&local);
        let partials = mirror.media.mirror_partials(&local_id);
        std::fs::create_dir_all(&partials).map_err(|e| e.to_string())?;
        let digest = &offer.manifest.digest;
        let partial = partials.join(format!("{digest}.partial"));
        let verified = partials.join(format!("{digest}.verified"));
        let lock = mirror.partial_lock(digest);
        let _held = lock.lock().await;
        if verified_async(verified.clone(), digest.clone(), offer.manifest.bytes).await {
            return Ok(served(&offer, verified, wanted));
        }
        let mut last = String::from("no member serves it");
        for peer in self
            .peer_sources(&plan, &offer)
            .into_iter()
            .filter(|p| members.contains(p))
        {
            match fetch(
                &self,
                dialer.as_ref(),
                peer,
                account,
                &offer,
                &partial,
                offer.manifest.bytes,
            )
            .await
            {
                Ok(Fetched::Complete { .. }) => {}
                Ok(Fetched::Rejected(reason)) => {
                    mirror.reject(peer, &offer.manifest.version, reason);
                    last = reason.to_string();
                    continue;
                }
                Ok(other) => {
                    last = format!("{other:?}");
                    continue;
                }
                Err(error) => {
                    last = error;
                    continue;
                }
            }
            if !verified_async(partial.clone(), digest.clone(), offer.manifest.bytes).await {
                let _ = std::fs::remove_file(&partial);
                mirror.reject(peer, &offer.manifest.version, "digest");
                mirror.note_peer_corrupt();
                last = "the bytes do not match the signed digest".into();
                continue;
            }
            return self
                .keep(account, local, offer, partial, verified, peer, wanted)
                .await;
        }
        Err(last)
    }

    /// Publish a verified peer file as a copy when this core holds media and has room;
    /// otherwise keep it as a verified stream file.
    #[allow(clippy::too_many_arguments)]
    async fn keep(
        self: Arc<Engine>,
        account: AccountKey,
        local: String,
        offer: Offer,
        partial: PathBuf,
        verified: PathBuf,
        peer: NodeId,
        wanted: String,
    ) -> Result<PeerFile, String> {
        let mirror = self.mirror().ok_or("no media mirror")?.clone();
        let worker = self.clone();
        let owned = local.clone();
        // The bytes are already on this filesystem; publishing renames them. The reserve must
        // still hold, and the copy must fit the hard limit.
        let bytes = offer.manifest.bytes;
        let room = crate::ambient::blocking(move || {
            Ok::<_, String>(
                worker.media_shortfall(&owned, 0)? == 0 && worker.media_within_limit(bytes)?,
            )
        })
        .await
        .map_err(|e| e.to_string())??;
        if mirror.capabilities.holds_media && room {
            let (worker, owned, published) = (self.clone(), local.clone(), offer.clone());
            let partial_path = partial.clone();
            crate::ambient::blocking(move || {
                worker.media_publish(&account, &owned, &published, &partial_path, Some(peer))
            })
            .await
            .map_err(|e| e.to_string())??;
            let local_id = AccountId::new(&local);
            let copy = mirror
                .media
                .held_files(&local_id)
                .map_err(|e| e.to_string())?
                .into_iter()
                .find(|f| {
                    f.status == MediaFileStatus::Ready
                        && f.mirror_version.as_deref() == Some(offer.manifest.version.as_str())
                        && f.provenance
                            == (Provenance::Mirror {
                                origin: offer.origin.to_string(),
                            })
                })
                .ok_or("the published copy is missing")?;
            let candidate = mirror
                .media
                .candidate_of_file(&local_id, &copy.id)
                .unwrap_or(wanted);
            return Ok(PeerFile {
                candidate_id: candidate,
                path: copy.absolute_path,
                format: offer.manifest.format.clone(),
            });
        }
        std::fs::rename(&partial, &verified).map_err(|e| e.to_string())?;
        Ok(served(&offer, verified, wanted))
    }
}

fn served(offer: &Offer, path: PathBuf, wanted: String) -> PeerFile {
    PeerFile {
        candidate_id: wanted,
        path,
        format: offer.manifest.format.clone(),
    }
}

/// [`verified_file`] on the blocking pool.
async fn verified_async(path: PathBuf, digest: String, bytes: u64) -> bool {
    crate::ambient::blocking(move || verified_file(&path, &digest, bytes))
        .await
        .unwrap_or(false)
}

/// A file of exactly the manifest's length whose blake3 is the signed digest.
fn verified_file(path: &std::path::Path, digest: &str, bytes: u64) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    if metadata.len() != bytes {
        return false;
    }
    let mut hasher = blake3::Hasher::new();
    std::fs::File::open(path)
        .and_then(|mut file| std::io::copy(&mut file, &mut hasher))
        .is_ok()
        && hasher.finalize().to_hex().as_str() == digest
}

impl<D: Dialer> PeerSource for EnginePeers<D> {
    fn offers(&self, account: &AccountId, track_ids: &[String]) -> BTreeMap<String, PeerOffer> {
        let Some(engine) = self.engine.upgrade() else {
            return BTreeMap::new();
        };
        engine
            .peer_offers(account.as_str(), track_ids)
            .into_iter()
            .map(|(track, offer)| {
                (
                    track.clone(),
                    PeerOffer {
                        id: offer_id(&offer),
                        track_id: track,
                        format: offer.manifest.format.clone(),
                        fidelity: offer.manifest.fidelity(),
                    },
                )
            })
            .collect()
    }

    fn fetch(&self, account: AccountId, offer_id: String) -> PeerFetch {
        let engine = self.engine.upgrade();
        let dialer = self.dialer.clone();
        Box::pin(async move {
            let engine = engine.ok_or("federation stopped")?;
            engine
                .peer_file(dialer, account.as_str().to_string(), offer_id)
                .await
        })
    }
}
