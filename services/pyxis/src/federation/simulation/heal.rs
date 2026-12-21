//! The final heal: every partition ends, every crashed core restarts, the operator does
//! the documented things for a core that is gone (remove it, so peers settle its views),
//! clients rebind to a survivor and drain their queues, and the network loop and mirror
//! run until nothing changes.

use serde_json::json;

use super::world::World;

impl World {
    pub(super) async fn heal(&mut self) {
        self.net.heal_all();
        self.net.clear_plans();
        for c in 0..self.cores.len() {
            self.cores[c].ambient.disarm();
            if !self.cores[c].gone && !self.cores[c].is_up() {
                for _ in 0..3 {
                    if self.reopen(c) {
                        break;
                    }
                }
            }
        }
        // The operator first lets the survivors sync, so the remover holds (or has heard a
        // summary of) every write of the gone core that any survivor holds (D98).
        self.gossip_until_quiet(8).await;
        self.remove_gone().await;
        self.rebind_clients();
        for round in 0..16 {
            // Time passes between rounds, so back-off and rejection hints expire as they would.
            self.clock.advance(60_000);
            let before = self.fingerprint();
            for ci in 0..self.clients.len() {
                self.drain(ci);
            }
            self.gossip_until_quiet(8).await;
            for c in self.up() {
                self.cores[c].export();
                self.cores[c].media_pass().await;
                self.net.settle().await;
            }
            self.retry_handoffs();
            self.reap();
            for c in 0..self.cores.len() {
                if !self.cores[c].gone && !self.cores[c].is_up() {
                    self.reopen(c);
                }
            }
            // A holder rejected for a wrong copy is skipped for ten minutes (D74): keep time
            // passing until that hint has expired once, then stop at the first quiet round.
            if self.fingerprint() == before && round >= 11 {
                break;
            }
        }
        self.gossip_until_quiet(8).await;
    }

    /// Remove every switched-off core from each account, on a surviving member.
    async fn remove_gone(&mut self) {
        let gone: Vec<usize> = (0..self.cores.len())
            .filter(|&c| self.cores[c].gone)
            .collect();
        for g in gone {
            for a in 0..2 {
                if !self.accounts[a].local.contains_key(&g)
                    || self.oracle.removed[a].contains_key(&g)
                {
                    continue;
                }
                let Some(r) = self.up().into_iter().find(|&c| self.member(a, c)) else {
                    continue;
                };
                let local = self.accounts[a].local[&r].clone();
                let node = self.node(g).to_string();
                if self.cores[r]
                    .operate(json!({ "op": "remove", "account": local, "node": node }))
                    .await
                    .is_ok()
                {
                    let step = self.step;
                    self.oracle.removed[a].insert(g, step);
                    self.oracle.ever_removed[a].insert(g);
                    self.oracle.removed_at[a].entry(g).or_insert(step);
                }
            }
        }
    }

    /// A client whose core is gone, or no longer holds its account, moves to a survivor:
    /// a core where it holds a grant, else one where a person continues its device.
    fn rebind_clients(&mut self) {
        for ci in 0..self.clients.len() {
            if self.clients[ci].revoked {
                continue;
            }
            let a = self.clients[ci].account;
            let core = self.clients[ci].core;
            let fine = |w: &World, c: usize| {
                w.cores[c].is_up() && !w.oracle.removed[a].contains_key(&c) && w.member(a, c)
            };
            if fine(self, core) {
                continue;
            }
            let held: Vec<usize> = self.clients[ci]
                .tokens
                .keys()
                .copied()
                .filter(|&c| fine(self, c))
                .collect();
            if let Some(&c) = held.first() {
                self.rebind(ci, c);
                continue;
            }
            let candidates: Vec<usize> = self.up().into_iter().filter(|&c| fine(self, c)).collect();
            for c in candidates {
                let index = self.up().iter().position(|&u| u == c).unwrap_or(0) as u8;
                if self.op_device_continue(ci as u8, index) {
                    break;
                }
            }
        }
    }

    /// A target asks again for every takeover it made, so a release waiting for an idle
    /// target is accepted (D63).
    fn retry_handoffs(&mut self) {
        let handoffs: Vec<(usize, String, String)> = self.oracle.handoffs.iter().cloned().collect();
        for (a, s, t) in handoffs {
            let Some(&(_, host)) = self.oracle.sessions.get(&t) else {
                continue;
            };
            let Some(&owner) = self.owners.get(&t) else {
                continue;
            };
            let Some(token) = self.clients[owner].tokens.get(&host).cloned() else {
                continue;
            };
            if self.cores[host].is_up() {
                self.handoff_on(a, host, &token, &s, &t);
            }
        }
    }

    /// Records held, media rows and partial bytes on every core: unchanged means settled.
    fn fingerprint(&self) -> Vec<usize> {
        self.cores
            .iter()
            .map(|c| {
                let partial: u64 = super::ready::partial_bytes(&c.dir);
                c.observe(|state, e| {
                    let records: usize = e.read(|s| s.bindings.iter().map(|b| b.log.len()).sum());
                    let files: usize = e
                        .read(|s| {
                            s.bindings
                                .iter()
                                .map(|b| b.local.clone())
                                .collect::<Vec<_>>()
                        })
                        .iter()
                        .map(|l| {
                            state
                                .media
                                .held_files(&crate::db::store::AccountId::new(l))
                                .map_or(0, |f| f.len())
                        })
                        .sum();
                    records * 1000 + files + partial as usize * 1_000_000
                })
                .unwrap_or(0)
            })
            .collect()
    }
}
