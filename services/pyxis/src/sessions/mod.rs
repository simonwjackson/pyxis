//! Device-hosted playback sessions.
//!
//! Durable state contains queue, cursor, transport, position and volume. Reachability is
//! deliberately ephemeral: after a server restart every device-hosted session is
//! unreachable until its host reconnects. Stream URLs are never stored; the current track
//! always maps back to `/stream/:trackId`, which re-resolves provider URLs on demand.

mod apply;
pub mod book;
pub mod console;
pub mod federated;
pub mod handoff;
pub mod machine;
mod output;
pub mod queue;
pub mod remote;
pub mod settle;
pub mod sleep;
#[cfg(test)]
pub(crate) mod test_cores;
use sleep::SleepTimer;
pub mod retirement;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, RwLock};

use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};

use crate::accounts::AuthContext;
use crate::db::schema;
use crate::db::store::{Store, StoreError};

pub use federated::{Effect, SessionEvents, Settlement};
pub use machine::{Repeat, Transport};

use apply::{apply_command, command_receipt_id, device_id, output_binding, validate_command_id};
use machine::MachineError;
use queue::QueueError;

#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error("only a device can host or control its own session")]
    NotDevice,
    #[error("session does not exist")]
    UnknownSession,
    #[error("caller is not the session host")]
    NotHost,
    #[error("session is not hosted by an output plugin")]
    NotOutput,
    #[error("command id was already used for different content")]
    CommandIdConflict,
    #[error("command id must contain 1 to 128 characters")]
    InvalidCommandId,
    #[error(transparent)]
    Queue(#[from] QueueError),
    #[error(transparent)]
    Machine(#[from] MachineError),
    #[error("target session does not exist")]
    UnknownTarget,
    #[error("a session cannot hand off to itself")]
    SameSession,
    #[error("the source session's host is not connected")]
    SourceUnreachable,
    #[error("the target session's host is not connected")]
    TargetUnreachable,
    #[error("the target session already holds a queue")]
    TargetBusy,
    #[error("session book: {0}")]
    Book(String),
    #[error("this output is hosted by core {0}; retire that session there first")]
    OutputHeldByPeer(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OutputBinding {
    pub plugin_id: String,
    pub target_id: String,
}

impl OutputBinding {
    pub fn host_id(&self, account_id: &crate::db::store::AccountId) -> String {
        format!(
            "output:{}:{}:{}",
            account_id.as_str(),
            self.plugin_id,
            self.target_id
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    pub sleep_timer: Option<SleepTimer>,
    pub(crate) fading: bool,
    pub(crate) pending_restore: Option<u8>,
    pub(crate) stream_digest: Option<String>,
    pub repeat: Repeat,
    pub shuffle: bool,
    pub queue_order: Vec<u32>,
    pub id: String,
    pub name: String,
    pub host_device_id: String,
    pub queue: Vec<String>,
    pub cursor: Option<usize>,
    pub transport: Transport,
    pub position_ms: u64,
    pub duration_ms: Option<u64>,
    pub volume: u8,
    pub output: Option<OutputBinding>,
    pub reachable: bool,
    pub revision: u64,
    pub updated_at: String,
    /// The host core's node id when this is a read-only view of a session that a peer
    /// hosts (D61). `None` for a session this core hosts.
    pub peer: Option<String>,
}

impl Session {
    pub fn current_track_id(&self) -> Option<&str> {
        self.cursor
            .and_then(|cursor| self.queue.get(cursor))
            .map(String::as_str)
    }

    pub fn stream_path(&self) -> Option<String> {
        self.current_track_id()
            .map(|track_id| format!("/stream/{track_id}"))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionCommand {
    SleepSet(Result<SleepTimer, MachineError>),
    SleepCancel,
    SleepStop(String),
    QueueAdd {
        track_ids: Vec<String>,
        /// Effective insert position; `None` appends.
        index: Option<usize>,
    },
    QueueRemove {
        index: usize,
    },
    QueueClear,
    RepeatSet {
        mode: Repeat,
    },
    ShuffleSet {
        enabled: bool,
    },
    CursorJump {
        index: usize,
    },
    Seek {
        position_ms: u64,
    },
    Play,
    Pause,
    Stop,
    TrackEnded,
    PositionReport {
        position_ms: u64,
        duration_ms: Option<u64>,
    },
    VolumeSet {
        volume: u8,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreparedOutputCommand {
    Applied(Box<Session>),
    Ready {
        current: Box<Session>,
        next: Box<Session>,
        output: OutputBinding,
    },
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OutputConfirmation {
    pub stream_digest: Option<blake3::Hash>,
    pub position_ms: Option<u64>,
    pub duration_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SessionRecord {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sleep_timer: Option<SleepTimer>,
    #[serde(default)]
    fading: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pending_restore: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    stream_digest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    retire_command_id: Option<String>,
    #[serde(default)]
    repeat: Repeat,
    #[serde(default)]
    shuffle: bool,
    #[serde(default)]
    queue_order: Vec<u32>,
    id: String,
    account_id: String,
    name: String,
    host_device_id: String,
    transport: Transport,
    position_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    duration_ms: Option<u64>,
    volume: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cursor: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    output_ref: Option<String>,
    queue: Vec<String>,
    revision: u64,
    updated_by: String,
    updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CommandReceiptRecord {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    expected_revision: Option<u64>,
    id: String,
    account_id: String,
    session_id: String,
    command_id: String,
    fingerprint: String,
    applied: bool,
    revision: u64,
    updated_by: String,
    updated_at: String,
}

#[derive(Debug, Deserialize)]
struct AccountIdentity {
    id: String,
}

impl SessionRecord {
    fn playback(&self) -> handoff::Playback {
        handoff::Playback {
            repeat: self.repeat,
            shuffle: self.shuffle,
            queue_order: if self.queue_order.is_empty() {
                (0..self.queue.len() as u32).collect()
            } else {
                self.queue_order.clone()
            },
            queue: self.queue.clone(),
            cursor: self.cursor,
            position_ms: self.position_ms,
            duration_ms: self.duration_ms,
            transport: self.transport,
        }
    }

    fn apply(&mut self, playback: handoff::Playback, actor: &str, timestamp: String) {
        self.repeat = playback.repeat;
        self.shuffle = playback.shuffle;
        self.queue_order = playback.queue_order;
        self.queue = playback.queue;
        self.cursor = playback.cursor;
        self.position_ms = playback.position_ms;
        self.duration_ms = playback.duration_ms;
        self.transport = playback.transport;
        self.revision += 1;
        self.updated_by = actor.to_string();
        self.updated_at = timestamp;
    }
}

#[derive(Clone)]
pub struct Sessions {
    clock: Arc<dyn Fn() -> chrono::DateTime<Utc> + Send + Sync>,
    store: Store,
    /// Live realtime sockets per device. A device with several open clients stays reachable
    /// until the last one goes away, so closing one tab cannot strand a playing session.
    reachable_devices: Arc<RwLock<HashMap<String, u32>>>,
    mutation: Arc<Mutex<()>>,
    /// Federated session state (`book`). `None` until federation first ran here.
    /// Locked after `mutation`, never before it.
    book: Arc<Mutex<Option<book::Book>>>,
    /// This core's federation node id, set when federation starts. Peer views are
    /// listed only while it is set.
    node: Arc<OnceLock<String>>,
    /// Until when each peer core counts as reachable, from its last completed sync hello.
    /// Display and filtering only; it never decides ownership (D69).
    contacts: Arc<RwLock<HashMap<String, std::time::Instant>>>,
}

impl Sessions {
    pub fn open(store: Store) -> Self {
        Self::with_clock(store, crate::ambient::now)
    }
    pub fn with_clock(
        store: Store,
        clock: impl Fn() -> chrono::DateTime<Utc> + Send + Sync + 'static,
    ) -> Self {
        Sessions {
            clock: Arc::new(clock),
            store,
            reachable_devices: Arc::new(RwLock::new(HashMap::new())),
            mutation: Arc::new(Mutex::new(())),
            book: Arc::default(),
            node: Arc::default(),
            contacts: Arc::default(),
        }
    }

    pub fn create(&self, auth: &AuthContext, name: &str) -> Result<Session, SessionError> {
        let device_id = device_id(auth)?;
        self.create_record(auth, name, device_id, None)
    }

    pub fn create_output(
        &self,
        auth: &AuthContext,
        name: &str,
        output: OutputBinding,
    ) -> Result<Session, SessionError> {
        // One speaker, one host across cores (D65): a peer that hosts this output keeps it.
        if let Some(host) = self.output_host_elsewhere(auth, &output) {
            return Err(SessionError::OutputHeldByPeer(host));
        }
        let host_id = output.host_id(&auth.account_id);
        self.create_record(auth, name, &host_id, Some(output))
    }

    fn create_record(
        &self,
        auth: &AuthContext,
        name: &str,
        host_id: &str,
        output: Option<OutputBinding>,
    ) -> Result<Session, SessionError> {
        let _guard = self.mutation.lock().expect("session mutation poisoned");
        let timestamp = self.timestamp();
        let record = SessionRecord {
            sleep_timer: None,
            stream_digest: None,
            fading: false,
            pending_restore: None,
            retire_command_id: None,
            repeat: Repeat::Off,
            shuffle: false,
            queue_order: Vec::new(),
            id: crate::ambient::ulid().to_string(),
            account_id: String::new(),
            name: name.to_string(),
            host_device_id: host_id.to_string(),
            transport: Transport::Stopped,
            position_ms: 0,
            duration_ms: None,
            volume: 100,
            cursor: None,
            output_ref: output
                .as_ref()
                .map(|binding| serde_json::to_string(binding).expect("output binding serializes")),
            queue: Vec::new(),
            revision: 1,
            updated_by: auth.principal_id().to_string(),
            updated_at: timestamp,
        };
        self.store
            .put_session_snapshot(&auth.account_id, &record.id, &record)?;
        Ok(self.session(record))
    }

    /// Sessions on the account.
    ///
    /// `include_unreachable` separates the two honest questions: "where can I send a
    /// command right now" and "what sessions exist". A console asking the first must not
    /// be offered a device that cannot answer.
    pub fn list(
        &self,
        auth: &AuthContext,
        include_unreachable: bool,
    ) -> Result<Vec<Session>, SessionError> {
        Ok(self
            .store
            .list::<SessionRecord>(schema::SESSIONS, &auth.account_id)?
            .into_iter()
            .map(|record| self.session(record))
            .filter(|session| include_unreachable || session.reachable)
            .collect())
    }

    pub fn get(
        &self,
        auth: &AuthContext,
        session_id: &str,
    ) -> Result<Option<Session>, SessionError> {
        Ok(self
            .store
            .get::<SessionRecord>(schema::SESSIONS, &auth.account_id, session_id)?
            .map(|record| self.session(record)))
    }

    pub fn active_track_ids(
        &self,
        account: &crate::db::store::AccountId,
    ) -> Result<Vec<String>, SessionError> {
        Ok(self
            .store
            .list::<SessionRecord>(schema::SESSIONS, account)?
            .into_iter()
            .filter(|record| matches!(record.transport, Transport::Playing | Transport::Paused))
            .filter_map(|record| self.session(record).current_track_id().map(str::to_string))
            .collect())
    }

    /// The next `n` tracks after the current one of every session this core hosts that plays
    /// or is paused, in play order (`queue_order` when it names the queue, else the queue).
    /// The media mirror copies them ahead (D112).
    pub fn upcoming_track_ids(
        &self,
        account: &crate::db::store::AccountId,
        n: usize,
    ) -> Result<Vec<String>, SessionError> {
        let mut upcoming = Vec::new();
        for record in self
            .store
            .list::<SessionRecord>(schema::SESSIONS, account)?
        {
            let session = self.session(record);
            if session.peer.is_some()
                || !matches!(session.transport, Transport::Playing | Transport::Paused)
            {
                continue;
            }
            let Some(cursor) = session.cursor else {
                continue;
            };
            let order: Vec<usize> = if session.queue_order.len() == session.queue.len() {
                session.queue_order.iter().map(|&i| i as usize).collect()
            } else {
                (0..session.queue.len()).collect()
            };
            let from = order.iter().position(|&i| i == cursor).map_or(0, |p| p + 1);
            upcoming.extend(
                order[from.min(order.len())..]
                    .iter()
                    .take(n)
                    .filter_map(|&i| session.queue.get(i).cloned()),
            );
        }
        Ok(upcoming)
    }

    pub fn all_output_sessions(
        &self,
    ) -> Result<Vec<(crate::db::store::AccountId, Session)>, SessionError> {
        self.matching_sessions(|record| record.output_ref.is_some())
    }

    pub fn sleep_sessions(
        &self,
        outputs: bool,
    ) -> Result<Vec<(crate::db::store::AccountId, Session)>, SessionError> {
        self.matching_sessions(|r| {
            r.output_ref.is_some() == outputs
                && (r.sleep_timer.is_some() || r.pending_restore.is_some())
        })
    }

    fn matching_sessions(
        &self,
        predicate: impl Fn(&SessionRecord) -> bool,
    ) -> Result<Vec<(crate::db::store::AccountId, Session)>, SessionError> {
        let mut result = Vec::new();
        for account in self.store.list_accounts::<AccountIdentity>()? {
            let account_id = crate::db::store::AccountId::new(account.id);
            for record in self
                .store
                .list::<SessionRecord>(schema::SESSIONS, &account_id)?
                .into_iter()
                .filter(|record| predicate(record))
            {
                result.push((account_id.clone(), self.session(record)));
            }
        }
        Ok(result)
    }

    pub fn has_any_output_sessions(&self, plugin_id: &str) -> Result<bool, SessionError> {
        Ok(self.all_output_sessions()?.into_iter().any(|(_, session)| {
            session
                .output
                .as_ref()
                .is_some_and(|output| output.plugin_id == plugin_id)
        }))
    }

    pub fn find_output(
        &self,
        auth: &AuthContext,
        output: &OutputBinding,
    ) -> Result<Option<Session>, SessionError> {
        Ok(self
            .store
            .list::<SessionRecord>(schema::SESSIONS, &auth.account_id)?
            .into_iter()
            .find(|record| output_binding(record).as_ref() == Some(output))
            .map(|record| self.session(record)))
    }

    pub fn reserve_command(
        &self,
        auth: &AuthContext,
        session_id: &str,
        command_id: &str,
        fingerprint: &str,
    ) -> Result<u64, SessionError> {
        validate_command_id(command_id)?;
        let _guard = self.mutation.lock().expect("session mutation poisoned");
        let record = self
            .store
            .get::<SessionRecord>(schema::SESSIONS, &auth.account_id, session_id)?
            .ok_or(SessionError::UnknownSession)?;
        let receipt_id = command_receipt_id(session_id, command_id);
        if let Some(existing) = self.store.get::<CommandReceiptRecord>(
            schema::SESSION_COMMAND_RECEIPTS,
            &auth.account_id,
            &receipt_id,
        )? {
            return if existing.fingerprint == fingerprint {
                Ok(existing.expected_revision.unwrap_or(record.revision))
            } else {
                Err(SessionError::CommandIdConflict)
            };
        }
        let timestamp = self.timestamp();
        let receipt = CommandReceiptRecord {
            expected_revision: Some(record.revision),
            id: receipt_id,
            account_id: String::new(),
            session_id: session_id.to_string(),
            command_id: command_id.to_string(),
            fingerprint: fingerprint.to_string(),
            applied: false,
            revision: 1,
            updated_by: auth.principal_id().to_string(),
            updated_at: timestamp,
        };
        self.store.put(
            schema::SESSION_COMMAND_RECEIPTS,
            &auth.account_id,
            &receipt.id,
            &receipt,
        )?;
        Ok(record.revision)
    }

    pub fn command(
        &self,
        auth: &AuthContext,
        session_id: &str,
        command: SessionCommand,
    ) -> Result<Session, SessionError> {
        self.command_once(auth, session_id, command, None)
    }

    pub fn command_once(
        &self,
        auth: &AuthContext,
        session_id: &str,
        command: SessionCommand,
        command_receipt: Option<(&str, &str)>,
    ) -> Result<Session, SessionError> {
        self.host_command(auth, session_id, command, command_receipt)
            .map(|(session, _)| session)
    }

    pub(crate) fn host_command(
        &self,
        auth: &AuthContext,
        session_id: &str,
        command: SessionCommand,
        command_receipt: Option<(&str, &str)>,
    ) -> Result<(Session, bool), SessionError> {
        let caller = device_id(auth)?;
        self.apply_device_command(auth, session_id, command, command_receipt, Some(caller))
    }

    /// Timer intent belongs to the core, even on a device-hosted session. No other
    /// command can bypass host confirmation through this entry point.
    pub fn set_device_sleep(
        &self,
        auth: &AuthContext,
        session_id: &str,
        command: SessionCommand,
        receipt: Option<(&str, &str)>,
    ) -> Result<Session, SessionError> {
        if !matches!(
            command,
            SessionCommand::SleepSet(_) | SessionCommand::SleepCancel
        ) {
            return Err(SessionError::NotHost);
        }
        self.apply_device_command(auth, session_id, command, receipt, None)
            .map(|(session, _)| session)
    }

    fn apply_device_command(
        &self,
        auth: &AuthContext,
        session_id: &str,
        command: SessionCommand,
        command_receipt: Option<(&str, &str)>,
        host: Option<&str>,
    ) -> Result<(Session, bool), SessionError> {
        let caller = auth.principal_id();
        let _guard = self.mutation.lock().expect("session mutation poisoned");
        let Some(mut record) =
            self.store
                .get::<SessionRecord>(schema::SESSIONS, &auth.account_id, session_id)?
        else {
            return Err(SessionError::UnknownSession);
        };
        if record.output_ref.is_some() || host.is_some_and(|id| id != record.host_device_id) {
            return Err(SessionError::NotHost);
        }
        let mut receipt = if let Some((command_id, fingerprint)) = command_receipt {
            validate_command_id(command_id)?;
            let receipt_id = command_receipt_id(session_id, command_id);
            match self.store.get::<CommandReceiptRecord>(
                schema::SESSION_COMMAND_RECEIPTS,
                &auth.account_id,
                &receipt_id,
            )? {
                Some(existing) if existing.fingerprint != fingerprint => {
                    return Err(SessionError::CommandIdConflict)
                }
                Some(existing) if existing.applied => return Ok((self.session(record), false)),
                Some(existing)
                    if matches!(command, SessionCommand::Seek { .. })
                        && existing
                            .expected_revision
                            .is_some_and(|revision| revision != record.revision) =>
                {
                    return Err(MachineError::StaleSeek.into())
                }
                Some(existing) => Some(existing),
                None => Some(CommandReceiptRecord {
                    expected_revision: None,
                    id: receipt_id,
                    account_id: String::new(),
                    session_id: session_id.to_string(),
                    command_id: command_id.to_string(),
                    fingerprint: fingerprint.to_string(),
                    applied: false,
                    revision: 1,
                    updated_by: caller.to_string(),
                    updated_at: self.timestamp(),
                }),
            }
        } else {
            None
        };

        self.validate_seek(&auth.account_id, &mut record, &command)?;
        apply_command(&mut record, &command)?;

        record.revision += 1;
        record.updated_by = caller.to_string();
        record.updated_at = self.timestamp();
        if matches!(command, SessionCommand::Stop)
            && command_receipt
                .is_some_and(|(id, _)| Some(id) == record.retire_command_id.as_deref())
        {
            self.retire_row(&auth.account_id, session_id)?;
            return Ok((self.session(record), true));
        }
        if let Some(receipt) = &mut receipt {
            receipt.applied = true;
            receipt.revision += 1;
            receipt.updated_by = caller.to_string();
            receipt.updated_at = self.timestamp();
            self.store.put_mixed_batch(
                &auth.account_id,
                &[
                    Store::session_snapshot(session_id.to_string(), &record)?,
                    Store::write(
                        schema::SESSION_COMMAND_RECEIPTS,
                        receipt.id.clone(),
                        receipt,
                    )?,
                ],
            )?;
        } else {
            self.store
                .put_session_snapshot(&auth.account_id, session_id, &record)?;
        }
        Ok((self.session(record), false))
    }

    /// Move queue, cursor, position and transport intent to another session.
    ///
    /// Both sessions are rewritten under the same guard, so a listener can never observe
    /// the queue existing in two places or in neither.
    ///
    /// A target that already holds a queue is refused rather than overwritten: erasing
    /// what somebody else is listening to is not a reasonable side effect of moving your
    /// own music. Both hosts must be connected, because a source that cannot be told to
    /// stop may keep playing the queue this call just moved away from it.
    ///
    /// Reachability is read outside the mutation guard, so a host that disconnects during
    /// the commit can still end up holding the queue. The listener recovers by handing
    /// back, and no state is lost.
    pub fn handoff(
        &self,
        auth: &AuthContext,
        session_id: &str,
        target_session_id: &str,
    ) -> Result<(Session, Session), SessionError> {
        if session_id == target_session_id {
            return Err(SessionError::SameSession);
        }
        let actor = auth.principal_id().to_string();
        let _guard = self.mutation.lock().expect("session mutation poisoned");

        let Some(mut source) =
            self.store
                .get::<SessionRecord>(schema::SESSIONS, &auth.account_id, session_id)?
        else {
            return Err(SessionError::UnknownSession);
        };
        let Some(mut target) = self.store.get::<SessionRecord>(
            schema::SESSIONS,
            &auth.account_id,
            target_session_id,
        )?
        else {
            return Err(SessionError::UnknownTarget);
        };
        if !self.device_is_reachable(&source.host_device_id) {
            return Err(SessionError::SourceUnreachable);
        }
        if !self.device_is_reachable(&target.host_device_id) {
            return Err(SessionError::TargetUnreachable);
        }
        if !target.playback().is_idle() {
            return Err(SessionError::TargetBusy);
        }
        // Under federation the move raises the source epoch first, so a peer's request
        // fenced to the old epoch is refused as superseded (D62).
        self.bump_epoch(&auth.account_id, session_id)?;

        let mut playback = source.playback();
        let carried = handoff::take(&mut playback);
        source.apply(playback, &actor, self.timestamp());
        target.apply(carried, &actor, self.timestamp());

        self.store.put_mixed_batch(
            &auth.account_id,
            &[
                Store::session_snapshot(source.id.clone(), &source)?,
                Store::session_snapshot(target.id.clone(), &target)?,
            ],
        )?;
        Ok((self.session(source), self.session(target)))
    }

    pub fn device_is_reachable(&self, device_id: &str) -> bool {
        self.reachable_devices
            .read()
            .expect("session reachability poisoned")
            .contains_key(device_id)
    }

    pub fn replace_output_reachability(
        &self,
        account_id: &crate::db::store::AccountId,
        plugin_id: &str,
        target_ids: impl IntoIterator<Item = String>,
    ) {
        let prefix = format!("output:{}:{plugin_id}:", account_id.as_str());
        let mut devices = self
            .reachable_devices
            .write()
            .expect("session reachability poisoned");
        devices.retain(|id, _| !id.starts_with(&prefix));
        for target_id in target_ids {
            devices.insert(
                OutputBinding {
                    plugin_id: plugin_id.to_string(),
                    target_id,
                }
                .host_id(account_id),
                1,
            );
        }
    }

    pub fn set_output_reachable(
        &self,
        account_id: &crate::db::store::AccountId,
        output: &OutputBinding,
        reachable: bool,
    ) {
        let mut devices = self
            .reachable_devices
            .write()
            .expect("session reachability poisoned");
        if reachable {
            devices.insert(output.host_id(account_id), 1);
        } else {
            devices.remove(&output.host_id(account_id));
        }
    }

    /// One realtime socket opened for `device_id`.
    ///
    /// Reachability has exactly one meaning: the device is holding a live realtime socket
    /// right now. It is never persisted and never inferred from a past RPC call, so a
    /// crashed or sleeping host cannot leave a session looking controllable.
    fn validate_seek(
        &self,
        account: &crate::db::store::AccountId,
        record: &mut SessionRecord,
        command: &SessionCommand,
    ) -> Result<(), SessionError> {
        if !matches!(command, SessionCommand::Seek { .. }) {
            return Ok(());
        }
        let track_id = record
            .cursor
            .and_then(|cursor| record.queue.get(cursor))
            .ok_or(machine::MachineError::InvalidSeek)?;
        // A host-reported duration bounds the seek. Station and search tracks are playable
        // media candidates without a library record, and only that duration can bound them.
        if record.duration_ms.is_some_and(|duration| duration > 0) {
            return Ok(());
        }
        let track = crate::library::Library::open(self.store.clone())
            .get_track(account, track_id)
            .map_err(|_| machine::MachineError::InvalidSeek)?
            .ok_or(machine::MachineError::InvalidSeek)?;
        if record.duration_ms.is_none() {
            record.duration_ms = track.duration_ms.map(u64::from);
        }
        Ok(())
    }

    pub fn attach_device(&self, device_id: &str) {
        *self
            .reachable_devices
            .write()
            .expect("session reachability poisoned")
            .entry(device_id.to_string())
            .or_insert(0) += 1;
    }

    /// One realtime socket closed. The device stops being reachable at zero.
    pub fn detach_device(&self, device_id: &str) {
        let mut devices = self
            .reachable_devices
            .write()
            .expect("session reachability poisoned");
        let Some(connections) = devices.get_mut(device_id) else {
            return;
        };
        *connections = connections.saturating_sub(1);
        if *connections == 0 {
            devices.remove(device_id);
        }
    }

    fn session(&self, record: SessionRecord) -> Session {
        let reachable = self
            .reachable_devices
            .read()
            .expect("session reachability poisoned")
            .contains_key(&record.host_device_id);
        let output = output_binding(&record);
        Session {
            fading: record.fading,
            pending_restore: record.pending_restore,
            sleep_timer: record.sleep_timer,
            stream_digest: record.stream_digest,
            repeat: record.repeat,
            shuffle: record.shuffle,
            queue_order: if record.queue_order.is_empty() {
                (0..record.queue.len() as u32).collect()
            } else {
                record.queue_order
            },
            id: record.id,
            name: record.name,
            host_device_id: record.host_device_id,
            queue: record.queue,
            cursor: record.cursor,
            transport: record.transport,
            position_ms: record.position_ms,
            duration_ms: record.duration_ms,
            volume: record.volume,
            output,
            reachable,
            revision: record.revision,
            updated_at: record.updated_at,
            peer: None,
        }
    }
}

impl Sessions {
    fn timestamp(&self) -> String {
        (self.clock)().to_rfc3339_opts(SecondsFormat::Nanos, true)
    }
}
