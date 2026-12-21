//! Operations a person or a client runs, through the public RPC or the operator socket,
//! with every acknowledged answer written into the oracle's ledger.

use std::collections::BTreeSet;

use rand::Rng;
use serde_json::{json, Value};

use super::gen::ListenKind;
use super::oracle::{AlbumLedger, ListenAck};
use super::world::{ok, Queued, World};

/// The album of one upstream reference on one core. Listings carry no source reference;
/// the simulated title is derived from it and never edited.
pub(super) fn find_album(albums: &[Value], external: &str) -> Option<Value> {
    let title = format!("Album {external}");
    albums
        .iter()
        .find(|a| a["title"] == title.as_str())
        .cloned()
}

pub(super) fn tags_of(album: &Value) -> BTreeSet<String> {
    album["tags"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}

impl World {
    /// A write that got no answer because its core stopped during the call (or answered
    /// unavailable) may have taken effect: the oracle allows both.
    pub(super) fn maybe(&self, answer: &Value, c: usize) -> bool {
        answer.get("down").is_none()
            && (!self.cores[c].is_up() || answer["outcome"]["status"] == "unavailable")
    }

    // ----- listens -----

    pub(super) fn op_listen(&mut self, client: u8, kind: ListenKind) {
        let ci = self.client(client);
        if self.clients[ci].revoked {
            return;
        }
        let a = self.clients[ci].account;
        let marker = self.accounts[a].name;
        let earlier = self.clients[ci].sent.clone();
        let payload = match kind {
            ListenKind::Duplicate if !earlier.is_empty() => {
                earlier[self.rng.gen_range(0..earlier.len())].clone()
            }
            ListenKind::SameIdOtherPayload if !earlier.is_empty() => {
                let mut other = earlier[self.rng.gen_range(0..earlier.len())].clone();
                other["playedMs"] = json!(self.rng.gen_range(1..300_000u32));
                other
            }
            _ => {
                // Overlapping ids: now and then an id the other account already used.
                let reuse: Vec<String> = self.oracle.listens[1 - a].keys().cloned().collect();
                let id = if !reuse.is_empty() && self.rng.gen_bool(0.08) {
                    let id = reuse[self.rng.gen_range(0..reuse.len())].clone();
                    self.oracle.collisions.insert(id.clone());
                    id
                } else {
                    self.ulid()
                };
                let n = self.rng.gen_range(0..40u32);
                json!({
                    "id": id,
                    "trackId": format!("t-{n}"),
                    "deviceId": self.clients[ci].device,
                    "listenedAt": crate::ambient::with(self.cores[0].ambient.clone(), crate::ambient::now).to_rfc3339(),
                    "playedMs": self.rng.gen_range(1..300_000u32),
                    "completed": self.rng.gen_bool(0.5),
                    "context": "queue",
                    "contextId": format!("{marker}:{n}"),
                })
            }
        };
        self.clients[ci].sent.push(payload.clone());
        self.clients[ci].outbox.push(Queued::Listen(payload));
        self.drain(ci);
    }

    /// Send a client's queued writes to its core, in order, as the worker does. A lost
    /// reply leaves the write queued; the next drain sends it again.
    pub(super) fn drain(&mut self, ci: usize) {
        let core = self.clients[ci].core;
        let Some(token) = self.clients[ci].tokens.get(&core).cloned() else {
            return;
        };
        let a = self.clients[ci].account;
        let mut left = Vec::new();
        for queued in std::mem::take(&mut self.clients[ci].outbox) {
            let Queued::Listen(payload) = &queued;
            let answer = self.cores[core].rpc(
                Some(&token),
                "listen.events.append",
                json!({ "events": [payload] }),
            );
            self.reap();
            if answer.get("down").is_some() || !self.cores[core].is_up() {
                left.push(queued);
                continue;
            }
            let lost_reply = self.rng.gen_bool(0.1);
            match answer["outcome"]["status"].as_str() {
                Some("ready") if !lost_reply => {
                    let id = payload["id"].as_str().unwrap_or_default().to_string();
                    let step = self.step;
                    self.oracle.listens[a]
                        .entry(id)
                        .or_default()
                        .push(ListenAck {
                            core,
                            step,
                            payload: payload.clone(),
                        });
                }
                Some("ready") => left.push(queued),
                // A refused payload is kept as conflict evidence by the core (D58); the
                // worker drops it from its queue.
                Some("conflict" | "invalid") => {}
                _ => left.push(queued),
            }
        }
        self.clients[ci].outbox = left;
    }

    // ----- library -----

    pub(super) fn albums_on(&self, a: usize, core: usize) -> Option<Vec<Value>> {
        let (_, token) = self.local(a, core)?;
        let listed = self.cores[core].observe_rpc(Some(&token), "library.albums.list", json!({}));
        ok(&listed).and_then(Value::as_array).cloned()
    }

    pub(super) fn snapshot_retired(&self, a: usize, core: usize) -> Vec<(String, Option<String>)> {
        let Some((_, token)) = self.local(a, core) else {
            return Vec::new();
        };
        let snap = self.cores[core].observe_rpc(Some(&token), "library.albums.snapshot", json!({}));
        ok(&snap)
            .and_then(|v| v["retired"].as_array().cloned())
            .unwrap_or_default()
            .iter()
            .map(|r| {
                (
                    r["id"].as_str().unwrap_or_default().to_string(),
                    r["successor"].as_str().map(str::to_owned),
                )
            })
            .collect()
    }

    pub(super) fn op_album_add(&mut self, core: u8, a: u8, external: u8) {
        let a = a as usize;
        let Some(c) = self.pick_up(core).filter(|&c| self.local(a, c).is_some()) else {
            return;
        };
        let (_, token) = self.local(a, c).unwrap();
        let external = format!("ext-{external}");
        let tracks: Vec<Value> = (0..3)
            .map(|p| {
                // The same ids in both accounts on one core: a cross-account collision.
                json!({ "id": format!("tr-{external}-{p}-c{c}"), "title": format!("Song {p}"), "artist": "Sim", "durationMs": 180_000, "trackNumber": p + 1 })
            })
            .collect();
        let added = self.cores[c].rpc(
            Some(&token),
            "library.album.add",
            json!({
                "title": format!("Album {external}"),
                "artist": "Sim",
                "year": 2001,
                "sourceReference": { "pluginId": "sim", "externalId": external },
                "tracks": tracks,
            }),
        );
        self.reap();
        if let Some(album) = ok(&added) {
            let id = album["id"].as_str().unwrap_or_default().to_string();
            let ids = album["tracks"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|t| t["id"].as_str().map(str::to_owned))
                .collect();
            let step = self.step;
            self.oracle.albums[a]
                .entry(external)
                .or_default()
                .adds
                .push((c, step, id, ids));
        }
    }

    /// An album of the ledger, by generated index, and a running core that shows it.
    fn album_target(&self, core: u8, a: usize, album: u8) -> Option<(usize, String, Value)> {
        let keys: Vec<&String> = self.oracle.albums[a].keys().collect();
        if keys.is_empty() {
            return None;
        }
        let external = keys[album as usize % keys.len()].clone();
        let c = self.pick_up(core).filter(|&c| self.local(a, c).is_some())?;
        let found = find_album(&self.albums_on(a, c)?, &external)?;
        Some((c, external, found))
    }

    pub(super) fn op_album_tags(&mut self, core: u8, a: u8, album: u8, add: bool) {
        let a = a as usize;
        let Some((c, external, found)) = self.album_target(core, a, album) else {
            return;
        };
        let (_, token) = self.local(a, c).unwrap();
        let before = tags_of(&found);
        let mut tags = before.clone();
        let (mut added, mut removed) = (None, None);
        if add || before.is_empty() {
            let tag = format!("g{}", self.draw() % 1_000_000_000);
            tags.insert(tag.clone());
            added = Some(tag);
        } else {
            let gone = before
                .iter()
                .nth(self.rng.gen_range(0..before.len()))
                .cloned()
                .unwrap();
            tags.remove(&gone);
            removed = Some(gone);
        }
        let answer = self.cores[c].rpc(
            Some(&token),
            "library.album.command.run",
            json!({ "albumId": found["id"], "command": { "_tag": "tags.set", "payload": { "tags": tags } } }),
        );
        self.reap();
        let acked = ok(&answer).is_some();
        let maybe = self.maybe(&answer, c);
        let step = self.step;
        let ledger: &mut AlbumLedger = self.oracle.albums[a].entry(external).or_default();
        if acked {
            ledger.tags_added.extend(added.map(|t| (c, step, t)));
        }
        if acked || maybe {
            ledger.tags_removed.extend(removed);
        }
    }

    pub(super) fn op_album_remove(&mut self, core: u8, a: u8, album: u8) {
        let a = a as usize;
        let Some((c, external, found)) = self.album_target(core, a, album) else {
            return;
        };
        let (_, token) = self.local(a, c).unwrap();
        let id = found["id"].as_str().unwrap_or_default().to_string();
        let mut seen: BTreeSet<String> = BTreeSet::from([id.clone()]);
        for (old, successor) in self.snapshot_retired(a, c) {
            if successor.as_deref() == Some(id.as_str()) {
                seen.insert(old);
            }
        }
        let tags = tags_of(&found);
        let answer = self.cores[c].rpc(
            Some(&token),
            "library.album.command.run",
            json!({ "albumId": id, "command": { "_tag": "remove", "payload": {} } }),
        );
        self.reap();
        if ok(&answer).is_some()
            || answer["outcome"]["status"] == "removed"
            || self.maybe(&answer, c)
        {
            let step = self.step;
            self.oracle.albums[a]
                .entry(external)
                .or_default()
                .removals
                .push((c, step, seen, tags));
        }
    }

    pub(super) fn op_playlist_create(&mut self, core: u8, a: u8) {
        let a = a as usize;
        let Some(c) = self.pick_up(core).filter(|&c| self.local(a, c).is_some()) else {
            return;
        };
        let (_, token) = self.local(a, c).unwrap();
        let tracks: Vec<String> = (0..self.rng.gen_range(1..3))
            .map(|i| format!("pt-{i}"))
            .collect();
        let answer = self.cores[c].rpc(
            Some(&token),
            "library.playlist.create",
            json!({ "title": format!("List {}", self.step), "trackIds": tracks }),
        );
        self.reap();
        if let Some(created) = ok(&answer) {
            let id = created["id"].as_str().unwrap_or_default().to_string();
            let ledger = self.oracle.playlists[a].entry(id).or_default();
            ledger.created = tracks;
            ledger.core = c;
            ledger.at = self.step;
        }
    }

    pub(super) fn op_playlist_append(&mut self, core: u8, a: u8, playlist: u8, repeat: bool) {
        let a = a as usize;
        let ids: Vec<String> = self.oracle.playlists[a].keys().cloned().collect();
        if ids.is_empty() {
            return;
        }
        let id = ids[playlist as usize % ids.len()].clone();
        let Some(c) = self.pick_up(core).filter(|&c| self.local(a, c).is_some()) else {
            return;
        };
        let n = self.rng.gen_range(0..6u32);
        let mut tracks = vec![format!("pt-{n}")];
        if repeat {
            // A deliberate repeat inside one append.
            tracks.push(format!("pt-{n}"));
        }
        let command = self.ulid();
        self.append_on(a, c, &id, &tracks, &command);
    }

    fn append_on(&mut self, a: usize, c: usize, id: &str, tracks: &[String], command: &str) {
        let (_, token) = self.local(a, c).unwrap();
        let answer = self.cores[c].rpc(
            Some(&token),
            "library.playlist.tracks.add",
            json!({ "playlistId": id, "trackIds": tracks, "commandId": command }),
        );
        self.reap();
        if ok(&answer).is_some() {
            let step = self.step;
            let ledger = self.oracle.playlists[a].entry(id.to_string()).or_default();
            ledger
                .appends
                .entry(command.to_string())
                .or_insert_with(|| (tracks.to_vec(), c, step));
        }
    }

    /// A client replays an append it already sent, on another core (same command id).
    pub(super) fn op_playlist_replay(&mut self, core: u8, a: u8, append: u8) {
        let a = a as usize;
        let all: Vec<(String, String, Vec<String>)> = self.oracle.playlists[a]
            .iter()
            .flat_map(|(id, l)| {
                l.appends
                    .iter()
                    .map(move |(cmd, (t, _, _))| (id.clone(), cmd.clone(), t.clone()))
            })
            .collect();
        if all.is_empty() {
            return;
        }
        let (id, command, tracks) = all[append as usize % all.len()].clone();
        let Some(c) = self.pick_up(core).filter(|&c| self.local(a, c).is_some()) else {
            return;
        };
        self.append_on(a, c, &id, &tracks, &command);
    }

    pub(super) fn op_bookmark(&mut self, core: u8, a: u8, track: u8, add: bool) {
        let a = a as usize;
        let Some(c) = self.pick_up(core).filter(|&c| self.local(a, c).is_some()) else {
            return;
        };
        let (_, token) = self.local(a, c).unwrap();
        let track = format!("bk-{}", track % 4);
        let command = if add { "add" } else { "remove" };
        let answer = self.cores[c].rpc(
            Some(&token),
            "library.bookmark.command.run",
            json!({ "trackId": track, "command": { "_tag": command, "payload": {} } }),
        );
        self.reap();
        if matches!(
            answer["outcome"]["status"].as_str(),
            Some("added" | "removed" | "ready" | "unchanged")
        ) || (!add && self.maybe(&answer, c))
        {
            let step = self.step;
            self.oracle.bookmarks[a].push((c, step, track, add));
        }
    }

    pub(super) fn op_settings(&mut self, core: u8, a: u8) {
        let a = a as usize;
        let Some(c) = self.pick_up(core).filter(|&c| self.local(a, c).is_some()) else {
            return;
        };
        let (_, token) = self.local(a, c).unwrap();
        let read = self.cores[c].rpc(Some(&token), "account.settings.get", json!({}));
        let Some(current) = ok(&read).cloned() else {
            return;
        };
        let mut before: Vec<Vec<String>> =
            vec![serde_json::from_value(current["sourcePriority"].clone()).unwrap_or_default()];
        // Concurrent values listed as a conflict were seen too: this write supersedes them.
        for entry in self
            .conflicts_on(a, c)
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default()
        {
            for alternative in entry["alternatives"]
                .as_array()
                .cloned()
                .unwrap_or_default()
            {
                if let Ok(order) = serde_json::from_value::<Vec<String>>(
                    alternative["value"]["value"]["sourcePriority"].clone(),
                ) {
                    before.push(order);
                }
            }
        }
        let order = vec![
            format!("sim-{}", self.draw() % 1_000_000_000),
            "local".to_string(),
        ];
        let answer = self.cores[c].rpc(
            Some(&token),
            "account.settings.set",
            json!({ "expectedRevision": current["revision"], "sourcePriority": order }),
        );
        self.reap();
        if answer["outcome"]["status"] == "ready" {
            let step = self.step;
            self.oracle.settings[a].push((c, step, order, before));
        } else if self.maybe(&answer, c) {
            self.oracle.settings_maybe[a].push(before);
        }
    }

    // ----- devices and client binding -----

    /// A person issues a pairing code on `core` and the client continues there (D59).
    pub(super) fn op_device_continue(&mut self, client: u8, core: u8) -> bool {
        let ci = self.client(client);
        let a = self.clients[ci].account;
        let Some(c) = self.pick_up(core).filter(|&c| self.local(a, c).is_some()) else {
            return false;
        };
        if self.clients[ci].tokens.contains_key(&c) || self.clients[ci].revoked {
            return false;
        }
        let (_, admin) = self.local(a, c).unwrap();
        let code = self.cores[c].rpc(Some(&admin), "auth.pairing.create", json!({}));
        let Some(code) = ok(&code).map(|v| v["code"].clone()) else {
            return false;
        };
        let device = self.clients[ci].device.clone();
        let answer = self.cores[c].rpc(
            None,
            "auth.device.continue",
            json!({ "code": code, "deviceId": device }),
        );
        self.reap();
        let Some(grant) = ok(&answer) else {
            return false;
        };
        let token = grant["bearerToken"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        // Two live continuations of one device on cores that cannot hear each other: F.
        let elsewhere = self.clients[ci].tokens.keys().any(|&o| {
            o != c && (self.net.is_cut(self.node(o), self.node(c)) || !self.cores[o].is_up())
        });
        if elsewhere {
            self.oracle.limit("F.deviceContinuedOnTwoCores");
        }
        self.clients[ci].tokens.insert(c, token);
        self.rebind(ci, c);
        true
    }

    pub(super) fn op_device_revoke(&mut self, core: u8, client: u8) {
        let ci = self.client(client);
        let a = self.clients[ci].account;
        let Some(c) = self.pick_up(core).filter(|&c| self.local(a, c).is_some()) else {
            return;
        };
        // Keep one live client per account, so convergence still has someone to listen.
        let live = self
            .clients
            .iter()
            .filter(|cl| cl.account == a && !cl.revoked)
            .count();
        if live <= 1 || self.clients[ci].revoked {
            return;
        }
        let (_, admin) = self.local(a, c).unwrap();
        let device = self.clients[ci].device.clone();
        let answer = self.cores[c].rpc(
            Some(&admin),
            "auth.device.revoke",
            json!({ "deviceId": device }),
        );
        self.reap();
        if answer["outcome"]["status"].is_string() && ok(&answer).is_some() {
            self.clients[ci].revoked = true;
            self.oracle.revoked.insert(device);
        }
    }

    /// The client points its database at another core where it holds a grant, keeps
    /// every queued write and sends them there (`rebindCore`).
    pub(super) fn rebind(&mut self, ci: usize, core: usize) {
        if !self.clients[ci].tokens.contains_key(&core) {
            return;
        }
        self.clients[ci].core = core;
        if let Some(state) = self.cores[core].state() {
            state.sessions.attach_device(&self.clients[ci].device);
        }
        self.drain(ci);
    }

    pub(super) fn op_rebind(&mut self, client: u8, core: u8) {
        let ci = self.client(client);
        let held: Vec<usize> = self.clients[ci]
            .tokens
            .keys()
            .copied()
            .filter(|&c| self.cores[c].is_up())
            .collect();
        if held.is_empty() {
            return;
        }
        let c = held[core as usize % held.len()];
        self.rebind(ci, c);
    }
}
