//! Helpers for the media mirror's real-process tests: seed files on a stopped core, read
//! the mirror's state, play over `/stream` and read listings.
#![allow(dead_code)]

use std::time::{Duration, Instant};

use pyxis::db::store::{AccountId, Store};
use pyxis::library::{AlbumInput, Library, TrackInput};
use pyxis::media::{LocalCandidateInput, Media, Provenance};
use serde_json::{json, Value};

use crate::federation_support::Core;

/// One file to put on a core before it starts.
pub struct Seed<'a> {
    pub track: &'a str,
    pub bytes: &'a [u8],
    pub format: &'a str,
    pub lossless: bool,
    pub provenance: Provenance,
}

impl<'a> Seed<'a> {
    pub fn own(track: &'a str, bytes: &'a [u8]) -> Self {
        Seed {
            track,
            bytes,
            format: "flac",
            lossless: true,
            provenance: Provenance::OperatorImport,
        }
    }

    /// A file with no provenance evidence: local only until an operator grants it.
    pub fn unknown(track: &'a str, bytes: &'a [u8]) -> Self {
        Seed {
            provenance: Provenance::Unknown,
            ..Seed::own(track, bytes)
        }
    }

    pub fn soulseek(track: &'a str, bytes: &'a [u8]) -> Self {
        Seed {
            provenance: Provenance::ProviderDownload {
                plugin_id: "soulseek".into(),
            },
            ..Seed::own(track, bytes)
        }
    }
}

/// Add an album with these track ids (skipped when empty) and import the files, with the
/// core stopped. Returns the media file ids in order.
pub fn seed(core: &Core, account: &str, tracks: &[&str], files: &[Seed]) -> Vec<String> {
    seed_album(core, account, &format!("Album of {account}"), tracks, files)
}

/// `seed` with a named album, so one core can hold several albums.
pub fn seed_album(
    core: &Core,
    account: &str,
    title: &str,
    tracks: &[&str],
    files: &[Seed],
) -> Vec<String> {
    let store = Store::open(core.state_dir()).expect("store");
    let id = AccountId::new(account);
    if !tracks.is_empty() {
        Library::open(store.clone())
            .add_album(
                &id,
                AlbumInput {
                    title: title.to_string(),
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
            let source = core
                .state_dir()
                .join(format!("seed-{}-{account}.{}", file.track, file.format));
            std::fs::write(&source, file.bytes).unwrap();
            let mut input = LocalCandidateInput::lossless(file.format, false);
            input.fidelity.lossless = file.lossless;
            let imported = media
                .import_local_candidate_from(
                    &id,
                    file.track,
                    &source,
                    input,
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

pub async fn media(core: &Core, account: &str) -> Value {
    core.ok(json!({ "op": "media", "account": account })).await
}

pub async fn readiness(core: &Core, account: &str) -> Value {
    core.ok(json!({ "op": "readiness", "account": account }))
        .await
}

pub fn check<'a>(report: &'a Value, name: &str) -> &'a Value {
    report["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["check"] == name)
        .unwrap_or_else(|| panic!("no {name} in {report}"))
}

/// Ready, playable mirror copies on a core, as `media` lists them.
pub async fn copies(core: &Core, account: &str) -> Vec<Value> {
    media(core, account).await["files"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["provenance"] == "mirror" && f["playable"] == true)
        .cloned()
        .collect()
}

pub async fn has_copy(core: &Core, account: &str, track: &str) -> bool {
    copies(core, account)
        .await
        .iter()
        .any(|f| f["track"] == track)
}

pub fn transfers(status: &Value) -> &Value {
    &status["transfers"]
}

pub struct Played {
    pub status: u16,
    pub candidate: Option<String>,
    pub content_range: Option<String>,
    pub body: Vec<u8>,
    pub elapsed: Duration,
}

/// `GET /stream/<track>` with the account's device token and an optional Range.
pub async fn play(core: &Core, account: &str, track: &str, range: Option<&str>) -> Played {
    let bearer = core.devices.get(account).expect("device").clone();
    let mut request = reqwest::Client::new()
        .get(format!("http://127.0.0.1:{}/stream/{track}", core.http))
        .bearer_auth(bearer)
        .timeout(Duration::from_secs(20));
    if let Some(range) = range {
        request = request.header("range", range);
    }
    let started = Instant::now();
    let response = request.send().await.expect("stream");
    let status = response.status().as_u16();
    let header = |name: &str| {
        response
            .headers()
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned)
    };
    let candidate = header("x-pyxis-candidate-id");
    let content_range = header("content-range");
    let body = response.bytes().await.expect("body").to_vec();
    Played {
        status,
        candidate,
        content_range,
        body,
        elapsed: started.elapsed(),
    }
}

/// The `playableFormat` of every listed track of the account, by track id.
pub async fn formats(core: &Core, account: &str) -> std::collections::BTreeMap<String, Value> {
    let bearer = core.devices.get(account).expect("device").clone();
    let listed = core
        .rpc(
            json!({ "_tag": "library.albums.list", "payload": {} }),
            Some(&bearer),
        )
        .await;
    listed["outcome"]["value"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .flat_map(|album| album["tracks"].as_array().cloned().unwrap_or_default())
        .map(|track| {
            (
                track["id"].as_str().unwrap().to_string(),
                track["playableFormat"].clone(),
            )
        })
        .collect()
}

/// A file of `len` bytes that differs at every position from another seed.
pub fn audio(len: usize, salt: u8) -> Vec<u8> {
    (0..len)
        .map(|i| (i as u8).wrapping_mul(31).wrapping_add(salt))
        .collect()
}

/// The bytes of the only mirror copy under a core's media folder, found on disk.
pub fn copy_file(core: &Core) -> std::path::PathBuf {
    fn walk(dir: &std::path::Path, found: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, found);
            } else if entry.file_name().to_string_lossy().starts_with("mirror-") {
                found.push(path);
            }
        }
    }
    let mut found = Vec::new();
    walk(&core.state_dir().join("media"), &mut found);
    assert_eq!(found.len(), 1, "{found:?}");
    found.remove(0)
}

/// Overwrite a file with other bytes of the same length, as disk corruption would.
pub fn corrupt(path: &std::path::Path) {
    let mut bytes = std::fs::read(path).unwrap();
    for byte in bytes.iter_mut().step_by(97) {
        *byte = !*byte;
    }
    std::fs::write(path, bytes).unwrap();
}

/// A relay whose copy can rot unnoticed by itself (D137). A core checks its copies against
/// their digests in each mirror pass; this one runs its first pass at start and its next
/// one an hour later, so within a test only a receiver can find the damage, on a machine of
/// any speed. It hosts its pairings: a joiner asks its inviter on its own interval.
pub fn unchecked_relay(name: &str) -> Core {
    Core::with_env(name, &[("PYXIS_FEDERATION_INTERVAL_MS", "3600000")])
}

/// Give an `unchecked_relay` a verified copy of `track`, then corrupt that copy on disk.
/// Playing the track fetches it from a member and keeps it as a copy (D113), with no
/// mirror pass.
pub async fn rot_a_played_copy(relay: &Core, account: &str, track: &str) {
    crate::federation_support::eventually("the relay keeps the copy it played", || async {
        play(relay, account, track, None).await.status == 200
            && has_copy(relay, account, track).await
    })
    .await;
    corrupt(&copy_file(relay));
}

/// The id of the album with this title in a core's library.
pub async fn album_id(core: &Core, account: &str, title: &str) -> Option<String> {
    let bearer = core.devices.get(account).expect("device").clone();
    let listed = core
        .rpc(
            json!({ "_tag": "library.albums.list", "payload": {} }),
            Some(&bearer),
        )
        .await;
    listed["outcome"]["value"]
        .as_array()?
        .iter()
        .find(|album| album["title"] == title)
        .and_then(|album| album["id"].as_str().map(str::to_owned))
}
