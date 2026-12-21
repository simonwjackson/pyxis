//! Media convergence: permitted files reach every live member, withdrawn ones leave, a
//! copy plays on its canonical track also after a merging core is gone, and every track
//! without a local copy reports unavailable. Playability is judged only by `/stream`.

use std::collections::{BTreeMap, BTreeSet};

use crate::db::store::AccountId;

use super::ready::disk_digests;
use super::world::World;

impl World {
    /// On replay distinguish a wrong track or failed stream from missing bytes.
    pub(super) fn debug_media(&self, a: usize, c: usize, local: &str) {
        if std::env::var_os("PYXIS_FEDSIM_DEBUG").is_none() {
            return;
        }
        let account = AccountId::new(local);
        let disk = disk_digests(&self.cores[c].dir);
        self.cores[c].observe(|state, engine| {
            let aliases = crate::db::aliases::track_aliases(&engine.store, &account);
            eprintln!(
                "evidence step {} account {a} c{c} aliases {aliases:?}",
                self.step
            );
            for file in state.media.held_files(&account).unwrap_or_default() {
                let present = disk.contains(&file.checksum);
                eprintln!(
                    "row {:?} {:?} playable={} on_disk={present} digest={}",
                    file.track_id, file.status, file.playable, file.checksum
                );
            }
        });
    }

    /// The canonical track of an imported track: follow the alias tombstones (track id to
    /// successor) that the live members hold. Whether the merge chose the right album is
    /// checked on its own (D55, `converge_albums`); here the question is only whether the
    /// bytes play where the alias points.
    pub(super) fn successors(&self, a: usize) -> BTreeMap<String, String> {
        let mut successors: BTreeMap<String, String> = BTreeMap::new();
        for m in self.live_members(a) {
            for (old, successor) in self.snapshot_retired(a, m) {
                if let Some(successor) = successor {
                    successors.insert(old, successor);
                }
            }
        }
        successors
    }
}

pub(super) fn canonical(successors: &BTreeMap<String, String>, track: &str) -> String {
    let mut current = track.to_string();
    for _ in 0..16 {
        match successors.get(&current) {
            Some(next) => current = next.clone(),
            None => break,
        }
    }
    current
}

impl World {
    pub(super) async fn converge_media(&mut self, a: usize) {
        let step = self.step;
        let successors = self.successors(a);
        let members = self.live_members(a);
        let digests: BTreeMap<usize, BTreeSet<String>> = members
            .iter()
            .map(|&m| (m, disk_digests(&self.cores[m].dir)))
            .collect();
        let originals: Vec<_> = self
            .oracle
            .originals
            .iter()
            .filter(|o| o.account == a)
            .cloned()
            .collect();
        // Granted originals grouped by (origin, canonical track): one current version each.
        let mut groups: BTreeMap<(usize, String), Vec<String>> = BTreeMap::new();
        let mut first: BTreeMap<(usize, String), usize> = BTreeMap::new();
        for o in originals.iter().filter(|o| o.granted) {
            self.oracle.count(match o.provenance {
                "providerDownload" => "mediaCopied.providerDownload",
                "operatorImport" => "mediaCopied.operatorImport",
                _ => "mediaCopied.grantedUnknown",
            });
            let track = canonical(&successors, &o.track);
            groups
                .entry((o.core, track.clone()))
                .or_default()
                .push(o.digest.clone());
            let at = first.entry((o.core, track)).or_insert(o.step);
            *at = (*at).min(o.step);
        }
        for ((origin, track), group) in &groups {
            let at = first[&(*origin, track.clone())];
            let anywhere = members
                .iter()
                .any(|m| group.iter().any(|d| digests[m].contains(d)));
            for &m in &members {
                self.oracle.count("permittedMediaReachesMembers");
                if group.iter().any(|d| digests[&m].contains(d)) {
                    continue;
                }
                // Every copy that could serve it is a file a fault corrupted on disk.
                let corrupt_only = self
                    .oracle
                    .originals
                    .iter()
                    .filter(|o| group.contains(&o.digest))
                    .all(|o| self.cores[o.core].gone || self.corrupted_on(o.core));
                // The versions of this group, by the origin's file ids.
                let files: Vec<String> = self
                    .oracle
                    .originals
                    .iter()
                    .filter(|o| o.core == *origin && group.contains(&o.digest))
                    .map(|o| format!("m/{}/", o.file))
                    .collect();
                let cut = self.cut_shown(a, m, &BTreeSet::from([*origin]), &|entry, _| {
                    entry["domain"] == "media"
                        && entry["key"]
                            .as_str()
                            .is_some_and(|k| files.iter().any(|f| k.starts_with(f.as_str())))
                });
                if !anywhere && self.lost_with_disk_media(*origin, at) {
                    self.oracle.limit("C.bytesOnlyOnALostDisk");
                } else if self.removed_alive(a, origin) {
                    self.oracle.limit("B.removedCoresWriteKeptByStaleMember");
                } else if cut {
                    // The origin's manifest was cut by a removal before this member held it.
                    self.oracle.limit("B.removalCutAWriteAnotherMemberHeld");
                } else if corrupt_only && !self.oracle.corrupted.is_empty() {
                    self.oracle.limit("disk.everyHolderCorrupted");
                } else {
                    self.oracle.violate(
                        step,
                        "permittedMediaReachesMembers",
                        format!("c{m} lacks every permitted version of {track} from c{origin}"),
                    );
                }
            }
        }
        for o in originals.iter().filter(|o| !o.granted && o.ever_granted) {
            // A withdrawal written on an origin whose disk is gone before it synced is lost
            // with it (limit C); the copies it would have released stay.
            let hex = self.accounts[a].key.map(|k| k.hex()).unwrap_or_default();
            let prefix = format!("w/{}/", o.file);
            let reached = members.iter().any(|&m| {
                super::ready::durable_records(&self.cores[m].dir, &hex)
                    .iter()
                    .any(|r| r.3.starts_with(&prefix))
            });
            if !reached
                && !o.withdrawals.is_empty()
                && o.withdrawals
                    .iter()
                    .all(|step| self.rolled_back(o.core, *step))
            {
                self.oracle.limit("C.withdrawalErasedByRestore");
                continue;
            }
            if self.cores[o.core].gone && !reached {
                self.oracle.limit("C.withdrawalOnlyOnALostDisk");
                continue;
            }
            for &m in members.iter().filter(|&&m| m != o.core) {
                self.oracle.count("withdrawalReachesCopies");
                let withdrawal = format!("w/{}/", o.file);
                let cut = self.cut_shown(a, m, &BTreeSet::from([o.core]), &|entry, _| {
                    entry["domain"] == "media"
                        && entry["key"]
                            .as_str()
                            .is_some_and(|k| k.starts_with(withdrawal.as_str()))
                });
                if digests[&m].contains(&o.digest) && self.removed_alive(a, o.core) {
                    // A removed origin's withdrawal is a post-removal record: limit B.
                    self.oracle.limit("B.removedCoresWriteKeptByStaleMember");
                } else if digests[&m].contains(&o.digest) && cut {
                    self.oracle.limit("B.removalCutAWriteAnotherMemberHeld");
                } else if digests[&m].contains(&o.digest) {
                    self.oracle.violate(
                        step,
                        "withdrawalReachesCopies",
                        format!(
                            "c{m} still holds a copy of withdrawn {} from c{}",
                            o.file, o.core
                        ),
                    );
                }
            }
        }
        self.converge_playback(a, &members).await;
    }

    /// Lost with the origin's disk (C). Readiness is judged when it said ready.
    fn lost_with_disk_media(&mut self, origin: usize, at: usize) -> bool {
        self.lost(origin, at)
    }

    /// `/stream` agrees with the listing: a track listed as playable serves the exact
    /// bytes of a permitted original mapped to it, an aliased copy plays on its canonical
    /// track, and a track with no local file is listed unavailable.
    async fn converge_playback(&mut self, a: usize, members: &[usize]) {
        let step = self.step;
        let successors = self.successors(a);
        for &m in members {
            let (local, token) = self.local(a, m).unwrap();
            let Some(albums) = self.albums_on(a, m) else {
                continue;
            };
            let rows: BTreeSet<String> = self.cores[m]
                .observe(|state, _| {
                    state
                        .media
                        .held_files(&AccountId::new(&local))
                        .unwrap_or_default()
                })
                .unwrap_or_default()
                .into_iter()
                .filter(|f| f.status == crate::media::MediaFileStatus::Ready)
                .filter_map(|f| f.track_id)
                .collect();
            for track in albums
                .iter()
                .flat_map(|al| al["tracks"].as_array().cloned().unwrap_or_default())
            {
                let id = track["id"].as_str().unwrap_or_default().to_string();
                let status = track["playableFormat"]["status"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string();
                self.oracle.count("unavailableReportedHonestly");
                // A member's verified copy is a remote candidate (D113): listed `atFetch`
                // with no local file, and judged below only by what `/stream` serves.
                let peer = status == "atFetch" && !rows.contains(&id);
                if peer {
                    self.oracle.count("peerPlaybackThroughStream");
                }
                if status != "unavailable" && !rows.contains(&id) && !peer {
                    self.oracle.violate(
                        step,
                        "unavailableReportedHonestly",
                        format!("c{m} lists {id} as {status} with no local file"),
                    );
                }
                if status == "unavailable" && rows.contains(&id) {
                    continue;
                }
                let Some((code, body)) = self.cores[m].play(&token, &id).await else {
                    continue;
                };
                if code != 200 {
                    if (status == "known" || peer) && !self.corrupted_on(m) {
                        self.oracle.violate(
                            step,
                            "unavailableReportedHonestly",
                            format!("c{m} lists {id} as playable but /stream answers {code}"),
                        );
                    }
                    continue;
                }
                let digest = blake3::hash(&body).to_hex().to_string();
                let source = self
                    .oracle
                    .originals
                    .iter()
                    .find(|o| o.digest == digest && o.account == a)
                    .cloned();
                match source {
                    Some(o) if o.ever_granted || o.core == m => {
                        let canonical = canonical(&successors, &o.track);
                        if canonical != id {
                            self.debug_media(a, m, &local);
                            self.oracle.violate(
                                step,
                                "aliasedCopyPlaysOnCanonical",
                                format!(
                                    "c{m} plays bytes of {} (canonical {canonical}) for {id}",
                                    o.track
                                ),
                            );
                        } else if o.track != id && o.core != m && self.cores[o.core].gone {
                            self.oracle.count("aliasedCopyPlaysAfterMergingCoreGone");
                        }
                    }
                    _ => self.oracle.violate(
                        step,
                        "onlyVerifiedMediaPlays",
                        format!("c{m} serves {id} with bytes that are no permitted original"),
                    ),
                }
            }
        }
    }

    pub(super) fn corrupted_on(&self, m: usize) -> bool {
        let dir = &self.cores[m].dir;
        self.oracle.corrupted.iter().any(|p| p.starts_with(dir))
    }
}
