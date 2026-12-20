//! Real-process proof for stage 2 (U69): album identity, tags, tombstones and stale
//! replay across paired cores. See `docs/architecture/federation-authority.md`.
mod federation_support;

use std::time::Duration;

use federation_support::*;
use serde_json::json;

async fn paired() -> (Core, Core) {
    let (mut a, mut b) = (Core::new("a"), Core::new("b"));
    for core in [&mut a, &mut b] {
        core.start().await;
        core.claim().await;
    }
    pair(&a, ACCOUNT, &b, ACCOUNT).await;
    (a, b)
}

/// Both cores list the same albums with the same tags.
async fn converged(a: &Core, b: &Core) -> bool {
    let left = a.album_tags(ACCOUNT).await;
    !left.is_empty() && left == b.album_tags(ACCOUNT).await
}

#[tokio::test(flavor = "multi_thread")]
async fn two_cores_that_add_the_same_album_offline_end_with_one_album() {
    let (mut a, mut b) = paired().await;
    let first = a.add_album(ACCOUNT, "OLAK-one", &["a-1", "a-2"]).await;
    eventually("b receives the album with a's ids", || async {
        b.albums(ACCOUNT)
            .await
            .iter()
            .any(|x| x["id"] == first["id"])
    })
    .await;

    // Apart, each core adds the same upstream album and gets its own local ids.
    b.kill();
    let on_a = a.add_album(ACCOUNT, "OLAK-two", &["a-3", "a-4"]).await;
    a.kill();
    b.start().await;
    let on_b = b.add_album(ACCOUNT, "OLAK-two", &["b-3", "b-4"]).await;
    a.start().await;
    assert_ne!(on_a["id"], on_b["id"]);
    let winner =
        std::cmp::min(on_a["id"].as_str().unwrap(), on_b["id"].as_str().unwrap()).to_string();
    let (loser, loser_track, winner_track) = if winner == on_a["id"].as_str().unwrap() {
        (on_b["id"].as_str().unwrap(), "b-3", "a-3")
    } else {
        (on_a["id"].as_str().unwrap(), "a-3", "b-3")
    };

    // The winning core already lists two albums under the smaller id before it hears the
    // other core, so convergence is the explicit alias: both tombstones name the winner.
    for core in [&a, &b] {
        eventually(
            "one album per upstream album, under the smaller id, the other an alias",
            || async {
                let albums = core.albums(ACCOUNT).await;
                let retired = core.retired(ACCOUNT).await;
                albums.len() == 2
                    && albums.iter().any(|x| x["id"] == winner.as_str())
                    && retired.contains(&(loser.to_string(), Some(winner.clone())))
                    && retired.contains(&(loser_track.to_string(), Some(winner_track.to_string())))
            },
        )
        .await;
    }
    let tracks = |albums: Vec<serde_json::Value>| -> Vec<String> {
        albums.iter().find(|x| x["id"] == winner.as_str()).unwrap()["tracks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["id"].as_str().unwrap().to_string())
            .collect()
    };
    assert_eq!(
        tracks(a.albums(ACCOUNT).await),
        tracks(b.albums(ACCOUNT).await)
    );
    // The other id is an explicit alias, and its tracks still resolve.
    for core in [&a, &b] {
        let track = core
            .library(
                ACCOUNT,
                "library.tracks.get",
                json!({ "trackIds": [loser_track] }),
            )
            .await;
        assert_eq!(track["outcome"]["status"], "ready", "{track}");
        assert_eq!(
            track["outcome"]["value"]["tracks"]
                .as_array()
                .unwrap()
                .len(),
            1,
            "{track}"
        );
    }
    assert!(a.domain_conflicts(ACCOUNT, "library").await.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn tags_edited_on_both_cores_while_apart_converge_without_a_conflict() {
    let (mut a, mut b) = paired().await;
    let album = a.add_album(ACCOUNT, "OLAK-tags", &["t-1"]).await;
    let id = album["id"].as_str().unwrap().to_string();
    a.set_tags(ACCOUNT, &id, &["old", "shared"]).await;
    eventually("b holds the first tags", || async {
        b.album_tags(ACCOUNT).await == vec![(id.clone(), vec!["old".into(), "shared".into()])]
    })
    .await;

    b.kill();
    a.set_tags(ACCOUNT, &id, &["old", "shared", "from-a"]).await;
    a.kill();
    b.start().await;
    b.set_tags(ACCOUNT, &id, &["shared", "from-b"]).await;
    a.start().await;

    let want = vec![(
        id.clone(),
        vec!["from-a".to_string(), "from-b".into(), "shared".into()],
    )];
    for core in [&a, &b] {
        eventually("both edits survive and the removal holds", || async {
            core.album_tags(ACCOUNT).await == want
        })
        .await;
    }
    assert!(converged(&a, &b).await);
    assert!(a.domain_conflicts(ACCOUNT, "library").await.is_empty());
    assert!(b.domain_conflicts(ACCOUNT, "library").await.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_removal_concurrent_with_an_edit_keeps_the_album_until_a_person_resolves_it() {
    let (mut a, mut b) = paired().await;
    let album = a.add_album(ACCOUNT, "OLAK-gone", &["g-1"]).await;
    let id = album["id"].as_str().unwrap().to_string();
    eventually("b receives the album", || async {
        b.albums(ACCOUNT).await.len() == 1
    })
    .await;

    b.kill();
    a.remove_album(ACCOUNT, &id).await;
    assert!(a.albums(ACCOUNT).await.is_empty());
    a.kill();
    b.start().await;
    b.set_tags(ACCOUNT, &id, &["keep"]).await;
    a.start().await;

    for core in [&a, &b] {
        eventually("the edit wins and the conflict is listed", || async {
            core.album_tags(ACCOUNT).await == vec![(id.clone(), vec!["keep".to_string()])]
                && !core.domain_conflicts(ACCOUNT, "library").await.is_empty()
        })
        .await;
    }
    // A person chooses the removal on either core; both cores follow.
    let conflict = b
        .domain_conflicts(ACCOUNT, "library")
        .await
        .into_iter()
        .find(|c| c["heads"].is_array())
        .expect("heads are listed");
    let removal = conflict["heads"]
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["value"]["state"] == "removed")
        .expect("the removal is an alternative");
    b.ok(json!({
        "op": "resolve",
        "account": ACCOUNT,
        "domain": "library",
        "key": conflict["key"],
        "choice": removal["id"],
    }))
    .await;
    for core in [&a, &b] {
        eventually("the resolution removes the album everywhere", || async {
            core.albums(ACCOUNT).await.is_empty()
                && core.domain_conflicts(ACCOUNT, "library").await.is_empty()
        })
        .await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stale_peer_replaying_an_old_album_cannot_undo_its_removal() {
    let (a, b) = paired().await;
    let mut c = Core::with_env("c", &[("PYXIS_FEDERATION_REPLAY_ALL", "on")]);
    c.start().await;
    c.claim().await;
    pair(&a, ACCOUNT, &c, ACCOUNT).await;
    let album = a.add_album(ACCOUNT, "OLAK-stale", &["s-1"]).await;
    let id = album["id"].as_str().unwrap().to_string();
    for core in [&b, &c] {
        eventually("every core holds the album", || async {
            core.albums(ACCOUNT).await.len() == 1
        })
        .await;
    }
    // c is stale: it misses the removal and resends everything it holds when it returns.
    c.kill();
    a.remove_album(ACCOUNT, &id).await;
    eventually("b learns the removal", || async {
        b.albums(ACCOUNT).await.is_empty()
    })
    .await;
    c.start().await;
    eventually("c learns the removal", || async {
        c.albums(ACCOUNT).await.is_empty()
    })
    .await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    for core in [&a, &b, &c] {
        assert!(
            core.albums(ACCOUNT).await.is_empty(),
            "{} resurrected it",
            core.name
        );
        assert!(core.domain_conflicts(ACCOUNT, "library").await.is_empty());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_id_held_by_another_local_account_is_refused_and_listed_without_leaking() {
    let (mut one, mut two) = (Core::new("one"), Core::new("two"));
    for core in [&mut one, &mut two] {
        core.start().await;
        core.claim().await;
    }
    let music = one.create_account("music").await;
    // one.default already owns track id `shared-track`.
    let private = one
        .add_album(ACCOUNT, "OLAK-private", &["shared-track"])
        .await;
    pair(&one, &music, &two, ACCOUNT).await;
    two.add_album(ACCOUNT, "OLAK-peer", &["shared-track"]).await;
    let other = two.add_album(ACCOUNT, "OLAK-fine", &["fine-track"]).await;

    eventually(
        "one.music receives the album without the colliding id",
        || async {
            one.albums(&music)
                .await
                .iter()
                .any(|x| x["id"] == other["id"])
        },
    )
    .await;
    eventually("the collision is listed", || async {
        one.domain_conflicts(&music, "library")
            .await
            .iter()
            .any(|c| {
                c["reason"]
                    .as_str()
                    .is_some_and(|r| r.contains("another local account"))
            })
    })
    .await;
    assert_eq!(one.albums(&music).await.len(), 1);
    let mine = one.albums(ACCOUNT).await;
    assert_eq!(mine.len(), 1);
    assert_eq!(mine[0]["id"], private["id"]);
    assert_eq!(mine[0]["tracks"][0]["title"], "Track 0");
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(
        two.albums(ACCOUNT)
            .await
            .iter()
            .all(|x| x["id"] != private["id"]),
        "one.default never reaches two"
    );
}
