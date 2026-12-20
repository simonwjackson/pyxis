//! Limit B when a removal cuts a write another member held: the evidence a person sees.
//!
//! A core's write reached one survivor, the core went, and a survivor that had not received
//! the write (nor a summary covering it) removed the core below it. Every member then keeps
//! the write only as a post-removal record and never applies it. The documented outcome is
//! accepted only when the member that lacks the write shows it to a person:
//! `account.conflicts.list` names the post-removal record (D103), and readiness counts it
//! under `conflicts` (D90). The operator socket alone is not evidence.

use std::collections::BTreeSet;

use serde_json::{json, Value};

use super::world::World;

/// What one live member shows of cut writes: its public conflict entries with post-removal
/// records, and whether its readiness counts any conflict.
#[derive(Clone, Debug, Default)]
pub(super) struct Shown {
    pub entries: Vec<Value>,
    pub counted: bool,
}

impl World {
    /// Read what every live member of account `a` shows, once, after the final heal.
    pub(super) async fn read_cuts(&mut self, a: usize) {
        for m in self.live_members(a) {
            let entries: Vec<Value> = self
                .conflicts_on(a, m)
                .and_then(|v| v.as_array().cloned())
                .unwrap_or_default()
                .into_iter()
                .filter(|e| e["postRemoval"].is_array())
                .collect();
            let local = self.accounts[a].local[&m].clone();
            let counted = self.cores[m]
                .operate(json!({ "op": "readiness", "account": local }))
                .await
                .ok()
                .is_some_and(|ready| {
                    ready["checks"].as_array().into_iter().flatten().any(|c| {
                        c["check"] == "conflicts" && c["count"].as_u64().is_some_and(|n| n > 0)
                    })
                });
            self.oracle.cuts.insert((a, m), Shown { entries, counted });
        }
    }

    /// Member `m` shows a cut write by one of `writers`, every one of them a core the oracle
    /// removed: a public entry whose post-removal record `matches`, authored by one of
    /// them, while readiness counts conflicts.
    pub(super) fn cut_shown(
        &self,
        a: usize,
        m: usize,
        writers: &BTreeSet<usize>,
        matches: &dyn Fn(&Value, &Value) -> bool,
    ) -> bool {
        if writers.is_empty()
            || writers
                .iter()
                .any(|c| !self.oracle.ever_removed[a].contains(c))
        {
            return false;
        }
        let nodes: BTreeSet<String> = writers.iter().map(|&c| self.node(c).to_string()).collect();
        let Some(shown) = self.oracle.cuts.get(&(a, m)) else {
            return false;
        };
        shown.counted
            && shown.entries.iter().any(|entry| {
                entry["postRemoval"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|r| {
                        r["author"].as_str().is_some_and(|x| nodes.contains(x)) && matches(entry, r)
                    })
            })
    }
}
