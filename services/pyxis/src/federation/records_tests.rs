use super::*;

fn node() -> (tempfile::TempDir, Writer) {
    let dir = tempfile::tempdir().unwrap();
    let key = NodeKey::load_or_create(dir.path()).unwrap();
    (dir, Writer::new(key, Lane::open([])))
}

fn account() -> AccountKey {
    AccountKey([7; 32])
}

#[test]
fn a_signature_binds_every_field() {
    let (_dir, key) = node();
    let mut log = Log::default();
    let record = log.write(
        &key,
        account(),
        "listen",
        "event-1",
        b"v".to_vec(),
        &Basis::Independent,
    );
    assert_eq!(record.check(), Ok(()));
    let mut tampered = vec![record.clone(); 8];
    tampered[0].account = AccountKey([8; 32]);
    tampered[1].domain = "library".into();
    tampered[2].key = "event-2".into();
    tampered[3].version.insert(key.id(), 2);
    tampered[4].seq = 2;
    tampered[5].value = b"w".to_vec();
    tampered[6].lane = Lane::open([key.lane()]);
    tampered[7].lane = Lane::ZERO;
    for record in tampered {
        assert_eq!(record.check(), Err(RecordError::Signature));
    }
}

#[test]
fn independent_writes_by_two_authors_are_two_heads() {
    let (_a, a) = node();
    let (_b, b) = node();
    let mut log_a = Log::default();
    let mut log_b = Log::default();
    let first = log_a.write(
        &a,
        account(),
        "listen",
        "e",
        b"same".to_vec(),
        &Basis::Independent,
    );
    let second = log_b.write(
        &b,
        account(),
        "listen",
        "e",
        b"same".to_vec(),
        &Basis::Independent,
    );
    assert_eq!(log_a.append(second.clone()), Appended::Stored);
    let held = log_a.by_key("listen", "e");
    let heads = heads(&held);
    assert_eq!(heads.len(), 2);
    assert!(heads.contains(&&first) && heads.contains(&&second));
}

#[test]
fn a_successor_supersedes_only_its_basis() {
    let (_a, a) = node();
    let (_b, b) = node();
    let mut log = Log::default();
    let one = log.write(
        &a,
        account(),
        "tags",
        "album",
        b"x".to_vec(),
        &Basis::Independent,
    );
    let mut other = Log::default();
    let concurrent = other.write(
        &b,
        account(),
        "tags",
        "album",
        b"y".to_vec(),
        &Basis::Independent,
    );
    log.append(concurrent.clone());
    let next = log.write(
        &a,
        account(),
        "tags",
        "album",
        b"z".to_vec(),
        &Basis::Supersedes(vec![one.version.clone()]),
    );
    let held = log.by_key("tags", "album");
    let heads: Vec<_> = heads(&held).into_iter().cloned().collect();
    assert_eq!(heads.len(), 2);
    assert!(heads.contains(&next) && heads.contains(&concurrent));
    // A successor that skips our own newer head uses a fresh lane, so it cannot claim to
    // supersede that head.
    let stale = log.write(
        &a,
        account(),
        "tags",
        "album",
        b"w".to_vec(),
        &Basis::Supersedes(vec![one.version.clone()]),
    );
    assert!(!covers(&stale.version, &next.version));
    let clock = a.lane().clock(&a.id());
    assert!(!stale.version.contains_key(&clock) || stale.version[&clock] == 1);
}

#[test]
fn append_is_idempotent_contiguous_and_detects_equivocation() {
    let (_a, a) = node();
    let mut source = Log::default();
    let first = source.write(
        &a,
        account(),
        "listen",
        "1",
        b"1".to_vec(),
        &Basis::Independent,
    );
    let second = source.write(
        &a,
        account(),
        "listen",
        "2",
        b"2".to_vec(),
        &Basis::Independent,
    );
    let mut sink = Log::default();
    assert_eq!(sink.append(second.clone()), Appended::Gap);
    assert_eq!(sink.append(first.clone()), Appended::Stored);
    assert_eq!(sink.append(first.clone()), Appended::Held);
    assert_eq!(sink.append(second.clone()), Appended::Stored);
    assert_eq!(sink.held()[&a.log()], 2);

    let mut fork = Log::default();
    fork.write(
        &a,
        account(),
        "listen",
        "other",
        b"x".to_vec(),
        &Basis::Independent,
    );
    let forged = fork.get(&a.log(), 1).unwrap().clone();
    assert_eq!(forged.check(), Ok(()));
    assert_eq!(sink.append(forged), Appended::Equivocation);
    assert_eq!(sink.len(), 2);
}

#[test]
fn above_sends_only_what_the_peer_lacks_in_order() {
    let (_a, a) = node();
    let mut log = Log::default();
    for index in 0..5 {
        log.write(
            &a,
            account(),
            "listen",
            &index.to_string(),
            vec![],
            &Basis::Independent,
        );
    }
    let have = BTreeMap::from([(a.log(), 2)]);
    let none = BTreeMap::new();
    let sent: Vec<u64> = log.above(&have, &none, 10).iter().map(|r| r.seq).collect();
    assert_eq!(sent, vec![3, 4, 5]);
    assert_eq!(log.above(&have, &none, 2).len(), 2);
    let json = serde_json::to_string(&log).unwrap();
    let mut back: Log = serde_json::from_str(&json).unwrap();
    back.reindex();
    assert_eq!(back.by_key("listen", "4").len(), 1);
}

/// The counterexample of limit G at the log layer: one disk, copied before a write, then
/// restored and started again. Each start writes on its own lane, so the forgotten record
/// and the new one never share a position, and a peer that holds both keeps both.
#[test]
fn two_starts_from_one_disk_copy_never_share_a_position() {
    let dir = tempfile::tempdir().unwrap();
    let key = NodeKey::load_or_create(dir.path()).unwrap();
    let first = Writer::new(key.clone(), Lane::open([]));
    let mut disk = Log::default();
    disk.write(
        &first,
        account(),
        "listen",
        "a",
        vec![1],
        &Basis::Independent,
    );
    let copy = disk.clone();
    let forgotten = disk.write(
        &first,
        account(),
        "listen",
        "r",
        vec![2],
        &Basis::Independent,
    );
    // The copy comes back: the next start opens a lane after the lanes the copy holds.
    let mut restored = copy;
    let second = Writer::new(
        key.clone(),
        Lane::open(restored.lanes(&key.id()).into_keys()),
    );
    assert_eq!(second.lane().generation(), first.lane().generation() + 1);
    let new = restored.write(
        &second,
        account(),
        "listen",
        "l",
        vec![3],
        &Basis::Independent,
    );
    assert_eq!((forgotten.seq, new.seq), (2, 1));
    assert_ne!(forgotten.log(), new.log());
    // A peer that holds the forgotten record takes the new one, and the restored core
    // takes the forgotten one back from that peer's summary.
    let mut peer = disk;
    let none = BTreeMap::new();
    for record in restored.above(&peer.held(), &none, 10) {
        assert_ne!(peer.append(record), Appended::Equivocation);
    }
    for record in peer.above(&restored.held(), &none, 10) {
        assert_eq!(restored.append(record), Appended::Stored);
    }
    assert_eq!(peer.held(), restored.held());
    assert_eq!(peer.len(), 3);
    assert_eq!(restored.lanes(&key.id()).len(), 2);
}

/// Version vectors count per lane: a key written on two lanes of one author carries two
/// clocks, and the second start's write never claims to supersede what the first start
/// wrote after the copy.
#[test]
fn a_restored_start_never_supersedes_what_it_forgot() {
    let dir = tempfile::tempdir().unwrap();
    let key = NodeKey::load_or_create(dir.path()).unwrap();
    let first = Writer::new(key.clone(), Lane::open([]));
    let mut disk = Log::default();
    let base = disk.write(
        &first,
        account(),
        "tags",
        "k",
        b"x".to_vec(),
        &Basis::Independent,
    );
    let mut restored = disk.clone();
    let forgotten = disk.write(
        &first,
        account(),
        "tags",
        "k",
        b"y".to_vec(),
        &Basis::Supersedes(vec![base.version.clone()]),
    );
    let second = Writer::new(
        key.clone(),
        Lane::open(restored.lanes(&key.id()).into_keys()),
    );
    let new = restored.write(
        &second,
        account(),
        "tags",
        "k",
        b"z".to_vec(),
        &Basis::Supersedes(vec![base.version.clone()]),
    );
    assert_eq!(
        new.version.len(),
        2,
        "one clock per lane that wrote the key"
    );
    assert!(!covers(&new.version, &forgotten.version));
    assert!(!covers(&forgotten.version, &new.version));
    restored.append(forgotten.clone());
    let held = restored.by_key("tags", "k");
    let heads: Vec<_> = heads(&held).into_iter().cloned().collect();
    assert_eq!(heads.len(), 2);
    assert!(heads.contains(&forgotten) && heads.contains(&new));
}

/// Lane zero is the log of builds before lanes: its records keep their JSON shape and the
/// exact bytes they signed, so a store written before the change verifies unchanged.
#[test]
fn a_lane_zero_record_keeps_the_shape_and_bytes_of_earlier_builds() {
    let dir = tempfile::tempdir().unwrap();
    let key = NodeKey::load_or_create(dir.path()).unwrap();
    let legacy = Writer::new(key.clone(), Lane::ZERO);
    let mut log = Log::default();
    let record = log.write(
        &legacy,
        account(),
        "listen",
        "e",
        b"v".to_vec(),
        &Basis::Independent,
    );
    assert_eq!(record.version, Version::from([(key.id(), 1)]));
    let json = serde_json::to_value(&record).unwrap();
    assert!(json.get("lane").is_none());
    let signed = key.sign(Purpose::Record, &signed_bytes(&record));
    assert_eq!(record.signature, signed.to_vec());
    let saved = serde_json::to_value(&log).unwrap();
    assert!(saved["authors"][key.id().to_string()].is_array());
    // A laned record signs under its own purpose and names its lane.
    let laned = Writer::new(key.clone(), Lane::open([]));
    let next = log.write(
        &laned,
        account(),
        "listen",
        "f",
        b"v".to_vec(),
        &Basis::Independent,
    );
    assert_eq!(
        serde_json::to_value(&next).unwrap()["lane"],
        laned.lane().hex()
    );
    assert!(!identity::verify(
        &key.id(),
        Purpose::Record,
        &signed_bytes(&next),
        &next.signature
    ));
    assert_eq!(next.check(), Ok(()));
    let mut back: Log = serde_json::from_value(serde_json::to_value(&log).unwrap()).unwrap();
    back.reindex();
    assert_eq!(back.held(), log.held());
    assert_eq!(back.by_key("listen", "f"), vec![&next]);
}

/// The fork guard: two different records at one (author, lane, seq), as a cloned key or a
/// buggy writer makes them. Summaries of equal length no longer hide the fork: the tip
/// digests differ, so each side sends its own record at that seq and nothing above it.
#[test]
fn a_fork_at_equal_length_is_sent_as_one_record_and_never_extended() {
    let (_dir, a) = node();
    let mut one = Log::default();
    let mut two = Log::default();
    let common = one.write(&a, account(), "listen", "c", vec![], &Basis::Independent);
    two.append(common);
    let left = one.write(&a, account(), "listen", "left", vec![], &Basis::Independent);
    let right = two.write(
        &a,
        account(),
        "listen",
        "right",
        vec![],
        &Basis::Independent,
    );
    two.write(&a, account(), "listen", "more", vec![], &Basis::Independent);
    assert_ne!(left.digest(), right.digest());
    // `one` is behind: `two` sees `one`'s tip differ at seq 2 and sends only its seq 2.
    let sent = two.above(&one.held(), &one.tips(), 10);
    assert_eq!(sent, vec![right.clone()]);
    assert_eq!(one.append(sent[0].clone()), Appended::Equivocation);
    // `one` cannot judge `two`'s tip at seq 3, so it sends nothing; `two` learns the fork
    // from the pair `one` keeps (see the engine).
    assert!(one.above(&two.held(), &two.tips(), 10).is_empty());
    // Equal tips send nothing, as before.
    assert!(one.above(&one.held(), &one.tips(), 10).is_empty());
}

#[test]
fn a_persistent_fork_leaves_room_for_another_lane_at_limit_one() {
    let (_dir, a) = node();
    let mut ours = Log::default();
    let mut peer = Log::default();
    let fork = ours.write(&a, account(), "listen", "a", vec![], &Basis::Independent);
    peer.write(&a, account(), "listen", "b", vec![], &Basis::Independent);
    let next = Writer::new(a.node().clone(), Lane::open([a.lane()]));
    let fresh = ours.write(&next, account(), "listen", "c", vec![], &Basis::Independent);
    for _ in 0..3 {
        for record in ours.above(&peer.held(), &peer.tips(), 1) {
            peer.append(record);
        }
    }
    assert_eq!(peer.get(&next.log(), 1), Some(&fresh));
    assert_eq!(ours.above(&peer.held(), &peer.tips(), 1), vec![fork]);
}
