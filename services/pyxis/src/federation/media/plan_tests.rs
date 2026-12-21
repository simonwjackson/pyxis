use std::collections::{BTreeMap, BTreeSet};

use super::*;
use crate::federation::identity::NodeKey;
use crate::federation::media::values::{Held, Manifest, Released, Value, Withdrawal};
use crate::federation::media::DOMAIN;
use crate::federation::records::{AccountKey, Basis, Lane, Log, Writer};

pub(crate) struct Node {
    pub key: Writer,
    _dir: tempfile::TempDir,
}

impl Node {
    pub fn new() -> Node {
        let dir = tempfile::tempdir().unwrap();
        Node {
            key: Writer::new(NodeKey::load_or_create(dir.path()).unwrap(), Lane::open([])),
            _dir: dir,
        }
    }
    pub fn id(&self) -> NodeId {
        self.key.id()
    }
}

pub(crate) const ACCOUNT: AccountKey = AccountKey([7; 32]);

pub(crate) fn manifest(track: &str, version: &str, bytes: &[u8], lossless: bool) -> Manifest {
    Manifest {
        track: track.into(),
        version: version.into(),
        bytes: bytes.len() as u64,
        digest: blake3::hash(bytes).to_hex().to_string(),
        format: Some(if lossless { "flac" } else { "mp3" }.into()),
        lossless,
        bitrate_kbps: None,
        sample_rate_hz: None,
        provenance: "operatorImport".into(),
        permission: "replicate".into(),
    }
}

pub(crate) fn held(file: &str, m: &Manifest, origin: Option<&Node>) -> Value {
    Value::Held(Held {
        file: file.into(),
        track: m.track.clone(),
        version: m.version.clone(),
        origin: origin.map(|o| o.id().to_string()),
        digest: m.digest.clone(),
        bytes: m.bytes,
    })
}

/// Records written into one log, grouped per key as authorized heads (no removals here).
#[derive(Default)]
pub(crate) struct Book {
    log: Log,
}

impl Book {
    pub fn write(&mut self, by: &Node, value: Value) -> Record {
        self.log.write(
            &by.key,
            ACCOUNT,
            DOMAIN,
            &value.key(),
            value.encode(),
            &Basis::Independent,
        )
    }

    pub fn heads(&self) -> Vec<(String, Vec<Record>)> {
        self.log
            .keys(DOMAIN)
            .into_iter()
            .map(|key| {
                let records = self.log.by_key(DOMAIN, &key);
                let heads = crate::federation::records::heads(&records)
                    .into_iter()
                    .cloned()
                    .collect();
                (key, heads)
            })
            .collect()
    }
}

fn members(nodes: &[&Node]) -> BTreeSet<NodeId> {
    nodes.iter().map(|n| n.id()).collect()
}

#[test]
fn a_permitted_manifest_is_a_current_offer_wanted_by_every_other_core() {
    let (a, b) = (Node::new(), Node::new());
    let mut book = Book::default();
    let m = manifest("t1", "v1", b"bytes", true);
    let proof = book.write(&a, Value::Manifest(m.clone()));
    let plan = plan(&book.heads(), &members(&[&a, &b]));
    let offer = &plan.current[&(a.id(), "v1".to_string())];
    assert_eq!(offer.manifest, m);
    assert_eq!(
        offer.proof, proof,
        "the proof is the origin's record, unchanged"
    );
    assert_eq!(plan.wanted(&b.id()).count(), 1);
    assert_eq!(
        plan.wanted(&a.id()).count(),
        0,
        "an origin never fetches its own"
    );
}

#[test]
fn a_forbidden_permission_or_provenance_is_never_offered() {
    let a = Node::new();
    let mut book = Book::default();
    let mut local_only = manifest("t1", "v1", b"x", true);
    local_only.permission = "localOnly".into();
    let mut stream = manifest("t2", "v2", b"y", true);
    stream.provenance = "providerStream".into();
    let mut relayed = manifest("t3", "v3", b"z", true);
    relayed.provenance = "mirror".into();
    for m in [local_only, stream, relayed] {
        book.write(&a, Value::Manifest(m));
    }
    let plan = plan(&book.heads(), &members(&[&a]));
    assert!(plan.current.is_empty());
    assert_eq!(plan.forbidden.len(), 3);
}

#[test]
fn a_better_version_makes_the_older_one_stale_and_a_withdrawal_ends_an_offer() {
    let (a, b) = (Node::new(), Node::new());
    let mut book = Book::default();
    let mp3 = manifest("t1", "v1", b"lossy", false);
    let flac = manifest("t1", "v2", b"lossless", true);
    book.write(&a, Value::Manifest(mp3));
    book.write(&a, Value::Manifest(flac.clone()));
    let first = plan(&book.heads(), &members(&[&a, &b]));
    assert_eq!(
        first.current.keys().collect::<Vec<_>>(),
        vec![&(a.id(), "v2".to_string())]
    );
    assert!(first.stale.contains_key(&(a.id(), "v1".to_string())));
    book.write(
        &a,
        Value::Withdrawal(Withdrawal {
            track: "t1".into(),
            version: "v2".into(),
        }),
    );
    let second = plan(&book.heads(), &members(&[&a, &b]));
    assert!(second.withdrawn.contains(&(a.id(), "v2".to_string())));
    assert_eq!(
        second.current.keys().collect::<Vec<_>>(),
        vec![&(a.id(), "v1".to_string())],
        "the remaining version is current again"
    );
}

#[test]
fn a_withdrawal_by_anyone_but_the_origin_changes_nothing() {
    let (a, b) = (Node::new(), Node::new());
    let mut book = Book::default();
    book.write(&a, Value::Manifest(manifest("t1", "v1", b"x", true)));
    book.write(
        &b,
        Value::Withdrawal(Withdrawal {
            track: "t1".into(),
            version: "v1".into(),
        }),
    );
    let plan = plan(&book.heads(), &members(&[&a, &b]));
    assert!(plan.withdrawn.is_empty());
    assert_eq!(plan.current.len(), 1);
}

#[test]
fn two_manifests_for_one_version_are_a_conflict_that_nobody_copies() {
    let (a, b) = (Node::new(), Node::new());
    let mut book = Book::default();
    book.write(&a, Value::Manifest(manifest("t1", "v1", b"one", true)));
    book.write(&b, Value::Manifest(manifest("t1", "v1", b"two", true)));
    let plan = plan(&book.heads(), &members(&[&a, &b]));
    assert!(plan.current.is_empty());
    assert_eq!(plan.conflicts.len(), 1);
}

#[test]
fn a_holder_counts_only_while_unreleased_current_and_a_member() {
    let (a, b, c, d) = (Node::new(), Node::new(), Node::new(), Node::new());
    let mut book = Book::default();
    let m = manifest("t1", "v1", b"bytes", true);
    book.write(&a, Value::Manifest(m.clone()));
    book.write(&a, held("v1", &m, None));
    book.write(&b, held("fb", &m, Some(&a)));
    book.write(&c, held("fc", &m, Some(&a)));
    book.write(&c, Value::Released(Released { file: "fc".into() }));
    // d is not a member (removed or never admitted).
    book.write(&d, held("fd", &m, Some(&a)));
    let mut wrong = m.clone();
    wrong.digest = blake3::hash(b"other").to_hex().to_string();
    book.write(&b, held("fb2", &wrong, Some(&a)));
    let plan = plan(&book.heads(), &members(&[&a, &b, &c]));
    let holders: BTreeSet<NodeId> = plan.holders[&(a.id(), "v1".to_string())]
        .iter()
        .map(|(n, _)| *n)
        .collect();
    assert_eq!(holders, members(&[&a, &b]));
    let id = (a.id(), "v1".to_string());
    assert!(plan.held_elsewhere(&id, &a.id()));
    // From b's view only a holds it.
    assert!(plan.held_elsewhere(&id, &b.id()));
    let only_a = super::plan(
        &book.heads(),
        &members(&[&a, &c]), // b gone from membership
    );
    assert!(
        !only_a.held_elsewhere(&id, &a.id()),
        "the origin never counts for itself"
    );
}

/// A merge here retired the track a manifest names (D82): the offer, the holders and the
/// withdrawal read as the canonical track, and a version its origin announces again under
/// the canonical track stays one offer, with the first manifest as its proof.
#[test]
fn an_aliased_track_reads_as_its_canonical_track_and_a_reannounced_version_stays_one_offer() {
    let (b, a) = (Node::new(), Node::new());
    let mut book = Book::default();
    let old = manifest("b-2", "v1", b"bytes", true);
    let first = book.write(&b, Value::Manifest(old.clone()));
    book.write(&b, held("f1", &old, None));
    let again = manifest("a-2", "v1", b"bytes", true);
    book.write(&b, Value::Manifest(again));
    book.write(&a, held("c1", &old, Some(&b)));
    let aliases = BTreeMap::from([("b-2".to_string(), "a-2".to_string())]);

    let plan = plan_with(&book.heads(), &members(&[&a, &b]), &aliases);
    let id = (b.id(), "v1".to_string());
    assert_eq!(plan.current.len(), 1);
    assert!(plan.stale.is_empty(), "a duplicate is never stale");
    let offer = &plan.current[&id];
    assert_eq!(offer.manifest.track, "a-2");
    assert_eq!(offer.proof, first, "the first manifest stays the proof");
    assert!(plan.holders[&id].iter().all(|(_, h)| h.track == "a-2"));
    assert!(plan.held_elsewhere(&id, &b.id()));

    book.write(
        &b,
        Value::Withdrawal(Withdrawal {
            track: "b-2".into(),
            version: "v1".into(),
        }),
    );
    let withdrawn = plan_with(&book.heads(), &members(&[&a, &b]), &aliases);
    assert!(withdrawn.withdrawn.contains(&id));
    assert!(withdrawn.current.is_empty());
}

fn advert(node: &Node, generation: u64, holds: bool, serves: bool) -> Value {
    Value::Capability(crate::federation::media::values::Capability {
        node: node.id().to_string(),
        generation,
        holds_media: holds,
        serves_media: serves,
        streams_from_peers: true,
    })
}

#[test]
fn a_core_s_latest_advertisement_is_its_capability_and_nobody_speaks_for_it() {
    let (a, b) = (Node::new(), Node::new());
    let mut book = Book::default();
    let all = members(&[&a, &b]);
    assert!(
        plan(&book.heads(), &all).holds(&a.id()),
        "no advertisement: defaults"
    );
    book.write(&a, advert(&a, 1, true, true));
    book.write(&a, advert(&a, 2, false, false));
    // b cannot advertise for a, even with a higher generation.
    book.write(&b, advert(&a, 9, true, true));
    let plan = plan(&book.heads(), &all);
    assert!(!plan.holds(&a.id()));
    assert!(!plan.serves(&a.id()));
    assert!(plan.serves(&b.id()));
}

#[test]
fn a_live_preferred_copy_ends_fallback_and_withdrawal_always_wins() {
    let a = Node::new();
    let mut book = Book::default();
    let old = manifest("t1", "v1", b"old", false);
    let new = manifest("t1", "v2", b"new", true);
    for m in [&old, &new] {
        book.write(&a, Value::Manifest(m.clone()));
        book.write(&a, held(&m.version, m, None));
    }
    let mut p = plan(&book.heads(), &members(&[&a]));
    let mut live = BTreeMap::from([(a.id(), BTreeSet::from([old.digest.clone()]))]);
    p.select_live(&live, &BTreeSet::from([new.digest.clone()]));
    assert!(p.fallback.is_empty());
    assert!(p.current.contains_key(&(a.id(), "v2".into())));
    p.select_live(&live, &BTreeSet::new());
    assert!(p.current.contains_key(&(a.id(), "v1".into())));
    assert_eq!(p.fallback.len(), 1);
    live.get_mut(&a.id()).unwrap().insert(new.digest.clone());
    let mut p = plan(&book.heads(), &members(&[&a]));
    p.select_live(&live, &BTreeSet::new());
    assert!(p.current.contains_key(&(a.id(), "v2".into())));
    assert!(p.fallback.is_empty());
    book.write(
        &a,
        Value::Withdrawal(Withdrawal {
            version: "v1".into(),
            track: "t1".into(),
        }),
    );
    live.get_mut(&a.id()).unwrap().remove(&new.digest);
    let mut p = plan(&book.heads(), &members(&[&a]));
    p.select_live(&live, &BTreeSet::new());
    assert!(p.fallback.is_empty());
    assert!(!p.current.contains_key(&(a.id(), "v1".into())));
}
