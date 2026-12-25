use super::*;
use crate::federation::identity::NodeKey;
use crate::federation::membership::{admission, DOMAIN as MEMBERSHIP};
use crate::federation::records::Log;
use crate::federation::state::Bytes;

fn key() -> (tempfile::TempDir, Writer) {
    let dir = tempfile::tempdir().unwrap();
    let key = NodeKey::load_or_create(dir.path()).unwrap();
    (dir, Writer::new(key, Lane::open([])))
}

fn export(value: &str) -> Export {
    Export {
        key: "claim".into(),
        value: value.as_bytes().to_vec(),
        basis: Basis::OwnLatest,
    }
}

fn values(binding: &Binding) -> Vec<String> {
    let records = binding.log.by_key("sessions", "claim");
    let mut out: Vec<String> = authorized_heads(binding, &records)
        .iter()
        .map(|r| String::from_utf8(r.value.clone()).unwrap())
        .collect();
    out.sort();
    out
}

/// Core A founds the account and admits B. B writes a value on a key while A has not
/// seen it; A then writes its own values on that key with `OwnLatest`.
#[test]
fn an_own_latest_export_never_replaces_another_authors_concurrent_head() {
    let (_a_dir, a) = key();
    let (_b_dir, b) = key();
    let nonce = Bytes::<32>::random();
    let account = AccountKey::derive(&a.id(), &nonce.0);
    let mut log = Log::default();
    let founder = admission("a", 1, vec![], &log);
    log.write(
        &a,
        account,
        MEMBERSHIP,
        &a.id().to_string(),
        founder.encode(),
        &Basis::Independent,
    );
    let peer = admission("b", 1, vec![], &log);
    log.write(
        &a,
        account,
        MEMBERSHIP,
        &b.id().to_string(),
        peer.encode(),
        &Basis::Independent,
    );
    let mut binding = Binding::new("default", account, nonce, a.id());
    binding.log = log;
    binding.refresh();

    let mut b_log = Log::default();
    let competing = b_log.write(
        &b,
        account,
        "sessions",
        "claim",
        b"b".to_vec(),
        &Basis::OwnLatest,
    );
    assert_eq!(binding.log.append(competing), Appended::Stored);

    assert!(!carried(&binding, &a.id(), "sessions", &export("a1")));
    binding.log.write(
        &a,
        account,
        "sessions",
        "claim",
        b"a1".to_vec(),
        &Basis::OwnLatest,
    );
    assert_eq!(values(&binding), ["a1", "b"], "both claims stay heads");
    assert!(carried(&binding, &a.id(), "sessions", &export("a1")));
    // B's equal value is not what A wrote last, so it does not carry A's export.
    assert!(!carried(&binding, &a.id(), "sessions", &export("b")));

    binding.log.write(
        &a,
        account,
        "sessions",
        "claim",
        b"a2".to_vec(),
        &Basis::OwnLatest,
    );
    assert_eq!(
        values(&binding),
        ["a2", "b"],
        "A's newer value replaces only A's own"
    );
}

/// From campaign seed 2779 (generator 3): B is removed below a session summary it wrote
/// after its removal's cut, then pairs again. Its own latest record of that key is
/// post-removal, so it carries nothing: B must write the summary again, or no member ever
/// sees B's session although B is a member again (D105, as D101 for the other bases).
#[test]
fn an_own_latest_record_cut_by_a_removal_carries_nothing() {
    let (_a_dir, a) = key();
    let (_b_dir, b) = key();
    let nonce = Bytes::<32>::random();
    let account = AccountKey::derive(&a.id(), &nonce.0);
    let mut log = Log::default();
    let founder = admission("a", 1, vec![], &log);
    log.write(
        &a,
        account,
        MEMBERSHIP,
        &a.id().to_string(),
        founder.encode(),
        &Basis::Independent,
    );
    let peer = admission("b", 1, vec![], &log);
    log.write(
        &a,
        account,
        MEMBERSHIP,
        &b.id().to_string(),
        peer.encode(),
        &Basis::Independent,
    );
    let mut binding = Binding::new("default", account, nonce, a.id());
    binding.log = log;
    binding.refresh();

    let mut b_log = Log::default();
    let summary = b_log.write(
        &b,
        account,
        "sessions",
        "claim",
        b"v".to_vec(),
        &Basis::OwnLatest,
    );
    assert_eq!(binding.log.append(summary.clone()), Appended::Stored);
    assert!(carried(&binding, &b.id(), "sessions", &export("v")));

    // A removes B below that summary, then pairs B again with a fresh `since`.
    let cut = crate::federation::membership::removal(&b.id(), &Log::default(), 0);
    let removed = binding.log.write(
        &a,
        account,
        MEMBERSHIP,
        &b.id().to_string(),
        cut.encode(),
        &Basis::Independent,
    );
    binding.refresh();
    assert!(!binding.roster.is_member(&b.id()));
    let mut since = crate::federation::membership::Roster::fresh_since(&binding.log, &b.id());
    since.raise(Lane::ZERO, 2);
    let again = admission("b", since, vec![], &binding.log);
    binding.log.write(
        &a,
        account,
        MEMBERSHIP,
        &b.id().to_string(),
        again.encode(),
        &Basis::Supersedes(vec![removed.version.clone()]),
    );
    binding.refresh();
    assert!(binding.roster.is_member(&b.id()));
    assert!(!binding.roster.allows(&summary));
    assert!(
        !carried(&binding, &b.id(), "sessions", &export("v")),
        "a post-removal record carries nothing"
    );
}

struct On;

impl crate::settings::EnvSource for On {
    fn get(&self, key: &str) -> Option<String> {
        (key == "PYXIS_FEDERATION").then(|| "on".into())
    }
}

/// A state directory with its node key, and a writer of that key.
fn core_dir() -> (tempfile::TempDir, Writer) {
    let dir = tempfile::tempdir().unwrap();
    let key = NodeKey::load_or_create(&dir.path().join("federation")).unwrap();
    (dir, Writer::new(key, Lane::open([])))
}

/// A core on a real store and state directory, opened from a state written beforehand.
fn engine_from(dir: &std::path::Path, state: State) -> Engine {
    state.save(&dir.join("federation")).unwrap();
    let config = FederationConfig::from_env(&On).unwrap().unwrap();
    let store = Store::open(dir).unwrap();
    Engine::open(config, store, |_| Vec::new(), None).unwrap()
}

/// The fork guard (D121): two signed records at one (author, lane, seq), as a cloned key
/// or a buggy writer makes them. The summaries match in length, yet each side learns the
/// other record from the tip digest, keeps both, lists the pair, and passes the pair on to
/// a member that saw neither side of the fork.
#[test]
fn a_fork_at_one_position_is_kept_and_listed_by_every_member() {
    let ((dir_b, b), (dir_c, c), (dir_a, a)) = (core_dir(), core_dir(), core_dir());
    let nonce = Bytes::<32>::random();
    let account = AccountKey::derive(&a.id(), &nonce.0);
    let mut log = Log::default();
    for (subject, label) in [(a.id(), "a"), (b.id(), "b"), (c.id(), "c")] {
        let value = admission(label, 1, vec![], &log).encode();
        let subject = subject.to_string();
        log.write(
            &a,
            account,
            MEMBERSHIP,
            &subject,
            value,
            &Basis::Independent,
        );
    }
    let base = log.clone();
    let mut left = log.clone();
    let mut right = log;
    let one = left.write(
        &a,
        account,
        "listen",
        "one",
        b"1".to_vec(),
        &Basis::Independent,
    );
    let other = right.write(
        &a,
        account,
        "listen",
        "two",
        b"2".to_vec(),
        &Basis::Independent,
    );
    assert_eq!((one.log(), one.seq), (other.log(), other.seq));
    let state = |log: Log| {
        let mut binding = Binding::new("default", account, nonce, a.id());
        binding.log = log;
        binding.refresh();
        State {
            bindings: vec![binding],
            ..State::default()
        }
    };
    let x = engine_from(dir_b.path(), state(left));
    let y = engine_from(dir_c.path(), state(right));
    let z = engine_from(dir_a.path(), state(base));
    let summary = |e: &Engine| {
        e.read(|s| {
            let b = s.binding(&account).unwrap();
            (b.log.held(), b.log.tips())
        })
    };
    let offer = |from: &Engine, to: &Engine| {
        let (held, tips) = summary(to);
        from.read(|s| {
            let b = s.binding(&account).unwrap();
            let mut out = b.fork_pairs();
            out.extend(b.log.above(&held, &tips, 512));
            out
        })
    };
    assert_eq!(
        summary(&x).0,
        summary(&y).0,
        "equal lengths, different tips"
    );
    // x and y exchange one round.
    let to_y = offer(&x, &y);
    let to_x = offer(&y, &x);
    assert_eq!(
        (to_y.clone(), to_x.clone()),
        (vec![one.clone()], vec![other.clone()])
    );
    x.import(&account, to_x).unwrap();
    y.import(&account, to_y).unwrap();
    for (engine, kept) in [(&x, &one), (&y, &other)] {
        let listed = engine.conflicts(&account);
        let forks = listed["equivocations"].as_array().unwrap();
        assert_eq!(forks.len(), 1, "{listed}");
        let digests: Vec<&Value> = forks[0]["records"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| &r["digest"])
            .collect();
        assert_eq!(
            digests,
            [
                &json!(kept.digest()),
                &json!(if kept == &one { &other } else { &one }.digest())
            ]
        );
        assert_eq!(forks[0]["seq"], one.seq);
        // The log keeps its own record; nothing was dropped or signed again.
        engine.read(|s| {
            assert_eq!(
                s.binding(&account).unwrap().log.get(&one.log(), one.seq),
                Some(kept)
            )
        });
    }
    // A member that holds neither record gets the pair from x and lists it too.
    z.import(&account, offer(&x, &z)).unwrap();
    let listed = z.conflicts(&account);
    assert_eq!(
        listed["equivocations"].as_array().unwrap().len(),
        1,
        "{listed}"
    );
    // A second round adds nothing and writes no state.
    let before = std::fs::read(dir_b.path().join("federation/state.json")).unwrap();
    let imported = x.import(&account, offer(&y, &x)).unwrap();
    assert_eq!(imported.stored, 0);
    assert_eq!(
        std::fs::read(dir_b.path().join("federation/state.json")).unwrap(),
        before
    );
}

/// A host restored from an older copy of its disk writes its summary again on a fresh lane
/// while the summary it forgot comes back from a peer. Its two own heads are concurrent;
/// the next export supersedes both, so the single writer never stays listed against
/// itself (D122).
#[test]
fn a_restored_writer_supersedes_its_own_forgotten_head() {
    let (_dir, a) = key();
    let nonce = Bytes::<32>::random();
    let account = AccountKey::derive(&a.id(), &nonce.0);
    let mut log = Log::default();
    let founder = admission("a", 1, vec![], &log).encode();
    log.write(
        &a,
        account,
        MEMBERSHIP,
        &a.id().to_string(),
        founder,
        &Basis::Independent,
    );
    log.write(
        &a,
        account,
        "sessions",
        "claim",
        b"s0".to_vec(),
        &Basis::OwnLatest,
    );
    let copy = log.clone();
    let forgotten = log.write(
        &a,
        account,
        "sessions",
        "claim",
        b"s1".to_vec(),
        &Basis::OwnLatest,
    );
    let restarted = Writer::new(
        a.node().clone(),
        Lane::open(copy.lanes(&a.id()).into_keys()),
    );
    let mut binding = Binding::new("default", account, nonce, a.id());
    binding.log = copy;
    binding.refresh();
    binding.log.write(
        &restarted,
        account,
        "sessions",
        "claim",
        b"s2".to_vec(),
        &Basis::OwnLatest,
    );
    assert!(carried(&binding, &a.id(), "sessions", &export("s2")));
    assert_eq!(binding.log.append(forgotten), Appended::Stored);
    assert_eq!(
        values(&binding),
        ["s1", "s2"],
        "both starts' claims are heads"
    );
    assert!(!carried(&binding, &a.id(), "sessions", &export("s2")));
    binding.log.write(
        &restarted,
        account,
        "sessions",
        "claim",
        b"s2".to_vec(),
        &Basis::OwnLatest,
    );
    assert_eq!(values(&binding), ["s2"]);
    assert!(carried(&binding, &a.id(), "sessions", &export("s2")));
}

/// A domain that exports one configured value under one key, as a domain with one
/// unchanged local row does.
struct OneValue(&'static [u8]);

impl Domain for OneValue {
    fn name(&self) -> &'static str {
        "one"
    }

    fn export(
        &self,
        _: &AccountId,
        _: &[crate::federation::NodeId],
    ) -> Result<Vec<Export>, crate::federation::domain::DomainError> {
        Ok(vec![Export {
            key: "k".into(),
            value: self.0.to_vec(),
            basis: Basis::OwnLatest,
        }])
    }

    fn validate(&self, _: &str, _: &[u8]) -> Result<(), crate::federation::domain::DomainError> {
        Ok(())
    }

    fn project(
        &self,
        _: &AccountId,
        _: &str,
        _: &[Head],
    ) -> Result<Projection, crate::federation::domain::DomainError> {
        Ok(Projection::Unchanged)
    }
}

/// D146: the engine exports on every tick. A save rewrites the whole state file (megabytes
/// on a real library), so an export the log already carries must not save at all.
#[test]
fn an_export_with_nothing_new_does_not_rewrite_the_state_file() {
    use std::os::unix::fs::MetadataExt;
    let (dir, a) = core_dir();
    let nonce = Bytes::<32>::random();
    let account = AccountKey::derive(&a.id(), &nonce.0);
    let mut binding = Binding::new("default", account, nonce, a.id());
    let founder = admission("a", 1, vec![], &binding.log).encode();
    binding.log.write(
        &a,
        account,
        MEMBERSHIP,
        &a.id().to_string(),
        founder,
        &Basis::Independent,
    );
    binding.refresh();
    let state = State {
        bindings: vec![binding],
        ..State::default()
    };
    state.save(&dir.path().join("federation")).unwrap();
    let config = FederationConfig::from_env(&On).unwrap().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let domains = |_: &NodeKey| vec![Arc::new(OneValue(b"v")) as Arc<dyn Domain>];
    let engine = Engine::open(config, store, domains, None).unwrap();
    let file = dir.path().join("federation/state.json");
    let saved = || std::fs::metadata(&file).unwrap().ino();

    assert_eq!(
        engine.export(&account).unwrap(),
        1,
        "the first export writes"
    );
    let after_write = saved();
    for _ in 0..3 {
        assert_eq!(engine.export(&account).unwrap(), 0);
    }
    assert_eq!(saved(), after_write, "no save replaced the state file");
}

/// A domain that refuses the value `bad` and exports what it is given.
struct Picky(Vec<(&'static str, &'static [u8])>);

impl Domain for Picky {
    fn name(&self) -> &'static str {
        "picky"
    }

    fn export(
        &self,
        _: &AccountId,
        _: &[crate::federation::NodeId],
    ) -> Result<Vec<Export>, crate::federation::domain::DomainError> {
        Ok(self
            .0
            .iter()
            .map(|(key, value)| Export {
                key: (*key).into(),
                value: value.to_vec(),
                basis: Basis::OwnLatest,
            })
            .collect())
    }

    fn validate(
        &self,
        _: &str,
        value: &[u8],
    ) -> Result<(), crate::federation::domain::DomainError> {
        if value == b"bad" {
            return Err(crate::federation::domain::DomainError::new("bad value"));
        }
        Ok(())
    }

    fn project(
        &self,
        _: &AccountId,
        _: &str,
        _: &[Head],
    ) -> Result<Projection, crate::federation::domain::DomainError> {
        Ok(Projection::Unchanged)
    }
}

/// One founder `a` that admitted `others`, as a state a core opens from.
fn founded(a: &Writer, others: &[&Writer]) -> (AccountKey, Bytes<32>, Log) {
    let nonce = Bytes::<32>::random();
    let account = AccountKey::derive(&a.id(), &nonce.0);
    let mut log = Log::default();
    let mut subjects = vec![(a.id(), "a".to_string())];
    subjects.extend(
        others
            .iter()
            .enumerate()
            .map(|(i, w)| (w.id(), format!("p{i}"))),
    );
    for (subject, label) in subjects {
        let value = admission(&label, 1, vec![], &log).encode();
        log.write(
            a,
            account,
            MEMBERSHIP,
            &subject.to_string(),
            value,
            &Basis::Independent,
        );
    }
    (account, nonce, log)
}

fn open_picky(dir: &std::path::Path, state: State, picky: Picky) -> Engine {
    state.save(&dir.join("federation")).unwrap();
    let config = FederationConfig::from_env(&On).unwrap().unwrap();
    let store = Store::open(dir).unwrap();
    let picky = Arc::new(picky);
    Engine::open(config, store, move |_| vec![picky as Arc<dyn Domain>], None).unwrap()
}

/// A core never writes a record its own check refuses: every peer would refuse it, and
/// with it everything after it in this core's log.
#[test]
fn an_export_that_fails_its_own_check_is_not_written() {
    let (dir, a) = core_dir();
    let (account, nonce, log) = founded(&a, &[]);
    let mut binding = Binding::new("default", account, nonce, a.id());
    binding.log = log;
    binding.refresh();
    let state = State {
        bindings: vec![binding],
        ..State::default()
    };
    let engine = open_picky(
        dir.path(),
        state,
        Picky(vec![("good", b"ok"), ("worse", b"bad")]),
    );
    assert_eq!(engine.export(&account).unwrap(), 1);
    engine.read(|s| {
        let b = s.binding(&account).unwrap();
        assert_eq!(b.log.by_key("picky", "good").len(), 1);
        assert!(b.log.by_key("picky", "worse").is_empty());
    });
}

/// One refused record stops only its own log: the other members' records in the same
/// batch are stored, so one bad writer cannot stall the account.
#[test]
fn a_refused_record_stops_its_own_log_and_the_rest_of_the_batch_applies() {
    let (dir, a) = core_dir();
    let (_b_dir, b) = key();
    let (_c_dir, c) = key();
    let (account, nonce, log) = founded(&a, &[&b, &c]);
    let mut binding = Binding::new("default", account, nonce, a.id());
    binding.log = log;
    binding.refresh();
    let state = State {
        bindings: vec![binding],
        ..State::default()
    };
    let engine = open_picky(dir.path(), state, Picky(Vec::new()));
    let mut b_log = Log::default();
    let b_bad = b_log.write(
        &b,
        account,
        "picky",
        "x",
        b"bad".to_vec(),
        &Basis::Independent,
    );
    let b_after = b_log.write(
        &b,
        account,
        "picky",
        "y",
        b"ok".to_vec(),
        &Basis::Independent,
    );
    let mut c_log = Log::default();
    let c_good = c_log.write(
        &c,
        account,
        "picky",
        "z",
        b"ok".to_vec(),
        &Basis::Independent,
    );

    let imported = engine
        .import(&account, vec![b_bad, b_after, c_good])
        .unwrap();
    assert_eq!(imported.stored, 1);
    engine.read(|s| {
        let held = s.binding(&account).unwrap();
        assert_eq!(held.log.by_key("picky", "z").len(), 1, "c's record applies");
        assert!(held.log.by_key("picky", "x").is_empty());
        assert!(
            held.log.by_key("picky", "y").is_empty(),
            "b's log stops at the refusal"
        );
    });
}

/// A domain that reports two or more heads as a conflict. A projection of a single head
/// says it entered, then waits to be released: a slow projection that read its heads
/// before a concurrent record arrived.
struct Gated {
    entered: Mutex<std::sync::mpsc::Sender<()>>,
    release: Mutex<std::sync::mpsc::Receiver<()>>,
}

impl Domain for Gated {
    fn name(&self) -> &'static str {
        "gated"
    }

    fn export(
        &self,
        _: &AccountId,
        _: &[crate::federation::NodeId],
    ) -> Result<Vec<Export>, crate::federation::domain::DomainError> {
        Ok(Vec::new())
    }

    fn validate(&self, _: &str, _: &[u8]) -> Result<(), crate::federation::domain::DomainError> {
        Ok(())
    }

    fn project(
        &self,
        _: &AccountId,
        _: &str,
        heads: &[Head],
    ) -> Result<Projection, crate::federation::domain::DomainError> {
        if heads.len() > 1 {
            return Ok(Projection::Conflict("two heads".into()));
        }
        self.entered.lock().unwrap().send(()).unwrap();
        self.release.lock().unwrap().recv().unwrap();
        Ok(Projection::Applied)
    }
}

/// Two projections of one key overlap: a slow one that read one head, and one that read
/// both concurrent heads and found the conflict. However they interleave, the conflict
/// stays listed; a stale outcome stored last must not erase it.
#[test]
fn a_stale_projection_never_erases_a_conflict_found_after_it() {
    let (dir, a) = core_dir();
    let (_b_dir, b) = key();
    let (_c_dir, c) = key();
    let (account, nonce, log) = founded(&a, &[&b, &c]);
    let mut binding = Binding::new("default", account, nonce, a.id());
    binding.log = log;
    binding.refresh();
    State {
        bindings: vec![binding],
        ..State::default()
    }
    .save(&dir.path().join("federation"))
    .unwrap();
    let (entered_tx, entered) = std::sync::mpsc::channel();
    let (release, release_rx) = std::sync::mpsc::channel();
    let gated = Arc::new(Gated {
        entered: Mutex::new(entered_tx),
        release: Mutex::new(release_rx),
    });
    let config = FederationConfig::from_env(&On).unwrap().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let engine =
        Engine::open(config, store, move |_| vec![gated as Arc<dyn Domain>], None).unwrap();
    let write = |writer: &Writer, value: &[u8]| {
        Log::default().write(
            writer,
            account,
            "gated",
            "k",
            value.to_vec(),
            &Basis::Independent,
        )
    };
    let keys = BTreeSet::from([("gated".to_string(), "k".to_string())]);
    engine.import(&account, vec![write(&b, b"one")]).unwrap();

    let (engine, keys) = (&engine, &keys);
    std::thread::scope(|scope| {
        let slow = scope.spawn(|| engine.project(&account, keys));
        entered.recv().unwrap();
        engine.import(&account, vec![write(&c, b"two")]).unwrap();
        let (done_tx, done) = std::sync::mpsc::channel();
        let fresh = scope.spawn(move || {
            engine.project(&account, keys);
            done_tx.send(()).unwrap();
        });
        // Let the fresh projection finish first if the engine lets it run beside the slow one.
        let _ = done.recv_timeout(std::time::Duration::from_millis(300));
        release.send(()).unwrap();
        slow.join().unwrap();
        fresh.join().unwrap();
    });
    let listed = engine.conflicts.lock().unwrap().len();
    assert_eq!(listed, 1, "the conflict of the two heads stays listed");
}
