//! The writer that makes held candidates durable.
//!
//! A commit rewrites the whole database file, so its cost grows with the database. A
//! listing (search page, track read, station batch) should not wait for it: its candidates
//! are held in the Store (`Store::hold_batch`), where every read sees them, and this
//! writer commits them right after, all waiting rows of an account in one commit. A crash
//! in that window loses only candidates, which the next listing registers again.
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};

use crate::db::schema;
use crate::db::store::{AccountId, Store};

use super::CandidateRecord;

#[derive(Clone)]
pub(super) struct Pending {
    store: Store,
    /// Commits running now, and the signal `settle` waits on.
    writing: Arc<(Mutex<usize>, Condvar)>,
    wake: Sender<AccountId>,
    /// Held by tests that need the window between answer and commit to stay open.
    gate: Arc<Mutex<()>>,
}

impl Pending {
    /// Start the writer thread. It ends when the last clone of this Pending is dropped.
    pub(super) fn start(store: Store) -> Self {
        let (wake, woken) = mpsc::channel();
        let pending = Pending {
            store: store.clone(),
            writing: Default::default(),
            wake,
            gate: Default::default(),
        };
        let (writing, gate) = (pending.writing.clone(), pending.gate.clone());
        std::thread::Builder::new()
            .name("pyxis-candidate-writer".into())
            .spawn(move || write_loop(store, writing, gate, woken))
            .expect("start candidate writer");
        pending
    }

    /// Hold rows in the Store until the writer commits them. Call under the candidate
    /// mutation lock.
    pub(super) fn add(
        &self,
        account: &AccountId,
        rows: &[(String, CandidateRecord)],
    ) -> Result<(), crate::db::store::StoreError> {
        if rows.is_empty() {
            return Ok(());
        }
        self.store
            .hold_batch(schema::TRACK_CANDIDATES, account, rows)?;
        let _ = self.wake.send(account.clone());
        Ok(())
    }

    /// Wait up to `limit` until every held candidate is durable (shutdown, tests).
    /// False when some are still waiting.
    pub(super) fn settle(&self, limit: std::time::Duration) -> bool {
        let (lock, done) = &*self.writing;
        let deadline = crate::ambient::instant() + limit;
        let mut writing = lock.lock().expect("candidate writer poisoned");
        while *writing > 0 || self.store.held_count(schema::TRACK_CANDIDATES) > 0 {
            let left = deadline.saturating_duration_since(crate::ambient::instant());
            if left.is_zero() {
                return false;
            }
            // The writer signals after each commit; poll too, a hold may need a retry.
            let wait = left.min(std::time::Duration::from_millis(50));
            writing = done
                .wait_timeout(writing, wait)
                .expect("candidate writer poisoned")
                .0;
        }
        true
    }

    pub(super) fn hold(&self) -> std::sync::MutexGuard<'_, ()> {
        self.gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

fn write_loop(
    store: Store,
    writing: Arc<(Mutex<usize>, Condvar)>,
    gate: Arc<Mutex<()>>,
    woken: Receiver<AccountId>,
) {
    let (lock, done) = &*writing;
    while let Ok(account) = woken.recv() {
        // A test that panicked while holding the gate only poisons it; keep writing.
        drop(
            gate.lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        *lock.lock().expect("candidate writer poisoned") += 1;
        let started = crate::ambient::instant();
        let result = store.commit_held(schema::TRACK_CANDIDATES, &account);
        match &result {
            Ok(0) => {}
            Ok(rows) => tracing::debug!(
                rows,
                ms = (crate::ambient::instant() - started).as_millis() as u64,
                "held candidates committed"
            ),
            // The rows stay held and readable; the next registration retries.
            Err(error) => tracing::warn!(%error, "held candidates not committed"),
        }
        *lock.lock().expect("candidate writer poisoned") -= 1;
        done.notify_all();
    }
}
