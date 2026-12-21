use super::*;
use crate::db::store::Store;
use crate::federation::identity::NodeKey;
use crate::sessions::book::{Carried, Refusal, ReleaseOutcome};
use crate::sessions::{Effect, Repeat, Transport};

struct Quiet;
impl SessionEvents for Quiet {
    fn apply(&self, _: Effect) {}
}

struct Core {
    _dir: tempfile::TempDir,
    domain: SessionDomain,
    id: NodeId,
}

fn core() -> Core {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    crate::accounts::Accounts::open(store.clone()).unwrap();
    let id = NodeKey::load_or_create(&dir.path().join("federation"))
        .unwrap()
        .id();
    let domain = SessionDomain::new(Sessions::open(store), id, Arc::new(Quiet)).unwrap();
    Core {
        _dir: dir,
        domain,
        id,
    }
}

fn summary(host: &NodeId, session: &str) -> Summary {
    Summary {
        host: host.to_string(),
        session: session.into(),
        epoch: 0,
        retired: false,
        name: "Desk".into(),
        host_device: "device-1".into(),
        output: None,
        queue: vec!["t1".into()],
        cursor: Some(0),
        position_ms: 0,
        transport: Transport::Playing,
        repeat: Repeat::Off,
        shuffle: false,
    }
}

#[test]
fn values_must_be_canonical_and_match_their_key() {
    let a = core();
    let value = canonical(&summary(&a.id, "s1"));
    a.domain.validate("session/s1", &value).unwrap();
    assert!(a.domain.validate("session/s2", &value).is_err());
    let mut spaced = b" ".to_vec();
    spaced.extend_from_slice(&value);
    assert!(a.domain.validate("session/s1", &spaced).is_err());
    assert!(a.domain.validate("other/s1", &value).is_err());
}

#[test]
fn only_the_core_a_value_names_may_write_it() {
    let a = core();
    let b = core();
    let mine = canonical(&summary(&a.id, "s1"));
    assert!(a.domain.authorize(&a.id, "session/s1", &mine));
    assert!(!a.domain.authorize(&b.id, "session/s1", &mine));
    let request = HandoffRequest {
        source_host: a.id.to_string(),
        source_session: "s1".into(),
        epoch: 0,
        target_host: b.id.to_string(),
        target_session: "t1".into(),
        attempt: 0,
    };
    let key = format!("handoff/{}", request.id());
    let value = canonical(&request);
    assert!(a.domain.authorize(&b.id, &key, &value), "the target asks");
    assert!(!a.domain.authorize(&a.id, &key, &value));
    let release = Release {
        request: request.id(),
        source_host: a.id.to_string(),
        source_session: "s1".into(),
        target_host: b.id.to_string(),
        target_session: "t1".into(),
        epoch: 1,
        outcome: ReleaseOutcome::Released {
            carried: Carried {
                repeat: Repeat::Off,
                shuffle: false,
                queue_order: vec![0],
                queue: vec!["t1".into()],
                cursor: Some(0),
                position_ms: 0,
                duration_ms: None,
                transport: Transport::Playing,
                sleep_timer: None,
            },
        },
    };
    let key = format!("release/{}", request.id());
    let value = canonical(&release);
    assert!(
        a.domain.authorize(&a.id, &key, &value),
        "only the source host releases"
    );
    assert!(!a.domain.authorize(&b.id, &key, &value));
    let refusal = Release {
        outcome: ReleaseOutcome::Refused {
            reason: Refusal::Superseded,
        },
        ..release
    };
    a.domain.validate(&key, &canonical(&refusal)).unwrap();
}

/// The `OwnLatest` export of a host never replaces a competing claim on the same key:
/// both reach projection, which applies neither and lists the key as a conflict.
#[test]
fn two_claims_on_one_session_are_a_conflict_not_a_silent_winner() {
    let a = core();
    let b = core();
    let account = AccountId::new("default");
    let heads = [
        Head {
            author: a.id,
            version: [(a.id, 1)].into(),
            value: canonical(&summary(&a.id, "s1")),
        },
        Head {
            author: b.id,
            version: [(b.id, 1)].into(),
            value: canonical(&summary(&b.id, "s1")),
        },
    ];
    let c = core();
    let outcome = c.domain.project(&account, "session/s1", &heads).unwrap();
    assert!(matches!(outcome, Projection::Conflict(_)), "{outcome:?}");
    let auth = crate::accounts::AuthContext {
        account_id: account.clone(),
        principal: crate::accounts::Principal::Device { id: "d".into() },
    };
    assert!(
        c.domain.sessions.view(&auth, "s1").is_none(),
        "neither claim is applied"
    );
    // Resolution: a core can only choose its own claim, so the resolved value stays
    // authorized; a choice of the other core's claim is refused.
    let other = crate::federation::domain::alternative_id(&heads[1].value);
    assert!(a
        .domain
        .resolve(&account, "session/s1", &heads, &other)
        .is_err());
    let own = crate::federation::domain::alternative_id(&heads[0].value);
    assert_eq!(
        a.domain
            .resolve(&account, "session/s1", &heads, &own)
            .unwrap(),
        heads[0].value
    );
}
