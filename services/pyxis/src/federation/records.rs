//! Signed records, per-key version vectors and the per-lane author logs (D46, D120).
//!
//! A record belongs to one federated account and one domain. Its `version` is a per-key
//! version vector that tells concurrent from causal; it is never compared with a clock.
//! `author`, `lane` and `seq` place it in one contiguous log of its author for that
//! account: each start of a core opens a fresh lane ([`super::lane`]), which is what sync
//! exchanges. The version-vector rules follow Comics reader-node `records.rs` (commit
//! 1e29503), rewritten for per-account logs.

use std::collections::BTreeMap;
use std::fmt;

use base64::Engine as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::identity::{self, NodeKey, Purpose};
pub use super::lane::{Cut, Lane, LogId};

pub type NodeId = iroh::EndpointId;
/// Per-key counters, one clock per (author, lane) that wrote the key (`Lane::clock`).
/// Absent counters are zero.
pub type Version = BTreeMap<NodeId, u64>;

pub const MAX_KEY_BYTES: usize = 1024;
pub const MAX_VALUE_BYTES: usize = 256 * 1024;
/// Every start that writes a key adds one clock to its versions (D120), so the bound is
/// far above what one key gathers; 4096 entries still fit a frame beside a full value.
const MAX_VERSION_ENTRIES: usize = 4096;

/// A federated account id: 32 bytes derived from the founder and a random nonce, so a
/// joiner can check that the genesis admission it was given is the account's own (D42).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AccountKey(pub [u8; 32]);

impl AccountKey {
    pub fn derive(founder: &NodeId, nonce: &[u8; 32]) -> Self {
        let mut hash = blake3::Hasher::new();
        hash.update(b"pyxis/federation/v1/account\0");
        hash.update(founder.as_bytes());
        hash.update(nonce);
        AccountKey(*hash.finalize().as_bytes())
    }

    pub fn hex(&self) -> String {
        hex(&self.0)
    }

    pub fn parse(text: &str) -> Option<Self> {
        unhex(text).map(AccountKey)
    }
}

impl fmt::Debug for AccountKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "AccountKey({})", &self.hex()[..12])
    }
}

impl Serialize for AccountKey {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.hex())
    }
}

impl<'de> Deserialize<'de> for AccountKey {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        AccountKey::parse(&text).ok_or_else(|| serde::de::Error::custom("invalid account key"))
    }
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub fn unhex<const N: usize>(text: &str) -> Option<[u8; N]> {
    if text.len() != N * 2 || !text.is_ascii() {
        return None;
    }
    let mut out = [0u8; N];
    for (index, slot) in out.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&text[index * 2..index * 2 + 2], 16).ok()?;
    }
    Some(out)
}

pub(crate) mod base64_bytes {
    use super::*;
    pub fn serialize<S: Serializer>(bytes: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&base64::engine::general_purpose::STANDARD.encode(bytes))
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<u8>, D::Error> {
        let text = String::deserialize(deserializer)?;
        base64::engine::general_purpose::STANDARD
            .decode(text)
            .map_err(serde::de::Error::custom)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    pub account: AccountKey,
    pub domain: String,
    pub key: String,
    pub version: Version,
    pub author: NodeId,
    /// The author's start that wrote it. Absent (zero) for records written before lanes.
    #[serde(default, skip_serializing_if = "Lane::is_zero")]
    pub lane: Lane,
    pub seq: u64,
    #[serde(with = "base64_bytes")]
    pub value: Vec<u8>,
    #[serde(with = "base64_bytes")]
    pub signature: Vec<u8>,
}

/// A short fingerprint of one exact record, so two cores can tell whether they hold the
/// same record at one position without sending it.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Digest(pub [u8; 16]);

impl fmt::Debug for Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Digest({})", hex(&self.0))
    }
}

impl Serialize for Digest {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&hex(&self.0))
    }
}

impl<'de> Deserialize<'de> for Digest {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        unhex(&text)
            .map(Digest)
            .ok_or_else(|| serde::de::Error::custom("invalid digest"))
    }
}

/// This core's identity and the lane of this start: who signs a new record and which log
/// it goes to.
#[derive(Clone)]
pub struct Writer {
    key: NodeKey,
    lane: Lane,
    clock: NodeId,
}

impl Writer {
    pub fn new(key: NodeKey, lane: Lane) -> Self {
        let clock = lane.clock(&key.id());
        Writer { key, lane, clock }
    }

    pub fn id(&self) -> NodeId {
        self.key.id()
    }

    pub fn lane(&self) -> Lane {
        self.lane
    }

    pub fn log(&self) -> LogId {
        LogId::new(self.key.id(), self.lane)
    }

    pub fn node(&self) -> &NodeKey {
        &self.key
    }
}

/// True for equal versions too. Never compare across keys.
pub fn covers(a: &Version, b: &Version) -> bool {
    b.iter()
        .all(|(id, n)| a.get(id).copied().unwrap_or_default() >= *n)
}

fn signed_bytes(record: &Record) -> Vec<u8> {
    let mut out = Vec::with_capacity(128 + record.key.len() + record.value.len());
    let field = |bytes: &[u8], out: &mut Vec<u8>| {
        out.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
        out.extend_from_slice(bytes);
    };
    out.extend_from_slice(&record.account.0);
    field(record.domain.as_bytes(), &mut out);
    field(record.key.as_bytes(), &mut out);
    out.extend_from_slice(&(record.version.len() as u32).to_be_bytes());
    for (id, counter) in &record.version {
        out.extend_from_slice(id.as_bytes());
        out.extend_from_slice(&counter.to_be_bytes());
    }
    out.extend_from_slice(record.author.as_bytes());
    out.extend_from_slice(&record.seq.to_be_bytes());
    // Lane zero signs exactly the bytes of builds before lanes; any other lane signs its
    // lane too, under its own purpose, so neither statement verifies as the other.
    if !record.lane.is_zero() {
        out.extend_from_slice(&record.lane.0.to_be_bytes());
    }
    field(&record.value, &mut out);
    out
}

fn purpose(lane: Lane) -> Purpose {
    if lane.is_zero() {
        Purpose::Record
    } else {
        Purpose::LaneRecord
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RecordError {
    #[error("record is malformed: {0}")]
    Malformed(&'static str),
    #[error("record signature does not verify")]
    Signature,
}

impl Record {
    /// Shape and signature check. Says nothing about whether the author is authorized.
    pub fn check(&self) -> Result<(), RecordError> {
        if self.domain.is_empty() || self.domain.len() > 64 {
            return Err(RecordError::Malformed("domain"));
        }
        if self.key.is_empty() || self.key.len() > MAX_KEY_BYTES {
            return Err(RecordError::Malformed("key"));
        }
        if self.value.len() > MAX_VALUE_BYTES {
            return Err(RecordError::Malformed("value"));
        }
        if self.seq == 0 {
            return Err(RecordError::Malformed("seq"));
        }
        if self.version.is_empty()
            || self.version.len() > MAX_VERSION_ENTRIES
            || self.version.values().any(|n| *n == 0)
        {
            return Err(RecordError::Malformed("version"));
        }
        if !identity::verify(
            &self.author,
            purpose(self.lane),
            &signed_bytes(self),
            &self.signature,
        ) {
            return Err(RecordError::Signature);
        }
        Ok(())
    }

    /// The log this record belongs to.
    pub fn log(&self) -> LogId {
        LogId::new(self.author, self.lane)
    }

    pub fn digest(&self) -> Digest {
        let mut hash = blake3::Hasher::new();
        hash.update(&signed_bytes(self));
        hash.update(&self.signature);
        let mut out = [0u8; 16];
        out.copy_from_slice(&hash.finalize().as_bytes()[..16]);
        Digest(out)
    }
}

/// How a new local record relates to the heads already held for its key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Basis {
    /// Written without knowledge of other heads: an append such as a listen.
    Independent,
    /// A successor of exactly these head versions.
    Supersedes(Vec<Version>),
    /// A successor of this node's own latest records of the key, and of nothing else. For
    /// a key with one writer (a session summary by its host). A head from any other author
    /// stays a concurrent head, so a competing write is never silently replaced. Register
    /// edits must not use it: they capture their basis when they commit.
    OwnLatest,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Appended {
    Stored,
    /// Already held, byte for byte.
    Held,
    /// The author's earlier records are missing; try again after them.
    Gap,
    /// A different record already holds this author and seq.
    Equivocation,
}

/// Every record of one federated account, per log (author and lane) in seq order.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Log {
    /// The field name and lane-zero keys of builds before lanes, so their files read as is.
    #[serde(rename = "authors")]
    logs: BTreeMap<LogId, Vec<Record>>,
    #[serde(skip)]
    index: BTreeMap<(String, String), Vec<(LogId, u64)>>,
}

impl Log {
    /// Rebuild the key index after loading.
    pub fn reindex(&mut self) {
        self.index.clear();
        for (log, records) in &self.logs {
            for record in records {
                self.index
                    .entry((record.domain.clone(), record.key.clone()))
                    .or_default()
                    .push((*log, record.seq));
            }
        }
    }

    /// The highest contiguous seq held per log.
    pub fn held(&self) -> BTreeMap<LogId, u64> {
        self.logs
            .iter()
            .map(|(log, records)| (*log, records.len() as u64))
            .collect()
    }

    /// The digest of the last record held per log, beside `held` in a summary.
    pub fn tips(&self) -> BTreeMap<LogId, Digest> {
        self.logs
            .iter()
            .filter_map(|(log, records)| Some((*log, records.last()?.digest())))
            .collect()
    }

    /// The highest seq held on each lane of one author.
    pub fn lanes(&self, author: &NodeId) -> BTreeMap<Lane, u64> {
        self.logs
            .range(LogId::new(*author, Lane::ZERO)..)
            .take_while(|(log, _)| log.author == *author)
            .map(|(log, records)| (log.lane, records.len() as u64))
            .collect()
    }

    pub fn next_seq(&self, log: &LogId) -> u64 {
        self.logs.get(log).map_or(0, Vec::len) as u64 + 1
    }

    pub fn get(&self, log: &LogId, seq: u64) -> Option<&Record> {
        let index = usize::try_from(seq.checked_sub(1)?).ok()?;
        self.logs.get(log)?.get(index)
    }

    pub fn len(&self) -> usize {
        self.logs.values().map(Vec::len).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn iter(&self) -> impl Iterator<Item = &Record> {
        self.logs.values().flatten()
    }

    /// Records the peer lacks according to its summary (`have`, `tips`), at most `limit`,
    /// each log in order. Where the peer's last record of a log differs from the record
    /// this core holds at that seq, the log forked (a cloned key, a buggy writer): this
    /// core sends its own record at that seq, so the peer holds both and lists the pair,
    /// and nothing above it, which would extend the peer's other branch.
    pub fn above(
        &self,
        have: &BTreeMap<LogId, u64>,
        tips: &BTreeMap<LogId, Digest>,
        limit: usize,
    ) -> Vec<Record> {
        let mut out = Vec::new();
        let mut forks = Vec::new();
        for (log, records) in &self.logs {
            let from = have.get(log).copied().unwrap_or_default() as usize;
            let forked = from
                .checked_sub(1)
                .and_then(|index| records.get(index))
                .filter(|mine| tips.get(log).is_some_and(|tip| *tip != mine.digest()));
            // A mismatched tip never advances. Give missing records the slots first,
            // or the same fork can take the only slot in every round (D132).
            if let Some(mine) = forked {
                if forks.len() < limit {
                    forks.push(mine);
                }
                continue;
            }
            out.extend(records.iter().skip(from).take(limit - out.len()).cloned());
            if out.len() == limit {
                return out;
            }
        }
        out.extend(forks.into_iter().take(limit - out.len()).cloned());
        out
    }

    /// Every record of one key, in log and seq order.
    pub fn by_key(&self, domain: &str, key: &str) -> Vec<&Record> {
        self.index
            .get(&(domain.to_string(), key.to_string()))
            .into_iter()
            .flatten()
            .filter_map(|(log, seq)| self.get(log, *seq))
            .collect()
    }

    /// The heads among one author's own records of a key, on every lane: what that author
    /// wrote last.
    pub fn own_latest(&self, author: &NodeId, domain: &str, key: &str) -> Vec<&Record> {
        let own: Vec<&Record> = self
            .by_key(domain, key)
            .into_iter()
            .filter(|r| r.author == *author)
            .collect();
        heads(&own)
    }

    /// Every key of one domain that has at least one record.
    pub fn keys(&self, domain: &str) -> Vec<String> {
        self.index
            .keys()
            .filter(|(d, _)| d == domain)
            .map(|(_, key)| key.clone())
            .collect()
    }

    /// Store a checked record. Equal records are idempotent; a gap is refused; a different
    /// record at a held position is refused and reported (the caller keeps it as evidence).
    pub fn append(&mut self, record: Record) -> Appended {
        let log = record.log();
        let records = self.logs.entry(log).or_default();
        let next = records.len() as u64 + 1;
        if record.seq < next {
            return if records[(record.seq - 1) as usize] == record {
                Appended::Held
            } else {
                Appended::Equivocation
            };
        }
        if record.seq > next {
            if records.is_empty() {
                self.logs.remove(&log);
            }
            return Appended::Gap;
        }
        self.index
            .entry((record.domain.clone(), record.key.clone()))
            .or_default()
            .push((log, record.seq));
        records.push(record);
        Appended::Stored
    }

    /// Author, sign and store a new record by this node, on its lane.
    pub fn write(
        &mut self,
        writer: &Writer,
        account: AccountKey,
        domain: &str,
        key: &str,
        value: Vec<u8>,
        basis: &Basis,
    ) -> Record {
        let me = writer.id();
        let existing = self.by_key(domain, key);
        let latest = existing
            .iter()
            .map(|r| r.version.get(&writer.clock).copied().unwrap_or_default())
            .max()
            .unwrap_or_default();
        let mut version = Version::new();
        let own: Vec<Version>;
        let parents = match basis {
            Basis::Independent => None,
            Basis::Supersedes(parents) => Some(parents),
            Basis::OwnLatest => {
                own = self
                    .own_latest(&me, domain, key)
                    .into_iter()
                    .map(|r| r.version.clone())
                    .collect();
                Some(&own)
            }
        };
        if let Some(parents) = parents {
            for parent in parents {
                for (id, n) in parent {
                    let slot = version.entry(*id).or_default();
                    *slot = (*slot).max(*n);
                }
            }
        }
        // Advancing this lane's counter past a record the basis did not include would
        // claim to supersede it. Use a fresh clock instead (reader-node `write_from`).
        let clock = if version.get(&writer.clock).copied().unwrap_or_default() < latest {
            iroh::SecretKey::generate().public()
        } else {
            writer.clock
        };
        *version.entry(clock).or_default() += 1;
        let mut record = Record {
            account,
            domain: domain.into(),
            key: key.into(),
            version,
            author: me,
            lane: writer.lane,
            seq: self.next_seq(&writer.log()),
            value,
            signature: Vec::new(),
        };
        record.signature = writer
            .key
            .sign(purpose(record.lane), &signed_bytes(&record))
            .to_vec();
        let appended = self.append(record.clone());
        debug_assert_eq!(appended, Appended::Stored);
        record
    }
}

/// The records of one key that no other given record strictly dominates.
pub fn heads<'a>(records: &[&'a Record]) -> Vec<&'a Record> {
    records
        .iter()
        .filter(|candidate| {
            !records.iter().any(|other| {
                other.version != candidate.version && covers(&other.version, &candidate.version)
            })
        })
        .copied()
        .collect()
}

#[cfg(test)]
#[path = "records_tests.rs"]
mod tests;
