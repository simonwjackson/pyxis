//! The mirror pass (D74): settle copies, then fetch, verify and publish what is wanted.
//!
//! Every interval, for each bound account where this core is a member:
//! 1. Settle (blocking pool): release copies of withdrawn versions and stale copies whose
//!    replacement is published here; drop partials of versions nobody wants any more; list
//!    the current offers this core lacks, each with its holders (origin first).
//! 2. For each wanted offer, at most [`PER_PASS`] and the turn's byte budget, ask holders in
//!    order. A partial is resumed from its length. A refusal or an unreachable holder moves
//!    on to the next; a holder that sent a wrong proof or wrong bytes is not asked again for
//!    that version for [`REJECT_FOR`].
//! 3. After the last byte (blocking pool): check length and digest against the origin's
//!    manifest; check again that this core is a member and that the offer is still current
//!    with the same proof; only then publish atomically (`media::copies`) and release the
//!    copy it replaces. The replaced copy stays playable until that moment.
//!
//! Nothing here holds a lock across a network wait, and playback never waits for a pass.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use tokio_util::sync::CancellationToken;

use crate::db::store::AccountId;
use crate::federation::engine::{Engine, Fault};
use crate::federation::records::{AccountKey, NodeId};
use crate::federation::transport::Dialer;
use crate::media::{CopyInput, MediaFileStatus, Provenance};

use super::fetch::{fetch, Fetched};
use super::placement::{Class, Targets};
use super::plan::{Offer, VersionId};
use super::space::{Admission, Usage, Write};

/// Transfers one pass starts per account. A version that does not fit is skipped without
/// counting, so one large file never keeps smaller ones that fit from being copied.
const PER_PASS: usize = 4;
/// How long a holder that sent a wrong proof or wrong bytes is skipped for that version.
pub const REJECT_FOR: Duration = Duration::from_secs(600);
/// How many intervals an unreachable holder is skipped for: 20 s at the default 2 s.
pub const BACK_OFF_INTERVALS: u32 = 10;
pub(crate) const UPDATED_BY: &str = "federation:media";

pub async fn run(engine: Arc<Engine>, stop: CancellationToken) {
    let mut tick = tokio::time::interval(engine.config.interval);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            () = stop.cancelled() => break,
            _ = tick.tick() => {}
        }
        // The pause file cuts this core off from every peer, bytes included (D80).
        if engine.paused() {
            continue;
        }
        for (account, local) in engine.active() {
            if let Err(error) = pass(
                &engine,
                &crate::federation::transport::Iroh,
                account,
                &local,
            )
            .await
            {
                tracing::debug!(%error, "media mirror pass ended");
            }
        }
    }
}

/// A wanted offer, its partial file and the holders to ask, in order.
pub(crate) struct Want {
    pub class: Class,
    pub offer: Offer,
    pub sources: Vec<NodeId>,
    pub partial: PathBuf,
}

async fn blocking<T: Send + 'static>(
    engine: &Arc<Engine>,
    f: impl FnOnce(&Engine) -> Result<T, Fault> + Send + 'static,
) -> Result<T, Fault> {
    let worker = engine.clone();
    crate::ambient::blocking(move || f(&worker))
        .await
        .map_err(|e| e.to_string())?
}

/// One mirror pass for one account, dialing holders through `dialer`.
pub(crate) async fn pass<D: Dialer>(
    engine: &Arc<Engine>,
    dialer: &D,
    account: AccountKey,
    local: &str,
) -> Result<(), Fault> {
    let mirror = engine.mirror().ok_or("no media mirror")?.clone();
    let owned = local.to_string();
    use crate::federation::sync::confirmation;
    let snapshot = if mirror.capabilities.holds_media {
        confirmation::placement(engine, dialer, account).await
    } else {
        confirmation::gather(engine, dialer, account).await
    };
    let (wants, targets, mut partials) =
        blocking(engine, move |e| e.media_settle(&account, &owned, &snapshot)).await?;
    mirror.retain_held_back(local, wants.iter().map(|w| &w.offer));
    let targets = Arc::new(targets);
    let mut budget = engine.config.media.turn_bytes;
    let back_off = engine.config.interval * BACK_OFF_INTERVALS;
    let mut started = 0;
    // Free space and copy bytes are read once and again only after the disk changes, so a
    // pass over many versions that do not fit costs arithmetic, not a store read each.
    let mut usage = blocking(engine, |e| e.media_usage()).await?;
    let mut measured = 0;
    for want in wants {
        if budget == 0 || started >= PER_PASS || mirror.out_of_space(back_off) {
            break;
        }
        // A started transfer changed the disk: read it again before the next decision.
        if measured != started {
            usage = blocking(engine, |e| e.media_usage()).await?;
            measured = started;
        }
        let version = want.offer.manifest.version.clone();
        let target = mirror.media.copy_path(
            &AccountId::new(local),
            &want.offer.origin.to_string(),
            &version,
            want.offer.manifest.format.as_deref(),
        );
        // A crash after the rename left the verified file in place: it becomes a copy.
        let recovered = !want.partial.exists() && target.is_file();
        let have = std::fs::metadata(&want.partial).map_or(0, |m| m.len());
        let write = if recovered {
            Write::Keep {
                uncounted: want.offer.manifest.bytes,
            }
        } else {
            Write::Copy {
                remaining: want.offer.manifest.bytes.saturating_sub(have),
            }
        };
        // D111, D158: the write must fit the limit and the reserve before any byte is asked for.
        let Some(admission) = admit(
            engine, dialer, account, local, &want, &targets, &mut usage, write,
        )
        .await?
        else {
            continue;
        };
        // A new transfer must fit beside the partials already held.
        if have == 0 && !recovered {
            if partials + want.offer.manifest.bytes > engine.config.media.partial_budget {
                continue;
            }
            partials += want.offer.manifest.bytes;
        }
        // One writer per partial: a peer stream may be filling the same one (D113).
        started += 1;
        let lock = mirror.partial_lock(&want.offer.manifest.digest);
        let _held = lock.lock().await;
        if !want.partial.exists() && target.is_file() {
            finish(
                dialer,
                engine,
                account,
                local,
                want.offer.clone(),
                want.partial.clone(),
                None,
                admission,
            )
            .await;
            continue;
        }
        let got = from_holders(engine, dialer, account, local, &want, budget, admission).await;
        budget = budget.saturating_sub(got);
    }
    Ok(())
}

/// Admit one wanted version's write (D158). A pinned or prefetched version that does not
/// fit may evict unprotected copies first (D112). A version that still does not fit is
/// noted as held back and gets no admission.
#[allow(clippy::too_many_arguments)]
async fn admit<D: Dialer>(
    engine: &Arc<Engine>,
    dialer: &D,
    account: AccountKey,
    local: &str,
    want: &Want,
    targets: &Arc<Targets>,
    usage: &mut Usage,
    write: Write,
) -> Result<Option<Admission>, Fault> {
    let mirror = engine.mirror().ok_or("no media mirror")?;
    let mut admitted = engine.media_admit_with(*usage, write)?;
    if let Err(short) = admitted {
        if want.class != Class::Fill {
            let (owned, wanted) = (local.to_string(), targets.clone());
            let snapshot =
                crate::federation::sync::confirmation::gather(engine, dialer, account).await;
            let made = blocking(engine, move |e| {
                e.media_make_room(&account, &owned, &wanted, short.bytes, &snapshot)
            })
            .await?;
            if made {
                *usage = blocking(engine, |e| e.media_usage()).await?;
                admitted = engine.media_admit_with(*usage, write)?;
            }
        }
    }
    match admitted {
        Ok(admission) => {
            mirror.clear_held_back(local, &want.offer);
            Ok(Some(admission))
        }
        Err(short) => {
            mirror.note_held_back(local, &want.offer, short);
            Ok(None)
        }
    }
}

/// Ask the holders of one wanted version in order until one completes or pauses the
/// transfer. Returns the bytes taken from the turn's budget.
async fn from_holders<D: Dialer>(
    engine: &Arc<Engine>,
    dialer: &D,
    account: AccountKey,
    local: &str,
    want: &Want,
    budget: u64,
    admission: Admission,
) -> u64 {
    let Some(mirror) = engine.mirror() else {
        return 0;
    };
    let version = &want.offer.manifest.version;
    for peer in &want.sources {
        if mirror.skipped(peer, version, engine.config.interval * BACK_OFF_INTERVALS) {
            continue;
        }
        match fetch(
            engine,
            dialer,
            *peer,
            account,
            &want.offer,
            &want.partial,
            budget,
            &admission,
        )
        .await
        {
            Ok(Fetched::Complete { got, source }) => {
                finish(
                    dialer,
                    engine,
                    account,
                    local,
                    want.offer.clone(),
                    want.partial.clone(),
                    source,
                    admission,
                )
                .await;
                return got;
            }
            Ok(Fetched::Paused { got }) => {
                if got > 0 {
                    return got;
                }
            }
            Ok(Fetched::Refused(reason)) => {
                mirror.note_unavailable(*peer, version);
                tracing::debug!(%peer, %reason, "media holder refused");
            }
            Ok(Fetched::Rejected(reason)) => mirror.reject(*peer, version, reason),
            Ok(Fetched::NoSpace) => {
                tracing::warn!(%version, "the disk filled during a copy; partial discarded");
                mirror.note_no_space();
                return 0;
            }
            Err(error) => {
                tracing::debug!(%peer, %error, "media holder unreachable");
                mirror.back_off(*peer);
            }
        }
    }
    0
}

/// Verify, check again and publish one completed transfer under its admission.
#[allow(clippy::too_many_arguments)]
async fn finish(
    dialer: &impl Dialer,
    engine: &Arc<Engine>,
    account: AccountKey,
    local: &str,
    offer: Offer,
    partial: PathBuf,
    from: Option<NodeId>,
    admission: Admission,
) {
    // Transfers can outlast the census that selected the version.
    let evidence = crate::federation::sync::confirmation::placement(engine, dialer, account).await;
    let local = local.to_string();
    let result = blocking(engine, move |e| {
        e.media_publish(
            &account,
            &local,
            &offer,
            &partial,
            from,
            Some(&evidence),
            &admission,
        )
    })
    .await;
    if let Err(error) = result {
        tracing::warn!(%error, "media copy not published");
    }
}

impl Engine {
    /// Step 1 of a pass (see the module comment).
    pub(crate) fn media_settle(
        &self,
        account: &AccountKey,
        local: &str,
        evidence: &crate::federation::sync::confirmation::Evidence,
    ) -> Result<(Vec<Want>, Targets, u64), Fault> {
        let mirror = self.mirror().ok_or("no media mirror")?;
        let local_id = AccountId::new(local);
        self.release_missing(account, &local_id)?;
        let (mut plan, members) = self.media_plan(account);
        evidence.select(self, account, &mut plan);
        let me = self.id();
        let files = mirror
            .media
            .held_files(&local_id)
            .map_err(|e| e.to_string())?;
        // A crash after publication rename but before the row commit leaves
        // no candidate to release. A withdrawal still owns that exact path.
        for ((origin, version), format) in &plan.withdrawn_formats {
            let path =
                mirror
                    .media
                    .copy_path(&local_id, &origin.to_string(), version, format.as_deref());
            if !files.iter().any(|f| f.absolute_path == path) {
                match std::fs::remove_file(path) {
                    Ok(()) => (),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                    Err(e) => return Err(e.to_string()),
                }
            }
        }
        // Withdrawal and interrupted release apply even on a non-holder.
        mirror
            .media
            .finish_releases(&local_id)
            .map_err(|e| e.to_string())?;
        let mut ready = BTreeSet::new();
        let mut retry = BTreeSet::new();
        let mut copies = Vec::new();
        for file in files.iter().filter(|f| f.status == MediaFileStatus::Ready) {
            let Provenance::Mirror { origin } = &file.provenance else {
                continue;
            };
            let Some(id): Option<VersionId> = origin.parse().ok().zip(file.mirror_version.clone())
            else {
                continue;
            };
            if plan.withdrawn.contains(&id) {
                self.release_copy(account, local, &file.id)?;
                continue;
            }
            match mirror.intact(file) {
                Ok(false) => self.release_copy(account, local, &file.id)?,
                Ok(true) => {
                    if file.playable {
                        ready.insert(id.clone());
                    }
                    copies.push((id, &file.id));
                }
                // Missing paths can be refilled. Never overwrite unreadable bytes.
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                Err(_) => {
                    retry.insert(id);
                }
            }
        }
        for (id, file) in copies {
            let replaced = plan
                .replacement(&id)
                .is_some_and(|current| ready.contains(current));
            if (!mirror.capabilities.holds_media || replaced)
                && evidence.can_release(&plan, &id, me)
            {
                self.release_copy(account, local, file)?;
            }
        }
        if !mirror.capabilities.holds_media {
            return Ok((Vec::new(), Targets::default(), 0));
        }
        let targets = self.media_targets(local);
        ready.extend(retry);
        let partials = mirror.media.mirror_partials(&local_id);
        std::fs::create_dir_all(&partials).map_err(|e| e.to_string())?;
        let wanted: Vec<&Offer> = plan
            .wanted(&me)
            .filter(|o| !ready.contains(&(o.origin, o.manifest.version.clone())))
            .collect();
        let keep: BTreeSet<String> = wanted
            .iter()
            .map(|o| format!("{}.partial", o.manifest.digest))
            .collect();
        // The partial budget counts the partials held; the pass checks a new transfer against
        // it when it would start one, so a version that never starts reserves nothing.
        let mut used = 0u64;
        for entry in std::fs::read_dir(&partials)
            .map_err(|e| e.to_string())?
            .flatten()
        {
            let name = entry.file_name().to_string_lossy().into_owned();
            if keep.contains(&name) {
                used += entry.metadata().map_or(0, |m| m.len());
            } else {
                let _ = std::fs::remove_file(entry.path());
            }
        }
        let mut wants = Vec::new();
        for offer in wanted {
            let partial = partials.join(format!("{}.partial", offer.manifest.digest));
            let mut sources = plan.sources(me, offer);
            sources.retain(|n| members.contains(n));
            wants.push(Want {
                class: targets.class(
                    &offer.origin.to_string(),
                    &offer.manifest.version,
                    &offer.manifest.track,
                ),
                offer: offer.clone(),
                sources,
                partial,
            });
        }
        // D112: pins first, then the next tracks of sessions hosted here, then the rest.
        wants.sort_by_key(|w| w.class);
        Ok((wants, targets, used))
    }

    /// Step 3 of a pass (see the module comment). Only a write the storage setting admitted
    /// as a copy (`space::Write::Copy` or `Keep`) may become one (D158).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn media_publish(
        &self,
        account: &AccountKey,
        local: &str,
        offer: &Offer,
        partial: &std::path::Path,
        from: Option<NodeId>,
        evidence: Option<&crate::federation::sync::confirmation::Evidence>,
        admission: &Admission,
    ) -> Result<(), Fault> {
        if !admission.keeps() {
            return Err("a stream file's admission does not admit a copy".into());
        }
        let mirror = self.mirror().ok_or("no media mirror")?;
        let local_id = AccountId::new(local);
        let manifest = &offer.manifest;
        if partial.try_exists().map_err(|e| e.to_string())? {
            let intact =
                crate::media::store::matches_digest(partial, &manifest.digest, manifest.bytes)
                    .map_err(|e| e.to_string())?;
            if !intact {
                let _ = std::fs::remove_file(partial);
                if let Some(peer) = from {
                    mirror.reject(peer, &manifest.version, "digest");
                }
                return Err(format!(
                    "version {} does not match its manifest",
                    manifest.version
                ));
            }
        }
        // Check again: still a member, and the offer is still current with the same proof.
        let member = self.active().iter().any(|(a, _)| a == account);
        let (mut now, _) = self.media_plan(account);
        if let Some(e) = evidence {
            e.select(self, account, &mut now);
        }
        let current = now
            .current
            .get(&(offer.origin, manifest.version.clone()))
            .is_some_and(|o| o.proof == offer.proof);
        if !member || !current {
            let _ = std::fs::remove_file(partial);
            return Err(format!(
                "version {} is no longer current here; not published",
                manifest.version
            ));
        }
        let proof = serde_json::to_string(&offer.proof).map_err(|e| e.to_string())?;
        let id = mirror
            .media
            .publish_copy(
                &local_id,
                CopyInput {
                    track_id: manifest.track.clone(),
                    origin: offer.origin.to_string(),
                    version: manifest.version.clone(),
                    digest: manifest.digest.clone(),
                    bytes: manifest.bytes,
                    format: manifest.format.clone(),
                    fidelity: manifest.fidelity(),
                    proof,
                },
                partial,
                UPDATED_BY,
            )
            .map_err(|e| e.to_string())?;
        mirror.note_published();
        mirror.clear_held_back(local, offer);
        // Replacement: the older copies of this (origin, track) go only now.
        let origin = offer.origin.to_string();
        for file in mirror
            .media
            .held_files(&local_id)
            .map_err(|e| e.to_string())?
        {
            let older = file.id != id
                && file.status == MediaFileStatus::Ready
                && file.track_id.as_deref() == Some(manifest.track.as_str())
                && file.provenance
                    == (Provenance::Mirror {
                        origin: origin.clone(),
                    });
            if older
                && mirror.intact(&file).is_ok()
                && file.mirror_version.as_ref().is_some_and(|version| {
                    evidence.is_some_and(|e| {
                        e.can_release(&now, &(offer.origin, version.clone()), self.id())
                    })
                })
            {
                self.release_copy(account, local, &file.id)?;
            }
        }
        self.wake.notify_one();
        Ok(())
    }
}
