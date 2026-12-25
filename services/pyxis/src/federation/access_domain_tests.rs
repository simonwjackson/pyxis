//! The access domain's keys and values without a network: what a core exports for
//! itself, and which peer values and authors it accepts.

use super::*;
use crate::accounts::Accounts;

fn domain(api_url: &str) -> (tempfile::TempDir, Store, AccessDomain, NodeId) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let me = iroh::SecretKey::generate().public();
    let domain = AccessDomain::new(store.clone(), me, api_url.into());
    (dir, store, domain, me)
}

#[test]
fn a_core_exports_its_api_url_and_a_verifier_per_device_it_issued() {
    let (_dir, store, domain, me) = domain("https://pyxis.example");
    let accounts = Accounts::open(store.clone()).unwrap();
    let crate::accounts::ClaimOutcome::Ready(grant) = accounts.claim_device("phone").unwrap()
    else {
        panic!("claim");
    };
    let account = AccountId::new(&grant.account.id);
    let exports = domain.export(&account, &[]).unwrap();
    let keys: Vec<&str> = exports.iter().map(|e| e.key.as_str()).collect();
    assert_eq!(
        keys,
        [
            format!("core/{me}"),
            format!("device/{}/{me}", grant.device.id)
        ]
    );
    assert!(exports.iter().all(|e| e.basis == Basis::OwnLatest));
    let verifier: VerifierFact = serde_json::from_slice(&exports[1].value).unwrap();
    assert_eq!(
        verifier.verifier,
        crate::accounts::tokens::hash(&grant.bearer_token)
    );
    assert_ne!(
        verifier.verifier, grant.bearer_token,
        "never the token itself"
    );
    for export in &exports {
        domain.validate(&export.key, &export.value).unwrap();
        assert!(domain.authorize(&me, &export.key, &export.value));
    }
}

#[test]
fn a_core_without_an_advertised_url_exports_none() {
    let (_dir, _store, domain, _) = domain("");
    assert!(domain
        .export(&AccountId::new("default"), &[])
        .unwrap()
        .is_empty());
}

#[test]
fn only_the_named_core_may_write_a_key_and_values_are_checked() {
    let (_dir, _store, domain, me) = domain("http://127.0.0.1:4488");
    let other = iroh::SecretKey::generate().public();
    let core = format!("core/{me}");
    let url = bytes(&CoreFact {
        api_url: "http://127.0.0.1:4488".into(),
    });
    assert!(domain.authorize(&me, &core, &url));
    assert!(
        !domain.authorize(&other, &core, &url),
        "a peer cannot speak for me"
    );
    let device = format!("device/01KD/{me}");
    assert!(!domain.authorize(&other, &device, &url));

    domain.validate(&core, &url).unwrap();
    for bad in ["ftp://x", "https://x/rpc", "https://x:1/?q", "x"] {
        let value = bytes(&CoreFact {
            api_url: bad.into(),
        });
        assert!(domain.validate(&core, &value).is_err(), "{bad}");
    }
    let spaced = b"{ \"apiUrl\": \"http://127.0.0.1:4488\" }";
    assert!(domain.validate(&core, spaced).is_err(), "not canonical");
    let hash = bytes(&VerifierFact {
        verifier: "a".repeat(64),
    });
    domain.validate(&device, &hash).unwrap();
    let short = bytes(&VerifierFact {
        verifier: "a".repeat(63),
    });
    assert!(domain.validate(&device, &short).is_err());
    for key in ["core/x", "device//x", "device/01KD", "other/1"] {
        assert!(domain.validate(key, &hash).is_err(), "{key}");
    }
}
