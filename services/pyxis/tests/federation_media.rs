//! Real-process proof for the media mirror (U77, U78): manifests, permissions and
//! readiness across cores.
mod federation_support;

use federation_support::*;
use pyxis::db::store::{AccountId, Store};
use pyxis::library::{AlbumInput, Library, TrackInput};
use pyxis::media::{LocalCandidateInput, Media, Provenance};
use serde_json::{json, Value};

/// One file to put on a core before it starts.
struct Seed<'a> {
    track: &'a str,
    bytes: &'a [u8],
    format: &'a str,
    provenance: Provenance,
}

/// Add the album (as library replication would) and import the files, with the core
/// stopped. Returns the media file ids.
fn seed(core: &Core, account: &str, tracks: &[&str], files: &[Seed]) -> Vec<String> {
    let store = Store::open(core.state_dir()).expect("store");
    let id = AccountId::new(account);
    if !tracks.is_empty() {
        Library::open(store.clone())
            .add_album(
                &id,
                AlbumInput {
                    title: "Album".into(),
                    artist: "Artist".into(),
                    year: None,
                    artwork_url: None,
                    source_reference: None,
                    tracks: tracks
                        .iter()
                        .map(|t| TrackInput {
                            id: Some(t.to_string()),
                            title: t.to_string(),
                            artist: "Artist".into(),
                            duration_ms: None,
                            track_number: None,
                        })
                        .collect(),
                },
                "test",
            )
            .expect("album");
    }
    let media = Media::open(store.clone()).expect("media");
    let ids = files
        .iter()
        .map(|file| {
            let source = core.state_dir().join(format!("seed-{}.{}", file.track, file.format));
            std::fs::write(&source, file.bytes).unwrap();
            let imported = media
                .import_local_candidate_from(
                    &id,
                    file.track,
                    &source,
                    LocalCandidateInput::lossless(file.format, false),
                    file.provenance.clone(),
                    "test",
                )
                .expect("import");
            std::fs::remove_file(&source).unwrap();
            imported.media_file_id
        })
        .collect();
    store.close().expect("close store");
    ids
}

async fn media(core: &Core, account: &str) -> Value {
    core.ok(json!({ "op": "media", "account": account })).await
}

async fn readiness(core: &Core, account: &str) -> Value {
    core.ok(json!({ "op": "readiness", "account": account })).await
}

fn check<'a>(report: &'a Value, name: &str) -> &'a Value {
    report["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["check"] == name)
        .unwrap_or_else(|| panic!("no {name} in {report}"))
}

#[tokio::test(flavor = "multi_thread")]
async fn only_permitted_files_are_announced_and_readiness_counts_what_no_peer_holds() {
    let (mut a, mut b) = (Core::new("a"), Core::new("b"));
    let audio = vec![5u8; 4096];
    seed(
        &a,
        ACCOUNT,
        &["own", "soulseek", "stream-only", "nothing"],
        &[
            Seed {
                track: "own",
                bytes: &audio,
                format: "flac",
                provenance: Provenance::OperatorImport,
            },
            Seed {
                track: "soulseek",
                bytes: b"downloaded bytes",
                format: "flac",
                provenance: Provenance::ProviderDownload {
                    plugin_id: "soulseek".into(),
                },
            },
        ],
    );
    for core in [&mut a, &mut b] {
        core.start().await;
        core.claim().await;
    }
    pair(&a, ACCOUNT, &b, ACCOUNT).await;
    // The permitted original reaches b as a signed offer; the download never does.
    eventually("b sees a's offer", || async {
        media(&b, ACCOUNT).await["wanted"]
            .as_array()
            .is_some_and(|w| w.len() == 1 && w[0]["track"] == "own")
    })
    .await;
    let on_b = media(&b, ACCOUNT).await;
    assert_eq!(on_b["wanted"][0]["bytes"], 4096);
    assert_eq!(on_b["forbidden"], json!([]), "a forbidden file is never announced");
    let on_a = media(&a, ACCOUNT).await;
    let soulseek = on_a["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["track"] == "soulseek")
        .unwrap();
    assert_eq!(soulseek["replication"], "localOnly");
    assert_eq!(soulseek["provenance"], "providerDownload");
    // b holds only a signed manifest: a's bytes are still at risk, judged from a.
    let report = readiness(&a, ACCOUNT).await;
    let bytes = check(&report, "unreplicatedPermittedBytes");
    assert_eq!(bytes["bytes"], 4096, "{report}");
    assert_eq!(bytes["ok"], false);
    let tracks = check(&report, "excludedOrUnavailableTracks");
    assert_eq!(tracks["count"], 4, "{report}");
    let reasons = &tracks["byReason"];
    assert_eq!(reasons["notCopied"], 1);
    assert_eq!(reasons["excludedByPermission"], 1);
    assert_eq!(reasons["missing"], 2);
    assert_eq!(report["ready"], false);
}
