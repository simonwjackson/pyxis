use super::*;
use crate::db::store::Store;
use crate::rpc::contract::ListenTrackEventInput;

fn event(id: &str, played_ms: u32) -> JournalEvent {
    JournalEvent::TrackPlayed(ListenTrackEventInput {
        id: id.into(),
        track_id: "track-1".into(),
        album_id: Some("album-1".into()),
        device_id: "device-1".into(),
        source_plugin_id: None,
        listened_at: "2026-12-20T10:00:00Z".into(),
        played_ms: Some(played_ms),
        completed: true,
        context: "album".into(),
        context_id: None,
    })
}

fn head(value: Vec<u8>) -> Head {
    Head {
        author: iroh::SecretKey::generate().public(),
        version: Default::default(),
        value,
    }
}

const ID: &str = "01M0K00000000000000000000C";

fn domain() -> (tempfile::TempDir, ListenDomain, ListenLog) {
    let dir = tempfile::tempdir().unwrap();
    let log = ListenLog::open(Store::open(dir.path()).unwrap());
    (dir, ListenDomain::new(log.clone()), log)
}

#[test]
fn equal_payloads_from_two_cores_count_once() {
    let (_dir, domain, log) = domain();
    let account = AccountId::new("default");
    let value = canonical(&event(ID, 1000));
    let heads = [head(value.clone()), head(value.clone())];
    assert_eq!(
        domain.project(&account, ID, &heads).unwrap(),
        Projection::Applied
    );
    assert_eq!(
        domain.project(&account, ID, &heads).unwrap(),
        Projection::Unchanged
    );
    assert_eq!(log.all_events(&account).unwrap().len(), 1);
    // A projected event is never exported: the record it came from carries it, and a
    // record whose author is later removed must not be re-authored here (D101).
    assert!(domain.export(&account, &[]).unwrap().is_empty());
    // A local principal that sends the same event vouches for it, and then it is exported.
    log.append_from_client(&account, vec![event(ID, 1000)], "device")
        .unwrap();
    let exported = domain.export(&account, &[]).unwrap();
    assert_eq!(exported.len(), 1);
    assert_eq!(exported[0].value, value);
    assert_eq!(
        log.all_events(&account).unwrap().len(),
        1,
        "still one listen"
    );
}

#[test]
fn a_conflicting_payload_is_kept_as_a_conflict_and_never_counted_twice() {
    let (_dir, domain, log) = domain();
    let account = AccountId::new("default");
    log.append_events(&account, vec![event(ID, 1000)], "device")
        .unwrap();
    let theirs = canonical(&event(ID, 2000));
    let ours = canonical(&event(ID, 1000));
    assert!(matches!(
        domain
            .project(&account, ID, &[head(theirs.clone())])
            .unwrap(),
        Projection::Conflict(_)
    ));
    assert!(matches!(
        domain
            .project(&account, ID, &[head(theirs), head(ours.clone())])
            .unwrap(),
        Projection::Conflict(_)
    ));
    let events = log.all_events(&account).unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(canonical(&events[0]), ours);
}

#[test]
fn an_id_used_by_another_local_account_is_not_imported() {
    let (_dir, domain, log) = domain();
    log.append_events(
        &AccountId::new("hidden-account"),
        vec![event(ID, 1)],
        "device",
    )
    .unwrap();
    let account = AccountId::new("default");
    let outcome = domain
        .project(&account, ID, &[head(canonical(&event(ID, 1)))])
        .unwrap();
    assert!(matches!(outcome, Projection::Conflict(text) if !text.contains("hidden-account")));
    assert!(log.all_events(&account).unwrap().is_empty());
}

#[test]
fn only_canonical_events_under_their_own_id_are_valid() {
    let (_dir, domain, _log) = domain();
    let value = canonical(&event(ID, 1));
    assert!(domain.validate(ID, &value).is_ok());
    assert!(domain
        .validate("01M0K00000000000000000000D", &value)
        .is_err());
    let mut spaced = b" ".to_vec();
    spaced.extend_from_slice(&value);
    assert!(domain.validate(ID, &spaced).is_err());
    assert!(domain
        .validate("not-a-ulid", &canonical(&event("not-a-ulid", 1)))
        .is_err());
}

/// An event id that another local account holds is listed, also after a person resolved
/// the key: projecting the resolution cannot import the chosen payload, so the key stays
/// a listed conflict instead of reading as settled while no row exists (D102). Found by the
/// federation fault campaign (seed 272).
#[test]
fn a_resolved_id_that_another_account_holds_stays_listed() {
    let (_dir, domain, log) = domain();
    let other = AccountId::new("other");
    log.append_events(&other, vec![event(ID, 1000)], "device")
        .unwrap();
    let account = AccountId::new("default");
    let resolved = serde_json::to_vec(&Resolution {
        resolved: event(ID, 2000),
    })
    .unwrap();
    let outcome = domain.project(&account, ID, &[head(resolved)]).unwrap();
    assert!(matches!(outcome, Projection::Conflict(_)), "{outcome:?}");
    assert!(log.all_events(&account).unwrap().is_empty());
}
