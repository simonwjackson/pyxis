//! The crash-safe federation state file (D50).
//!
//! `federation/state.json` holds every binding (local account, federated account,
//! records), open invites, pending and outgoing joins, the address book and the last
//! summaries heard from peers. A save writes a temporary file, fsyncs it, renames it over
//! the old file and fsyncs the directory, so a crash leaves either the old or the new
//! state. The instance lock already makes this process the only writer.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::net::SocketAddr;
use std::path::Path;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::membership::{Roster, DOMAIN as MEMBERSHIP};
use super::records::{hex, unhex, AccountKey, Lane, Log, LogId, NodeId, Record};

pub const EVIDENCE_LIMIT: usize = 64;

/// Fixed-size secrets and ids as lowercase hex in JSON.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub struct Bytes<const N: usize>(pub [u8; N]);

impl<const N: usize> Bytes<N> {
    pub fn random() -> Self {
        let mut bytes = [0u8; N];
        crate::ambient::fill(&mut bytes);
        Bytes(bytes)
    }
    pub fn hex(&self) -> String {
        hex(&self.0)
    }
}

impl<const N: usize> Serialize for Bytes<N> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.hex())
    }
}

impl<'de, const N: usize> Deserialize<'de> for Bytes<N> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        unhex(&text)
            .map(Bytes)
            .ok_or_else(|| serde::de::Error::custom("invalid hex bytes"))
    }
}

/// A single-use invitation to join one binding.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Invite {
    pub id: Bytes<16>,
    pub secret: Bytes<32>,
    /// Unix seconds. Wall-clock expiry only; never orders records.
    pub expires_at: u64,
    /// Set durably before the inviter answers the first valid join.
    pub used_by: Option<NodeId>,
}

/// A join the inviter has authenticated and a person has not yet confirmed.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pending {
    pub invite: Bytes<16>,
    pub peer: NodeId,
    pub label: String,
    /// Where the admission starts on the joiner's lane zero.
    pub since: u64,
    /// Where it starts on the joiner's other lanes (D120); a lane not named starts at 1.
    #[serde(default)]
    pub since_lanes: BTreeMap<Lane, u64>,
    pub addrs: Vec<SocketAddr>,
    pub code: String,
    pub expires_at: u64,
    pub refused: bool,
}

/// One local account bound to one federated account.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Binding {
    pub local: String,
    pub account: AccountKey,
    pub nonce: Bytes<32>,
    pub founder: NodeId,
    pub log: Log,
    /// Equivocations: a second, validly signed record at a held author and seq.
    #[serde(default)]
    pub evidence: Vec<Record>,
    /// The last durable summary each peer sent us. Readiness evidence only.
    #[serde(default)]
    pub peer_heads: BTreeMap<NodeId, BTreeMap<LogId, u64>>,
    #[serde(default)]
    pub invites: Vec<Invite>,
    #[serde(default)]
    pub pending: Vec<Pending>,
    /// Signed membership records received outside the contiguous log (a join bundle,
    /// removal evidence). They count for membership until the log holds them too.
    #[serde(default)]
    pub bootstrap: Vec<Record>,
    #[serde(skip)]
    pub roster: Roster,
}

impl Binding {
    pub fn new(local: &str, account: AccountKey, nonce: Bytes<32>, founder: NodeId) -> Self {
        Binding {
            local: local.into(),
            account,
            nonce,
            founder,
            log: Log::default(),
            evidence: vec![],
            peer_heads: Default::default(),
            invites: vec![],
            pending: vec![],
            bootstrap: vec![],
            roster: Roster::default(),
        }
    }

    pub fn refresh(&mut self) {
        self.roster = Roster::evaluate_with(&self.founder, &self.log, &self.bootstrap);
    }

    /// Every membership record this binding holds: the log's, then the checked records it
    /// learned outside the log (`bootstrap`) that the log does not carry yet. Evidence this
    /// core sends a peer (a joiner's bundle, a refused peer's removal proof) comes from
    /// here: a core whose inviter went away before any sync round holds the inviter's
    /// records only in `bootstrap`, and its peers must still be able to check them.
    pub fn membership_records(&self) -> Vec<Record> {
        let mut out: Vec<Record> = self
            .log
            .iter()
            .filter(|r| r.domain == MEMBERSHIP)
            .cloned()
            .collect();
        for record in &self.bootstrap {
            if record.domain == MEMBERSHIP && !out.contains(record) {
                out.push(record.clone());
            }
        }
        out
    }

    /// The membership records about one member, from the log and from `bootstrap`.
    pub fn membership_of(&self, member: &NodeId) -> Vec<Record> {
        let key = member.to_string();
        self.membership_records()
            .into_iter()
            .filter(|r| r.key == key)
            .collect()
    }

    /// The signed membership records about `member`, and the admissions of their authors,
    /// so a core that never met an author can still check them: what a refusal shows a
    /// removed peer, and what a hello shows about its sender (D107). At most 64.
    pub fn membership_evidence(&self, member: &NodeId) -> Vec<Record> {
        let own = self.membership_of(member);
        let authors: std::collections::BTreeSet<NodeId> = own.iter().map(|r| r.author).collect();
        let chain = authors
            .iter()
            .filter(|author| *author != member)
            .flat_map(|author| self.membership_of(author));
        own.iter().cloned().chain(chain).take(64).collect()
    }

    /// Keep checked membership records that the log cannot take yet.
    pub fn learn(&mut self, records: Vec<Record>) {
        for record in records {
            if self.bootstrap.len() < 4096 && !self.bootstrap.contains(&record) {
                self.bootstrap.push(record);
            }
        }
        self.refresh();
    }

    /// Each kept fork as its pair: the record the log holds at that position, then the
    /// other one. A peer that receives both holds one and keeps the other as evidence, so
    /// every member lists the fork, not only the core that saw it first (D121).
    pub fn fork_pairs(&self) -> Vec<Record> {
        self.forks()
            .into_iter()
            .flat_map(|(held, other)| [held.clone(), other.clone()])
            .collect()
    }

    /// The kept forks: per (author, lane, seq), the record the log holds and the other one.
    pub fn forks(&self) -> Vec<(&Record, &Record)> {
        self.evidence
            .iter()
            .filter_map(|other| Some((self.log.get(&other.log(), other.seq)?, other)))
            .collect()
    }

    pub fn note_evidence(&mut self, record: Record) {
        if self.evidence.len() < EVIDENCE_LIMIT && !self.evidence.contains(&record) {
            self.evidence.push(record);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum JoinPhase {
    /// No authenticated answer yet.
    Asking,
    /// The inviter showed a code and waits for `admit`.
    Waiting,
    Refused,
    Expired,
}

/// This core's outgoing request to join a binding through one inviter.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Join {
    pub local: String,
    pub account: AccountKey,
    pub host: iroh::EndpointAddr,
    pub invite: Bytes<16>,
    pub secret: Bytes<32>,
    pub label: String,
    pub expires_at: u64,
    pub phase: JoinPhase,
    pub code: Option<String>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct State {
    #[serde(default)]
    pub bindings: Vec<Binding>,
    #[serde(default)]
    pub joins: Vec<Join>,
    /// Direct addresses per peer: routing hints, local-only.
    #[serde(default)]
    pub addresses: BTreeMap<NodeId, Vec<SocketAddr>>,
}

impl State {
    pub fn load(dir: &Path) -> io::Result<State> {
        let path = dir.join("state.json");
        let mut state: State = match fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => State::default(),
            Err(error) => return Err(error),
        };
        for binding in &mut state.bindings {
            binding.log.reindex();
            binding.refresh();
        }
        Ok(state)
    }

    pub fn save(&self, dir: &Path) -> io::Result<()> {
        crate::ambient::durable(dir)?;
        fs::create_dir_all(dir)?;
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        {
            let mut out = io::BufWriter::new(&mut file);
            serde_json::to_writer(&mut out, self)?;
            out.flush()?;
        }
        file.as_file().sync_all()?;
        file.persist(dir.join("state.json"))
            .map_err(|error| error.error)?;
        fs::File::open(dir)?.sync_all()?;
        Ok(())
    }

    pub fn binding(&self, account: &AccountKey) -> Option<&Binding> {
        self.bindings.iter().find(|b| b.account == *account)
    }

    pub fn binding_mut(&mut self, account: &AccountKey) -> Option<&mut Binding> {
        self.bindings.iter_mut().find(|b| b.account == *account)
    }

    pub fn binding_for_local(&self, local: &str) -> Option<&Binding> {
        self.bindings.iter().find(|b| b.local == local)
    }

    pub fn binding_for_local_mut(&mut self, local: &str) -> Option<&mut Binding> {
        self.bindings.iter_mut().find(|b| b.local == local)
    }
}

pub fn now() -> u64 {
    crate::ambient::unix_seconds()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::federation::identity::NodeKey;
    use crate::federation::records::{Basis, Writer};

    #[test]
    fn a_saved_state_reloads_with_its_index_and_roster() {
        let dir = tempfile::tempdir().unwrap();
        let key = NodeKey::load_or_create(dir.path()).unwrap();
        let key = Writer::new(key, Lane::open([]));
        let nonce = Bytes::<32>::random();
        let account = AccountKey::derive(&key.id(), &nonce.0);
        let mut log = Log::default();
        let value = crate::federation::membership::admission("a", 1, vec![], &log);
        log.write(
            &key,
            account,
            crate::federation::membership::DOMAIN,
            &key.id().to_string(),
            value.encode(),
            &Basis::Independent,
        );
        log.write(
            &key,
            account,
            "listen",
            "e",
            b"v".to_vec(),
            &Basis::Independent,
        );
        let mut binding = Binding::new("default", account, nonce, key.id());
        binding.log = log;
        binding.refresh();
        let state = State {
            bindings: vec![binding],
            ..State::default()
        };
        state.save(dir.path()).unwrap();
        // A leftover temporary file from a crash before rename changes nothing.
        fs::write(dir.path().join(".tmpcrash"), b"{").unwrap();
        let back = State::load(dir.path()).unwrap();
        let binding = back.binding(&account).unwrap();
        assert_eq!(binding.log.by_key("listen", "e").len(), 1);
        assert!(binding.roster.is_member(&key.id()));
    }

    /// A core that learned its inviter's records at pairing, and never synced, still sends
    /// them: the joiner it admits can check every admission back to the founder.
    #[test]
    fn membership_evidence_includes_records_learned_outside_the_log() {
        let dir = tempfile::tempdir().unwrap();
        let founder = NodeKey::load_or_create(&dir.path().join("a")).unwrap();
        let founder = Writer::new(founder, Lane::open([]));
        let member = NodeKey::load_or_create(&dir.path().join("s")).unwrap();
        let member = Writer::new(member, Lane::open([]));
        let nonce = Bytes::<32>::random();
        let account = AccountKey::derive(&founder.id(), &nonce.0);
        let mut founder_log = Log::default();
        for (subject, label) in [(founder.id(), "a"), (member.id(), "s")] {
            let value = crate::federation::membership::admission(label, 1, vec![], &founder_log);
            founder_log.write(
                &founder,
                account,
                MEMBERSHIP,
                &subject.to_string(),
                value.encode(),
                &Basis::Independent,
            );
        }
        let bundle: Vec<Record> = founder_log.iter().cloned().collect();
        let mut binding = Binding::new("default", account, nonce, founder.id());
        binding.learn(bundle.clone());
        // The member's own write is the only membership record in its log.
        let value = crate::federation::membership::admission("n", 1, vec![], &binding.log);
        binding.log.write(
            &member,
            account,
            MEMBERSHIP,
            "n",
            value.encode(),
            &Basis::Independent,
        );
        let evidence = binding.membership_records();
        assert_eq!(evidence.len(), 3);
        assert!(bundle.iter().all(|r| evidence.contains(r)));
        assert_eq!(binding.membership_of(&member.id()), vec![bundle[1].clone()]);
    }

    #[test]
    fn a_corrupt_state_file_is_an_error_not_an_empty_state() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("state.json"), b"{not json").unwrap();
        assert!(State::load(dir.path()).is_err());
    }
}
