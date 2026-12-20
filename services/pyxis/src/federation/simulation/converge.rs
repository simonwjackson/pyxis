//! Convergence checks after the final heal, against the ledger.
//!
//! A live member is a core of the account that is running, not switched off and not
//! removed in the oracle's view. "Listed" means the member's `account.conflicts.list`
//! names the key. The weaker outcomes accepted are exactly the documented ones, each
//! counted: B (a write by a core later removed), C (a write or a file that was only on a
//! disk that is gone or was rolled back, where readiness never said ready), D (a listed
//! listen conflict), F (two continuations of one device, listed).

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{json, Value};

use super::ops::{find_album, tags_of};
use super::oracle::{event_id, journal};
use super::world::{ok, World};

impl World {
    pub(super) fn live_members(&self, a: usize) -> Vec<usize> {
        self.accounts[a]
            .local
            .keys()
            .copied()
            .filter(|&m| {
                self.cores[m].is_up()
                    && !self.oracle.removed[a].contains_key(&m)
                    && self.member(a, m)
            })
            .collect()
    }

    fn listed(&self, a: usize, m: usize, needle: &str) -> bool {
        self.conflicts_on(a, m).is_some_and(|c| {
            c.as_array()
                .into_iter()
                .flatten()
                .any(|e| e.to_string().contains(needle))
        })
    }

    pub(super) async fn check_convergence(&mut self) {
        self.check_safety().await;
        for a in 0..2 {
            self.converge_listens(a).await;
            self.converge_albums(a);
            self.converge_playlists(a);
            self.converge_registers(a);
            self.converge_conflicts_real(a);
            self.converge_media(a).await;
        }
        self.converge_devices();
        self.converge_sessions();
        self.debug_dump().await;
    }

    async fn converge_listens(&mut self, a: usize) {
        let step = self.step;
        let members = self.live_members(a);
        let mut journals: BTreeMap<usize, BTreeMap<String, Value>> = BTreeMap::new();
        for &m in &members {
            let (_, token) = self.local(a, m).unwrap();
            let events = journal(&self.cores[m], &token).unwrap_or_default();
            journals.insert(m, events.into_iter().map(|e| (event_id(&e), e)).collect());
        }
        let sent: BTreeMap<String, BTreeSet<String>> = self
            .clients
            .iter()
            .filter(|c| c.account == a)
            .flat_map(|c| c.sent.iter())
            .map(|p| {
                (
                    p["id"].as_str().unwrap_or_default().to_string(),
                    p.to_string(),
                )
            })
            .fold(BTreeMap::new(), |mut map, (id, p)| {
                map.entry(id).or_insert_with(BTreeSet::new).insert(p);
                map
            });
        let ledger = self.oracle.listens[a].clone();
        for (id, acks) in ledger {
            self.oracle.count("listenCountsOnce");
            let collided = self.oracle.collisions.contains(&id);
            let by_removed = acks.iter().all(|ack| self.removed_alive(a, ack.core));
            let held: Vec<usize> = members
                .iter()
                .copied()
                .filter(|m| journals[m].contains_key(&id))
                .collect();
            // Payloads that can still exist: a payload acked only on a lost disk is limit C.
            let payloads: BTreeSet<String> = acks
                .iter()
                .filter(|ack| !self.lost(ack.core, ack.step) && !self.removed_alive(a, ack.core))
                .map(|ack| ack.payload.to_string())
                .collect();
            for &m in &members {
                if journals[&m].contains_key(&id) {
                    continue;
                }
                if collided && self.listed(a, m, &id) {
                    self.oracle.limit("collision.listedNotImported");
                } else if by_removed {
                    self.oracle.limit("B.removedCoresWriteKeptByStaleMember");
                } else if self.post_removal_on(a, m, &id, &acks).await {
                    // Limit B exactly as documented: the writer was removed, and this member
                    // holds the write as post-removal evidence (a survivor removed a gone
                    // core before it held all of its writes).
                    self.oracle.limit("B.removalCutAWriteAnotherMemberHeld");
                } else if held.is_empty()
                    && self.lost_with_disk(
                        a,
                        &acks
                            .iter()
                            .map(|ack| (ack.core, ack.step))
                            .collect::<Vec<_>>(),
                    )
                {
                    self.oracle.limit("C.writeOnlyOnALostDisk");
                } else if self.forked_by_restore(a, m, &id).await {
                    self.oracle.limit("G.restoredDiskForkedItsLog");
                } else {
                    self.oracle.violate(step, "listenCountsOnce", format!("acknowledged listen {id} of account {a} is not on live member c{m} (acked on {:?}, held by {held:?})", acks.iter().map(|x| x.core).collect::<Vec<_>>()));
                }
            }
            if payloads.len() > 1 {
                for &m in &held {
                    if self.listed(a, m, &id)
                        || self.oracle.resolved.iter().any(|r| r.contains(&id))
                    {
                        self.oracle.limit("D.conflictingListenListed");
                    } else {
                        self.oracle.violate(step, "conflictsListed", format!("listen {id} was acknowledged with two payloads but c{m} lists no conflict"));
                    }
                }
            }
            for &m in &held {
                let shown = &journals[&m][&id]["event"];
                let known = sent
                    .get(&id)
                    .is_some_and(|all| all.iter().any(|p| same_listen(p, shown)));
                if !known {
                    self.oracle.violate(
                        step,
                        "listenCountsOnce",
                        format!("c{m} shows a payload for {id} that no client sent"),
                    );
                }
            }
        }
    }

    /// Writes acknowledged only on these cores are lost with their disks: every one is
    /// gone or was rolled back, and none was retired after readiness said ready.
    /// A write acknowledged on `core` at `step` is gone with its disk: the core is switched
    /// off for good, or its disk was rolled back to a copy older than the write.
    pub(super) fn lost(&self, core: usize, step: usize) -> bool {
        self.cores[core].gone
            || self
                .oracle
                .rollbacks
                .iter()
                .any(|&(c, from, to)| c == core && from < step && step <= to)
    }

    /// Every write is excused: lost with its disk (C), or made by a core removed while it
    /// ran (B). Whether readiness was right to let a core retire is judged when it said
    /// ready (`check_ready`), on the state of that moment: a copy that a later fault
    /// destroys elsewhere is limit C, not a readiness error.
    fn lost_with_disk(&mut self, a: usize, writes: &[(usize, usize)]) -> bool {
        !writes.is_empty()
            && writes
                .iter()
                .all(|&(c, s)| self.lost(c, s) || self.removed_alive(a, c))
    }

    fn converge_albums(&mut self, a: usize) {
        let step = self.step;
        let members = self.live_members(a);
        let mut shown: BTreeMap<usize, Vec<Value>> = BTreeMap::new();
        for &m in &members {
            shown.insert(m, self.albums_on(a, m).unwrap_or_default());
        }
        let ledger = self.oracle.albums[a].clone();
        for (external, album) in ledger {
            if album.resolved || album.adds.is_empty() {
                continue;
            }
            self.oracle.count("editSurvivesOrListed");
            // Live edits that no removal saw, each with the core and step that acked it.
            let mut unseen: Vec<(usize, usize)> = album
                .adds
                .iter()
                .filter(|(_, _, id, _)| !album.removals.iter().any(|r| r.2.contains(id)))
                .map(|(c, s, ..)| (*c, *s))
                .collect();
            unseen.extend(
                album
                    .tags_added
                    .iter()
                    .filter(|(_, _, t)| {
                        !album.tags_removed.contains(t)
                            && !album.removals.iter().any(|r| r.3.contains(t))
                    })
                    .map(|(c, s, _)| (*c, *s)),
            );
            let must_stay = !unseen.is_empty();
            let by_removed = unseen.iter().all(|(c, _)| self.removed_alive(a, c));
            let mut ids = BTreeSet::new();
            for &m in &members {
                let found = find_album(&shown[&m], &external);
                match &found {
                    Some(f) => {
                        ids.insert(f["id"].as_str().unwrap_or_default().to_string());
                    }
                    None if must_stay => {
                        if self.listed(a, m, &format!("\"{external}\"")) {
                            self.oracle.limit("album.listedConflict");
                        } else if self.lost_with_disk(a, &unseen) {
                            self.oracle.limit("C.writeOnlyOnALostDisk");
                        } else if by_removed {
                            self.oracle.limit("B.removedCoresWriteKeptByStaleMember");
                        } else {
                            self.oracle.violate(step, "editSurvivesOrListed", format!("album {external} of account {a} is gone from c{m} although an acknowledged edit was never seen by a removal: unseen {unseen:?}, adds {:?}, removals {:?}, tags {:?}", album.adds.iter().map(|x| (x.0, x.1, x.2.clone())).collect::<Vec<_>>(), album.removals, album.tags_added));
                        }
                    }
                    None => {}
                }
                if let (Some(f), true) = (&found, album.removals.is_empty()) {
                    let tags = tags_of(f);
                    for (core, at, tag) in &album.tags_added {
                        let excused = self.lost(*core, *at) || self.removed_alive(a, core);
                        if !album.tags_removed.contains(tag)
                            && !tags.contains(tag)
                            && !excused
                            && !self.listed(a, m, &format!("\"{external}\""))
                        {
                            self.oracle.violate(step, "editSurvivesOrListed", format!("tag {tag} of album {external} was acknowledged and never removed, but c{m} lacks it"));
                        }
                    }
                }
                // D55: the canonical album id is smaller than every id merged into it. A
                // removal changes which values are live, so only albums never removed.
                if let (Some(f), true) = (&found, album.removals.is_empty()) {
                    let have = f["id"].as_str().unwrap_or_default().to_string();
                    for (old, successor) in self.snapshot_retired(a, m) {
                        if successor.as_deref() == Some(have.as_str())
                            && old.as_str() < have.as_str()
                            && album
                                .adds
                                .iter()
                                .any(|x| x.2 == old && !self.removed_alive(a, x.0))
                        {
                            self.oracle.violate(step, "converged", format!("album {external} on c{m} settled on {have}, but merged the smaller id {old} into it; adds {:?}, removals {:?}", album.adds.iter().map(|x| (x.0, x.1, x.2.clone())).collect::<Vec<_>>(), album.removals.iter().map(|r| (r.0, r.1)).collect::<Vec<_>>()));
                        }
                    }
                }
            }
            if ids.len() > 1 {
                self.oracle.violate(
                    step,
                    "converged",
                    format!("album {external} of account {a} has ids {ids:?} on different members"),
                );
            }
        }
    }

    fn converge_playlists(&mut self, a: usize) {
        let step = self.step;
        let members = self.live_members(a);
        let ledger = self.oracle.playlists[a].clone();
        let mut orders: BTreeMap<String, BTreeSet<Vec<String>>> = BTreeMap::new();
        for &m in &members {
            let (_, token) = self.local(a, m).unwrap();
            let listed =
                self.cores[m].observe_rpc(Some(&token), "library.playlists.list", json!({}));
            let lists = ok(&listed)
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            for (id, playlist) in &ledger {
                self.oracle.count("playlistAppendsOnce");
                let Some(found) = lists.iter().find(|p| p["id"] == id.as_str()) else {
                    let only = self.lost_with_disk(a, &[(playlist.core, playlist.at)])
                        || self.removed_alive(a, playlist.core);
                    if only {
                        self.oracle.limit("C.writeOnlyOnALostDisk");
                    } else if !self.listed(a, m, id) {
                        self.oracle.violate(
                            step,
                            "editSurvivesOrListed",
                            format!("playlist {id} of account {a} is missing on c{m}"),
                        );
                    }
                    continue;
                };
                let tracks: Vec<String> =
                    serde_json::from_value(found["trackIds"].clone()).unwrap_or_default();
                // Appends acknowledged only on a lost disk may be missing (limit C); every
                // other append is there exactly once, repeats included.
                let mut want: BTreeMap<String, usize> = BTreeMap::new();
                let mut may: BTreeMap<String, usize> = BTreeMap::new();
                for t in &playlist.created {
                    *want.entry(t.clone()).or_default() += 1;
                }
                for (appended, core, at) in playlist.appends.values() {
                    let lost = self.lost(*core, *at) || self.removed_alive(a, core);
                    for t in appended {
                        *(if lost {
                            may.entry(t.clone())
                        } else {
                            want.entry(t.clone())
                        })
                        .or_default() += 1;
                    }
                }
                let mut have: BTreeMap<String, usize> = BTreeMap::new();
                for t in &tracks {
                    *have.entry(t.clone()).or_default() += 1;
                }
                let fits = want
                    .iter()
                    .all(|(t, n)| have.get(t).copied().unwrap_or(0) >= *n)
                    && have.iter().all(|(t, n)| {
                        *n <= want.get(t).copied().unwrap_or(0) + may.get(t).copied().unwrap_or(0)
                    });
                if !fits && !self.listed(a, m, id) {
                    self.oracle.violate(step, "playlistAppendsOnce", format!("playlist {id} on c{m} holds {have:?}, the acknowledged appends make {want:?}"));
                }
                orders.entry(id.clone()).or_default().insert(tracks);
            }
        }
        for (id, seen) in orders {
            if seen.len() > 1 {
                self.oracle.violate(
                    step,
                    "converged",
                    format!("playlist {id} has different orders on different members: {seen:?}"),
                );
            }
        }
    }

    /// Bookmarks (present wins) and account settings (a plain register).
    fn converge_registers(&mut self, a: usize) {
        let step = self.step;
        let members = self.live_members(a);
        let marks = self.oracle.bookmarks[a].clone();
        let tracks: BTreeSet<String> = marks.iter().map(|(_, _, t, _)| t.clone()).collect();
        let mut values: BTreeSet<Vec<String>> = BTreeSet::new();
        for &m in &members {
            let (_, token) = self.local(a, m).unwrap();
            let listed =
                self.cores[m].observe_rpc(Some(&token), "library.bookmarks.list", json!({}));
            let present: BTreeSet<String> = ok(&listed)
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|b| b["trackId"].as_str().map(str::to_owned))
                .collect();
            for track in &tracks {
                let added = marks.iter().any(|(core, at, t, add)| {
                    t == track && *add && !self.lost(*core, *at) && !self.removed_alive(a, core)
                });
                let removed = marks.iter().any(|(_, _, t, add)| t == track && !*add);
                if added && !removed && !present.contains(track) {
                    self.oracle.violate(step, "editSurvivesOrListed", format!("bookmark {track} of account {a} was added, never removed, and is missing on c{m}"));
                }
            }
            let read = self.cores[m].observe_rpc(Some(&token), "account.settings.get", json!({}));
            if let Some(v) = ok(&read) {
                values.insert(
                    serde_json::from_value(v["sourcePriority"].clone()).unwrap_or_default(),
                );
            }
        }
        self.oracle.count("editSurvivesOrListed");
        let writes = self.oracle.settings[a].clone();
        let by_removed =
            !writes.is_empty() && writes.iter().all(|(c, ..)| self.removed_alive(a, c));
        if values.len() > 1 && by_removed {
            self.oracle.limit("B.removedCoresWriteKeptByStaleMember");
        } else if values.len() > 1 && !members.iter().all(|&m| self.listed(a, m, "settings")) {
            self.oracle.violate(step, "converged", format!("account {a} settings differ across members without a listed conflict: {values:?}"));
        }
        let Some(shown) = values.iter().next().cloned() else {
            return;
        };
        for (core, at, value, _) in &writes {
            let superseded = writes.iter().any(|(_, _, _, seen)| seen.contains(value))
                || self.oracle.settings_maybe[a]
                    .iter()
                    .any(|seen| seen.contains(value))
                || self.removed_alive(a, core);
            let listed = members.iter().any(|&m| self.listed(a, m, &value[0]));
            if *value != shown && !superseded && !listed && !self.lost_with_disk(a, &[(*core, *at)])
            {
                self.oracle.violate(step, "editSurvivesOrListed", format!("settings {value:?} of account {a} were acknowledged on c{core}, never superseded, not listed, and not shown"));
            }
        }
    }

    /// Every listed conflict is real: two or more different alternatives, or an id that
    /// another local account holds (no alternative can settle it).
    fn converge_conflicts_real(&mut self, a: usize) {
        let step = self.step;
        for m in self.live_members(a) {
            let Some(listed) = self.conflicts_on(a, m) else {
                continue;
            };
            for entry in listed.as_array().into_iter().flatten() {
                self.oracle.count("everyListedConflictIsReal");
                let ids: BTreeSet<&str> = entry["alternatives"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|x| x["id"].as_str())
                    .collect();
                if ids.len() >= 2 {
                    continue;
                }
                let key = entry["key"].as_str().unwrap_or_default();
                let collision = ids.is_empty()
                    && (self.oracle.collisions.contains(key) || entry["domain"] == "library");
                // A listen conflict is real when clients sent two payloads for its id, also
                // when only one of them is an authorized head here.
                let two_sent = entry["domain"] == "listen" && self.payloads_sent(a, key) >= 2;
                // A release waiting for a busy or missing target is listed by design (D63).
                let waiting = entry["domain"] == "sessions" && key.starts_with("release/");
                // A listen only a removed core wrote past its cut (limit B, D103): real when
                // every named author is a core the oracle removed.
                let removed: BTreeSet<String> = self.oracle.ever_removed[a]
                    .iter()
                    .map(|&c| self.node(c).to_string())
                    .collect();
                let cut = entry["postRemoval"].as_array().is_some_and(|records| {
                    !records.is_empty()
                        && records.iter().all(|r| {
                            r["eventId"] == key
                                && r["author"].as_str().is_some_and(|x| removed.contains(x))
                        })
                });
                if !collision && !waiting && !two_sent && !cut {
                    self.oracle.violate(
                        step,
                        "everyListedConflictIsReal",
                        format!("c{m} lists {entry} with fewer than two alternatives"),
                    );
                }
            }
        }
    }

    fn converge_devices(&mut self) {
        let step = self.step;
        for ci in 0..self.clients.len() {
            if !self.clients[ci].revoked {
                continue;
            }
            for (&c, token) in &self.clients[ci].tokens.clone() {
                if !self.cores[c].is_up() {
                    continue;
                }
                let a = self.clients[ci].account;
                if self.oracle.removed[a].contains_key(&c) {
                    continue;
                }
                let answer =
                    self.cores[c].observe_rpc(Some(token), "library.albums.list", json!({}));
                self.oracle.count("revocationReachesEveryCore");
                if ok(&answer).is_some() {
                    self.oracle.violate(
                        step,
                        "revocationReachesEveryCore",
                        format!(
                            "revoked device {} still reads on c{c}",
                            self.clients[ci].device
                        ),
                    );
                }
            }
        }
    }

    /// Every live member's view of a session matches its running host's queue.
    fn converge_sessions(&mut self) {
        let step = self.step;
        let sessions = self.oracle.sessions.clone();
        for (id, (a, host)) in sessions {
            if !self.cores[host].is_up() || self.oracle.removed[a].contains_key(&host) {
                continue;
            }
            let local = self.accounts[a].local[&host].clone();
            let row = self.cores[host]
                .observe(|_, e| {
                    e.store
                        .get::<Value>(
                            crate::db::schema::SESSIONS,
                            &crate::db::store::AccountId::new(&local),
                            &id,
                        )
                        .ok()
                        .flatten()
                })
                .flatten();
            let Some(row) = row else { continue };
            for m in self.live_members(a) {
                if m == host {
                    continue;
                }
                self.oracle.count("converged");
                let book =
                    std::fs::read(self.cores[m].dir.join("federation").join("sessions.json")).ok();
                let book: Value = book
                    .and_then(|b| serde_json::from_slice(&b).ok())
                    .unwrap_or_default();
                let view_local = &self.accounts[a].local[&m];
                let view = &book["accounts"][view_local]["views"][&id]["summary"];
                if view.is_null() {
                    self.oracle.violate(
                        step,
                        "converged",
                        format!("c{m} has no view of session {id} hosted on c{host}"),
                    );
                } else if view["queue"] != row["queue"] {
                    self.oracle.violate(
                        step,
                        "converged",
                        format!(
                            "c{m}'s view of {id} shows {} but the host holds {}",
                            view["queue"], row["queue"]
                        ),
                    );
                }
            }
        }
    }
}

/// A journal row shows the payload a client sent: every field the client set matches.
fn same_listen(sent: &str, shown: &Value) -> bool {
    let Ok(sent) = serde_json::from_str::<Value>(sent) else {
        return false;
    };
    sent.as_object().is_some_and(|fields| {
        fields
            .iter()
            .all(|(k, v)| k == "listenedAt" || shown.get(k) == Some(v))
    })
}

impl World {
    /// With `PYXIS_FEDSIM_DEBUG=1`, what each core shows per account after a failure.
    pub(super) async fn debug_dump(&self) {
        if std::env::var("PYXIS_FEDSIM_DEBUG").is_err() || self.oracle.violations.is_empty() {
            return;
        }
        for a in 0..2 {
            for (&c, local) in &self.accounts[a].local {
                let up = self.cores[c].is_up();
                eprintln!(
                    "== account {a} on c{c} (local {local}, up {up}, gone {}, removed {:?})",
                    self.cores[c].gone,
                    self.oracle.removed[a].get(&c)
                );
                if !up {
                    continue;
                }
                let token = &self.accounts[a].admin[&c];
                for tag in [
                    "library.albums.list",
                    "library.bookmarks.list",
                    "account.conflicts.list",
                    "account.settings.get",
                    "listen.journal.list",
                ] {
                    let answer = self.cores[c].observe_rpc(Some(token), tag, json!({}));
                    eprintln!("  {tag}: {}", answer["outcome"]);
                }
                if let Ok(status) = self.cores[c].operate(json!({ "op": "status" })).await {
                    eprintln!("  status: {status}");
                }
                if let Ok(conflicts) = self.cores[c]
                    .operate(json!({ "op": "conflicts", "account": local }))
                    .await
                {
                    eprintln!("  engine conflicts: {conflicts}");
                }
            }
        }
    }
}

impl World {
    /// Limit G: a core restarted from an older copy of its disk heard first a member that
    /// had missed its newest records (D100 waits for one member), and wrote at log positions
    /// another member holds with other content. The documented outcome, checked exactly
    /// on durable state: a holder of the value has it in a record by a restored core at a
    /// position where member `m` holds another record of that core.
    pub(super) async fn forked_by_restore(&self, a: usize, m: usize, key: &str) -> bool {
        let Some(account) = self.accounts[a].key else {
            return false;
        };
        let hex = account.hex();
        let restored: BTreeSet<String> = self
            .oracle
            .restored
            .iter()
            .map(|&c| self.node(c).to_string())
            .collect();
        let mine = super::ready::durable_records(&self.cores[m].dir, &hex);
        self.live_members(a)
            .into_iter()
            .filter(|&h| h != m)
            .any(|h| {
                super::ready::durable_records(&self.cores[h].dir, &hex)
                    .iter()
                    .any(|(author, seq, _, k)| {
                        k == key
                            && restored.contains(author)
                            && mine
                                .iter()
                                .any(|(a2, s2, _, k2)| a2 == author && s2 == seq && k2 != key)
                    })
            })
    }
}

impl World {
    /// Distinct payloads the clients of account `a` sent for one event id.
    fn payloads_sent(&self, a: usize, id: &str) -> usize {
        self.clients
            .iter()
            .filter(|c| c.account == a)
            .flat_map(|c| c.sent.iter())
            .filter(|p| p["id"] == id)
            .map(Value::to_string)
            .collect::<BTreeSet<_>>()
            .len()
    }
}

impl World {
    /// A core removed from account `a` while it was still running: its later writes are
    /// limit B. A switched-off core that the survivors removed is not (that is limit C).
    pub(super) fn removed_alive(&self, a: usize, core: impl std::borrow::Borrow<usize>) -> bool {
        let core = *core.borrow();
        let Some(&removed) = self.oracle.removed_at[a].get(&core) else {
            return false;
        };
        self.oracle
            .gone
            .get(&core)
            .is_none_or(|&gone| removed < gone)
    }
}

impl World {
    /// Member `m` holds a post-removal record of listen `key` by one of its writers, all
    /// removed, and shows it to a person: `account.conflicts.list` names it with the
    /// author, event id, device and time of an acknowledged payload (D103), and readiness
    /// counts it under `conflicts` (D90). Internal state alone is not accepted.
    async fn post_removal_on(
        &self,
        a: usize,
        m: usize,
        key: &str,
        acks: &[super::oracle::ListenAck],
    ) -> bool {
        let writers: BTreeSet<usize> = acks.iter().map(|x| x.core).collect();
        if writers
            .iter()
            .any(|c| !self.oracle.ever_removed[a].contains(c))
        {
            return false;
        }
        let nodes: BTreeSet<String> = writers.iter().map(|&c| self.node(c).to_string()).collect();
        let local = self.accounts[a].local[&m].clone();
        let Ok(listed) = self.cores[m]
            .operate(json!({ "op": "conflicts", "account": local }))
            .await
        else {
            return false;
        };
        let internal = listed["postRemoval"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|r| r["key"] == key && r["author"].as_str().is_some_and(|x| nodes.contains(x)));
        let public = self
            .conflicts_on(a, m)
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default()
            .iter()
            .filter(|e| e["domain"] == "listen" && e["key"] == key)
            .flat_map(|e| e["postRemoval"].as_array().cloned().unwrap_or_default())
            .any(|r| {
                r["eventId"] == key
                    && r["author"].as_str().is_some_and(|x| nodes.contains(x))
                    && acks.iter().any(|ack| {
                        ack.payload["deviceId"] == r["deviceId"]
                            && ack.payload["listenedAt"] == r["at"]
                    })
            });
        let Ok(ready) = self.cores[m]
            .operate(json!({ "op": "readiness", "account": local }))
            .await
        else {
            return false;
        };
        let visible = ready["checks"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|c| c["check"] == "conflicts" && c["count"].as_u64().is_some_and(|n| n > 0));
        internal && public && visible
    }
}
