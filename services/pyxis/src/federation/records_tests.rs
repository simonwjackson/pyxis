use super::*;

fn node() -> (tempfile::TempDir, NodeKey) {
    let dir = tempfile::tempdir().unwrap();
    let key = NodeKey::load_or_create(dir.path()).unwrap();
    (dir, key)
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
    let mut tampered = vec![record.clone(); 6];
    tampered[0].account = AccountKey([8; 32]);
    tampered[1].domain = "library".into();
    tampered[2].key = "event-2".into();
    tampered[3].version.insert(key.id(), 2);
    tampered[4].seq = 2;
    tampered[5].value = b"w".to_vec();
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
    assert!(!stale.version.contains_key(&a.id()) || stale.version[&a.id()] == 1);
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
    assert_eq!(sink.held()[&a.id()], 2);

    let mut fork = Log::default();
    fork.write(
        &a,
        account(),
        "listen",
        "other",
        b"x".to_vec(),
        &Basis::Independent,
    );
    let forged = fork.get(&a.id(), 1).unwrap().clone();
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
    let have = BTreeMap::from([(a.id(), 2)]);
    let sent: Vec<u64> = log.above(&have, 10).iter().map(|r| r.seq).collect();
    assert_eq!(sent, vec![3, 4, 5]);
    assert_eq!(log.above(&have, 2).len(), 2);
    let json = serde_json::to_string(&log).unwrap();
    let mut back: Log = serde_json::from_str(&json).unwrap();
    back.reindex();
    assert_eq!(back.by_key("listen", "4").len(), 1);
}
