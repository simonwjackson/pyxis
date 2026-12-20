//! Ways forward from a session another core hosts: cancel, continue, removal.

use super::*;
use crate::sessions::remote::RemoteHandoff;
use crate::sessions::test_cores::*;
use crate::sessions::SessionCommand;

fn decision(core: &Core) -> Decision {
    core.sessions
        .read_book(|d| {
            d.account("default")
                .unwrap()
                .decisions
                .values()
                .next()
                .cloned()
        })
        .flatten()
        .expect("a decision")
}

fn state(core: &Core) -> Outgoing {
    core.sessions
        .read_book(|d| {
            d.account("default")
                .unwrap()
                .requests
                .values()
                .next()
                .cloned()
        })
        .flatten()
        .expect("a request")
        .state
}

fn setup() -> (Core, Core, String, String) {
    let a = Core::new("a");
    let b = Core::new("b");
    let s = a.create("Desk");
    a.play(&s, &["t1", "t2"]);
    let t = b.create("Kitchen");
    deliver(&a, &b);
    assert_eq!(b.handoff(&s, &t), RemoteHandoff::Pending);
    (a, b, s, t)
}

#[test]
fn a_cancel_that_reaches_the_host_first_is_refused_and_nothing_moves() {
    let (a, b, s, t) = setup();
    assert_eq!(
        b.sessions.cancel_handoff(&b.device, &s, &t).unwrap(),
        CancelOutcome::Cancelled
    );
    // The host hears the request and the cancel together.
    deliver(&b, &a);
    assert_eq!(
        decision(&a).release.outcome,
        ReleaseOutcome::Refused {
            reason: Refusal::Cancelled
        }
    );
    assert_eq!(a.queue(&s), ["t1", "t2"]);
    deliver(&a, &b);
    assert!(b.queue(&t).is_empty());
    assert_eq!(state(&b), Outgoing::Cancelled);
    assert_eq!(
        b.sessions.cancel_handoff(&b.device, &s, &t).unwrap(),
        CancelOutcome::NothingPending
    );
    // Asking again is a new request, not the cancelled one.
    assert_eq!(b.handoff(&s, &t), RemoteHandoff::Pending);
}

#[test]
fn a_release_made_before_the_cancel_arrived_goes_back_to_the_source() {
    let (a, b, s, t) = setup();
    deliver(&b, &a);
    assert!(a.queue(&s).is_empty(), "the host released first");
    b.sessions.cancel_handoff(&b.device, &s, &t).unwrap();
    let (_, conflicts) = deliver(&a, &b);
    assert!(conflicts.is_empty());
    assert!(
        b.queue(&t).is_empty(),
        "a cancelled request is never accepted"
    );
    deliver(&b, &a);
    let source = a.sessions.get(&a.device, &s).unwrap().unwrap();
    assert_eq!(source.queue, ["t1", "t2"], "the playback came back, once");
    assert_eq!(source.transport, Transport::Paused);
    assert_eq!(decision(&a).returned, Some(Returned::Restored));
    assert_eq!(
        a.sessions.unresolved(&account()).unwrap(),
        1,
        "s holds its queue again"
    );
    // Replays change nothing.
    deliver(&b, &a);
    deliver(&a, &b);
    assert_eq!(a.queue(&s), ["t1", "t2"]);
    assert!(b.queue(&t).is_empty());
}

#[test]
fn a_returned_release_into_a_session_that_moved_on_is_kept_and_listed() {
    let (a, b, s, t) = setup();
    deliver(&b, &a);
    a.play(&s, &["new"]);
    b.sessions.cancel_handoff(&b.device, &s, &t).unwrap();
    let (_, conflicts) = deliver(&b, &a);
    assert_eq!(conflicts.len(), 1, "{conflicts:?}");
    assert_eq!(a.queue(&s), ["new"]);
    assert_eq!(decision(&a).returned, Some(Returned::Stranded));
    let (_, again) = deliver(&b, &a);
    assert_eq!(again.len(), 1, "it stays listed");
}

#[test]
fn a_cancel_after_the_accept_reports_the_accepted_target() {
    let (a, b, s, t) = setup();
    deliver(&b, &a);
    deliver(&a, &b);
    assert!(matches!(
        b.sessions.cancel_handoff(&b.device, &s, &t).unwrap(),
        CancelOutcome::Accepted(target) if target.queue == ["t1", "t2"]
    ));
}

#[test]
fn continuing_from_a_view_copies_it_into_a_new_session_and_the_host_keeps_its_own() {
    let a = Core::new("a");
    let b = Core::new("b");
    let s = a.create("Desk");
    a.play(&s, &["t1", "t2", "t3"]);
    let position = SessionCommand::PositionReport {
        position_ms: 42_000,
        duration_ms: Some(180_000),
    };
    a.sessions
        .command(&a.device, &s, SessionCommand::CursorJump { index: 1 })
        .unwrap();
    a.sessions
        .command(&a.device, &s, SessionCommand::Play)
        .unwrap();
    a.sessions.command(&a.device, &s, position).unwrap();
    a.sessions
        .command(&a.device, &s, SessionCommand::Pause)
        .unwrap();
    let t = b.create("Kitchen");
    deliver(&a, &b);
    // A waiting takeover is given up by continuing.
    assert_eq!(b.handoff(&s, &t), RemoteHandoff::Pending);

    let c = b
        .sessions
        .continue_from(&b.device, &s, Some("Den"))
        .unwrap();
    assert_ne!(c.id, s);
    assert_eq!(c.queue, ["t1", "t2", "t3"]);
    assert_eq!(c.cursor, Some(1));
    assert_eq!(c.position_ms, 42_000);
    assert_eq!(c.transport, Transport::Paused);
    assert_eq!(c.host_device_id, device_id_of(&b.device));
    assert_eq!(c.peer, None, "hosted here");
    assert_eq!(state(&b), Outgoing::Cancelled);
    assert_eq!(
        b.sessions.view(&b.device, &s).unwrap().peer.as_deref(),
        Some("a")
    );

    // The host comes back: it still owns its session, untouched, and sees the copy as
    // someone else's session. Nothing exists twice under one id.
    deliver(&b, &a);
    deliver(&a, &b);
    let source = a.sessions.get(&a.device, &s).unwrap().unwrap();
    assert_eq!(source.queue, ["t1", "t2", "t3"]);
    assert_eq!(source.position_ms, 42_000);
    assert_eq!(
        a.sessions.view(&a.device, &c.id).unwrap().peer.as_deref(),
        Some("b")
    );
    assert!(a.sessions.get(&a.device, &c.id).unwrap().is_none());
    assert!(b.sessions.get(&b.device, &s).unwrap().is_none());
    assert!(
        b.queue(&t).is_empty(),
        "the cancelled takeover never moved it"
    );
    let listed = |core: &Core| {
        let mut ids: Vec<String> = core
            .sessions
            .list_with_views(&core.device, true)
            .unwrap()
            .into_iter()
            .map(|session| session.id)
            .collect();
        ids.sort();
        ids
    };
    assert_eq!(
        listed(&a),
        listed(&b),
        "both cores list the same three sessions once"
    );
    assert_eq!(listed(&a).len(), 3);
}

#[test]
fn removal_marks_views_and_refuses_takeovers_to_and_from_the_removed_core() {
    let (a, b, s, t) = setup();
    let removed = BTreeSet::from(["a".to_string()]);
    let effects = b.sessions.settle_removed(&account(), &removed).unwrap();
    assert_eq!(effects.len(), 1, "the view changed");
    assert_eq!(
        b.handoff(&s, &t),
        RemoteHandoff::Refused(Refusal::HostRemoved)
    );
    assert_eq!(
        b.handoff(&s, &t),
        RemoteHandoff::Refused(Refusal::HostRemoved)
    );
    let peers = b.sessions.peer_sessions(&b.device);
    assert_eq!(peers[0].state, PeerHost::Removed);
    // Idempotent, and a later summary from before the removal keeps the mark.
    assert!(b
        .sessions
        .settle_removed(&account(), &removed)
        .unwrap()
        .is_empty());
    let add = SessionCommand::QueueAdd {
        track_ids: vec!["t3".into()],
        index: None,
    };
    a.sessions.command(&a.device, &s, add).unwrap();
    deliver(&a, &b);
    assert_eq!(
        b.sessions.peer_sessions(&b.device)[0].state,
        PeerHost::Removed
    );
    // Continuing from the view still works.
    assert_eq!(
        b.sessions.continue_from(&b.device, &s, None).unwrap().queue,
        ["t1", "t2", "t3"]
    );

    // The host refuses a request whose target core it knows is removed.
    let c = Core::new("c");
    let tc = c.create("C");
    deliver(&a, &c);
    c.handoff(&s, &tc);
    a.sessions
        .settle_removed(&account(), &BTreeSet::from(["c".to_string()]))
        .unwrap();
    deliver(&c, &a);
    assert_eq!(a.queue(&s), ["t1", "t2", "t3"]);
    deliver(&a, &c);
    assert_eq!(
        c.handoff(&s, &tc),
        RemoteHandoff::Refused(Refusal::HostRemoved)
    );
}

#[test]
fn a_view_is_reachable_only_while_its_host_answered_recently() {
    let a = Core::new("a");
    let b = Core::new("b");
    a.create("Desk");
    deliver(&a, &b);
    assert_eq!(
        b.sessions.peer_sessions(&b.device)[0].state,
        PeerHost::Unreachable
    );
    b.sessions
        .note_contact("a", Instant::now() + std::time::Duration::from_secs(60));
    assert_eq!(
        b.sessions.peer_sessions(&b.device)[0].state,
        PeerHost::Reachable
    );
    b.sessions.note_contact("a", Instant::now());
    assert_eq!(
        b.sessions.peer_sessions(&b.device)[0].state,
        PeerHost::Unreachable
    );
}

/// A returned release into a session that moved on: the queue is held as stranded.
fn stranded_on_a() -> (Core, Core, String) {
    let (a, b, s, t) = setup();
    deliver(&b, &a);
    a.play(&s, &["new"]);
    b.sessions.cancel_handoff(&b.device, &s, &t).unwrap();
    deliver(&b, &a);
    let held = a.sessions.stranded_queues(&a.device);
    assert_eq!(held.len(), 1);
    assert_eq!(held[0].carried.queue, ["t1", "t2"]);
    let id = held[0].id.clone();
    (a, b, id)
}

#[test]
fn a_stranded_queue_continues_once_and_a_repeat_returns_the_same_session() {
    let (a, _b, id) = stranded_on_a();
    let unresolved = a.sessions.unresolved(&account()).unwrap();
    let StrandedContinue::Created(first) = a
        .sessions
        .continue_stranded(&a.device, &id, "c-1", Some("Den"))
        .unwrap()
    else {
        panic!("created")
    };
    assert_eq!(first.queue, ["t1", "t2"]);
    assert_eq!(first.transport, Transport::Paused);
    assert_eq!(first.host_device_id, device_id_of(&a.device));
    assert!(a.sessions.stranded_queues(&a.device).is_empty(), "settled");
    assert_eq!(
        a.sessions.unresolved(&account()).unwrap(),
        unresolved,
        "the stranded entry no longer counts; the new session holds the queue instead"
    );
    // A lost reply: the same continue id returns the same session.
    assert!(matches!(
        a.sessions.continue_stranded(&a.device, &id, "c-1", None).unwrap(),
        StrandedContinue::Created(again) if again.id == first.id
    ));
    // A second continue is refused and names the session the first one made.
    assert_eq!(
        a.sessions
            .continue_stranded(&a.device, &id, "c-2", None)
            .unwrap(),
        StrandedContinue::AlreadyContinued(first.id.clone())
    );
    let sessions = a.sessions.list(&a.device, true).unwrap();
    assert_eq!(
        sessions.iter().filter(|s| s.queue == ["t1", "t2"]).count(),
        1
    );
}

#[test]
fn a_restart_between_the_settlement_and_the_new_session_finishes_it_once() {
    let (mut a, _b, id) = stranded_on_a();
    let decision = a
        .sessions
        .read_book(|d| d.account("default").unwrap().decisions.get(&id).cloned())
        .flatten()
        .unwrap();
    let ReleaseOutcome::Released { carried } = decision.release.outcome else {
        panic!("released")
    };
    // The durable book write happened; the process died before ProseQL had the row.
    a.sessions
        .commit_book(|d| {
            d.account_mut("default")
                .decisions
                .get_mut(&id)
                .unwrap()
                .returned = Some(Returned::Continued {
                session: "01CONTINUED".into(),
                continue_id: "c-1".into(),
            });
            d.intents.push(Intent {
                account: "default".into(),
                session: "01CONTINUED".into(),
                from_revision: 0,
                action: IntentAction::Create {
                    name: "Den".into(),
                    host_device: device_id_of(&a.device),
                    carried,
                },
            });
        })
        .unwrap();
    assert!(a.sessions.get(&a.device, "01CONTINUED").unwrap().is_none());
    a.restart();
    assert_eq!(a.queue("01CONTINUED"), ["t1", "t2"]);
    a.restart();
    let copies = a.sessions.list(&a.device, true).unwrap();
    assert_eq!(copies.iter().filter(|s| s.queue == ["t1", "t2"]).count(), 1);
    assert!(a.sessions.stranded_queues(&a.device).is_empty());
    assert!(matches!(
        a.sessions.continue_stranded(&a.device, &id, "c-1", None).unwrap(),
        StrandedContinue::Created(s) if s.id == "01CONTINUED"
    ));
    assert_eq!(
        a.sessions
            .continue_stranded(&a.device, &id, "c-2", None)
            .unwrap(),
        StrandedContinue::AlreadyContinued("01CONTINUED".into())
    );
}
