//! Log lanes: one log per start of a core, under the same node identity (D120).
//!
//! A core restored from an older copy of its disk does not know the records it wrote after
//! the copy was taken. If it wrote on in the same log, its new records would take positions
//! that peers already hold with other content. So every start opens a fresh lane: a new
//! log of the same author, numbered from 1, with its own version-vector clock. Positions
//! of two starts never collide, and every record of every start replicates.
//!
//! The author is still the node identity: signatures, membership and every domain rule
//! name the node. The lane only places a record. Logs written by builds before lanes are
//! lane zero of their author, byte for byte.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

type NodeId = iroh::EndpointId;

/// One start of a core. The high half is a generation, one past the highest lane the core
/// holds of its own when it starts, so lanes of one unbroken history sort in start order;
/// the low half is random, so two starts from one disk copy never share a lane.
#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Lane(pub u64);

impl Lane {
    /// The one log of every author written before lanes existed.
    pub const ZERO: Lane = Lane(0);

    pub fn is_zero(&self) -> bool {
        self.0 == 0
    }

    /// A fresh lane for this start, after every lane this core holds of its own.
    pub fn open(own: impl IntoIterator<Item = Lane>) -> Lane {
        let generation = own
            .into_iter()
            .map(|lane| lane.generation())
            .max()
            .unwrap_or(0)
            .saturating_add(1);
        let mut nonce = [0u8; 4];
        crate::ambient::fill(&mut nonce);
        Lane(u64::from(generation) << 32 | u64::from(u32::from_be_bytes(nonce)))
    }

    pub fn generation(&self) -> u32 {
        (self.0 >> 32) as u32
    }

    pub fn hex(&self) -> String {
        format!("{:016x}", self.0)
    }

    pub fn parse(text: &str) -> Option<Lane> {
        if text.len() != 16 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        u64::from_str_radix(text, 16).ok().map(Lane)
    }

    /// The version-vector clock of `author` on this lane. Lane zero keeps the author's own
    /// id, as before lanes; any other lane gets an id derived from author and lane, so two
    /// starts never count on one clock.
    pub fn clock(&self, author: &NodeId) -> NodeId {
        if self.is_zero() {
            return *author;
        }
        let mut hash = blake3::Hasher::new();
        hash.update(b"pyxis/federation/v1/lane-clock\0");
        hash.update(author.as_bytes());
        hash.update(&self.0.to_be_bytes());
        iroh::SecretKey::from_bytes(hash.finalize().as_bytes()).public()
    }
}

impl fmt::Debug for Lane {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Lane({})", self.hex())
    }
}

impl fmt::Display for Lane {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.hex())
    }
}

impl Serialize for Lane {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.hex())
    }
}

impl<'de> Deserialize<'de> for Lane {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Lane::parse(&text).ok_or_else(|| serde::de::Error::custom("invalid lane"))
    }
}

/// One author's log on one lane: what a seq counts in and what a summary names.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LogId {
    pub author: NodeId,
    pub lane: Lane,
}

impl LogId {
    pub fn new(author: NodeId, lane: Lane) -> Self {
        LogId { author, lane }
    }
}

impl fmt::Debug for LogId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "LogId({self})")
    }
}

/// The author's id for lane zero, so maps written before lanes read unchanged; else
/// `author/lane`.
impl fmt::Display for LogId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.lane.is_zero() {
            write!(f, "{}", self.author)
        } else {
            write!(f, "{}/{}", self.author, self.lane)
        }
    }
}

impl std::str::FromStr for LogId {
    type Err = &'static str;
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let (author, lane) = match text.split_once('/') {
            Some((author, lane)) => {
                let lane = Lane::parse(lane).filter(|l| !l.is_zero());
                (author, lane.ok_or("invalid lane")?)
            }
            None => (text, Lane::ZERO),
        };
        let author = author.parse().map_err(|_| "invalid node id")?;
        Ok(LogId { author, lane })
    }
}

impl Serialize for LogId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for LogId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        text.parse().map_err(serde::de::Error::custom)
    }
}

/// One seq per lane of one author: where an admission starts or a removal stops. Lane zero
/// is its own field, so membership values written before lanes read unchanged. A lane the
/// cut does not name takes the default its reader gives (`at`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Cut {
    pub zero: u64,
    pub lanes: BTreeMap<Lane, u64>,
}

impl Cut {
    /// The seq for `lane`, or `absent` for a lane the cut does not name.
    pub fn at(&self, lane: Option<Lane>, absent: u64) -> u64 {
        match lane {
            Some(lane) if lane.is_zero() => self.zero,
            Some(lane) => self.lanes.get(&lane).copied().unwrap_or(absent),
            None => absent,
        }
    }

    /// Raise the seq of one lane to at least `seq`.
    pub fn raise(&mut self, lane: Lane, seq: u64) {
        if lane.is_zero() {
            self.zero = self.zero.max(seq);
        } else if seq > 0 {
            let slot = self.lanes.entry(lane).or_default();
            *slot = (*slot).max(seq);
        }
    }
}

impl From<u64> for Cut {
    fn from(zero: u64) -> Self {
        Cut {
            zero,
            lanes: BTreeMap::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node() -> NodeId {
        iroh::SecretKey::generate().public()
    }

    #[test]
    fn lane_zero_reads_as_the_author_alone() {
        let author = node();
        let zero = LogId::new(author, Lane::ZERO);
        assert_eq!(zero.to_string(), author.to_string());
        assert_eq!(author.to_string().parse::<LogId>(), Ok(zero));
        assert_eq!(Lane::ZERO.clock(&author), author);
        let json = serde_json::to_string(&BTreeMap::from([(author, 5u64)])).unwrap();
        let back: BTreeMap<LogId, u64> = serde_json::from_str(&json).unwrap();
        assert_eq!(back, BTreeMap::from([(zero, 5)]));
    }

    #[test]
    fn a_new_lane_sorts_after_every_own_lane_and_has_its_own_clock() {
        let author = node();
        let first = Lane::open([]);
        assert_eq!(first.generation(), 1);
        let second = Lane::open([Lane::ZERO, first]);
        assert_eq!(second.generation(), 2);
        assert!(second > first);
        // Two starts from one copy: same generation, different lanes and clocks.
        let again = Lane::open([Lane::ZERO, first]);
        assert_eq!(again.generation(), 2);
        assert_ne!(again, second);
        assert_ne!(second.clock(&author), again.clock(&author));
        assert_ne!(second.clock(&author), author);
        assert_eq!(second.clock(&author), second.clock(&author));
        let id = LogId::new(author, second);
        assert_eq!(id.to_string().parse::<LogId>(), Ok(id));
        assert!(format!("{author}/{}", Lane::ZERO).parse::<LogId>().is_err());
    }

    #[test]
    fn a_cut_names_lane_zero_and_defaults_the_rest() {
        let mut cut = Cut::from(3);
        let lane = Lane::open([]);
        assert_eq!(cut.at(Some(Lane::ZERO), 9), 3);
        assert_eq!(cut.at(Some(lane), 9), 9);
        assert_eq!(cut.at(None, 1), 1);
        cut.raise(lane, 4);
        cut.raise(lane, 2);
        cut.raise(Lane::ZERO, 1);
        assert_eq!((cut.at(Some(lane), 0), cut.zero), (4, 3));
    }
}
