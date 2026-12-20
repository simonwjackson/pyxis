use super::*;
use crate::federation::identity::NodeKey;
use crate::federation::records::{heads, AccountKey, Basis};

struct Core {
    _dir: tempfile::TempDir,
    key: NodeKey,
    log: Log,
}

fn core() -> Core {
    let dir = tempfile::tempdir().unwrap();
    let key = NodeKey::load_or_create(dir.path()).unwrap();
    Core {
        _dir: dir,
        key,
        log: Log::default(),
    }
}

const ACCOUNT: AccountKey = AccountKey([1; 32]);

impl Core {
    fn id(&self) -> NodeId {
        self.key.id()
    }

    fn put(&mut self, subject: NodeId, value: MemberValue) -> Record {
        let key = subject.to_string();
        let parents = heads(&self.log.by_key(DOMAIN, &key))
            .into_iter()
            .map(|r| r.version.clone())
            .collect();
        self.log.write(
            &self.key,
            ACCOUNT,
            DOMAIN,
            &key,
            value.encode(),
            &Basis::Supersedes(parents),
        )
    }

    fn found(&mut self) {
        let value = admission("founder", 1, vec![], &self.log);
        self.put(self.id(), value);
    }

    fn admit(&mut self, other: &Core) {
        let since = other
            .log
            .next_seq(&other.id())
            .max(self.log.next_seq(&other.id()));
        let value = admission("peer", since, vec![], &self.log);
        self.put(other.id(), value);
    }

    fn remove(&mut self, other: NodeId) {
        self.remove_reported(other, 0);
    }

    fn remove_reported(&mut self, other: NodeId, reported: u64) {
        let value = removal(&other, &self.log, reported);
        self.put(other, value);
    }

    fn data(&mut self, key: &str) -> Record {
        self.log.write(
            &self.key,
            ACCOUNT,
            "listen",
            key,
            vec![],
            &Basis::Independent,
        )
    }

    fn pull(&mut self, from: &Core) {
        loop {
            let missing = from.log.above(&self.log.held(), usize::MAX);
            let before = self.log.len();
            for record in missing {
                self.log.append(record);
            }
            if self.log.len() == before {
                break;
            }
        }
    }

    fn roster(&self, founder: &Core) -> Roster {
        Roster::evaluate(&founder.id(), &self.log)
    }
}

#[test]
fn the_founder_and_its_admissions_are_members() {
    let mut a = core();
    let mut b = core();
    a.found();
    a.admit(&b);
    b.pull(&a);
    let roster = b.roster(&a);
    assert!(roster.is_member(&a.id()) && roster.is_member(&b.id()));
    let record = b.data("listen-1");
    assert!(roster.authorized(&b.id(), record.seq));
}

#[test]
fn a_self_admission_by_anyone_else_is_not_a_root() {
    let mut a = core();
    let mut intruder = core();
    a.found();
    let value = admission("me", 1, vec![], &intruder.log);
    intruder.put(intruder.id(), value);
    a.pull(&intruder);
    let roster = a.roster(&a);
    assert!(!roster.is_member(&intruder.id()));
    assert!(roster.is_member(&a.id()));
    // Evaluated with the intruder as the claimed founder, nothing is a member.
    assert!(Roster::evaluate(&intruder.id(), &a.log).members().len() <= 1);
}

#[test]
fn a_removal_cuts_at_the_removers_view() {
    let (mut a, mut c) = (core(), core());
    a.found();
    a.admit(&c);
    c.pull(&a);
    let before = c.data("before");
    a.pull(&c);
    a.remove(c.id());
    let after = c.data("after");
    a.pull(&c);
    let roster = a.roster(&a);
    assert!(!roster.is_member(&c.id()));
    assert!(roster.authorized(&c.id(), before.seq));
    assert!(!roster.authorized(&c.id(), after.seq));
    assert_eq!(roster.removed(), vec![c.id()]);
}

#[test]
fn an_admission_by_a_removed_member_is_refused_even_when_it_did_not_know() {
    let (mut a, mut s, n) = (core(), core(), core());
    a.found();
    a.admit(&s);
    s.pull(&a);
    a.pull(&s);
    a.remove(s.id());
    // S has not seen its removal and admits N.
    s.admit(&n);
    a.pull(&s);
    let roster = a.roster(&a);
    assert!(!roster.is_member(&n.id()));
    assert!(!roster.is_member(&s.id()));
    // S's own view, before it learns, still shows N; once it pulls A, it does not.
    assert!(s.roster(&a).is_member(&n.id()));
    s.pull(&a);
    assert!(!s.roster(&a).is_member(&n.id()));
}

#[test]
fn a_fresh_admission_after_removal_opens_a_new_interval() {
    let (mut a, mut c) = (core(), core());
    a.found();
    a.admit(&c);
    c.pull(&a);
    a.remove(c.id());
    let gap = c.data("while-removed");
    a.pull(&c);
    a.admit(&c);
    let back = c.data("after-return");
    a.pull(&c);
    let roster = a.roster(&a);
    assert!(roster.is_member(&c.id()));
    assert!(!roster.authorized(&c.id(), gap.seq));
    assert!(roster.authorized(&c.id(), back.seq));
}

#[test]
fn a_removal_written_after_seeing_its_own_removal_has_no_effect() {
    let (mut a, mut b, mut c) = (core(), core(), core());
    a.found();
    a.admit(&b);
    a.admit(&c);
    b.pull(&a);
    c.pull(&a);
    a.remove(c.id());
    c.pull(&a);
    c.remove(b.id());
    a.pull(&c);
    let roster = a.roster(&a);
    assert!(roster.is_member(&b.id()));
    assert!(!roster.is_member(&c.id()));
}

#[test]
fn concurrent_removals_of_each_other_both_take_effect() {
    let (mut a, mut b, mut c) = (core(), core(), core());
    a.found();
    a.admit(&b);
    a.admit(&c);
    b.pull(&a);
    c.pull(&a);
    b.remove(c.id());
    c.remove(b.id());
    a.pull(&b);
    a.pull(&c);
    b.pull(&c);
    c.pull(&b);
    for view in [&a, &b, &c] {
        let roster = view.roster(&a);
        assert!(roster.is_member(&a.id()));
        assert!(!roster.is_member(&b.id()));
        assert!(!roster.is_member(&c.id()));
    }
}

/// A gone core's last writes reached member B but not the remover A. A's removal counts
/// what B reported holding (D98), so B and everyone else keep them, rather than every
/// member that learns the removal first rejecting them.
#[test]
fn a_removal_keeps_what_another_member_reported_holding() {
    let (mut a, mut b, mut c) = (core(), core(), core());
    a.found();
    a.admit(&b);
    a.admit(&c);
    b.pull(&a);
    c.pull(&a);
    let last = c.data("last-before-going");
    b.pull(&c);
    let reported = b.log.held()[&c.id()];
    a.remove_reported(c.id(), reported);
    b.pull(&a);
    a.pull(&b);
    for core in [&a, &b] {
        let roster = core.roster(&a);
        assert!(!roster.is_member(&c.id()));
        assert!(
            roster.authorized(&c.id(), last.seq),
            "the write B already held stays"
        );
    }
}
