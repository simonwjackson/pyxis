//! Which session is this device's own on the core in use (PD15).
//!
//! A session has one host core for its life (D60). After the player switches cores, the
//! session it played on the old core is a read-only view here. When that view is newer
//! than every session this device has on this core and its host core is not reachable,
//! the player continues it (`session.continue`, D68): a new session here, with the view's
//! queue, cursor and position. The session the player holds right now follows it the same
//! way when its host is reachable too (PD16): the player just switched away from that
//! core, and its music must not jump back to an older session here. Any other view whose
//! host is reachable stays that core's session; the player lists it with the others.
use crate::core::session::{PeerHost, Session};

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Own {
    /// This device's newest session on the core in use.
    Local(String),
    /// Continue this view here.
    Continue(String),
    None,
}

fn time(s: &Session) -> i64 {
    chrono::DateTime::parse_from_rfc3339(&s.updated_at).map_or(0, |t| t.timestamp_millis())
}

/// `local`: this device's sessions the core in use hosts. `views`: this device's
/// sessions other cores host, with how the core in use sees each host.
/// `held`: the id of the session the player holds now (empty on launch).
pub(super) fn choose(local: &[&Session], views: &[(&Session, PeerHost)], held: &str) -> Own {
    let newest = local.iter().max_by_key(|s| time(s));
    let stranded = views
        .iter()
        .filter(|(s, host)| (*host != PeerHost::Reachable || s.id == held) && !s.queue.is_empty())
        .max_by_key(|(s, _)| time(s));
    match (newest, stranded) {
        (Some(mine), Some((view, _))) if time(view) > time(mine) => Own::Continue(view.id.clone()),
        (Some(mine), _) => Own::Local(mine.id.clone()),
        (None, Some((view, _))) => Own::Continue(view.id.clone()),
        (None, None) => Own::None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(id: &str, at: &str, queue: usize) -> Session {
        Session {
            id: id.into(),
            updated_at: at.into(),
            queue: vec!["t".into(); queue],
            ..Default::default()
        }
    }

    #[test]
    fn a_newer_stranded_view_is_continued_and_an_older_one_is_left() {
        let here = session("here", "2026-12-23T10:00:00Z", 3);
        let gone = session("gone", "2026-12-23T11:00:00+00:00", 5);
        let old = session("old", "2026-12-23T09:00:00Z", 5);
        let down = PeerHost::Unreachable;
        assert_eq!(
            choose(&[&here], &[(&gone, down)], ""),
            Own::Continue("gone".into())
        );
        assert_eq!(
            choose(&[&here], &[(&old, down)], ""),
            Own::Local("here".into())
        );
        assert_eq!(
            choose(&[], &[(&old, PeerHost::Removed)], ""),
            Own::Continue("old".into())
        );
        assert_eq!(choose(&[], &[], ""), Own::None);
    }

    #[test]
    fn a_view_whose_host_answers_or_holds_nothing_is_not_continued() {
        let here = session("here", "2026-12-23T10:00:00Z", 1);
        let live = session("live", "2026-12-23T11:00:00Z", 5);
        let empty = session("empty", "2026-12-23T12:00:00Z", 0);
        let views = [
            (&live, PeerHost::Reachable),
            (&empty, PeerHost::Unreachable),
        ];
        assert_eq!(choose(&[&here], &views, ""), Own::Local("here".into()));
        assert_eq!(choose(&[], &views, ""), Own::None);
        assert_eq!(
            choose(&[], &views, "empty"),
            Own::None,
            "no queue to follow"
        );
    }

    /// asama, 2026-12-25: after a switch to unzen, the session the player held on asama
    /// was a view whose host answered, so the player had no session at all. And after the
    /// return to asama (PD16) the session it played on unzen must win over the older one
    /// it left on asama, or the music jumps back.
    #[test]
    fn the_held_session_follows_a_switch_even_when_its_host_answers() {
        let reachable = PeerHost::Reachable;
        let held = session("held", "2026-12-25T16:20:00Z", 14);
        assert_eq!(
            choose(&[], &[(&held, reachable)], "held"),
            Own::Continue("held".into())
        );
        let left = session("left", "2026-12-25T16:00:00Z", 14);
        assert_eq!(
            choose(&[&left], &[(&held, reachable)], "held"),
            Own::Continue("held".into())
        );
        let newer = session("newer", "2026-12-25T17:00:00Z", 2);
        assert_eq!(
            choose(&[&newer], &[(&held, reachable)], "held"),
            Own::Local("newer".into()),
            "a newer session here still wins"
        );
        assert_eq!(
            choose(&[&left], &[(&held, reachable)], "other"),
            Own::Local("left".into()),
            "a view the player does not hold stays listed"
        );
    }

    #[test]
    fn the_newest_of_several_local_sessions_is_the_own_one() {
        let a = session("a", "2026-12-23T10:00:00Z", 1);
        let b = session("b", "2026-12-23T12:00:00Z", 1);
        assert_eq!(choose(&[&a, &b], &[], ""), Own::Local("b".into()));
    }
}
