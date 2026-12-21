//! Playback session operations through the public RPC: create, command, handoff across
//! cores, cancel, continue, stranded continue, retire and the sleep timer. The ledger
//! records each session's creating core and which playback lineage a handoff target
//! may take over, so the oracle can tell a copy (continue) from a second host.

use rand::Rng;
use serde_json::{json, Value};

use super::gen::SessionCmd;
use super::world::{ok, World};

impl World {
    fn client_token(&self, ci: usize) -> Option<(usize, String)> {
        let c = self.clients[ci].core;
        if self.clients[ci].revoked || !self.cores[c].is_up() {
            return None;
        }
        Some((c, self.clients[ci].tokens.get(&c)?.clone()))
    }

    /// Sessions of account `a` in the ledger, filtered by where they are hosted.
    fn sessions_of(&self, a: usize, hosted: impl Fn(usize) -> bool) -> Vec<String> {
        self.oracle
            .sessions
            .iter()
            .filter(|(_, (acc, core))| *acc == a && hosted(*core))
            .map(|(id, _)| id.clone())
            .collect()
    }

    fn note_session(&mut self, answer: &Value, a: usize, c: usize, ci: usize) {
        let Some(id) = ok(answer).and_then(|v| v["id"].as_str().or(v["session"]["id"].as_str()))
        else {
            return;
        };
        self.oracle.sessions.insert(id.to_string(), (a, c));
        self.owners.insert(id.to_string(), ci);
    }

    pub(super) fn op_session_create(&mut self, client: u8) {
        let ci = self.client(client);
        let Some((c, token)) = self.client_token(ci) else {
            return;
        };
        let a = self.clients[ci].account;
        let answer = self.cores[c].rpc(
            Some(&token),
            "session.create",
            json!({ "name": format!("s{}", self.step) }),
        );
        self.reap();
        self.note_session(&answer, a, c, ci);
    }

    pub(super) fn op_session_command(&mut self, client: u8, session: u8, command: SessionCmd) {
        let ci = self.client(client);
        let Some((c, token)) = self.client_token(ci) else {
            return;
        };
        let owned: Vec<String> = self
            .owners
            .iter()
            .filter(|(_, o)| **o == ci)
            .map(|(s, _)| s.clone())
            .collect();
        if owned.is_empty() {
            return;
        }
        let id = owned[session as usize % owned.len()].clone();
        let command = match command {
            SessionCmd::QueueAdd => {
                self.playbacks += 1;
                let marker = self.playbacks;
                let tracks: Vec<String> = (0..self.rng.gen_range(1..4))
                    .map(|i| format!("pb{marker}-{i}"))
                    .collect();
                json!({ "_tag": "queue.add", "payload": { "trackIds": tracks } })
            }
            SessionCmd::Play => json!({ "_tag": "transport.play", "payload": {} }),
            SessionCmd::Pause => json!({ "_tag": "transport.pause", "payload": {} }),
            SessionCmd::Next => json!({ "_tag": "transport.trackEnded", "payload": {} }),
        };
        let command_id = self.ulid();
        let answer = self.cores[c].rpc(
            Some(&token),
            "session.command.run",
            json!({ "sessionId": id, "commandId": command_id, "command": command }),
        );
        self.reap();
        let host = self.oracle.sessions.get(&id).map(|(_, h)| *h);
        if answer["outcome"]["status"] == "applied" && host != Some(c) {
            let step = self.step;
            self.oracle.violate(
                step,
                "commandNeverAppliesOnView",
                format!("c{c} applied a command to {id}, hosted on {host:?}"),
            );
        }
    }

    /// The handoff, the cancel: a target session hosted here, a source hosted elsewhere.
    fn handoff_pair(
        &mut self,
        ci: usize,
        source: u8,
        target: u8,
    ) -> Option<(usize, String, String, String)> {
        let (c, token) = self.client_token(ci)?;
        let a = self.clients[ci].account;
        let targets: Vec<String> = self
            .owners
            .iter()
            .filter(|(s, o)| {
                **o == ci && self.oracle.sessions.get(*s).is_some_and(|(_, h)| *h == c)
            })
            .map(|(s, _)| s.clone())
            .collect();
        let sources = self.sessions_of(a, |h| h != c);
        if targets.is_empty() || sources.is_empty() {
            return None;
        }
        let t = targets[target as usize % targets.len()].clone();
        let s = sources[source as usize % sources.len()].clone();
        Some((c, token, s, t))
    }

    pub(super) fn op_handoff(&mut self, client: u8, source: u8, target: u8) {
        let ci = self.client(client);
        let Some((c, token, s, t)) = self.handoff_pair(ci, source, target) else {
            return;
        };
        let a = self.clients[ci].account;
        self.handoff_on(a, c, &token, &s, &t);
    }

    pub(super) fn handoff_on(&mut self, a: usize, c: usize, token: &str, s: &str, t: &str) {
        let answer = self.cores[c].rpc(
            Some(token),
            "session.handoff",
            json!({ "sessionId": s, "targetSessionId": t }),
        );
        self.reap();
        if matches!(
            answer["outcome"]["status"].as_str(),
            Some("pending" | "ready")
        ) {
            // The target may take over what the source holds: the same lineage.
            let inherited: Vec<(String, u64)> = self
                .oracle
                .lineage
                .iter()
                .filter(|((session, _), _)| session == s)
                .map(|((_, marker), l)| (marker.clone(), *l))
                .collect();
            for (marker, lineage) in inherited {
                self.oracle.lineage.insert((t.to_string(), marker), lineage);
            }
            self.oracle
                .handoffs
                .insert((a, s.to_string(), t.to_string()));
        }
    }

    pub(super) fn op_handoff_cancel(&mut self, client: u8, source: u8, target: u8) {
        let ci = self.client(client);
        let Some((c, token, s, t)) = self.handoff_pair(ci, source, target) else {
            return;
        };
        let _ = self.cores[c].rpc(
            Some(&token),
            "session.handoff.cancel",
            json!({ "sessionId": s, "targetSessionId": t }),
        );
        self.reap();
    }

    /// A copy of a view's queue becomes a new session hosted here (D68).
    pub(super) fn op_session_continue(&mut self, client: u8, view: u8) {
        let ci = self.client(client);
        let Some((c, token)) = self.client_token(ci) else {
            return;
        };
        let a = self.clients[ci].account;
        let views = self.sessions_of(a, |h| h != c);
        if views.is_empty() {
            return;
        }
        let v = views[view as usize % views.len()].clone();
        let answer = self.cores[c].rpc(Some(&token), "session.continue", json!({ "sessionId": v }));
        self.reap();
        self.note_session(&answer, a, c, ci);
    }

    pub(super) fn op_stranded_continue(&mut self, client: u8) {
        let ci = self.client(client);
        let Some((c, token)) = self.client_token(ci) else {
            return;
        };
        let a = self.clients[ci].account;
        let listed = self.cores[c].rpc(Some(&token), "session.stranded.list", json!({}));
        let Some(first) = ok(&listed)
            .and_then(Value::as_array)
            .and_then(|l| l.first().cloned())
        else {
            return;
        };
        let continue_id = self.ulid();
        let answer = self.cores[c].rpc(
            Some(&token),
            "session.stranded.continue",
            json!({ "strandedId": first["id"], "continueId": continue_id }),
        );
        self.reap();
        self.note_session(&answer, a, c, ci);
    }

    pub(super) fn op_session_retire(&mut self, client: u8, session: u8) {
        let ci = self.client(client);
        let Some((c, token)) = self.client_token(ci) else {
            return;
        };
        let owned: Vec<String> = self
            .owners
            .iter()
            .filter(|(s, o)| {
                **o == ci && self.oracle.sessions.get(*s).is_some_and(|(_, h)| *h == c)
            })
            .map(|(s, _)| s.clone())
            .collect();
        if owned.is_empty() {
            return;
        }
        let id = owned[session as usize % owned.len()].clone();
        let _ = self.cores[c].rpc(Some(&token), "session.retire", json!({ "sessionId": id }));
        self.reap();
    }

    pub(super) fn op_sleep(&mut self, client: u8, session: u8) {
        let ci = self.client(client);
        let Some((c, token)) = self.client_token(ci) else {
            return;
        };
        let owned: Vec<String> = self
            .owners
            .iter()
            .filter(|(_, o)| **o == ci)
            .map(|(s, _)| s.clone())
            .collect();
        if owned.is_empty() {
            return;
        }
        let id = owned[session as usize % owned.len()].clone();
        let _ = self.cores[c].rpc(
            Some(&token),
            "session.command.run",
            json!({ "sessionId": id, "command": { "_tag": "sleep.set", "payload": { "minutes": 1 } } }),
        );
        self.reap();
    }

    /// Time passes: sleep timers fire on every running core, as the sleep monitor would.
    pub(super) fn run_timers(&mut self) {
        for c in self.up() {
            self.cores[c].inside(|state, _| {
                let _ = crate::rpc::dispatch::SleepLane::Device.run(state, crate::ambient::now);
            });
        }
        self.reap();
    }
}
