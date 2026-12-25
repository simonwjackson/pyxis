//! The plugin configuration domain without a network: real vaults and node keys on disk,
//! records handed from one core's export to another core's projection.

use super::*;
use crate::db::store::Store;

struct Core {
    _dir: tempfile::TempDir,
    vault: CredentialVault,
    domain: PluginDomain,
    id: NodeId,
}

fn core() -> Core {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let vault = CredentialVault::open(store).unwrap();
    let node = NodeKey::load_or_create(&dir.path().join("federation")).unwrap();
    let id = node.id();
    Core {
        _dir: dir,
        domain: PluginDomain::new(vault.clone(), node),
        vault,
        id,
    }
}

fn account() -> AccountId {
    AccountId::new("default")
}

fn config(password: &str) -> PluginValue {
    PluginValue::from(serde_json::json!({ "username": "simon", "password": password }))
}

/// `from`'s only export, as the head another core holds.
fn head(from: &Core, members: &[NodeId]) -> (String, Head) {
    let mut exports = from.domain.export(&account(), members).unwrap();
    assert_eq!(exports.len(), 1);
    let export = exports.remove(0);
    let head = Head {
        author: from.id,
        version: [(from.id, 1)].into(),
        value: export.value,
    };
    (export.key, head)
}

fn project(to: &Core, (key, head): &(String, Head)) -> Projection {
    to.domain
        .validate(key, &head.value)
        .expect("a peer accepts it");
    assert!(to.domain.authorize(&head.author, key, &head.value));
    to.domain
        .project(&account(), key, std::slice::from_ref(head))
        .unwrap()
}

#[test]
fn a_core_exports_each_configuration_sealed_to_the_members_and_never_in_clear() {
    let (a, b) = (core(), core());
    a.vault
        .set(&account(), "pandora", &config("hunter2-secret"), "device")
        .unwrap();
    let exports = a.domain.export(&account(), &[a.id, b.id]).unwrap();
    assert_eq!(exports.len(), 1);
    assert_eq!(exports[0].key, format!("config/pandora/{}", a.id));
    assert_eq!(exports[0].basis, Basis::OwnLatest);
    let text = String::from_utf8(exports[0].value.clone()).unwrap();
    assert!(
        !text.contains("hunter2-secret") && !text.contains("simon"),
        "{text}"
    );
    let described = a.domain.describe(&exports[0].value).to_string();
    assert!(!described.contains("hunter2"), "{described}");
    assert_eq!(
        exports,
        a.domain.export(&account(), &[b.id, a.id]).unwrap(),
        "the same state and members give the same bytes"
    );
    assert!(a
        .domain
        .authorize(&a.id, &exports[0].key, &exports[0].value));
    assert!(
        !a.domain
            .authorize(&b.id, &exports[0].key, &exports[0].value),
        "a peer cannot speak for a"
    );
}

#[test]
fn a_member_takes_the_configuration_and_publishes_it_to_the_members_in_turn() {
    let (a, b) = (core(), core());
    a.vault
        .set(&account(), "pandora", &config("first"), "device")
        .unwrap();
    let from_a = head(&a, &[a.id, b.id]);
    assert_eq!(project(&b, &from_a), Projection::Applied);
    assert_eq!(
        b.vault.get(&account(), "pandora").unwrap(),
        Some(config("first"))
    );
    assert!(b.vault.is_configured(&account(), "pandora").unwrap());
    assert_eq!(project(&b, &from_a), Projection::Unchanged, "idempotent");

    // b now speaks for the same edit under its own key, and a reads it as its own edit.
    let from_b = head(&b, &[a.id, b.id]);
    assert_eq!(from_b.0, format!("config/pandora/{}", b.id));
    assert_eq!(project(&a, &from_b), Projection::Unchanged);
    assert_eq!(
        a.vault.get(&account(), "pandora").unwrap(),
        Some(config("first"))
    );
}

#[test]
fn the_later_edit_wins_on_every_core_and_an_older_copy_never_returns() {
    let (a, b) = (core(), core());
    let members = [a.id, b.id];
    a.vault
        .set(&account(), "pandora", &config("first"), "device")
        .unwrap();
    let first = head(&a, &members);
    project(&b, &first);
    // An edit on b after it learned a's is later than a's, whatever the clocks say.
    b.vault
        .set(&account(), "pandora", &config("second"), "device")
        .unwrap();
    assert_eq!(project(&a, &head(&b, &members)), Projection::Applied);
    assert_eq!(
        a.vault.get(&account(), "pandora").unwrap(),
        Some(config("second"))
    );
    assert_eq!(project(&b, &first), Projection::Unchanged);
    assert_eq!(
        b.vault.get(&account(), "pandora").unwrap(),
        Some(config("second"))
    );
}

#[test]
fn a_removal_reaches_the_other_cores_and_stays() {
    let (a, b) = (core(), core());
    let members = [a.id, b.id];
    a.vault
        .set(&account(), "pandora", &config("first"), "device")
        .unwrap();
    let set = head(&a, &members);
    project(&b, &set);
    assert!(a.vault.remove(&account(), "pandora").unwrap());
    assert!(
        !a.vault.remove(&account(), "pandora").unwrap(),
        "already removed"
    );
    let removed = head(&a, &members);
    let fact = decode(&removed.1.value).unwrap();
    assert!(fact.sealed.is_none(), "a removal seals nothing");
    assert_eq!(project(&b, &removed), Projection::Applied);
    assert_eq!(b.vault.get(&account(), "pandora").unwrap(), None);
    assert!(!b.vault.is_configured(&account(), "pandora").unwrap());
    assert_eq!(
        project(&b, &set),
        Projection::Unchanged,
        "never brought back"
    );
    assert_eq!(b.vault.get(&account(), "pandora").unwrap(), None);
}

#[test]
fn only_the_named_members_read_it_and_a_removed_core_misses_every_later_edit() {
    let (a, b, c) = (core(), core(), core());
    a.vault
        .set(&account(), "pandora", &config("first"), "device")
        .unwrap();
    // Sealed before c was a member: c holds the record and reads nothing.
    assert_eq!(project(&c, &head(&a, &[a.id, b.id])), Projection::Unchanged);
    assert_eq!(c.vault.get(&account(), "pandora").unwrap(), None);
    // b's export once it sees c as a member: c reads it although a is not involved.
    project(&b, &head(&a, &[a.id, b.id]));
    assert_eq!(
        project(&c, &head(&b, &[a.id, b.id, c.id])),
        Projection::Applied
    );
    assert_eq!(
        c.vault.get(&account(), "pandora").unwrap(),
        Some(config("first"))
    );

    // c leaves the account; the next edit is sealed to a and b only.
    a.vault
        .set(&account(), "pandora", &config("second"), "device")
        .unwrap();
    let later = head(&a, &[a.id, b.id]);
    assert_eq!(project(&c, &later), Projection::Unchanged);
    assert_eq!(
        c.vault.get(&account(), "pandora").unwrap(),
        Some(config("first")),
        "c keeps only what it had"
    );
    assert_eq!(project(&b, &later), Projection::Applied);
}

#[test]
fn a_value_out_of_shape_is_refused() {
    let (a, b) = (core(), core());
    a.vault
        .set(&account(), "pandora", &config("first"), "device")
        .unwrap();
    let (key, head) = head(&a, &[a.id, b.id]);
    for bad in [
        "config/pandora".to_string(),
        format!("config//{}", a.id),
        format!("other/pandora/{}", a.id),
        "config/pandora/not-a-node".to_string(),
    ] {
        assert!(b.domain.validate(&bad, &head.value).is_err(), "{bad}");
    }
    let mut spaced = b" ".to_vec();
    spaced.extend_from_slice(&head.value);
    assert!(b.domain.validate(&key, &spaced).is_err(), "not canonical");
    let mut fact = decode(&head.value).unwrap();
    fact.origin = "somewhere".into();
    let value = serde_json::to_vec(&fact).unwrap();
    assert!(b.domain.validate(&key, &value).is_err(), "origin");
}
