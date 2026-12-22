//! Candidates a listing registered that are not durable yet.
//!
//! A durable commit rewrites the whole database file, so its cost grows with the
//! database. A search page should not wait for it: its tracks become playable at once,
//! from memory, and a writer thread commits them right after, every waiting page in one
//! commit. Reads (`list`, `resolve_id`) see a pending candidate like a stored one. A crash
//! in that window loses only candidates, which the next search registers again.
use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};

use crate::db::schema;
use crate::db::store::{AccountId, Store};

use super::{CandidateRecord, MediaCandidate};

#[derive(Default)]
struct Waiting {
    /// By account, then candidate id: the newest record for each.
    rows: HashMap<String, HashMap<String, (MediaCandidate, CandidateRecord)>>,
    /// Commits running now; `settle` waits until none run and nothing waits.
    writing: usize,
}

#[derive(Clone)]
pub(super) struct Pending {
    waiting: Arc<(Mutex<Waiting>, Condvar)>,
    wake: Sender<AccountId>,
    /// Held by tests that need the window between answer and commit to stay open.
    gate: Arc<Mutex<()>>,
}

impl Pending {
    /// Start the writer thread. It ends when the last clone of this Pending is dropped.
    pub(super) fn start(store: Store) -> Self {
        let (wake, woken) = mpsc::channel();
        let pending = Pending {
            waiting: Default::default(),
            wake,
            gate: Default::default(),
        };
        let (waiting, gate) = (pending.waiting.clone(), pending.gate.clone());
        std::thread::Builder::new()
            .name("pyxis-candidate-writer".into())
            .spawn(move || write_loop(store, waiting, gate, woken))
            .expect("start candidate writer");
        pending
    }

    /// Hold rows until the writer commits them. Call under the candidate mutation lock.
    pub(super) fn add(&self, account: &AccountId, rows: Vec<(MediaCandidate, CandidateRecord)>) {
        if rows.is_empty() {
            return;
        }
        let mut waiting = self.waiting.0.lock().expect("pending candidates poisoned");
        let held = waiting.rows.entry(account.as_str().into()).or_default();
        for (candidate, record) in rows {
            held.insert(candidate.id.clone(), (candidate, record));
        }
        drop(waiting);
        let _ = self.wake.send(account.clone());
    }

    /// The account's candidates that are not durable yet.
    pub(super) fn of(&self, account: &AccountId) -> Vec<MediaCandidate> {
        let waiting = self.waiting.0.lock().expect("pending candidates poisoned");
        waiting
            .rows
            .get(account.as_str())
            .map(|held| held.values().map(|(c, _)| c.clone()).collect())
            .unwrap_or_default()
    }

    pub(super) fn get(&self, account: &AccountId, id: &str) -> Option<MediaCandidate> {
        let waiting = self.waiting.0.lock().expect("pending candidates poisoned");
        waiting
            .rows
            .get(account.as_str())?
            .get(id)
            .map(|(c, _)| c.clone())
    }

    /// Wait up to `limit` until every pending candidate is durable (shutdown, tests).
    /// False when some are still waiting.
    pub(super) fn settle(&self, limit: std::time::Duration) -> bool {
        let (lock, done) = &*self.waiting;
        let deadline = crate::ambient::instant() + limit;
        let mut waiting = lock.lock().expect("pending candidates poisoned");
        while waiting.writing > 0 || waiting.rows.values().any(|held| !held.is_empty()) {
            let left = deadline.saturating_duration_since(crate::ambient::instant());
            if left.is_zero() {
                return false;
            }
            waiting = done
                .wait_timeout(waiting, left)
                .expect("pending candidates poisoned")
                .0;
        }
        true
    }

    pub(super) fn hold(&self) -> std::sync::MutexGuard<'_, ()> {
        self.gate.lock().expect("candidate gate poisoned")
    }
}

fn write_loop(
    store: Store,
    waiting: Arc<(Mutex<Waiting>, Condvar)>,
    gate: Arc<Mutex<()>>,
    woken: Receiver<AccountId>,
) {
    let (lock, done) = &*waiting;
    while let Ok(account) = woken.recv() {
        drop(gate.lock().expect("candidate gate poisoned"));
        // Rows are decided; readers see them in `rows` until removed, so the commit needs
        // no mutation lock and never holds up a listing that registers more.
        let batch: Vec<(String, CandidateRecord)> = {
            let mut state = lock.lock().expect("pending candidates poisoned");
            state.writing += 1;
            state
                .rows
                .get(account.as_str())
                .map(|held| {
                    held.iter()
                        .map(|(id, (_, record))| (id.clone(), record.clone()))
                        .collect()
                })
                .unwrap_or_default()
        };
        let started = crate::ambient::instant();
        let result = if batch.is_empty() {
            Ok(())
        } else {
            store.put_batch(schema::TRACK_CANDIDATES, &account, &batch)
        };
        let mut state = lock.lock().expect("pending candidates poisoned");
        state.writing -= 1;
        match result {
            Ok(()) => {
                if let Some(held) = state.rows.get_mut(account.as_str()) {
                    for (id, _) in &batch {
                        held.remove(id);
                    }
                }
                if !batch.is_empty() {
                    tracing::debug!(
                        rows = batch.len(),
                        ms = (crate::ambient::instant() - started).as_millis() as u64,
                        "pending candidates committed"
                    );
                }
            }
            // The rows stay readable; the next registration for the account retries.
            Err(error) => {
                tracing::warn!(%error, rows = batch.len(), "pending candidates not committed")
            }
        }
        done.notify_all();
    }
}
