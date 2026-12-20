//! Cross-core sessions on real stores, one per core. `deliver` hands one core's export
//! to another through the same entry points the federation domain calls, so these tests
//! cover ownership, handoff and recovery without the network.

use super::*;
use crate::accounts::{Accounts, Principal};
use crate::db::store::Store;
use crate::sessions::book::Refusal;
use crate::sessions::federated::Effect;
use crate::sessions::sleep::SleepTimer;
use crate::sessions::{SessionCommand, Transport};

struct Core {
    dir: tempfile::TempDir,
    node: String,
    sessions: Sessions,
    /// Device that hosts this core's sessions.
    device: AuthContext,
}

fn device(id: &str) -> AuthContext {
    AuthContext {
        account_id: AccountId::new("default"),
        principal: Principal::Device { id: id.into() },
    }
}

fn account() -> AccountId {
    AccountId::new("default")
}

fn open(dir: &std::path::Path, node: &str) -> Sessions {
    let store = Store::open(dir).unwrap();
    Accounts::open(store.clone()).unwrap();
    let sessions = Sessions::open(store);
    sessions.recover().unwrap();
    sessions.federate(node).unwrap();
    sessions
}

impl Core {
    fn new(node: &str) -> Core {
        let dir = tempfile::tempdir().unwrap();
        let sessions = open(dir.path(), node);
        let device = device(&format!("{node}-device"));
        sessions.attach_device(&device_id_of(&device));
        Core {
            dir,
            node: node.into(),
            sessions,
            device,
        }
    }

    /// Stop the process without a goodbye and start it again on the same disk.
    fn restart(&mut self) {
        let fresh = open(self.dir.path(), &self.node);
        fresh.attach_device(&device_id_of(&self.device));
        self.sessions = fresh;
    }

    fn create(&self, name: &str) -> String {
        self.sessions.create(&self.device, name).unwrap().id
    }

    fn play(&self, id: &str, tracks: &[&str]) {
        let tracks = tracks.iter().map(|t| t.to_string()).collect();
        let add = SessionCommand::QueueAdd {
            track_ids: tracks,
            index: None,
        };
        self.sessions.command(&self.device, id, add).unwrap();
        self.sessions
            .command(&self.device, id, SessionCommand::Play)
            .unwrap();
    }

    fn queue(&self, id: &str) -> Vec<String> {
        self.sessions.get(&self.device, id).unwrap().unwrap().queue
    }

    fn handoff(&self, source: &str, target: &str) -> RemoteHandoff {
        self.sessions
            .request_handoff(&self.device, source, target)
            .unwrap()
            .0
    }
}

fn device_id_of(auth: &AuthContext) -> String {
    match &auth.principal {
        Principal::Device { id } => id.clone(),
        Principal::ApiToken { id, .. } => id.clone(),
    }
}

/// Everything `from` exports, projected on `to`. Returns the effects and conflicts.
fn deliver(from: &Core, to: &Core) -> (Vec<Effect>, Vec<String>) {
    let exported = from
        .sessions
        .federated_export(&account(), &from.node)
        .unwrap();
    let (mut effects, mut conflicts) = (Vec::new(), Vec::new());
    let mut take = |result: Result<(Projected, Vec<Effect>), SessionError>| {
        let (projected, more) = result.unwrap();
        if let Projected::Conflict(reason) = projected {
            conflicts.push(reason);
        }
        effects.extend(more);
    };
    let me = to.node.as_str();
    for summary in exported.summaries {
        take(to.sessions.apply_summary(&account(), me, summary));
    }
    for request in &exported.requests {
        take(to.sessions.decide_request(&account(), me, request));
    }
    for release in &exported.releases {
        take(to.sessions.settle_release(&account(), me, release));
    }
    for accept in &exported.accepts {
        take(
            to.sessions
                .note_accept(&account(), accept)
                .map(|p| (p, Vec::new())),
        );
    }
    (effects, conflicts)
}

#[test]
fn a_peer_sees_a_read_only_view_that_absence_never_removes() {
    let a = Core::new("a");
    let b = Core::new("b");
    let s = a.create("Desk");
    a.play(&s, &["t1", "t2"]);
    deliver(&a, &b);
    let view = b.sessions.view(&b.device, &s).expect("view");
    assert_eq!(view.peer.as_deref(), Some("a"));
    assert_eq!(view.queue, ["t1", "t2"]);
    assert!(!view.reachable, "a view is never commandable from here");
    assert!(
        b.sessions.get(&b.device, &s).unwrap().is_none(),
        "not hosted here"
    );
    assert!(b
        .sessions
        .command(&b.device, &s, SessionCommand::Pause)
        .is_err());
    // B's own expiry and an export that lacks the session delete nothing.
    b.sessions
        .expire_unreachable(chrono::Utc::now() + chrono::Duration::days(60), |_, _| {
            panic!("a view must not expire")
        })
        .unwrap();
    deliver(&Core::new("c"), &b);
    assert!(b.sessions.view(&b.device, &s).is_some());
}

#[test]
fn only_an_explicit_tombstone_retires_a_view() {
    let a = Core::new("a");
    let b = Core::new("b");
    let s = a.create("Desk");
    deliver(&a, &b);
    a.sessions.retire(&a.device, &s).unwrap();
    let (effects, _) = deliver(&a, &b);
    assert!(effects.contains(&Effect::Retired(account(), s.clone())));
    assert!(b.sessions.view(&b.device, &s).is_none());
}

/// Hand `s` on A to a fresh session on B and run every step once.
fn handed_off(a: &Core, b: &Core) -> (String, String) {
    let s = a.create("Desk");
    a.play(&s, &["t1", "t2"]);
    let t = b.create("Kitchen");
    deliver(a, b);
    assert_eq!(b.handoff(&s, &t), RemoteHandoff::Pending);
    let (effects, _) = deliver(b, a);
    assert!(effects
        .iter()
        .any(|e| matches!(e, Effect::StopHost(_, session) if session.id == s)));
    assert!(
        a.queue(&s).is_empty(),
        "the source holds nothing after its release"
    );
    deliver(a, b);
    (s, t)
}

#[test]
fn a_handoff_moves_the_queue_once_and_every_repeat_is_harmless() {
    let a = Core::new("a");
    let b = Core::new("b");
    let (s, t) = handed_off(&a, &b);
    assert_eq!(b.queue(&t), ["t1", "t2"]);
    assert!(
        matches!(b.handoff(&s, &t), RemoteHandoff::Ready(ref target) if target.queue == ["t1", "t2"])
    );
    // Double request, double release, double accept: nothing moves twice.
    let before = b.sessions.get(&b.device, &t).unwrap().unwrap().revision;
    deliver(&b, &a);
    deliver(&a, &b);
    deliver(&b, &a);
    assert_eq!(
        b.sessions.get(&b.device, &t).unwrap().unwrap().revision,
        before
    );
    let requests = b
        .sessions
        .read_book(|d| d.account("default").unwrap().requests.len())
        .unwrap();
    assert_eq!(requests, 1, "a repeated call is the same request");
    assert_eq!(a.sessions.unresolved(&account()).unwrap(), 0);
}

#[test]
fn two_targets_asking_for_one_epoch_get_one_release_and_one_refusal() {
    let a = Core::new("a");
    let b = Core::new("b");
    let c = Core::new("c");
    let s = a.create("Desk");
    a.play(&s, &["t1"]);
    let tb = b.create("B");
    let tc = c.create("C");
    deliver(&a, &b);
    deliver(&a, &c);
    // Both ask while A cannot hear either.
    assert_eq!(b.handoff(&s, &tb), RemoteHandoff::Pending);
    assert_eq!(c.handoff(&s, &tc), RemoteHandoff::Pending);
    deliver(&b, &a);
    deliver(&c, &a);
    deliver(&a, &b);
    deliver(&a, &c);
    assert_eq!(b.queue(&tb), ["t1"]);
    assert!(c.queue(&tc).is_empty());
    assert_eq!(
        c.handoff(&s, &tc),
        RemoteHandoff::Refused(Refusal::Superseded)
    );
    // Reported once; asking again is a new request at the epoch C now sees.
    assert_eq!(c.handoff(&s, &tc), RemoteHandoff::Pending);
}

#[test]
fn a_local_handoff_on_the_host_supersedes_a_waiting_remote_request() {
    let a = Core::new("a");
    let b = Core::new("b");
    let s = a.create("Desk");
    let s2 = a.create("Den");
    a.play(&s, &["t1"]);
    let t = b.create("Kitchen");
    deliver(&a, &b);
    assert_eq!(b.handoff(&s, &t), RemoteHandoff::Pending);
    a.sessions.handoff(&a.device, &s, &s2).unwrap();
    deliver(&b, &a);
    deliver(&a, &b);
    assert_eq!(a.queue(&s2), ["t1"]);
    assert!(b.queue(&t).is_empty());
    assert_eq!(
        b.handoff(&s, &t),
        RemoteHandoff::Refused(Refusal::Superseded)
    );
}

#[test]
fn a_host_device_that_cannot_be_told_to_stop_keeps_its_queue() {
    let a = Core::new("a");
    let b = Core::new("b");
    let s = a.create("Desk");
    a.play(&s, &["t1"]);
    let t = b.create("Kitchen");
    deliver(&a, &b);
    a.sessions.detach_device(&device_id_of(&a.device));
    b.handoff(&s, &t);
    deliver(&b, &a);
    deliver(&a, &b);
    assert_eq!(a.queue(&s), ["t1"]);
    assert_eq!(
        b.handoff(&s, &t),
        RemoteHandoff::Refused(Refusal::SourceUnreachable)
    );
    a.sessions.attach_device(&device_id_of(&a.device));
    assert_eq!(b.handoff(&s, &t), RemoteHandoff::Pending, "a new attempt");
    deliver(&b, &a);
    deliver(&a, &b);
    assert_eq!(b.queue(&t), ["t1"]);
}

#[test]
fn a_crash_after_the_durable_release_finishes_it_at_start() {
    let mut a = Core::new("a");
    let b = Core::new("b");
    let s = a.create("Desk");
    a.play(&s, &["t1"]);
    let t = b.create("Kitchen");
    deliver(&a, &b);
    b.handoff(&s, &t);
    // A writes its release and the intent, then dies before ProseQL changes.
    let request = b
        .sessions
        .federated_export(&account(), "b")
        .unwrap()
        .requests
        .remove(0);
    let record = a
        .sessions
        .store
        .get::<SessionRecord>(schema::SESSIONS, &account(), &s)
        .unwrap()
        .unwrap();
    let id = request.id();
    let release = Release {
        request: id.clone(),
        source_host: "a".into(),
        source_session: s.clone(),
        target_host: "b".into(),
        target_session: t.clone(),
        epoch: 1,
        outcome: ReleaseOutcome::Released {
            carried: carried(&record),
        },
    };
    a.sessions
        .commit_book(|d| {
            let book = d.account_mut("default");
            book.epochs.insert(s.clone(), 1);
            book.decisions.insert(
                id.clone(),
                Decision {
                    release,
                    accepted: false,
                },
            );
            d.intents.push(Intent {
                account: "default".into(),
                session: s.clone(),
                from_revision: record.revision,
                action: IntentAction::Idle,
            });
        })
        .unwrap();
    assert_eq!(a.queue(&s), ["t1"], "the crash happened before ProseQL");
    a.restart();
    assert!(
        a.queue(&s).is_empty(),
        "start finishes the promised release"
    );
    deliver(&b, &a);
    deliver(&a, &b);
    assert_eq!(b.queue(&t), ["t1"]);
}

#[test]
fn a_target_that_crashes_between_release_and_accept_accepts_after_restart() {
    let a = Core::new("a");
    let mut b = Core::new("b");
    let s = a.create("Desk");
    a.play(&s, &["t1"]);
    let t = b.create("Kitchen");
    deliver(&a, &b);
    b.handoff(&s, &t);
    deliver(&b, &a);
    assert!(a.queue(&s).is_empty());
    // B dies before the release reaches it, comes back, then hears it.
    b.restart();
    assert_eq!(
        b.handoff(&s, &t),
        RemoteHandoff::Pending,
        "a timeout is not a release"
    );
    deliver(&a, &b);
    assert_eq!(b.queue(&t), ["t1"]);
}

#[test]
fn a_target_that_crashes_after_its_durable_accept_fills_the_session_at_start() {
    let a = Core::new("a");
    let mut b = Core::new("b");
    let s = a.create("Desk");
    a.play(&s, &["t1"]);
    let t = b.create("Kitchen");
    deliver(&a, &b);
    b.handoff(&s, &t);
    deliver(&b, &a);
    let release = a
        .sessions
        .federated_export(&account(), "a")
        .unwrap()
        .releases
        .remove(0);
    let ReleaseOutcome::Released { carried } = release.outcome.clone() else {
        panic!("released")
    };
    let revision = b.sessions.get(&b.device, &t).unwrap().unwrap().revision;
    b.sessions
        .commit_book(|d| {
            let r = d
                .account_mut("default")
                .requests
                .values_mut()
                .next()
                .unwrap();
            r.state = Outgoing::Accepted { epoch: 1 };
            d.intents.push(Intent {
                account: "default".into(),
                session: t.clone(),
                from_revision: revision,
                action: IntentAction::Carry { carried },
            });
        })
        .unwrap();
    b.restart();
    assert_eq!(b.queue(&t), ["t1"]);
    // A replay of the release and a second start change nothing.
    deliver(&a, &b);
    b.restart();
    assert_eq!(b.queue(&t), ["t1"]);
    assert_eq!(
        b.sessions.get(&b.device, &t).unwrap().unwrap().revision,
        revision + 1
    );
}

#[test]
fn late_commands_from_the_old_host_never_revive_the_released_queue() {
    let a = Core::new("a");
    let b = Core::new("b");
    let s = a.create("Desk");
    a.play(&s, &["t1", "t2"]);
    let timer = SleepTimer::new(None, Some(30), 0, chrono::Utc::now()).unwrap();
    let timer_id = timer.id.clone();
    a.sessions
        .set_device_sleep(&a.device, &s, SessionCommand::SleepSet(Ok(timer)), None)
        .unwrap();
    let t = b.create("Kitchen");
    deliver(&a, &b);
    b.handoff(&s, &t);
    deliver(&b, &a);
    deliver(&a, &b);
    // The timer moved with the music; the old host's late reports do nothing.
    assert_eq!(
        b.sessions
            .get(&b.device, &t)
            .unwrap()
            .unwrap()
            .sleep_timer
            .map(|t| t.id),
        Some(timer_id.clone())
    );
    let late = [
        SessionCommand::TrackEnded,
        SessionCommand::SleepStop(timer_id),
        SessionCommand::Play,
    ];
    for command in late {
        assert!(a.sessions.command(&a.device, &s, command).is_err());
    }
    let _ = a.sessions.command(
        &a.device,
        &s,
        SessionCommand::PositionReport {
            position_ms: 90_000,
            duration_ms: None,
        },
    );
    let source = a.sessions.get(&a.device, &s).unwrap().unwrap();
    assert!(source.queue.is_empty());
    assert_ne!(source.transport, Transport::Playing);
    assert_eq!(b.queue(&t), ["t1", "t2"]);
}

#[test]
fn a_stale_peer_with_an_old_epoch_is_refused_and_never_moves_a_view_back() {
    let a = Core::new("a");
    let b = Core::new("b");
    let c = Core::new("c");
    let s = a.create("Desk");
    a.play(&s, &["t1"]);
    let tc = c.create("C");
    deliver(&a, &c);
    let old = a
        .sessions
        .federated_export(&account(), "a")
        .unwrap()
        .summaries;
    let tb = b.create("B");
    deliver(&a, &b);
    b.handoff(&s, &tb);
    deliver(&b, &a);
    deliver(&a, &b);
    // C was away the whole time and still sees epoch 0.
    assert_eq!(c.sessions.view(&c.device, &s).unwrap().queue, ["t1"]);
    c.handoff(&s, &tc);
    deliver(&c, &a);
    deliver(&a, &c);
    assert_eq!(
        c.handoff(&s, &tc),
        RemoteHandoff::Refused(Refusal::Superseded)
    );
    assert!(c.queue(&tc).is_empty());
    let now = c.sessions.view(&c.device, &s).unwrap();
    assert!(now.queue.is_empty(), "C learned epoch 1");
    // An old summary that arrives late is ignored.
    for summary in old {
        c.sessions.apply_summary(&account(), "c", summary).unwrap();
    }
    assert!(c.sessions.view(&c.device, &s).unwrap().queue.is_empty());
}

#[test]
fn a_release_to_a_busy_target_waits_and_is_accepted_once_it_is_idle() {
    let a = Core::new("a");
    let b = Core::new("b");
    let s = a.create("Desk");
    a.play(&s, &["t1"]);
    let t = b.create("Kitchen");
    deliver(&a, &b);
    b.handoff(&s, &t);
    b.play(&t, &["mine"]);
    deliver(&b, &a);
    let (_, conflicts) = deliver(&a, &b);
    assert_eq!(conflicts.len(), 1, "the waiting release is listed");
    assert_eq!(b.queue(&t), ["mine"]);
    assert_eq!(b.handoff(&s, &t), RemoteHandoff::TargetBusy);
    assert_eq!(b.sessions.unresolved(&account()).unwrap(), 2);
    b.sessions
        .command(&b.device, &t, SessionCommand::QueueClear)
        .unwrap();
    assert!(matches!(b.handoff(&s, &t), RemoteHandoff::Ready(_)));
    assert_eq!(b.queue(&t), ["t1"]);
}

#[test]
fn a_request_for_a_retired_session_is_refused() {
    let a = Core::new("a");
    let b = Core::new("b");
    let s = a.create("Desk");
    let t = b.create("Kitchen");
    deliver(&a, &b);
    b.handoff(&s, &t);
    a.sessions.retire(&a.device, &s).unwrap();
    deliver(&b, &a);
    deliver(&a, &b);
    let refused = a
        .sessions
        .read_book(|d| {
            d.account("default")
                .unwrap()
                .decisions
                .values()
                .next()
                .cloned()
        })
        .flatten()
        .unwrap();
    assert_eq!(
        refused.release.outcome,
        ReleaseOutcome::Refused {
            reason: Refusal::Retired
        }
    );
    // The tombstone removed the view, so asking again names an unknown session.
    assert!(matches!(
        b.sessions.request_handoff(&b.device, &s, &t),
        Err(SessionError::UnknownSession)
    ));
}

#[test]
fn one_speaker_has_one_host_core_and_two_are_listed_not_settled_silently() {
    let a = Core::new("a");
    let b = Core::new("b");
    let speaker = super::super::OutputBinding {
        plugin_id: "sonos".into(),
        target_id: "RINCON_1".into(),
    };
    let s = a
        .sessions
        .create_output(&a.device, "Living room", speaker.clone())
        .unwrap()
        .id;
    deliver(&a, &b);
    assert!(matches!(
        b.sessions.create_output(&b.device, "Living room", speaker.clone()),
        Err(SessionError::OutputHeldByPeer(host)) if host == "a"
    ));
    // A view of an output session is never moved by a handoff.
    let t = b.create("Kitchen");
    assert_eq!(b.handoff(&s, &t), RemoteHandoff::OutputUnsupported);

    // During a partition C cannot see A's claim and hosts the speaker too.
    let c = Core::new("c");
    c.sessions
        .create_output(&c.device, "Living room", speaker)
        .unwrap();
    let (_, conflicts) = deliver(&a, &c);
    assert_eq!(conflicts.len(), 1, "{conflicts:?}");
    assert!(conflicts[0].contains("sonos/RINCON_1"));
}
