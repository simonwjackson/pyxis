//! Where copies may go on this core: disk space (D111), and what fills it in which order,
//! with eviction (D112).

use std::collections::BTreeSet;

use crate::db::store::AccountId;
use crate::federation::engine::{Engine, Fault};
use crate::federation::records::{AccountKey, NodeId};
use crate::media::{HeldFile, MediaFileStatus, Provenance};

use super::pins::{select, Pin, Selected};
use super::space::{disk, shortfall};
use super::transfer::UPDATED_BY;

impl Engine {
    /// Bytes of copies this core keeps, over every bound account (the hard limit counts
    /// them all).
    pub(crate) fn media_copy_bytes(&self) -> Result<u64, Fault> {
        let mirror = self.mirror().ok_or("no media mirror")?;
        let mut total = 0;
        for (_, local) in self.active() {
            total += mirror
                .media
                .held_files(&AccountId::new(&local))
                .map_err(|e| e.to_string())?
                .iter()
                .filter(|f| {
                    f.status == MediaFileStatus::Ready
                        && matches!(f.provenance, Provenance::Mirror { .. })
                })
                .map(|f| f.bytes)
                .sum::<u64>();
        }
        Ok(total)
    }

    /// Bytes that must be freed before `need` more bytes may be written for a copy; 0 when
    /// they fit beside the reserve and inside the limit (D111).
    pub(crate) fn media_shortfall(&self, _local: &str, need: u64) -> Result<u64, Fault> {
        let mirror = self.mirror().ok_or("no media mirror")?;
        let root = mirror.media.media_root();
        let disk = disk(&root).map_err(|e| format!("free space of {}: {e}", root.display()))?;
        Ok(shortfall(
            &self.config.media,
            disk,
            self.media_copy_bytes()?,
            need,
        ))
    }
}

/// Why a version is wanted here, in the order space goes to them (D112).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Class {
    /// A pin selects it: copied first, never evicted.
    Pinned,
    /// One of the next tracks of a session hosted here.
    Prefetch,
    /// Everything else permitted, until the reserve.
    Fill,
}

/// What this core's pins and sessions ask for now.
#[derive(Debug, Default, Clone)]
pub struct Targets {
    pub pinned: Selected,
    /// Each pin with what it selects, to name the pins that do not fit.
    pub pins: Vec<(Pin, Selected)>,
    pub prefetch: BTreeSet<String>,
}

impl Targets {
    pub fn class(&self, origin: &str, version: &str, track: &str) -> Class {
        if self.pinned.tracks.contains(track)
            || self
                .pinned
                .versions
                .contains(&(origin.to_string(), version.to_string()))
        {
            Class::Pinned
        } else if self.prefetch.contains(track) {
            Class::Prefetch
        } else {
            Class::Fill
        }
    }
}

/// The copies to evict so that `need` bytes come free, least recently played first, or
/// `None` when every evictable copy together is not enough. Never a copy a pin or the
/// prefetch protects, never this core's own original (only mirror copies are considered),
/// and never a version no other member holds: eviction must not lose the last copy.
pub fn evictions<'a>(
    files: &'a [HeldFile],
    targets: &Targets,
    held_elsewhere: impl Fn(&HeldFile) -> bool,
    need: u64,
) -> Option<Vec<&'a HeldFile>> {
    let mut candidates: Vec<&HeldFile> = files
        .iter()
        .filter(|f| f.status == MediaFileStatus::Ready)
        .filter(|f| {
            let Provenance::Mirror { origin } = &f.provenance else {
                return false;
            };
            let track = f.track_id.as_deref().unwrap_or_default();
            let version = f.mirror_version.as_deref().unwrap_or_default();
            targets.class(origin, version, track) == Class::Fill
        })
        .filter(|f| held_elsewhere(f))
        .collect();
    candidates.sort_by(|a, b| {
        a.last_accessed_at
            .cmp(&b.last_accessed_at)
            .then_with(|| a.id.cmp(&b.id))
    });
    let mut freed = 0;
    let mut chosen = Vec::new();
    for file in candidates {
        if freed >= need {
            break;
        }
        freed += file.bytes;
        chosen.push(file);
    }
    (freed >= need).then_some(chosen)
}

impl Engine {
    /// What this core's pins and hosted sessions ask for, for one local account.
    pub(crate) fn media_targets(&self, local: &str) -> Targets {
        let Some(mirror) = self.mirror() else {
            return Targets::default();
        };
        let mut targets = Targets::default();
        if let Some(library) = mirror.library.get() {
            for pin in mirror.pins.list(local) {
                let selected = select(library, &pin);
                targets
                    .pinned
                    .tracks
                    .extend(selected.tracks.iter().cloned());
                targets
                    .pinned
                    .versions
                    .extend(selected.versions.iter().cloned());
                targets.pins.push((pin, selected));
            }
        }
        if let Some(sessions) = mirror.sessions.get() {
            targets.prefetch = sessions
                .upcoming_track_ids(&AccountId::new(local), self.config.media.prefetch_tracks)
                .unwrap_or_default()
                .into_iter()
                .collect();
        }
        targets
    }

    /// Release one copy in two steps (D112): stop playing it and mark it released, sign the
    /// release in this core's log, and only then remove its bytes. A crash in between leaves
    /// bytes that the next release or settle removes.
    pub(crate) fn release_copy(
        &self,
        account: &AccountKey,
        local: &str,
        file: &str,
    ) -> Result<(), Fault> {
        let mirror = self.mirror().ok_or("no media mirror")?;
        let local_id = AccountId::new(local);
        mirror
            .media
            .begin_release(&local_id, file, UPDATED_BY)
            .map_err(|e| e.to_string())?;
        self.export(account)?;
        mirror
            .media
            .finish_releases(&local_id)
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    /// Free `need` bytes for a pinned or prefetched version by evicting unprotected copies
    /// least recently played first. Returns whether that was possible.
    pub(crate) fn media_make_room(
        &self,
        account: &AccountKey,
        local: &str,
        targets: &Targets,
        need: u64,
        evidence: &crate::federation::sync::confirmation::Evidence,
    ) -> Result<bool, Fault> {
        let mirror = self.mirror().ok_or("no media mirror")?;
        let files = mirror
            .media
            .held_files(&AccountId::new(local))
            .map_err(|e| e.to_string())?;
        let (plan, _) = self.media_plan(account);
        let me = self.id();
        let held_elsewhere = |file: &HeldFile| {
            let Provenance::Mirror { origin } = &file.provenance else {
                return false;
            };
            origin
                .parse::<NodeId>()
                .ok()
                .zip(file.mirror_version.clone())
                .is_some_and(|id| {
                    evidence.can_release(&plan, &id, me) && mirror.intact(file).is_ok()
                })
        };
        let Some(chosen) = evictions(&files, targets, held_elsewhere, need) else {
            return Ok(false);
        };
        for file in chosen {
            tracing::info!(file = %file.id, "evicting a copy to make room (D112)");
            self.release_copy(account, local, &file.id)?;
            mirror.note_evicted();
        }
        Ok(true)
    }
}

impl Engine {
    /// Whether `bytes` more of copies stay inside the optional hard limit (D111).
    pub(crate) fn media_within_limit(&self, bytes: u64) -> Result<bool, Fault> {
        Ok(match self.config.media.limit_bytes {
            None => true,
            Some(limit) => self.media_copy_bytes()? + bytes <= limit,
        })
    }
}

impl Engine {
    /// The media filesystem's free space and the bytes of copies here, read once (D111).
    pub(crate) fn media_space(&self) -> Result<(super::space::Disk, u64), Fault> {
        let mirror = self.mirror().ok_or("no media mirror")?;
        let root = mirror.media.media_root();
        let disk = disk(&root).map_err(|e| format!("free space of {}: {e}", root.display()))?;
        Ok((disk, self.media_copy_bytes()?))
    }
}
