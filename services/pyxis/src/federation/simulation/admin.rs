//! Operator work: removal and fresh pairing, conflict resolution, readiness, retiring a
//! core, and the media operator's imports and permits.

use rand::Rng;
use serde_json::{json, Value};

use crate::db::store::AccountId;
use crate::media::{LocalCandidateInput, Provenance};

use super::oracle::Original;
use super::world::{ok, World};

impl World {
    pub(super) fn member(&self, a: usize, core: usize) -> bool {
        let Some(key) = self.accounts[a].key else {
            return false;
        };
        let me = self.node(core);
        self.cores[core]
            .observe(|_, e| e.read(|s| s.binding(&key).is_some_and(|b| b.roster.is_member(&me))))
            .unwrap_or(false)
    }

    pub(super) async fn op_remove(&mut self, core: u8, a: u8, target: u8) {
        let a = a as usize;
        let Some(r) = self.pick_up(core).filter(|&c| self.member(a, c)) else {
            return;
        };
        let t = target as usize % self.cores.len();
        if t == r || !self.accounts[a].local.contains_key(&t) {
            return;
        }
        // Keep two members that are not switched off for good.
        let others = self
            .alive()
            .into_iter()
            .filter(|&c| {
                c != t
                    && self.accounts[a].local.contains_key(&c)
                    && !self.oracle.removed[a].contains_key(&c)
            })
            .count();
        if others < 2 {
            return;
        }
        let local = self.accounts[a].local[&r].clone();
        let node = self.node(t).to_string();
        let answer = self.cores[r]
            .operate(json!({ "op": "remove", "account": local, "node": node }))
            .await;
        self.reap();
        // A remover that stopped during the call may have written the removal.
        if answer.is_ok() || !self.cores[r].is_up() {
            let step = self.step;
            self.oracle.removed[a].insert(t, step);
            self.oracle.ever_removed[a].insert(t);
            self.oracle.removed_at[a].entry(t).or_insert(step);
        }
    }

    /// A removed core returns only through a fresh pairing through a current member.
    pub(super) async fn op_repair(&mut self, core: u8, a: u8) {
        let a = a as usize;
        let removed: Vec<usize> = self.oracle.removed[a]
            .keys()
            .copied()
            .filter(|&c| self.cores[c].is_up())
            .collect();
        if removed.is_empty() {
            return;
        }
        let joiner = removed[core as usize % removed.len()];
        let Some(host) = self
            .up()
            .into_iter()
            .find(|&c| c != joiner && self.member(a, c))
        else {
            return;
        };
        if self.pair(a, host, joiner).await.is_ok() {
            self.oracle.removed[a].remove(&joiner);
            self.oracle.repaired += 1;
        }
        self.reap();
    }

    /// The conflicts of account `a` on a core, through `account.conflicts.list`.
    pub(super) fn conflicts_on(&self, a: usize, core: usize) -> Option<Value> {
        let (_, token) = self.local(a, core)?;
        let listed =
            self.cores[core].observe_rpc(Some(&token), "account.conflicts.list", json!({}));
        ok(&listed).cloned()
    }

    pub(super) fn op_resolve(&mut self, core: u8, a: u8, pick: u8) {
        let a = a as usize;
        let Some(c) = self.pick_up(core).filter(|&c| self.local(a, c).is_some()) else {
            return;
        };
        let Some(listed) = self.conflicts_on(a, c) else {
            return;
        };
        let entries: Vec<Value> = listed.as_array().cloned().unwrap_or_default();
        if entries.is_empty() {
            return;
        }
        let entry = &entries[pick as usize % entries.len()];
        let alternatives = entry["alternatives"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        if alternatives.is_empty() {
            return;
        }
        let choice = alternatives[self.rng.gen_range(0..alternatives.len())]["id"].clone();
        let (_, token) = self.local(a, c).unwrap();
        let answer = self.cores[c].rpc(
            Some(&token),
            "account.conflict.resolve",
            json!({ "domain": entry["domain"], "key": entry["key"], "choice": choice }),
        );
        self.reap();
        // `account.conflict.resolve` answers `resolved` (not `ready`) when it wrote the choice.
        if answer["outcome"]["status"] == "resolved" {
            // A resolution supersedes every alternative it saw, settings included.
            if entry["key"] == "settings/account" {
                let seen: Vec<Vec<String>> = alternatives
                    .iter()
                    .filter_map(|x| {
                        serde_json::from_value(x["value"]["value"]["sourcePriority"].clone()).ok()
                    })
                    .collect();
                self.oracle.settings_maybe[a].push(seen);
            }
            self.oracle
                .resolved
                .insert(format!("{}:{}", entry["domain"], entry["key"]));
            let text = entry.to_string();
            for (external, ledger) in self.oracle.albums[a].iter_mut() {
                if text.contains(&format!("\"{external}\"")) {
                    ledger.resolved = true;
                }
            }
        }
    }

    /// Ask readiness; a `ready` answer is checked at once against the other members.
    pub(super) async fn op_readiness(&mut self, core: u8, a: u8) -> bool {
        let a = a as usize;
        let Some(c) = self.pick_up(core).filter(|&c| self.member(a, c)) else {
            return false;
        };
        let local = self.accounts[a].local[&c].clone();
        let Ok(report) = self.cores[c]
            .operate(json!({ "op": "readiness", "account": local }))
            .await
        else {
            return false;
        };
        if report["ready"] == true {
            let step = self.step;
            self.oracle.ready.push((step, c, a));
            self.check_ready(c, a).await;
            return true;
        }
        false
    }

    /// The operator retires a core: sync and copy until readiness says ready for every
    /// account it holds, then switch it off for good. Retiring is refused when fewer than
    /// two cores would stay.
    pub(super) async fn op_retire(&mut self, core: u8) {
        let Some(c) = self.pick_up(core) else { return };
        if self.alive().len() <= 2 {
            return;
        }
        let accounts: Vec<usize> = (0..2).filter(|&a| self.member(a, c)).collect();
        for _ in 0..8 {
            self.gossip().await;
            for m in self.up() {
                self.cores[m].media_pass().await;
                self.net.settle().await;
            }
            self.reap();
            if !self.cores[c].is_up() {
                return;
            }
            let mut ready = true;
            for &a in &accounts {
                let index = self.up().iter().position(|&u| u == c).unwrap_or(0) as u8;
                ready &= self.op_readiness(index, a as u8).await;
            }
            if ready {
                self.oracle.retired_ready.insert(c);
                self.switch_off(c);
                return;
            }
        }
        self.notes.push(format!(
            "step {}: c{c} never became ready to retire",
            self.step
        ));
    }

    /// Switched off for good: the disk is gone with it.
    pub(super) fn switch_off(&mut self, c: usize) {
        let net = self.net.clone();
        self.cores[c].crash(&net);
        self.cores[c].gone = true;
        let step = self.step;
        self.oracle.gone.insert(c, step);
    }

    pub(super) fn op_destroy(&mut self, core: u8) {
        let c = core as usize % self.cores.len();
        if self.cores[c].gone || self.alive().len() <= 2 {
            return;
        }
        self.switch_off(c);
    }

    /// Two cores of one account add the same upstream album while cut apart, each imports
    /// a permitted file for its own copy of a track, and they meet: the merge makes one
    /// album, and one core's tracks become aliases (D55). Then one may leave for good.
    pub(super) async fn op_alias_merge(&mut self, a: u8, b: u8, account: u8, retire: u8) {
        let acc = account as usize;
        let up: Vec<usize> = self
            .up()
            .into_iter()
            .filter(|&c| self.member(acc, c))
            .collect();
        if up.len() < 2 {
            return;
        }
        let x = up[a as usize % up.len()];
        let y = up[(a as usize + 1 + b as usize % (up.len() - 1)) % up.len()];
        let (nx, ny) = (self.node(x), self.node(y));
        let was_cut = self.net.is_cut(nx, ny);
        self.net.partition(nx, ny, true);
        let external = 100 + (self.draw() % 100) as u8;
        let index = |w: &World, c: usize| w.up().iter().position(|&u| u == c).unwrap_or(0) as u8;
        for (core, position) in [(x, 0u8), (y, 1u8)] {
            self.op_album_add(index(self, core), account, external);
            let tracks: Vec<String> = self.oracle.albums[acc]
                .get(&format!("ext-{external}"))
                .and_then(|l| {
                    l.adds
                        .iter()
                        .find(|(c, ..)| *c == core)
                        .map(|(_, _, _, t)| t.clone())
                })
                .unwrap_or_default();
            let Some(track) = tracks.get(position as usize) else {
                continue;
            };
            let all: Vec<String> = self.oracle.albums[acc]
                .values()
                .flat_map(|l| {
                    l.adds
                        .iter()
                        .filter(|(c, ..)| *c == core)
                        .flat_map(|(_, _, _, t)| t.clone())
                })
                .collect();
            let pick = all.iter().position(|t| t == track).unwrap_or(0) as u8;
            self.op_media_publish(index(self, core), account, pick);
        }
        if !was_cut {
            self.net.partition(nx, ny, false);
        }
        for _ in 0..3 {
            self.round(x, y).await;
            self.round(y, x).await;
            for c in [x, y] {
                self.cores[c].export();
                self.cores[c].media_pass().await;
                self.net.settle().await;
            }
        }
        self.reap();
        match retire {
            1 if self.cores[x].is_up() => self.op_retire(index(self, x)).await,
            2 if self.cores[y].is_up() => self.op_retire(index(self, y)).await,
            3 => self.op_destroy(x as u8),
            _ => {}
        }
    }

    // ----- media operator -----

    /// The operator imports one of their own files for a track this core holds.
    pub(super) fn op_media_publish(&mut self, core: u8, a: u8, track: u8) {
        let a = a as usize;
        let Some(c) = self.pick_up(core).filter(|&c| self.local(a, c).is_some()) else {
            return;
        };
        let tracks: Vec<String> = self.oracle.albums[a]
            .values()
            .flat_map(|l| {
                l.adds
                    .iter()
                    .filter(|(core, ..)| *core == c)
                    .flat_map(|(_, _, _, t)| t.clone())
            })
            .collect();
        if tracks.is_empty() {
            return;
        }
        let track = tracks[track as usize % tracks.len()].clone();
        let n = self.oracle.originals.len();
        let header = format!("PYXSIM:{}:{n}:", self.accounts[a].name);
        let mut bytes = header.clone().into_bytes();
        let len = self.rng.gen_range(40_000..140_000usize);
        bytes.extend((0..len).map(|_| self.rng.gen::<u8>()));
        // The operator's own file, a Soulseek download, or a row of unknown origin.
        let (kind, provenance) = match self.rng.gen_range(0..10) {
            0..=5 => ("operatorImport", Provenance::OperatorImport),
            6..=8 => (
                "providerDownload",
                Provenance::ProviderDownload {
                    plugin_id: "soulseek".into(),
                },
            ),
            _ => ("unknown", Provenance::Unknown),
        };
        let source = self.cores[c].dir.join(format!("import-{n}.flac"));
        if std::fs::write(&source, &bytes).is_err() {
            return;
        }
        let (local, _) = self.local(a, c).unwrap();
        let imported = self.cores[c].inside(|state, _| {
            state.media.import_local_candidate_from(
                &AccountId::new(&local),
                &track,
                &source,
                LocalCandidateInput::lossless("flac", false),
                provenance,
                "operator:sim",
            )
        });
        let _ = std::fs::remove_file(&source);
        self.reap();
        if let Some(Ok(file)) = imported {
            let digest = blake3::hash(&bytes).to_hex().to_string();
            let mut wire = self.oracle.wire.lock().expect("wire");
            if !super::oracle::copyable(kind) {
                wire.local_only.push(header.clone().into_bytes());
            }
            wire.accounts[a].2.push(header.into_bytes());
            drop(wire);
            self.oracle.originals.push(Original {
                account: a,
                core: c,
                track,
                file: file.media_file_id,
                step: self.step,
                provenance: kind,
                digest,
                granted: super::oracle::copyable(kind),
                ever_granted: super::oracle::copyable(kind),
                withdrawals: Vec::new(),
            });
        }
    }

    /// Withdraw (`permit: false`) or grant again an original on its own core.
    pub(super) async fn op_media_permit(&mut self, a: u8, file: u8, permit: bool) {
        let a = a as usize;
        let mine: Vec<usize> = (0..self.oracle.originals.len())
            .filter(|&i| self.oracle.originals[i].account == a)
            .collect();
        if mine.is_empty() {
            return;
        }
        let i = mine[file as usize % mine.len()];
        let c = self.oracle.originals[i].core;
        if !self.cores[c].is_up() {
            return;
        }
        let local = self.accounts[a].local[&c].clone();
        let id = self.oracle.originals[i].file.clone();
        let answer = self.cores[c]
            .operate(json!({ "op": "mediaPermit", "account": local, "file": id, "permit": permit }))
            .await;
        self.reap();
        if answer.is_ok() {
            let original = &mut self.oracle.originals[i];
            if !permit && original.ever_granted {
                original.withdrawals.push(self.step);
            }
            original.granted = permit;
            original.ever_granted |= permit;
            if permit {
                let header = format!("PYXSIM:{}:{i}:", self.accounts[a].name).into_bytes();
                self.oracle
                    .wire
                    .lock()
                    .expect("wire")
                    .local_only
                    .retain(|n| *n != header);
            }
        }
    }
}

impl World {
    /// A provider fails before its first byte (D88 in the integration plan): a provider
    /// candidate that outranks the local file of a track, for a plugin that is not
    /// running, so its stream fails at once. `/stream` must serve verified local bytes:
    /// a permitted original of this account, or this core's own original.
    pub(super) async fn op_provider_fails(&mut self, core: u8, a: u8, track: u8) {
        let a = a as usize;
        let Some(c) = self.pick_up(core).filter(|&c| self.local(a, c).is_some()) else {
            return;
        };
        let (local, token) = self.local(a, c).unwrap();
        let account = AccountId::new(&local);
        let tracks: Vec<String> = self.cores[c]
            .observe(|state, _| state.media.held_files(&account).unwrap_or_default())
            .unwrap_or_default()
            .into_iter()
            .filter(|f| f.status == crate::media::MediaFileStatus::Ready)
            // Only files the oracle knows: an acknowledged original or a copy of one.
            .filter(|f| {
                self.oracle.originals.iter().any(|o| {
                    o.digest == f.checksum && o.account == a && (o.ever_granted || o.core == c)
                })
            })
            .filter_map(|f| f.track_id)
            .collect();
        if tracks.is_empty() {
            return;
        }
        let track = tracks[track as usize % tracks.len()].clone();
        let input = crate::media::PluginCandidateInput {
            plugin_id: "sim-provider".into(),
            external_id: format!("x-{track}"),
            format: Some("flac".into()),
            fidelity: crate::media::Fidelity {
                lossless: true,
                bitrate_kbps: Some(4_608),
                sample_rate_hz: Some(192_000),
            },
        };
        let added = self.cores[c].inside(|state, _| {
            state
                .media
                .add_plugin_candidate(&account, &track, input, "sim")
        });
        self.reap();
        if !matches!(added, Some(Ok(_))) {
            return;
        }
        let step = self.step;
        let Some((status, body)) = self.cores[c].play(&token, &track).await else {
            return;
        };
        self.oracle.count("providerFailureServesLocalCopy");
        let digest = blake3::hash(&body).to_hex().to_string();
        let verified = self
            .oracle
            .originals
            .iter()
            .any(|o| o.digest == digest && o.account == a && (o.ever_granted || o.core == c));
        if status != 200 || !verified {
            let corrupted = self.corrupted_on(c);
            if !corrupted {
                self.debug_media(a, c, &local);
                self.oracle.violate(step, "providerFailureServesLocalCopy", format!("c{c} answered {status} for {track} with {} bytes that are no verified local copy", body.len()));
            }
        }
    }
}
