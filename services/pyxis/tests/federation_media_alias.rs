//! Real-process proof that media follows an album alias merge (D55, D82): a permitted file
//! of a track that the merge retired is copied to, and played on, its canonical track.
mod federation_support;
mod media_mirror_support;

use federation_support::*;
use media_mirror_support::*;
use serde_json::Value;

/// Both media readiness checks hold: every permitted version is held by another member,
/// and no library track would become unavailable without this core.
fn media_ready(report: &Value) -> bool {
    check(report, "unreplicatedPermittedBytes")["ok"] == true
        && check(report, "excludedOrUnavailableTracks")["ok"] == true
}

#[tokio::test(flavor = "multi_thread")]
async fn a_copy_of_an_aliased_track_plays_on_its_canonical_track_after_its_core_is_gone() {
    let (mut a, mut b) = (Core::new("a"), Core::new("b"));
    for core in [&mut a, &mut b] {
        core.start().await;
        core.claim().await;
    }
    pair(&a, ACCOUNT, &b, ACCOUNT).await;

    // Apart, each core adds the same upstream album under its own ids and imports one
    // permitted file of its own: a for its first track, b for its second.
    b.kill();
    let on_a = a.add_album(ACCOUNT, "OLAK-alias", &["a-1", "a-2"]).await;
    a.kill();
    let file_a = audio(200_000, 7);
    seed(&a, ACCOUNT, &[], &[Seed::own("a-1", &file_a)]);
    b.start().await;
    let on_b = b.add_album(ACCOUNT, "OLAK-alias", &["b-1", "b-2"]).await;
    b.kill();
    let file_b = audio(200_000, 8);
    seed(&b, ACCOUNT, &[], &[Seed::own("b-2", &file_b)]);
    a.start().await;
    b.start().await;

    // The smaller album id wins; the other core's tracks become aliases by position.
    let a_wins = on_a["id"].as_str().unwrap() < on_b["id"].as_str().unwrap();
    let (winner, loser) = if a_wins { (&a, &mut b) } else { (&b, &mut a) };
    let (first, second) = if a_wins {
        ("a-1", "a-2")
    } else {
        ("b-1", "b-2")
    };
    let (winner_file, loser_file) = if a_wins {
        (&file_a, &file_b)
    } else {
        (&file_b, &file_a)
    };
    // The track each file was imported for, mapped to its canonical id.
    let (winner_track, loser_track) = if a_wins {
        (first, second)
    } else {
        (second, first)
    };

    for core in [winner, &*loser] {
        eventually(
            "the merge is projected and each core copied the other's file",
            || async {
                core.albums(ACCOUNT).await.len() == 1 && copies(core, ACCOUNT).await.len() == 1
            },
        )
        .await;
    }
    for core in [winner, &*loser] {
        eventually("readiness counts both files as copied", || async {
            media_ready(&readiness(core, ACCOUNT).await)
        })
        .await;
    }

    loser.destroy();
    // The survivor plays both canonical tracks from verified local files: its own original,
    // and the copy of the file the retired core imported for a track the merge retired.
    assert!(has_copy(winner, ACCOUNT, loser_track).await);
    let own = play(winner, ACCOUNT, winner_track, None).await;
    assert_eq!(own.status, 200);
    assert_eq!(&own.body, winner_file);
    let copied = play(winner, ACCOUNT, loser_track, None).await;
    assert_eq!(copied.status, 200);
    assert_eq!(&copied.body, loser_file);
    // A client that still names the retired id (a cached queue, an old playlist) plays the
    // same canonical track: serving resolves ids through the alias tombstones (D87).
    let retired = if a_wins { "b-2" } else { "a-1" };
    let via_old_id = play(winner, ACCOUNT, retired, None).await;
    assert_eq!(
        via_old_id.status, 200,
        "the retired id {retired} does not play"
    );
    assert_eq!(&via_old_id.body, loser_file);
    let formats = formats(winner, ACCOUNT).await;
    for track in [first, second] {
        assert_eq!(formats[track]["status"], "known", "{track}: {formats:?}");
    }
}
