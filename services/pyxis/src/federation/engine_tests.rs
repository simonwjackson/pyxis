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
