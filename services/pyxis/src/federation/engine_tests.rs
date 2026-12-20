use super::*;
use crate::federation::identity::NodeKey;
use crate::federation::membership::{admission, DOMAIN as MEMBERSHIP};
use crate::federation::records::Log;
use crate::federation::state::Bytes;

fn key() -> (tempfile::TempDir, NodeKey) {
    let dir = tempfile::tempdir().unwrap();
    let key = NodeKey::load_or_create(dir.path()).unwrap();
    (dir, key)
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
