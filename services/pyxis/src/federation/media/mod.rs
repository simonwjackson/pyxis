//! The media mirror (M20, D70–D79): signed manifests, held and released evidence, and the
//! byte channel that copies permitted files between members.
//!
//! - [`values`]: the four record values and their canonical form.
//! - [`plan`]: what those records say from this core's point of view (pure).
//! - [`readiness`]: the two readiness checks that media owns.
//! - [`channel`]: the byte channel, holder side; `fetch`: one request, receiver side.
//! - [`transfer`]: the mirror pass: settle, fetch, verify, publish.
//! - [`space`]: the one admission check every copy and peer stream write passes;
//!   [`storage`]: this core's storage setting; `room`: the engine's side of both.
//! - `state`: in-memory routing hints and counters; [`config`]: its settings.
//!
//! The domain exports, for every media file row of a bound account:
//! - an original whose provenance and permission allow it, while ready: a manifest and a
//!   held record;
//! - an original whose grant was taken back: a withdrawal and a released record;
//! - an announced original whose bytes are gone: a released record;
//! - a mirror copy: a held record, and a released record once its bytes are gone.
//!
//! Projection changes no local state; the mirror pass applies the plan. A manifest key
//! with two values is a conflict. It has no resolution: a resolving core would become the
//! author of a manifest for bytes it never made, so the default `resolve` refuses (D72).

mod accepted;
mod capability;
pub mod channel;
pub mod config;
pub(crate) mod fetch;
mod operator;
pub(crate) mod peer;
mod pins;
pub(crate) mod placement;
pub mod plan;
mod pull;
pub(crate) mod readiness;
pub(crate) mod room;
pub mod space;
mod state;
pub mod storage;
pub mod transfer;
pub mod values;

use std::collections::BTreeSet;

use crate::db::store::AccountId;
use crate::media::{HeldFile, Media, MediaFileStatus, Provenance, Replication};

use super::domain::{Basis, Domain, DomainError, Export, Head, Projection};
use super::engine::Engine;
use super::records::{AccountKey, NodeId, Record};
use values::{Held, Manifest, Released, Value, Withdrawal, PERMISSION_REPLICATE};

pub const DOMAIN: &str = "media";

type FileStamp = (u64, i64, i64, String);

pub struct MediaMirror {
    verified: std::sync::Mutex<std::collections::BTreeMap<std::path::PathBuf, FileStamp>>,
    pub(crate) media: Media,
    state: std::sync::Mutex<state::MirrorState>,
    /// This core's own capabilities (D110) and their advertised generation.
    pub(crate) capabilities: config::Capabilities,
    generation: u64,
    /// This core's node id, set when the engine opens.
    me: std::sync::OnceLock<NodeId>,
    /// Pins of this core (D112), and the library and sessions they and the prefetch read.
    pub(crate) pins: pins::Pins,
    /// Losses accepted before retiring this core (D114).
    pub(crate) accepted: accepted::Accepted,
    /// This core's storage setting (D158), and the writes it admitted that are in flight.
    pub(crate) storage: storage::Storage,
    pub(crate) ledger: space::Ledger,
    pub(crate) library: std::sync::OnceLock<crate::library::Library>,
    pub(crate) sessions: std::sync::OnceLock<crate::sessions::Sessions>,
}

impl MediaMirror {
    /// A playable candidate can outlive a damaged mirror file. Hash on first use
    /// and whenever its inode or change time changes, not on every pass or every
    /// confirmation a peer asks for (D146).
    pub(crate) fn intact(&self, file: &HeldFile) -> std::io::Result<bool> {
        use std::os::unix::fs::MetadataExt;
        let meta = file.absolute_path.metadata()?;
        let stamp = (
            meta.ino(),
            meta.ctime(),
            meta.ctime_nsec(),
            file.checksum.clone(),
        );
        if meta.len() == file.bytes
            && self.verified.lock().unwrap().get(&file.absolute_path) == Some(&stamp)
        {
            return Ok(true);
        }
        self.note_hashed(file.bytes);
        if !crate::media::store::matches_digest(&file.absolute_path, &file.checksum, file.bytes)? {
            return Ok(false);
        }
        self.verified
            .lock()
            .unwrap()
            .insert(file.absolute_path.clone(), stamp);
        Ok(true)
    }
    /// `dir` is the federation directory, where the advertised generation is kept.
    pub fn new(media: Media, capabilities: config::Capabilities, dir: &std::path::Path) -> Self {
        MediaMirror {
            verified: Default::default(),
            media,
            state: Default::default(),
            generation: capability::generation(dir, capabilities),
            capabilities,
            me: std::sync::OnceLock::new(),
            pins: pins::Pins::new(dir),
            accepted: accepted::Accepted::new(dir),
            storage: storage::Storage::new(dir),
            ledger: space::Ledger::default(),
            library: std::sync::OnceLock::new(),
            sessions: std::sync::OnceLock::new(),
        }
    }

    /// The library and sessions that pins and the prefetch read (D112).
    pub(crate) fn attach(
        &self,
        library: crate::library::Library,
        sessions: crate::sessions::Sessions,
    ) {
        let _ = self.library.set(library);
        let _ = self.sessions.set(sessions);
    }

    pub(crate) fn set_node(&self, me: NodeId) {
        let _ = self.me.set(me);
    }
}

fn manifest(file: &HeldFile, track: &str) -> Manifest {
    Manifest {
        track: track.into(),
        version: file.id.clone(),
        bytes: file.bytes,
        digest: file.checksum.clone(),
        format: file.format.clone(),
        lossless: file.fidelity.lossless,
        bitrate_kbps: file.fidelity.bitrate_kbps,
        sample_rate_hz: file.fidelity.sample_rate_hz,
        provenance: file.provenance.kind().unwrap_or("unknown").into(),
        permission: PERMISSION_REPLICATE.into(),
    }
}

/// The values one file row exports (see the module comment).
pub(crate) fn exports_of(file: &HeldFile) -> Vec<Value> {
    let Some(track) = file.track_id.clone() else {
        return Vec::new();
    };
    let ready = file.status == MediaFileStatus::Ready;
    let released = || {
        Value::Released(Released {
            file: file.id.clone(),
        })
    };
    match &file.provenance {
        Provenance::Mirror { origin } => {
            let Some(version) = file.mirror_version.clone() else {
                return Vec::new();
            };
            let held = Value::Held(Held {
                file: file.id.clone(),
                track,
                version,
                origin: Some(origin.clone()),
                digest: file.checksum.clone(),
                bytes: file.bytes,
            });
            if ready {
                vec![held]
            } else {
                vec![held, released()]
            }
        }
        provenance if provenance.is_original() => {
            if file.withdrawn {
                return vec![
                    Value::Withdrawal(Withdrawal {
                        track,
                        version: file.id.clone(),
                    }),
                    released(),
                ];
            }
            if !crate::media::provenance::offerable(provenance, file.replication) {
                return Vec::new();
            }
            if !ready {
                return vec![released()];
            }
            vec![
                Value::Manifest(manifest(file, &track)),
                Value::Held(Held {
                    file: file.id.clone(),
                    track,
                    version: file.id.clone(),
                    origin: None,
                    digest: file.checksum.clone(),
                    bytes: file.bytes,
                }),
            ]
        }
        _ => Vec::new(),
    }
}

impl Domain for MediaMirror {
    fn name(&self) -> &'static str {
        DOMAIN
    }

    fn export(
        &self,
        account: &AccountId,
        _members: &[crate::federation::NodeId],
    ) -> Result<Vec<Export>, DomainError> {
        let files = self
            .media
            .held_files(account)
            .map_err(|e| DomainError::new(e.to_string()))?;
        let advertised = self.me.get().map(|me| {
            Value::Capability(capability::advertised(
                *me,
                self.capabilities,
                self.generation,
            ))
        });
        Ok(files
            .iter()
            .flat_map(exports_of)
            .chain(advertised)
            .map(|value| Export {
                key: value.key(),
                value: value.encode(),
                basis: Basis::Independent,
            })
            .collect())
    }

    /// A capability is a fact only its own node may state.
    fn authorize(&self, author: &NodeId, key: &str, _value: &[u8]) -> bool {
        key.strip_prefix("c/")
            .is_none_or(|node| node == author.to_string())
    }

    fn validate(&self, key: &str, value: &[u8]) -> Result<(), DomainError> {
        Value::decode(key, value)
            .map(|_| ())
            .map_err(DomainError::new)
    }

    fn project(
        &self,
        _account: &AccountId,
        key: &str,
        heads: &[Head],
    ) -> Result<Projection, DomainError> {
        let values: BTreeSet<&[u8]> = heads.iter().map(|h| h.value.as_slice()).collect();
        if key.starts_with("m/") && values.len() > 1 {
            return Ok(Projection::Conflict(format!(
                "{key}: two signed manifests for one media version; nothing copies it"
            )));
        }
        Ok(Projection::Unchanged)
    }
}

impl Engine {
    /// A restore can return our own signed holder claims through gossip without
    /// returning their files. Retire those claims, not the origin's permission.
    pub(crate) fn release_missing(
        &self,
        account: &AccountKey,
        local: &AccountId,
    ) -> Result<(), super::engine::Fault> {
        let Some(mirror) = self.mirror() else {
            return Ok(());
        };
        let me = self.id();
        let (plan, _) = self.media_plan(account);
        let claimed: BTreeSet<_> = plan
            .holders
            .values()
            .flatten()
            .filter(|(node, _)| *node == me)
            .map(|(_, h)| h.file.clone())
            .collect();
        if claimed.is_empty() {
            return Ok(());
        }
        let present: BTreeSet<_> = mirror
            .media
            .held_files(local)
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|file| file.id)
            .collect();
        if claimed.is_subset(&present) {
            return Ok(());
        }
        self.commit(|state| {
            let b = state.binding_mut(account).ok_or("binding vanished")?;
            if !b.roster.is_member(&me) {
                return Ok(());
            }
            for file in claimed.difference(&present) {
                let value = Value::Released(Released { file: file.clone() });
                b.log.write(
                    &self.writer,
                    *account,
                    DOMAIN,
                    &value.key(),
                    value.encode(),
                    &Basis::Independent,
                );
            }
            Ok(())
        })
    }
    pub(crate) fn mirror(&self) -> Option<&std::sync::Arc<MediaMirror>> {
        self.media.as_ref()
    }

    /// The mirror plan of one account as this core reads it: its media records, its
    /// current members, and its own track aliases, so a manifest that names a track a merge
    /// retired here counts for the canonical track (D82). Every reader of the plan (the
    /// pass, the byte channel, readiness, the operator view) goes through here.
    pub(crate) fn media_plan(&self, account: &AccountKey) -> (plan::Plan, BTreeSet<NodeId>) {
        let (heads, members) = self.media_heads(account);
        let aliases = self
            .read(|s| s.binding(account).map(|b| AccountId::new(&b.local)))
            .and_then(|local| crate::db::aliases::track_aliases(&self.store, &local).ok())
            .unwrap_or_default();
        (plan::plan_with(&heads, &members, &aliases), members)
    }

    /// Every media key of one account with its authorized heads, and the current members.
    pub(crate) fn media_heads(
        &self,
        account: &AccountKey,
    ) -> (Vec<(String, Vec<Record>)>, BTreeSet<NodeId>) {
        self.read(|s| {
            let Some(binding) = s.binding(account) else {
                return (Vec::new(), BTreeSet::new());
            };
            let members = binding.roster.members().into_iter().map(|m| m.id).collect();
            let heads = binding
                .log
                .keys(DOMAIN)
                .into_iter()
                .map(|key| {
                    let records = binding.log.by_key(DOMAIN, &key);
                    let heads = super::engine::authorized_heads(binding, &records)
                        .into_iter()
                        .cloned()
                        .collect();
                    (key, heads)
                })
                .collect();
            (heads, members)
        })
    }
}

/// Whether a file is this core's offerable original: the version it offers as origin.
pub(crate) fn own_offer(file: &HeldFile) -> bool {
    file.provenance.is_original()
        && file.replication == Replication::Replicate
        && !file.withdrawn
        && file.status == MediaFileStatus::Ready
        && file.track_id.is_some()
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
