//! Sessions across cores (D60–D66): recovery, host epochs, tombstones and peer views.
//!
//! A session has one host core for its whole life: the core that created it. Ownership
//! is that fact plus the host epoch in the book, never socket reachability. A peer keeps
//! a read-only view of a session hosted elsewhere. A view is never in ProseQL, so no
//! command, sleep timer, expiry or output path of this core can act on it.
//!
//! Every method that projects a peer record returns the effects (state to publish, a
//! host to stop) instead of performing them: this layer does not know the realtime
//! transport.

use super::book::{Accept, Book, BookData, Carried, HandoffRequest, Intent, IntentAction};
use super::book::{Cancel, Outgoing, Release, Returned, Summary, View};
use super::{handoff, output_binding, Session, SessionError, SessionRecord, Sessions};
use crate::accounts::AuthContext;
use crate::db::schema;
use crate::db::store::AccountId;

/// Something the caller must make visible after a federated change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    /// Publish this state on the account's sessions topic.
    Changed(AccountId, Session),
    /// Publish the explicit retirement of this session id.
    Retired(AccountId, String),
    /// Tell this session's host device to stop: its playback was released.
    StopHost(AccountId, Session),
}

/// What a projection did, in the engine's terms.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Projected {
    Applied,
    Unchanged,
    Conflict(String),
}

/// What this core's federated sessions export once per interval.
#[derive(Debug, Default)]
pub struct Exported {
    pub summaries: Vec<Summary>,
    pub requests: Vec<HandoffRequest>,
    pub releases: Vec<Release>,
    pub accepts: Vec<Accept>,
    pub cancels: Vec<Cancel>,
}

/// The playback a release takes out of a session, with its sleep timer.
pub(super) fn carried(record: &SessionRecord) -> Carried {
    let playback = record.playback();
    Carried {
        repeat: playback.repeat,
        shuffle: playback.shuffle,
        queue_order: playback.queue_order,
        queue: playback.queue,
        cursor: playback.cursor,
        position_ms: playback.position_ms,
        duration_ms: playback.duration_ms,
        transport: playback.transport,
        sleep_timer: record.sleep_timer.clone(),
    }
}

fn playback(carried: &Carried) -> handoff::Playback {
    handoff::Playback {
        repeat: carried.repeat,
        shuffle: carried.shuffle,
        queue_order: carried.queue_order.clone(),
        queue: carried.queue.clone(),
        cursor: carried.cursor,
        position_ms: carried.position_ms,
        duration_ms: carried.duration_ms,
        transport: carried.transport,
    }
}

fn book_error(error: std::io::Error) -> SessionError {
    SessionError::Book(error.to_string())
}

impl Sessions {
    /// Load the book if federation ever ran here and finish every write-ahead intent.
    /// Runs once before the core serves, so no command can reach a session whose
    /// promised change is not yet in ProseQL.
    pub fn recover(&self) -> Result<(), SessionError> {
        let Some(book) = Book::load(self.store.state_dir()).map_err(book_error)? else {
            return Ok(());
        };
        let _guard = self.mutation.lock().expect("session mutation poisoned");
        let mut slot = self.book.lock().expect("session book poisoned");
        let intents = book.data.intents.clone();
        *slot = Some(book);
        drop(slot);
        for intent in &intents {
            self.finish_intent(intent)?;
        }
        self.commit_book(|data| data.intents.clear())?;
        Ok(())
    }

    /// Federation started with this node id. Creates the book on first use. Views are
    /// listed from now on.
    pub fn federate(&self, node: &str) -> Result<(), SessionError> {
        if self.node.get().is_some_and(|known| known != node) {
            return Err(SessionError::Book(
                "the node id changed while running".into(),
            ));
        }
        let mut slot = self.book.lock().expect("session book poisoned");
        if slot.is_none() {
            let book = match Book::load(self.store.state_dir()).map_err(book_error)? {
                Some(book) => book,
                None => {
                    let book = Book::create(self.store.state_dir());
                    book.save().map_err(book_error)?;
                    book
                }
            };
            *slot = Some(book);
        }
        drop(slot);
        let _ = self.node.set(node.to_string());
        Ok(())
    }

    pub fn node(&self) -> Option<&str> {
        self.node.get().map(String::as_str)
    }

    /// Read the book; `None` when there is none.
    pub(super) fn read_book<R>(&self, f: impl FnOnce(&BookData) -> R) -> Option<R> {
        self.book
            .lock()
            .expect("session book poisoned")
            .as_ref()
            .map(|book| f(&book.data))
    }

    /// Change the book durably; `None` when there is none (federation never ran).
    pub(super) fn commit_book<R>(
        &self,
        f: impl FnOnce(&mut BookData) -> R,
    ) -> Result<Option<R>, SessionError> {
        let mut slot = self.book.lock().expect("session book poisoned");
        match slot.as_mut() {
            None => Ok(None),
            Some(book) => book.commit(f).map(Some).map_err(book_error),
        }
    }

    /// Apply one intent to ProseQL if the session still has the revision it names.
    /// The live path and recovery both use it, so a crash replays exactly what the live
    /// path would have written. Returns the session when it changed.
    pub(super) fn finish_intent(&self, intent: &Intent) -> Result<Option<Session>, SessionError> {
        let account = AccountId::new(&intent.account);
        let existing =
            self.store
                .get::<SessionRecord>(schema::SESSIONS, &account, &intent.session)?;
        let timestamp = self.timestamp();
        if let IntentAction::Create {
            name,
            host_device,
            carried,
        } = &intent.action
        {
            // Created once: a replay after the row exists changes nothing.
            if existing.is_some() {
                return Ok(None);
            }
            let record = super::settle::seeded_record(
                &intent.session,
                name,
                host_device,
                carried,
                "federation",
                timestamp,
            );
            self.store
                .put_session_snapshot(&account, &intent.session, &record)?;
            return Ok(Some(self.session(record)));
        }
        let Some(mut record) = existing else {
            return Ok(None);
        };
        match &intent.action {
            IntentAction::Create { .. } => return Ok(None),
            IntentAction::Retire => {
                self.store.retire_session(&account, &intent.session)?;
                return Ok(None);
            }
            _ if record.revision != intent.from_revision => return Ok(None),
            IntentAction::Idle => {
                record.apply(handoff::Playback::idle(), "federation", timestamp);
                record.sleep_timer = None;
            }
            IntentAction::Carry { carried } => {
                record.apply(playback(carried), "federation", timestamp);
                record.sleep_timer = carried.sleep_timer.clone();
            }
        }
        record.fading = false;
        self.store
            .put_session_snapshot(&account, &intent.session, &record)?;
        Ok(Some(self.session(record)))
    }

    /// Write an intent to the book, apply it, then drop it. `change` adds the book entries
    /// that the intent belongs to, in the same durable write.
    pub(super) fn run_intent(
        &self,
        intent: Intent,
        change: impl FnOnce(&mut BookData),
    ) -> Result<Option<Session>, SessionError> {
        let written = self.commit_book(|data| {
            change(data);
            data.intents.push(intent.clone());
        })?;
        let session = self.finish_intent(&intent)?;
        if written.is_some() {
            // A failure here leaves an intent that recovery finds already applied.
            if let Err(error) = self.commit_book(|data| data.intents.retain(|i| *i != intent)) {
                tracing::warn!(%error, "session intent stays until the next start");
            }
        }
        Ok(session)
    }

    /// Delete a hosted session. Under federation the tombstone is durable first, so peers
    /// learn the retirement from an explicit record, never from absence (D51).
    /// Callers hold the mutation guard.
    pub(crate) fn retire_row(&self, account: &AccountId, id: &str) -> Result<(), SessionError> {
        let intent = Intent {
            account: account.as_str().to_string(),
            session: id.to_string(),
            from_revision: 0,
            action: IntentAction::Retire,
        };
        let book = self.read_book(|_| ()).is_some();
        if !book {
            self.store.retire_session(account, id)?;
            return Ok(());
        }
        self.run_intent(intent, |data| {
            let sessions = data.account_mut(account.as_str());
            let epoch = sessions.epochs.remove(id).unwrap_or_default();
            sessions.retired.insert(id.to_string(), epoch);
        })?;
        Ok(())
    }

    /// Raise the host epoch of a hosted session (a local handoff moved its playback).
    pub(super) fn bump_epoch(&self, account: &AccountId, id: &str) -> Result<(), SessionError> {
        self.commit_book(|data| {
            *data
                .account_mut(account.as_str())
                .epochs
                .entry(id.to_string())
                .or_default() += 1;
        })?;
        Ok(())
    }

    /// Everything this core says about the account's sessions. Read under the mutation
    /// guard, so a summary never pairs an epoch with a queue from another moment.
    pub fn federated_export(
        &self,
        account: &AccountId,
        me: &str,
    ) -> Result<Exported, SessionError> {
        let _guard = self.mutation.lock().expect("session mutation poisoned");
        let rows = self
            .store
            .list::<SessionRecord>(schema::SESSIONS, account)?;
        let exported = self.read_book(|data| {
            let empty = Default::default();
            let book = data.account(account.as_str()).unwrap_or(&empty);
            let mut out = Exported::default();
            for row in &rows {
                out.summaries.push(Summary {
                    host: me.to_string(),
                    session: row.id.clone(),
                    epoch: book.epoch(&row.id),
                    retired: false,
                    name: row.name.clone(),
                    host_device: row.host_device_id.clone(),
                    output: output_binding(row),
                    queue: row.queue.clone(),
                    cursor: row.cursor,
                    position_ms: if row.transport == super::Transport::Playing {
                        0
                    } else {
                        row.position_ms
                    },
                    transport: row.transport,
                    repeat: row.repeat,
                    shuffle: row.shuffle,
                });
            }
            for (id, epoch) in &book.retired {
                out.summaries.push(tombstone(me, id, *epoch));
            }
            for request in book.requests.values() {
                out.requests.push(request.request.clone());
                if let Outgoing::Accepted { epoch } = request.state {
                    out.accepts.push(Accept {
                        request: request.request.id(),
                        target_host: request.request.target_host.clone(),
                        target_session: request.request.target_session.clone(),
                        epoch,
                    });
                }
                if request.state == Outgoing::Cancelled {
                    out.cancels.push(Cancel {
                        request: request.request.clone(),
                    });
                }
            }
            out.releases = book.decisions.values().map(|d| d.release.clone()).collect();
            out
        });
        Ok(exported.unwrap_or_default())
    }

    /// Project a host's summary of one of its sessions into this core's view of it.
    pub fn apply_summary(
        &self,
        account: &AccountId,
        me: &str,
        summary: Summary,
    ) -> Result<(Projected, Vec<Effect>), SessionError> {
        if summary.host == me {
            return Ok((Projected::Unchanged, Vec::new()));
        }
        let _guard = self.mutation.lock().expect("session mutation poisoned");
        if self
            .store
            .get::<SessionRecord>(schema::SESSIONS, account, &summary.session)?
            .is_some()
        {
            return Ok((
                Projected::Conflict(format!(
                    "session {} is hosted here and claimed by core {}",
                    summary.session, summary.host
                )),
                Vec::new(),
            ));
        }
        // Two cores that each host a session for one speaker: listed, never settled by
        // stopping one automatically (partition limit E). A person retires one.
        let shared = match &summary.output {
            Some(binding) if !summary.retired => self
                .store
                .list::<SessionRecord>(schema::SESSIONS, account)?
                .iter()
                .any(|row| output_binding(row).as_ref() == Some(binding)),
            _ => false,
        };
        let timestamp = self.timestamp();
        let changed = self.commit_book(|data| {
            let book = data.account_mut(account.as_str());
            let removed = book.removed_hosts.contains(&summary.host);
            let views = &mut book.views;
            if summary.retired {
                return views.remove(&summary.session).map(|_| None);
            }
            match views.get(&summary.session) {
                Some(view) if view.summary == summary => None,
                // A host's own summaries form one chain; a lower epoch is never newer.
                Some(view) if view.summary.epoch > summary.epoch => None,
                existing => {
                    let revision = existing.map_or(1, |view| view.revision + 1);
                    let view = View {
                        summary: summary.clone(),
                        revision,
                        updated_at: timestamp,
                        host_removed: removed,
                    };
                    views.insert(summary.session.clone(), view.clone());
                    Some(Some(view))
                }
            }
        })?;
        let effects = match changed.flatten() {
            None => Vec::new(),
            Some(None) => vec![Effect::Retired(account.clone(), summary.session.clone())],
            Some(Some(view)) => vec![Effect::Changed(account.clone(), view_session(&view))],
        };
        let projected = if shared {
            let output = summary.output.as_ref().expect("shared output");
            Projected::Conflict(format!(
                "output {}/{} is hosted by this core and by core {}; retire one of the two sessions",
                output.plugin_id, output.target_id, summary.host
            ))
        } else if effects.is_empty() {
            Projected::Unchanged
        } else {
            Projected::Applied
        };
        Ok((projected, effects))
    }

    /// The peer core that hosts a live session for this output, if any.
    pub(super) fn output_host_elsewhere(
        &self,
        auth: &AuthContext,
        output: &super::OutputBinding,
    ) -> Option<String> {
        self.node()?;
        self.read_book(|data| {
            data.account(auth.account_id.as_str()).and_then(|book| {
                book.views
                    .values()
                    .find(|view| view.summary.output.as_ref() == Some(output))
                    .map(|view| view.summary.host.clone())
            })
        })
        .flatten()
    }

    /// A read-only view of a session a peer hosts. `None` without federation.
    pub fn view(&self, auth: &AuthContext, id: &str) -> Option<Session> {
        self.node()?;
        self.read_book(|data| {
            data.account(auth.account_id.as_str())
                .and_then(|book| book.views.get(id))
                .map(view_session)
        })
        .flatten()
    }

    /// `session.list`: hosted sessions, plus peer views when the caller asks for every
    /// session that exists. A view is never reachable from here (D61).
    pub fn list_with_views(
        &self,
        auth: &AuthContext,
        include_unreachable: bool,
    ) -> Result<Vec<Session>, SessionError> {
        let mut sessions = self.list(auth, include_unreachable)?;
        if include_unreachable && self.node().is_some() {
            let views = self.read_book(|data| {
                data.account(auth.account_id.as_str())
                    .map(|book| book.views.values().map(view_session).collect::<Vec<_>>())
                    .unwrap_or_default()
            });
            sessions.extend(views.unwrap_or_default());
        }
        Ok(sessions)
    }

    /// Sessions this core hosts that would be lost if it were switched off now: those
    /// still holding a queue, plus released playback that no target accepted yet and
    /// requests still waiting for an answer. Readiness evidence only.
    pub fn unresolved(&self, account: &AccountId) -> Result<usize, SessionError> {
        let s = self.settlement(account)?;
        Ok(s.playing + s.queued + s.open)
    }

    /// The same sessions, split by what a switch-off does to them (D90). `playing` and
    /// `open` would lose playback: music stops mid-track and a summary carries no live
    /// position (D67), and a release or request in flight is held only here. `queued`
    /// (paused or stopped with a queue) loses nothing: every peer holds its summary as a
    /// view, and `session.continue` there resumes it.
    pub fn settlement(&self, account: &AccountId) -> Result<Settlement, SessionError> {
        let rows = self
            .store
            .list::<SessionRecord>(schema::SESSIONS, account)?;
        let held = rows.iter().filter(|row| !row.queue.is_empty());
        let playing = held
            .clone()
            .filter(|row| row.transport == super::Transport::Playing)
            .count();
        let queued = held.count() - playing;
        let open = self
            .read_book(|data| {
                data.account(account.as_str()).map_or(0, |book| {
                    book.decisions
                        .values()
                        .filter(|d| {
                            !d.accepted
                                && !matches!(
                                    d.returned,
                                    Some(Returned::Restored | Returned::Continued { .. })
                                )
                                && matches!(
                                    d.release.outcome,
                                    super::book::ReleaseOutcome::Released { .. }
                                )
                        })
                        .count()
                        + book
                            .requests
                            .values()
                            .filter(|r| {
                                matches!(r.state, Outgoing::Pending | Outgoing::Released { .. })
                            })
                            .count()
                })
            })
            .unwrap_or_default();
        Ok(Settlement {
            playing,
            queued,
            open,
        })
    }
}

/// Hosted sessions by what a switch-off would do to them; see `Sessions::settlement`.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Settlement {
    pub playing: usize,
    pub queued: usize,
    pub open: usize,
}

pub(super) fn tombstone(host: &str, id: &str, epoch: u64) -> Summary {
    Summary {
        host: host.to_string(),
        session: id.to_string(),
        epoch,
        retired: true,
        name: String::new(),
        host_device: String::new(),
        output: None,
        queue: Vec::new(),
        cursor: None,
        position_ms: 0,
        transport: super::Transport::Stopped,
        repeat: super::Repeat::Off,
        shuffle: false,
    }
}

pub(super) fn view_session(view: &View) -> Session {
    let summary = &view.summary;
    Session {
        sleep_timer: None,
        fading: false,
        pending_restore: None,
        stream_digest: None,
        repeat: summary.repeat,
        shuffle: summary.shuffle,
        queue_order: (0..summary.queue.len() as u32).collect(),
        id: summary.session.clone(),
        name: summary.name.clone(),
        host_device_id: summary.host_device.clone(),
        queue: summary.queue.clone(),
        cursor: summary.cursor,
        transport: summary.transport,
        position_ms: summary.position_ms,
        duration_ms: None,
        volume: 100,
        output: summary.output.clone(),
        reachable: false,
        revision: view.revision,
        updated_at: view.updated_at.clone(),
        peer: Some(summary.host.clone()),
    }
}

/// Where federated session effects go. The realtime layer implements it; this layer and
/// the federation engine only call it.
pub trait SessionEvents: Send + Sync + 'static {
    fn apply(&self, effect: Effect);
}
