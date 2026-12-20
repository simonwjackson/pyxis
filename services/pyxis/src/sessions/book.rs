//! The session book: what this core knows about sessions across cores (D60–D66).
//!
//! It lives beside ProseQL in `<state>/federation/sessions.json` and exists only once
//! federation has run, so a core that never federated keeps its schema and its files.
//! A save writes a temporary file, fsyncs it, renames it and fsyncs the directory.
//!
//! The book holds, per local account:
//! - the host epoch of each session this core hosts (absent means 0). The epoch is the
//!   fence of a handoff: a request names the epoch it saw, and a release raises it;
//! - tombstones of sessions this core hosted and retired;
//! - the decision on every handoff request for a session this core hosts (a release with
//!   the carried playback, or a refusal);
//! - the requests this core made as a target, with their state;
//! - read-only views of sessions that peers host;
//! - write-ahead intents: a ProseQL change that a durable book entry already promised.
//!
//! Every transition writes the book first and ProseQL second. `Sessions::recover` runs
//! before the core serves and finishes each intent whose session still has the revision
//! the intent names, so a crash between the two writes never leaves a released queue
//! playing and never loses an accepted one. The values that cross the wire are the
//! canonical JSON of the public types here; their field order is fixed.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::sleep::SleepTimer;
use super::{OutputBinding, Repeat, Transport};

pub const FILE: &str = "sessions.json";

/// The playback that a release carries from the source session to the target session.
/// The sleep timer moves with the music: it was set for what is playing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Carried {
    pub repeat: Repeat,
    pub shuffle: bool,
    pub queue_order: Vec<u32>,
    pub queue: Vec<String>,
    pub cursor: Option<usize>,
    pub position_ms: u64,
    pub duration_ms: Option<u64>,
    pub transport: Transport,
    pub sleep_timer: Option<SleepTimer>,
}

/// What a host says about one of its sessions. Position is left out on purpose: it
/// changes every second and a view does not need it. `retired` is the tombstone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Summary {
    pub host: String,
    pub session: String,
    pub epoch: u64,
    pub retired: bool,
    pub name: String,
    pub host_device: String,
    pub output: Option<OutputBinding>,
    pub queue: Vec<String>,
    pub cursor: Option<usize>,
    /// Exact while the session is not playing; 0 while it plays, because a live position
    /// would make a record every second (D67). A continued session starts there.
    pub position_ms: u64,
    pub transport: Transport,
    pub repeat: Repeat,
    pub shuffle: bool,
}

/// A target core asks the source host to release a session's playback to it. The id is
/// derived from the content, so asking twice is one request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HandoffRequest {
    pub source_host: String,
    pub source_session: String,
    /// The source epoch the target saw. A release happens only at this epoch.
    pub epoch: u64,
    pub target_host: String,
    pub target_session: String,
    /// Raised after a refusal was reported, so a person can ask again.
    pub attempt: u32,
}

impl HandoffRequest {
    pub fn id(&self) -> String {
        let bytes = serde_json::to_vec(self).expect("handoff request serializes");
        blake3::hash(&bytes).to_hex()[..32].to_string()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Refusal {
    /// The epoch moved: the playback went somewhere else first.
    Superseded,
    /// The host device is not connected, so it cannot be told to stop.
    SourceUnreachable,
    UnknownSession,
    Retired,
    OutputUnsupported,
    /// The target cancelled the request before the source host decided.
    Cancelled,
    /// The other core was removed from the account (durable membership evidence).
    HostRemoved,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "camelCase", deny_unknown_fields)]
pub enum ReleaseOutcome {
    Released { carried: Carried },
    Refused { reason: Refusal },
}

/// The source host's durable answer to one request. Written once per request id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Release {
    pub request: String,
    pub source_host: String,
    pub source_session: String,
    pub target_host: String,
    pub target_session: String,
    /// The source epoch after this decision: one higher for a release, unchanged for a
    /// refusal.
    pub epoch: u64,
    pub outcome: ReleaseOutcome,
}

/// The target's durable cancel of a request. Written only while the target has not
/// accepted, and the target never accepts after it, so a release that the source host
/// made before it saw the cancel is returned to the source session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Cancel {
    pub request: HandoffRequest,
}

/// The target's durable note that it holds the released playback.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Accept {
    pub request: String,
    pub target_host: String,
    pub target_session: String,
    pub epoch: u64,
}

/// Where a request this core made stands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum Outgoing {
    /// Sent; no answer from the source host yet. A timeout never changes this.
    Pending,
    /// Released to this core, but the target session was busy or gone. A retry of the
    /// handoff accepts it once the target is idle.
    Released {
        epoch: u64,
        carried: Carried,
    },
    Accepted {
        epoch: u64,
    },
    /// Cancelled by a person on this core. Never accepted afterwards.
    Cancelled,
    Refused {
        reason: Refusal,
    },
    /// The refusal was reported to a caller; the next handoff call makes a new request.
    Reported {
        reason: Refusal,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Request {
    pub request: HandoffRequest,
    pub state: Outgoing,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Decision {
    pub release: Release,
    /// The target's accept record arrived. Readiness only.
    pub accepted: bool,
    /// What happened to a release whose target cancelled it.
    #[serde(default)]
    pub returned: Option<Returned>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum Returned {
    /// The carried playback went back into the source session.
    Restored,
    /// The source session was busy, retired or moved on: the playback stays in this
    /// decision, listed as unresolved, until a person continues it.
    Stranded,
    /// A person continued it into a new session here (`session.stranded.continue`). The
    /// continue id makes a repeated call return that session; any other is refused.
    Continued {
        session: String,
        continue_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct View {
    pub summary: Summary,
    /// Core-local revision of this view, raised on every change. Never compared across
    /// cores.
    pub revision: u64,
    pub updated_at: String,
    /// The host was removed from the account (durable membership evidence, D69).
    #[serde(default)]
    pub host_removed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "camelCase")]
pub enum IntentAction {
    /// Empty the session: its playback was released.
    Idle,
    /// Give the session the carried playback: a release was accepted.
    Carry { carried: Carried },
    /// Delete the session: it was retired.
    Retire,
    /// Create the session (its id is the intent's session) with this playback: a
    /// stranded queue was continued. Recovery creates it if it does not exist yet.
    Create {
        name: String,
        host_device: String,
        carried: Carried,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Intent {
    pub account: String,
    pub session: String,
    /// The ProseQL revision before the change. Recovery applies the intent only while
    /// the session still has it.
    pub from_revision: u64,
    pub action: IntentAction,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountBook {
    #[serde(default)]
    pub epochs: BTreeMap<String, u64>,
    /// Retired session id to its final epoch.
    #[serde(default)]
    pub retired: BTreeMap<String, u64>,
    #[serde(default)]
    pub decisions: BTreeMap<String, Decision>,
    #[serde(default)]
    pub requests: BTreeMap<String, Request>,
    #[serde(default)]
    pub views: BTreeMap<String, View>,
    /// Nodes with an effective removal from the account, as membership last said.
    #[serde(default)]
    pub removed_hosts: BTreeSet<String>,
}

impl AccountBook {
    pub fn epoch(&self, session: &str) -> u64 {
        self.epochs.get(session).copied().unwrap_or_default()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BookData {
    #[serde(default)]
    pub accounts: BTreeMap<String, AccountBook>,
    #[serde(default)]
    pub intents: Vec<Intent>,
}

impl BookData {
    pub fn account(&self, account: &str) -> Option<&AccountBook> {
        self.accounts.get(account)
    }

    pub fn account_mut(&mut self, account: &str) -> &mut AccountBook {
        self.accounts.entry(account.to_string()).or_default()
    }
}

/// The book and the file it lives in.
#[derive(Debug)]
pub struct Book {
    dir: PathBuf,
    pub data: BookData,
}

impl Book {
    pub fn dir_for(state_dir: &Path) -> PathBuf {
        state_dir.join("federation")
    }

    /// `None` when no book was ever written. A corrupt book is an error, never an empty
    /// book: losing an epoch or a release could let two hosts play one session.
    pub fn load(state_dir: &Path) -> io::Result<Option<Book>> {
        let dir = Self::dir_for(state_dir);
        match fs::read(dir.join(FILE)) {
            Ok(bytes) => {
                let data = serde_json::from_slice(&bytes)
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
                Ok(Some(Book { dir, data }))
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub fn create(state_dir: &Path) -> Book {
        Book {
            dir: Self::dir_for(state_dir),
            data: BookData::default(),
        }
    }

    pub fn save(&self) -> io::Result<()> {
        crate::ambient::durable(&self.dir)?;
        fs::create_dir_all(&self.dir)?;
        let mut file = tempfile::NamedTempFile::new_in(&self.dir)?;
        {
            let mut out = io::BufWriter::new(&mut file);
            serde_json::to_writer(&mut out, &self.data)?;
            out.flush()?;
        }
        file.as_file().sync_all()?;
        file.persist(self.dir.join(FILE))
            .map_err(|error| error.error)?;
        fs::File::open(&self.dir)?.sync_all()?;
        Ok(())
    }

    /// Change the book and save it. On a failed save the change is undone in memory, so
    /// memory never runs ahead of the file.
    pub fn commit<R>(&mut self, f: impl FnOnce(&mut BookData) -> R) -> io::Result<R> {
        let before = self.data.clone();
        let result = f(&mut self.data);
        if let Err(error) = self.save() {
            self.data = before;
            return Err(error);
        }
        Ok(result)
    }
}
