//! Minimal reproducers of the defects the campaign found, each shrunk from a failing
//! seed and kept as a plan, so a later change of the generator cannot lose them. Each one
//! failed before its fix and passes after it.

use super::gen::{ListenKind, Plan, Step, GENERATOR};

fn plan(seed: u64, cores: u8, steps: Vec<Step>) -> Plan {
    Plan {
        seed,
        generator: GENERATOR.to_string(),
        cores,
        steps,
    }
}

/// D100, then D120, from seed 83: a core restarted from an older copy of its disk wrote a
/// new listen at a log position its peer already held with other content. Both sides kept
/// the other record only as equivocation evidence, so each lost one acknowledged listen.
/// Since D120 every start writes on a fresh lane, so the two records never share a
/// position and both replicate.
pub(super) fn restored_disk_forks_its_log() -> Plan {
    plan(
        83,
        3,
        vec![
            Step::Snapshot { core: 0 },
            Step::Round { from: 0, to: 2 },
            Step::RestoreStale { core: 0 },
            Step::Listen {
                client: 0,
                kind: ListenKind::Distinct,
            },
            Step::Round { from: 0, to: 2 },
        ],
    )
}

/// D98, from seed 107: a bookmark written on a core that was then switched off reached
/// one survivor; the survivor that removed the gone core had not received it, so its
/// removal cut the write off on every core, also where a client had acknowledged it.
pub(super) fn removal_rejects_what_a_survivor_held() -> Plan {
    plan(
        107,
        3,
        vec![
            Step::CrashNow { core: 0 },
            Step::Bookmark {
                core: 1,
                account: 0,
                track: 5,
                add: true,
            },
            Step::Gossip,
            Step::Destroy { core: 2 },
            Step::Bookmark {
                core: 0,
                account: 0,
                track: 1,
                add: true,
            },
        ],
    )
}

/// D99, from seed 92: an original was published, withdrawn and granted again; the grant
/// reported it permitted while its signed withdrawal kept every peer from copying it.
pub(super) fn a_regrant_after_withdrawal_copies_nothing() -> Plan {
    plan(
        92,
        4,
        vec![
            Step::AlbumAdd {
                core: 0,
                account: 1,
                external: 1,
            },
            Step::MediaPublish {
                core: 0,
                account: 1,
                track: 6,
            },
            Step::MediaWithdraw {
                core: 2,
                account: 1,
                file: 5,
            },
            Step::MediaGrant {
                core: 0,
                account: 1,
                file: 3,
            },
        ],
    )
}

/// D101, from seed 46: a client's listen reached a core that was then removed, past the
/// removal's cut. The client sent it again to a current member, which acknowledged it,
/// but never exported it: the removed core's post-removal record of the same value
/// counted as carrying it. No other member ever received it.
pub(super) fn a_client_resend_after_its_core_was_removed_is_exported() -> Plan {
    plan(
        46,
        5,
        vec![
            Step::Listen {
                client: 0,
                kind: ListenKind::SameIdOtherPayload,
            },
            Step::AlbumAdd {
                core: 0,
                account: 1,
                external: 1,
            },
            Step::Remove {
                core: 3,
                account: 1,
                target: 1,
            },
            Step::AlbumTags {
                core: 0,
                account: 1,
                album: 6,
                add: true,
            },
            Step::Listen {
                client: 6,
                kind: ListenKind::Duplicate,
            },
            Step::Round { from: 1, to: 2 },
        ],
    )
}

/// D120, from seed 589 (generator 1), once limit G: the restored core hears first a member
/// that missed its newest record r (which reached only c2), then records a listen. Before
/// lanes it wrote that listen at r.s position: c2 never got the listen, c0 and c1 never got
/// r, and no core listed the fork. Now both records replicate to every member.
pub(super) fn restored_disk_hears_a_stale_member_first() -> Plan {
    plan(
        589,
        3,
        vec![
            Step::Snapshot { core: 0 },
            Step::Round { from: 0, to: 2 },
            Step::RestoreStale { core: 0 },
            Step::Listen {
                client: 0,
                kind: ListenKind::Distinct,
            },
        ],
    )
}

/// D123, from seed 537 (generator 3), shrunk by the campaign worker: a core restored from a
/// copy taken before a tag edit edits the same album's tags again. Its stored replica origin
/// and counters came back with the disk, so it gave a new add the dot the forgotten edit
/// had used; every core then read that add as already removed and lost an acknowledged
/// tag. Lanes alone did not fix it; tag dots now take a per-start origin.
pub(super) fn a_restored_core_never_reuses_a_tag_dot() -> Plan {
    plan(
        537,
        5,
        vec![
            Step::AlbumAdd {
                core: 1,
                account: 0,
                external: 3,
            },
            Step::Snapshot { core: 1 },
            Step::AlbumTags {
                core: 1,
                account: 0,
                album: 6,
                add: false,
            },
            Step::Gossip,
            Step::RestoreStale { core: 1 },
            Step::AlbumTags {
                core: 1,
                account: 0,
                album: 4,
                add: false,
            },
        ],
    )
}

/// D102, from seed 272: a listen id used by both accounts was a listed collision on the
/// cores that hold both; a person resolved the key, and those cores dropped the listing
/// although they still could not import the chosen payload.
pub(super) fn a_resolved_collision_stays_listed() -> Plan {
    plan(
        272,
        5,
        vec![
            Step::Listen {
                client: 0,
                kind: ListenKind::Distinct,
            },
            Step::Listen {
                client: 4,
                kind: ListenKind::Distinct,
            },
            Step::Listen {
                client: 6,
                kind: ListenKind::Distinct,
            },
            Step::Listen {
                client: 7,
                kind: ListenKind::Distinct,
            },
            Step::Listen {
                client: 7,
                kind: ListenKind::SameIdOtherPayload,
            },
            Step::Gossip,
            Step::Resolve {
                core: 3,
                account: 1,
                pick: 4,
            },
        ],
    )
}

/// Limit B, the pattern of seeds 267, 2966, 3389, 4761 and 9632 (generator 3): a core's
/// listen reaches one survivor, the core goes for good, and the other survivor, which never
/// received the listen, removes it below that listen. The member that lacks the listen
/// must show it to a person in `account.conflicts.list` as a post-removal record with its
/// event id, device and time (D103); the oracle accepts the outcome only then.
pub(super) fn a_cut_listen_is_listed_where_it_is_missing() -> Plan {
    plan(
        267,
        3,
        vec![
            Step::Listen {
                client: 0,
                kind: ListenKind::Distinct,
            },
            Step::Round { from: 0, to: 1 },
            Step::Destroy { core: 0 },
            Step::Remove {
                core: 1,
                account: 0,
                target: 0,
            },
        ],
    )
}

/// D104, from seed 677 (generator 3): c1 tags an album, c0 removes it and crashes during
/// the call, c3 removes it too on the same basis (it never heard the tag). The two removals
/// are byte-identical; c0's record carried c3's, so the engine wrote none for c3, but c3's
/// pending removal waited for a record of its own and held the key: c3 never showed the
/// album that the removal-versus-edit rule keeps (D56), nor the conflict.
pub(super) fn a_removal_another_core_made_identically_settles() -> Plan {
    plan(
        677,
        4,
        vec![
            Step::AlbumAdd {
                core: 1,
                account: 0,
                external: 0,
            },
            Step::Gossip,
            Step::AlbumTags {
                core: 1,
                account: 0,
                album: 5,
                add: true,
            },
            Step::Destroy { core: 2 },
            Step::Crash { core: 0, after: 5 },
            Step::AlbumRemove {
                core: 0,
                account: 0,
                album: 0,
            },
            Step::DeviceContinue { client: 6, core: 3 },
            Step::MediaPass { core: 0 },
            Step::AlbumRemove {
                core: 1,
                account: 0,
                album: 1,
            },
        ],
    )
}

/// Limit B for a library and media write, from seed 147 (generator 3): c0 and c3 add one
/// album apart, each imports a file, they meet and merge on c3's smaller album id, and c3
/// goes for good. c1, which never heard of the merge, removes c3 below its records. The
/// album settles on c0's own id, and c3's manifest is never copied. Each member must show
/// c3's cut records in `account.conflicts.list` (D103).
pub(super) fn a_cut_album_and_manifest_are_listed() -> Plan {
    plan(
        147,
        4,
        vec![
            Step::AliasMerge {
                a: 3,
                b: 3,
                account: 0,
                retire: 3,
            },
            Step::Remove {
                core: 1,
                account: 0,
                target: 3,
            },
        ],
    )
}

/// D105, from seed 2779 (generator 3): c0 removes c2, c2 (not yet told) creates a session,
/// and c2 pairs again. Its session summary was written past the removal's cut, and its own
/// unauthorized record counted as carrying the summary, so c2 never wrote it again and no
/// member ever had a view of the session of a current member.
pub(super) fn a_repaired_core_writes_its_cut_session_again() -> Plan {
    plan(
        2779,
        3,
        vec![
            Step::Remove {
                core: 0,
                account: 0,
                target: 2,
            },
            Step::SessionCreate { client: 5 },
            Step::RetireCore { core: 2 },
            Step::Repair {
                core: 2,
                account: 0,
            },
        ],
    )
}

/// D106, the orphan media row of seeds 7167 and 13 (generator 3): c0 crashes between an
/// import's media-file row and its candidate. The ready row was announced and peers listed
/// the track `atFetch`, but c0 had no candidate to serve it, so `/stream` on the peers
/// answered 502 and c0 itself never played its own file.
pub(super) fn an_import_crash_leaves_row_and_candidate_or_neither() -> Plan {
    plan(
        14,
        3,
        vec![
            Step::AlbumAdd {
                core: 0,
                account: 0,
                external: 1,
            },
            Step::Crash { core: 0, after: 2 },
            Step::MediaPublish {
                core: 0,
                account: 0,
                track: 0,
            },
        ],
    )
}

/// D107, from seed 2259 (generator 3): c3 removes c1 from account Q, c1 pairs again
/// through c0, and c0 goes for good before any other member hears the new admission. c1
/// is a member in its own view; c3 and c4 refuse it, so c1 never received c3's later tag
/// edit, and nobody but c1 holds the admission that would let them accept it.
pub(super) fn a_member_admitted_again_by_a_gone_core_shows_its_admission() -> Plan {
    plan(
        2259,
        5,
        vec![
            Step::CrashNow { core: 2 },
            Step::Remove {
                core: 3,
                account: 1,
                target: 1,
            },
            Step::AlbumAdd {
                core: 4,
                account: 1,
                external: 4,
            },
            Step::Gossip,
            Step::Repair {
                core: 2,
                account: 1,
            },
            Step::AliasMerge {
                a: 3,
                b: 4,
                account: 0,
                retire: 3,
            },
            Step::AlbumTags {
                core: 1,
                account: 1,
                album: 1,
                add: true,
            },
        ],
    )
}

/// D108, from seed 7190 (generator 3): c0 adds an album to account P, which reaches the
/// others; c0 is restored from a copy without it, then adds the same upstream album to
/// account Q with the same track ids. c1 holds both accounts and cannot project Q's album:
/// the collision is listed, but under the album key, a hash that names nothing a person
/// can read. The listing must name the album.
pub(super) fn an_album_collision_names_the_album() -> Plan {
    plan(
        7190,
        3,
        vec![
            Step::Snapshot { core: 0 },
            Step::AlbumAdd {
                core: 0,
                account: 0,
                external: 0,
            },
            Step::Gossip,
            Step::RestoreStale { core: 0 },
            Step::AlbumAdd {
                core: 0,
                account: 1,
                external: 0,
            },
        ],
    )
}

pub(super) fn all() -> Vec<(&'static str, Plan)> {
    vec![
        (
            "an_album_collision_names_the_album",
            an_album_collision_names_the_album(),
        ),
        (
            "a_member_admitted_again_by_a_gone_core_shows_its_admission",
            a_member_admitted_again_by_a_gone_core_shows_its_admission(),
        ),
        (
            "an_import_crash_leaves_row_and_candidate_or_neither",
            an_import_crash_leaves_row_and_candidate_or_neither(),
        ),
        (
            "a_repaired_core_writes_its_cut_session_again",
            a_repaired_core_writes_its_cut_session_again(),
        ),
        (
            "B:a_cut_album_and_manifest_are_listed",
            a_cut_album_and_manifest_are_listed(),
        ),
        (
            "a_removal_another_core_made_identically_settles",
            a_removal_another_core_made_identically_settles(),
        ),
        (
            "B:a_cut_listen_is_listed_where_it_is_missing",
            a_cut_listen_is_listed_where_it_is_missing(),
        ),
        (
            "restored_disk_hears_a_stale_member_first",
            restored_disk_hears_a_stale_member_first(),
        ),
        (
            "a_client_resend_after_its_core_was_removed_is_exported",
            a_client_resend_after_its_core_was_removed_is_exported(),
        ),
        ("restored_disk_forks_its_log", restored_disk_forks_its_log()),
        (
            "a_restored_core_never_reuses_a_tag_dot",
            a_restored_core_never_reuses_a_tag_dot(),
        ),
        (
            "a_resolved_collision_stays_listed",
            a_resolved_collision_stays_listed(),
        ),
        (
            "removal_rejects_what_a_survivor_held",
            removal_rejects_what_a_survivor_held(),
        ),
        (
            "a_regrant_after_withdrawal_copies_nothing",
            a_regrant_after_withdrawal_copies_nothing(),
        ),
    ]
}

#[test]
fn rollback_before_readiness_still_counts_the_lost_listen() {
    use Step::*;
    let outcome = super::run::run(
        &plan(
            31367,
            5,
            vec![
                Crash { core: 0, after: 3 },
                Snapshot { core: 1 },
                Listen {
                    client: 2,
                    kind: ListenKind::Distinct,
                },
                RestoreStale { core: 1 },
                Gossip,
                Readiness {
                    core: 0,
                    account: 1,
                },
            ],
        ),
        false,
    );
    assert!(
        outcome.limits.contains_key("C.writeOnlyOnALostDisk"),
        "{outcome:?}"
    );
    assert!(!outcome.failed(), "{outcome:?}");
}

#[test]
fn readding_a_projected_bookmark_survives_its_authors_removal() {
    use Step::*;
    let add = |core| Bookmark {
        core,
        account: 0,
        track: 4,
        add: true,
    };
    let outcome = super::run::run(
        &plan(
            41397,
            4,
            vec![
                add(0),
                Remove {
                    core: 1,
                    account: 0,
                    target: 0,
                },
                Round { from: 0, to: 2 },
                add(2),
            ],
        ),
        false,
    );
    assert!(!outcome.failed(), "{outcome:?}");
}

#[test]
fn rollback_erases_the_only_withdrawal() {
    use Step::*;
    let outcome = super::run::run(
        &plan(
            2007,
            3,
            vec![
                Snapshot { core: 0 },
                AliasMerge {
                    a: 1,
                    b: 1,
                    account: 1,
                    retire: 0,
                },
                MediaWithdraw {
                    core: 2,
                    account: 1,
                    file: 1,
                },
                RestoreStale { core: 0 },
            ],
        ),
        false,
    );
    assert_eq!(
        outcome.limits.get("C.withdrawalErasedByRestore"),
        Some(&1),
        "{outcome:?}"
    );
    assert!(!outcome.failed(), "{outcome:?}");
}
