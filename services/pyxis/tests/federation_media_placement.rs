//! Real-process proof for media placement (D110–D114): capabilities, disk limits, pins and
//! eviction, streaming from a peer, and readiness when copies are not everywhere.
mod federation_support;
mod media_mirror_support;

use std::time::Duration;

use federation_support::*;
use media_mirror_support::*;

const MIB: usize = 1024 * 1024;

#[tokio::test(flavor = "multi_thread")]
async fn the_reserve_is_kept_on_a_small_filesystem() {
    let mut a = Core::new("a");
    // 32 MiB of disk with a 20 MiB reserve: one 8 MiB copy fits, the next does not, and a
    // 1 MiB file still fits behind them.
    let mut b = Core::with_env("b", &[("PYXIS_FEDERATION_MEDIA_RESERVE_BYTES", "20971520")]);
    b.mount_media_tmpfs("32m", false);
    // Five large files ahead of the small one in offer order: more than one pass starts, so
    // the small one is reached only if versions that do not fit are skipped.
    let large: Vec<Vec<u8>> = (0..5).map(|i| audio(8 * MIB, 21 + i)).collect();
    let small = audio(MIB, 29);
    let tracks = ["l1", "l2", "l3", "l4", "l5", "small"];
    let mut seeds: Vec<Seed> = large
        .iter()
        .zip(tracks)
        .map(|(bytes, track)| Seed::own(track, bytes))
        .collect();
    seeds.push(Seed::own("small", &small));
    seed(&a, ACCOUNT, &tracks, &seeds);
    for core in [&mut a, &mut b] {
        core.start().await;
        core.claim().await;
    }
    pair(&a, ACCOUNT, &b, ACCOUNT).await;
    eventually("b copies what fits and names what does not", || async {
        let status = media(&b, ACCOUNT).await;
        copies(&b, ACCOUNT).await.len() == 2
            && has_copy(&b, ACCOUNT, "small").await
            && transfers(&status)["short"]
                .as_object()
                .is_some_and(|s| s.len() == 4)
    })
    .await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(copies(&b, ACCOUNT).await.len(), 2, "the reserve stays free");
    let status = media(&b, ACCOUNT).await;
    let short = transfers(&status)["short"].as_object().unwrap().clone();
    assert!(
        short.values().all(|by| by.as_u64().unwrap() > 0),
        "{status}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_disk_that_fills_mid_transfer_aborts_cleanly_and_recovers() {
    // 64 chunks at 50 ms: the copy is in flight when the filler takes the disk.
    let mut a = Core::with_env("a", &[("PYXIS_FEDERATION_MEDIA_SEND_DELAY_MS", "50")]);
    let mut b = Core::with_env("b", &[("PYXIS_FEDERATION_MEDIA_RESERVE_BYTES", "0")]);
    b.mount_media_tmpfs("16m", true);
    let file = audio(4 * MIB, 23);
    seed(&a, ACCOUNT, &["own"], &[Seed::own("own", &file)]);
    for core in [&mut a, &mut b] {
        core.start().await;
        core.claim().await;
    }
    pair(&a, ACCOUNT, &b, ACCOUNT).await;
    eventually("the full disk aborts the transfer", || async {
        transfers(&media(&b, ACCOUNT).await)["noSpace"]
            .as_u64()
            .is_some_and(|n| n >= 1)
    })
    .await;
    assert!(
        !has_copy(&b, ACCOUNT, "own").await,
        "no copy while the disk is full"
    );
    // The filler frees the disk after 3 s; the copy then completes, whole and verified.
    eventually("b copies once space returns", || async {
        has_copy(&b, ACCOUNT, "own").await
    })
    .await;
    assert_eq!(play(&b, ACCOUNT, "own", None).await.body, file);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_core_that_holds_no_media_copies_nothing_and_says_so() {
    let mut a = Core::new("a");
    let mut b = Core::with_env("b", &[("PYXIS_FEDERATION_MEDIA_HOLDS", "off")]);
    let file = audio(100_000, 24);
    seed(&a, ACCOUNT, &["own"], &[Seed::own("own", &file)]);
    for core in [&mut a, &mut b] {
        core.start().await;
        core.claim().await;
    }
    pair(&a, ACCOUNT, &b, ACCOUNT).await;
    let b_node = b.node().await;
    eventually("a sees b's advertisement", || async {
        media(&a, ACCOUNT).await["capabilities"][&b_node]["holdsMedia"] == false
    })
    .await;
    eventually("b sees a's offer", || async {
        media(&b, ACCOUNT).await["wanted"]
            .as_array()
            .is_some_and(|w| w.len() == 1)
    })
    .await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(copies(&b, ACCOUNT).await.is_empty());
    assert_eq!(media(&b, ACCOUNT).await["own"]["holdsMedia"], false);
    let report = readiness(&a, ACCOUNT).await;
    assert_eq!(
        check(&report, "unreplicatedPermittedBytes")["ok"],
        false,
        "{report}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn pins_come_first_evict_the_least_recently_played_copy_and_name_what_does_not_fit() {
    let mut a = Core::new("a");
    let mut b = Core::new("b");
    // 20 MiB of disk, no reserve: three 6 MiB copies fit, a fourth does not.
    b.mount_media_tmpfs("20m", false);
    let fill: Vec<Vec<u8>> = (0..3).map(|i| audio(6 * MIB, 30 + i)).collect();
    let pinned = audio(6 * MIB, 40);
    let huge = audio(25 * MIB, 41);
    seed_album(
        &a,
        ACCOUNT,
        "Fill",
        &["f1", "f2", "f3"],
        &[
            Seed::own("f1", &fill[0]),
            Seed::own("f2", &fill[1]),
            Seed::own("f3", &fill[2]),
        ],
    );
    seed_album(&a, ACCOUNT, "Pinned", &["p1"], &[Seed::own("p1", &pinned)]);
    seed_album(&a, ACCOUNT, "Huge", &["h1"], &[Seed::own("h1", &huge)]);
    for core in [&mut a, &mut b] {
        core.start().await;
        core.claim().await;
    }
    pair(&a, ACCOUNT, &b, ACCOUNT).await;
    eventually("b fills its disk in offer order", || async {
        let mut held: Vec<String> = copies(&b, ACCOUNT)
            .await
            .iter()
            .map(|f| f["track"].as_str().unwrap().to_string())
            .collect();
        held.sort();
        held == ["f1", "f2", "f3"]
    })
    .await;
    // f1 was played; f2 is now the least recently played copy.
    assert_eq!(play(&b, ACCOUNT, "f1", None).await.body, fill[0]);
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(
        copies(&b, ACCOUNT).await.len(),
        3,
        "filling never evicts to fill"
    );
    let pinned_id = library_album(&b, "Pinned").await;
    b.ok(serde_json::json!({ "op": "mediaPin", "account": ACCOUNT, "kind": "album", "id": pinned_id, "pinned": true }))
        .await;
    eventually(
        "the pin evicts the least recently played copy and copies",
        || async { has_copy(&b, ACCOUNT, "p1").await },
    )
    .await;
    assert!(
        !has_copy(&b, ACCOUNT, "f2").await,
        "f2 was played least recently"
    );
    assert!(has_copy(&b, ACCOUNT, "f1").await && has_copy(&b, ACCOUNT, "f3").await);
    assert_eq!(transfers(&media(&b, ACCOUNT).await)["evicted"], 1);
    // A pin larger than the whole disk evicts nothing and says it does not fit.
    let huge_id = library_album(&b, "Huge").await;
    b.ok(serde_json::json!({ "op": "mediaPin", "account": ACCOUNT, "kind": "album", "id": huge_id, "pinned": true }))
        .await;
    eventually("b names the pin that does not fit", || async {
        media(&b, ACCOUNT).await["pins"]
            .as_array()
            .is_some_and(|pins| {
                pins.iter()
                    .any(|p| p["id"] == huge_id.as_str() && p["fits"] == false)
            })
    })
    .await;
    let status = media(&b, ACCOUNT).await;
    let pins = status["pins"].as_array().unwrap();
    assert!(pins
        .iter()
        .any(|p| p["id"] == pinned_id.as_str() && p["fits"] == true));
    assert_eq!(transfers(&status)["evicted"], 1, "nothing more was evicted");
    assert!(
        has_copy(&b, ACCOUNT, "p1").await,
        "a pinned copy is never evicted"
    );
}

/// Wait for an album to reach a core's library through library replication; its id.
async fn library_album(core: &Core, title: &str) -> String {
    let started = std::time::Instant::now();
    loop {
        if let Some(id) = album_id(core, ACCOUNT, title).await {
            return id;
        }
        assert!(
            started.elapsed() < WAIT,
            "album {title} never reached {}",
            core.name
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn served_bytes(core: &Core) -> u64 {
    transfers(&media(core, ACCOUNT).await)["servedBytes"]
        .as_u64()
        .unwrap_or(0)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_track_with_no_copy_here_plays_from_a_member_and_never_when_one_is_here() {
    let (mut a, mut c) = (Core::new("a"), Core::new("c"));
    // b keeps no copies: every play of a's file comes from a member.
    let mut b = Core::with_env("b", &[("PYXIS_FEDERATION_MEDIA_HOLDS", "off")]);
    let file = audio(300_000, 50);
    let ids = seed(&a, ACCOUNT, &["own"], &[Seed::own("own", &file)]);
    for core in [&mut a, &mut b, &mut c] {
        core.start().await;
        core.claim().await;
    }
    let origin = a.node().await;
    pair(&a, ACCOUNT, &b, ACCOUNT).await;
    pair(&a, ACCOUNT, &c, ACCOUNT).await;
    let peer_id = format!("peer:{origin}:{}", ids[0]);
    eventually("b lists the track as playable from a member", || async {
        formats(&b, ACCOUNT).await.get("own").is_some_and(|f| {
            f["status"] == "atFetch" && f["value"]["candidateId"] == peer_id.as_str()
        })
    })
    .await;
    let played = play(&b, ACCOUNT, "own", None).await;
    assert_eq!(played.status, 200);
    assert_eq!(played.body, file, "verified bytes from the member");
    assert_eq!(played.candidate.as_deref(), Some(peer_id.as_str()));
    let ranged = play(&b, ACCOUNT, "own", Some("bytes=10-19")).await;
    assert_eq!(ranged.body, file[10..20]);
    assert!(
        copies(&b, ACCOUNT).await.is_empty(),
        "b still holds no copy"
    );
    // c holds a copy: playing it never asks a member.
    eventually("c holds a copy", || async {
        has_copy(&c, ACCOUNT, "own").await
    })
    .await;
    let before = served_bytes(&a).await;
    let local = play(&c, ACCOUNT, "own", None).await;
    assert_eq!(local.body, file);
    assert!(
        !local
            .candidate
            .as_deref()
            .unwrap_or_default()
            .starts_with("peer:"),
        "a local copy is served as itself"
    );
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(served_bytes(&a).await, before, "no member was asked");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_corrupt_peer_stream_is_detected_and_never_served() {
    // b never checks its copy again, so the receiver must detect the damage (D137).
    let (mut a, mut b) = (Core::new("a"), unchecked_relay("b"));
    let mut c = Core::with_env("c", &[("PYXIS_FEDERATION_MEDIA_HOLDS", "off")]);
    let file = audio(200_000, 51);
    seed(&a, ACCOUNT, &["own"], &[Seed::own("own", &file)]);
    for core in [&mut a, &mut b, &mut c] {
        core.start().await;
        core.claim().await;
    }
    pair(&b, ACCOUNT, &a, ACCOUNT).await;
    // b's disk rots; its row still says ready. a, the only clean holder, goes away.
    rot_a_played_copy(&b, ACCOUNT, "own").await;
    a.kill();
    pair(&b, ACCOUNT, &c, ACCOUNT).await;
    eventually("c sees the track as playable from a member", || async {
        formats(&c, ACCOUNT)
            .await
            .get("own")
            .is_some_and(|f| f["status"] == "atFetch")
    })
    .await;
    let played = play(&c, ACCOUNT, "own", None).await;
    assert_eq!(
        played.status,
        502,
        "{}",
        String::from_utf8_lossy(&played.body)
    );
    assert_ne!(played.body.len(), file.len(), "no corrupt byte is served");
    let status = media(&c, ACCOUNT).await;
    assert!(
        transfers(&status)["peerCorrupt"].as_u64().unwrap() >= 1,
        "{status}"
    );
    assert!(
        transfers(&status)["rejected"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["reason"] == "digest"),
        "{status}"
    );
}

fn only_here(report: &serde_json::Value) -> Vec<String> {
    check(report, "unreplicatedPermittedBytes")["files"]
        .as_array()
        .map(|files| {
            files
                .iter()
                .filter_map(|f| f["file"].as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

#[tokio::test(flavor = "multi_thread")]
async fn readiness_blocks_on_files_only_here_until_they_are_pulled_or_accepted() {
    use serde_json::json;
    let mut a = Core::new("a");
    // b has room for one of a's two files; c keeps no copies at all.
    let mut b = Core::new("b");
    b.mount_media_tmpfs("4m", false);
    let mut c = Core::with_env("c", &[("PYXIS_FEDERATION_MEDIA_HOLDS", "off")]);
    let (f1, f2) = (audio(3 * MIB, 60), audio(3 * MIB, 61));
    let ids = seed(
        &a,
        ACCOUNT,
        &["f1", "f2"],
        &[Seed::own("f1", &f1), Seed::own("f2", &f2)],
    );
    for core in [&mut a, &mut b, &mut c] {
        core.start().await;
        core.claim().await;
    }
    pair(&a, ACCOUNT, &b, ACCOUNT).await;
    pair(&a, ACCOUNT, &c, ACCOUNT).await;
    let (b_node, c_node) = (b.node().await, c.node().await);
    eventually("only f2 is held only by a", || async {
        only_here(&readiness(&a, ACCOUNT).await) == [ids[1].clone()]
    })
    .await;
    // a refuses c as a target only once c's advertisement says it keeps no copies; until
    // then a core counts as one that holds media.
    eventually("a knows that c keeps no copies", || async {
        media(&a, ACCOUNT).await["capabilities"][&c_node]["holdsMedia"] == false
    })
    .await;
    let report = readiness(&a, ACCOUNT).await;
    assert_eq!(report["ready"], false);
    assert!(report["blockers"]
        .as_array()
        .unwrap()
        .iter()
        .any(|b| b["check"] == "unreplicatedPermittedBytes"));
    // A dry run names what a pull would ask, and who would refuse.
    let pull = |dry: bool| {
        json!({ "op": "mediaPull", "account": ACCOUNT, "to": [b_node, c_node],
                "file": ids[1], "dryRun": dry })
    };
    let dry = a.ok(pull(true)).await;
    assert_eq!(dry["files"], 1, "{dry}");
    assert_eq!(dry["targets"][0]["wouldAsk"], 1, "{dry}");
    assert!(
        dry["targets"][1]["refused"].is_string(),
        "c holds no media: {dry}"
    );
    assert_eq!(only_here(&readiness(&a, ACCOUNT).await), [ids[1].clone()]);
    let pulled = a.ok(pull(false)).await;
    assert_eq!(pulled["targets"][0]["pinned"], 1, "{pulled}");
    // b keeps f2 as a pin; to fit it, it evicts f1, which only a then holds.
    eventually("b copies the pulled file", || async {
        has_copy(&b, ACCOUNT, "f2").await
    })
    .await;
    eventually("f1 is now the one only a holds", || async {
        only_here(&readiness(&a, ACCOUNT).await) == [ids[0].clone()]
    })
    .await;
    // Accepting f1's loss, after a dry run, turns the blocker into a consequence.
    let accept = |dry: bool| json!({ "op": "mediaAccept", "account": ACCOUNT, "file": ids[0], "dryRun": dry });
    let dry = a.ok(accept(true)).await;
    assert_eq!(dry["files"], 1, "{dry}");
    assert_eq!(only_here(&readiness(&a, ACCOUNT).await), [ids[0].clone()]);
    a.ok(accept(false)).await;
    eventually(
        "readiness passes with the accepted loss as a consequence",
        || async {
            let report = readiness(&a, ACCOUNT).await;
            report["consequences"]["acceptedLosses"]["files"] == 1
                && check(&report, "unreplicatedPermittedBytes")["ok"] == true
                && report["ready"] == true
        },
    )
    .await;
    let report = readiness(&a, ACCOUNT).await;
    assert!(report["summary"]
        .as_array()
        .unwrap()
        .iter()
        .any(|line| line.as_str().unwrap().contains("operator accepted")));
}

/// D158: a byte limit set on one core (through the operator socket, as `pyxis federation
/// media-storage --limit` does) stops its copies at the limit, names what waits, and makes
/// the origin's readiness say no member will copy the rest; raising it (through
/// `core.storage.set`) copies the rest.
#[tokio::test(flavor = "multi_thread")]
async fn a_storage_limit_stops_copies_there_and_readiness_names_what_waits() {
    let mut a = Core::new("a");
    let mut b = Core::new("b");
    let large: Vec<Vec<u8>> = (0..3).map(|i| audio(2 * MIB, 31 + i)).collect();
    let small = audio(MIB / 2, 35);
    let tracks = ["f1", "f2", "f3", "small"];
    let mut seeds: Vec<Seed> = large
        .iter()
        .zip(tracks)
        .map(|(bytes, track)| Seed::own(track, bytes))
        .collect();
    seeds.push(Seed::own("small", &small));
    seed(&a, ACCOUNT, &tracks, &seeds);
    for core in [&mut a, &mut b] {
        core.start().await;
        core.claim().await;
    }
    // 5 MiB: two large files and the small one fit (4.5 MiB), the third large one does not.
    let limit = 5 * MIB as u64;
    let set = b
        .ok(serde_json::json!({ "op": "mediaStorage", "limit": { "kind": "bytes", "value": limit } }))
        .await;
    assert_eq!(set["limitBytes"], limit, "{set}");
    assert_eq!(set["limitSource"], "setting", "{set}");
    pair(&a, ACCOUNT, &b, ACCOUNT).await;
    eventually("b copies what fits and holds back the rest", || async {
        let status = media(&b, ACCOUNT).await;
        copies(&b, ACCOUNT).await.len() == 3 && status["storage"]["heldBack"]["files"] == 1
    })
    .await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    let status = media(&b, ACCOUNT).await;
    let copied: u64 = copies(&b, ACCOUNT)
        .await
        .iter()
        .map(|f| f["bytes"].as_u64().unwrap())
        .sum();
    assert_eq!(copies(&b, ACCOUNT).await.len(), 3, "{status}");
    assert!(copied <= limit, "copies stay inside the limit: {copied}");
    assert_eq!(status["storage"]["copyBytes"], copied, "{status}");
    assert_eq!(status["storage"]["heldBack"]["byLimit"], 1, "{status}");
    let here = readiness(&b, ACCOUNT).await;
    assert_eq!(here["consequences"]["heldBackHere"]["files"], 1, "{here}");
    // The origin: the one version only it holds is one that b holds back, so no member will
    // copy it as things stand. Readiness does not say ready, and says why.
    let origin = readiness(&a, ACCOUNT).await;
    let blocker = check(&origin, "unreplicatedPermittedBytes");
    assert_eq!(origin["ready"], false, "{origin}");
    assert_eq!(blocker["versions"], 1, "{origin}");
    assert_eq!(blocker["heldBack"]["stuck"]["versions"], 1, "{origin}");
    assert!(
        origin["summary"]
            .as_array()
            .unwrap()
            .iter()
            .any(|line| line.as_str().unwrap().contains("no member will copy")),
        "{origin}"
    );
    // Raise the limit through the RPC contract with a device of the account.
    let device = b.devices.get(ACCOUNT).unwrap().clone();
    let raised = b
        .rpc(
            serde_json::json!({ "_tag": "core.storage.set", "payload": { "limit": { "kind": "unlimited" } } }),
            Some(&device),
        )
        .await;
    assert_eq!(raised["outcome"]["status"], "ready", "{raised}");
    assert!(
        raised["outcome"]["value"].get("limitBytes").is_none(),
        "{raised}"
    );
    eventually("b copies the rest once the limit allows it", || async {
        copies(&b, ACCOUNT).await.len() == 4
    })
    .await;
    eventually(
        "nothing waits and the origin's copies are held elsewhere",
        || async {
            media(&b, ACCOUNT).await["storage"]["heldBack"]["files"] == 0
                && check(&readiness(&a, ACCOUNT).await, "unreplicatedPermittedBytes")["ok"] == true
        },
    )
    .await;
    let read = b
        .rpc(
            serde_json::json!({ "_tag": "core.storage.get", "payload": {} }),
            Some(&device),
        )
        .await;
    assert_eq!(read["outcome"]["value"]["limitSource"], "setting", "{read}");
    assert_eq!(read["outcome"]["value"]["heldBack"]["files"], 0, "{read}");
}
