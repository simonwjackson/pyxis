use std::collections::BTreeSet;
use std::fs;

use pyxis::db::schema;
use pyxis::db::store::{AccountId, Store};
use pyxis::media::{
    Fidelity, LocalCandidateInput, Media, MediaFileStatus, PluginCandidateInput, Provenance,
    ResolveOutcome, ResolvedLocation,
};

fn setup() -> (tempfile::TempDir, Media, AccountId) {
    let dir = tempfile::tempdir().expect("temp dir");
    let store = Store::open(dir.path()).expect("open store");
    let media = Media::open(store).expect("open media");
    (dir, media, AccountId::new("account-a"))
}

fn live(ids: &[&str]) -> BTreeSet<String> {
    ids.iter().map(|id| (*id).to_string()).collect()
}

fn plugin(
    plugin_id: &str,
    external_id: &str,
    lossless: bool,
    bitrate_kbps: u32,
    sample_rate_hz: u32,
) -> PluginCandidateInput {
    PluginCandidateInput {
        plugin_id: plugin_id.into(),
        external_id: external_id.into(),
        format: Some("webm/opus".into()),
        fidelity: Fidelity {
            lossless,
            bitrate_kbps: Some(bitrate_kbps),
            sample_rate_hz: Some(sample_rate_hz),
        },
    }
}

#[test]
fn a_higher_fidelity_candidate_becomes_the_resolution_without_touching_the_track() {
    let (_dir, media, account) = setup();
    let low = media
        .add_plugin_candidate(
            &account,
            "track-1",
            plugin("ytmusic", "low", false, 128, 44_100),
            "device-a",
        )
        .expect("low candidate");
    assert_eq!(
        media
            .resolve(&account, "track-1", &live(&["ytmusic"]))
            .expect("resolve")
            .ready()
            .expect("ready")
            .id,
        low.id
    );

    let high = media
        .add_plugin_candidate(
            &account,
            "track-1",
            plugin("ytmusic", "high", false, 320, 48_000),
            "device-a",
        )
        .expect("high candidate");
    assert_eq!(
        media
            .resolve(&account, "track-1", &live(&["ytmusic"]))
            .expect("resolve")
            .ready()
            .expect("ready")
            .id,
        high.id
    );
    assert_eq!(
        media
            .resolve_id(&account, "track-1", &low.id, &live(&["ytmusic"]))
            .expect("resolve ticket candidate")
            .ready()
            .expect("ticket candidate remains available")
            .id,
        low.id
    );

    let lossless = media
        .add_plugin_candidate(
            &account,
            "track-1",
            plugin("ytmusic", "lossless", true, 1, 44_100),
            "device-a",
        )
        .expect("lossless candidate");
    assert_eq!(
        media
            .resolve(&account, "track-1", &live(&["ytmusic"]))
            .expect("resolve")
            .ready()
            .expect("ready")
            .id,
        lossless.id
    );
}

#[test]
fn source_priority_breaks_only_an_equal_quality_tie() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let accounts = pyxis::accounts::Accounts::open(store.clone()).unwrap();
    let media = Media::open(store).unwrap();
    let account = AccountId::new("account-a");
    let auth = pyxis::accounts::AuthContext {
        account_id: account.clone(),
        principal: pyxis::accounts::Principal::Device { id: "phone".into() },
    };
    media
        .add_plugin_candidate(
            &account,
            "track-1",
            plugin("pandora", "p", false, 192, 44_100),
            "device-a",
        )
        .expect("pandora");
    let preferred = media
        .add_plugin_candidate(
            &account,
            "track-1",
            plugin("ytmusic", "y", false, 192, 44_100),
            "device-a",
        )
        .expect("ytmusic");

    accounts
        .set_settings(
            &auth,
            0,
            vec!["absent".into(), "ytmusic".into(), "pandora".into()],
        )
        .unwrap();
    let resolved = media
        .resolve(&account, "track-1", &live(&["pandora", "ytmusic"]))
        .expect("resolve")
        .ready()
        .expect("ready");

    assert_eq!(resolved.id, preferred.id);
    accounts
        .set_settings(&auth, 1, vec!["pandora".into()])
        .unwrap();
    assert_ne!(
        media
            .resolve(&account, "track-1", &live(&["pandora", "ytmusic"]))
            .unwrap()
            .ready()
            .unwrap()
            .id,
        preferred.id
    );
    let better = media
        .add_plugin_candidate(
            &account,
            "track-1",
            plugin("ytmusic", "better", true, 320, 48_000),
            "device-a",
        )
        .unwrap();
    assert_eq!(
        media
            .resolve(&account, "track-1", &live(&["pandora", "ytmusic"]))
            .unwrap()
            .ready()
            .unwrap()
            .id,
        better.id
    );
}

#[test]
fn a_local_file_wins_over_a_remote_candidate_of_equal_quality() {
    let (dir, media, account) = setup();
    media
        .add_plugin_candidate(
            &account,
            "track-1",
            plugin("ytmusic", "remote", false, 320, 48_000),
            "device-a",
        )
        .expect("remote");
    let source = dir.path().join("track.opus");
    fs::write(&source, b"local audio bytes").expect("source");
    let local = media
        .import_local_candidate(
            &account,
            "track-1",
            &source,
            LocalCandidateInput {
                format: Some("opus".into()),
                fidelity: Fidelity {
                    lossless: false,
                    bitrate_kbps: Some(320),
                    sample_rate_hz: Some(48_000),
                },
                pinned: false,
            },
            "device-a",
        )
        .expect("local");

    let resolved = media
        .resolve(&account, "track-1", &live(&["ytmusic"]))
        .expect("resolve")
        .ready()
        .expect("ready");

    assert_eq!(resolved.id, local.candidate.id);
    assert!(matches!(resolved.location, ResolvedLocation::Local { .. }));
}

#[test]
fn verified_format_names_the_durable_file_instead_of_the_staging_suffix() {
    let (dir, media, account) = setup();
    let source = dir.path().join("download.partial");
    fs::write(&source, b"verified flac bytes").expect("source");

    let local = media
        .import_local_candidate(
            &account,
            "track-1",
            &source,
            LocalCandidateInput {
                format: Some("flac".into()),
                fidelity: Fidelity {
                    lossless: true,
                    bitrate_kbps: Some(1_098),
                    sample_rate_hz: Some(44_100),
                },
                pinned: false,
            },
            "provider:soulseek",
        )
        .expect("local candidate");

    assert_eq!(
        local
            .absolute_path
            .extension()
            .and_then(|value| value.to_str()),
        Some("flac")
    );
    assert!(!local.absolute_path.to_string_lossy().ends_with(".partial"));
}

#[test]
fn no_available_candidates_is_an_explicit_unavailable_outcome() {
    let (_dir, media, account) = setup();
    media
        .add_plugin_candidate(
            &account,
            "track-1",
            plugin("not-installed", "remote", false, 320, 48_000),
            "device-a",
        )
        .expect("candidate");

    assert_eq!(
        media
            .resolve(&account, "track-1", &BTreeSet::new())
            .expect("resolve"),
        ResolveOutcome::Unavailable
    );
}

#[test]
fn eviction_removes_the_lru_download_but_never_a_pinned_one() {
    let soulseek = || Provenance::ProviderDownload {
        plugin_id: "soulseek".into(),
    };
    let (dir, media, account) = setup();
    let pinned_source = dir.path().join("pinned.flac");
    let old_source = dir.path().join("old.flac");
    let recent_source = dir.path().join("recent.flac");
    fs::write(&pinned_source, b"pinned").expect("pinned source");
    fs::write(&old_source, b"old-old").expect("old source");
    fs::write(&recent_source, b"recent!!").expect("recent source");

    let pinned = media
        .import_local_candidate_from(
            &account,
            "pinned-track",
            &pinned_source,
            LocalCandidateInput::lossless("flac", true),
            soulseek(),
            "device-a",
        )
        .expect("pinned");
    let old = media
        .import_local_candidate_from(
            &account,
            "old-track",
            &old_source,
            LocalCandidateInput::lossless("flac", false),
            soulseek(),
            "device-a",
        )
        .expect("old");
    let recent = media
        .import_local_candidate_from(
            &account,
            "recent-track",
            &recent_source,
            LocalCandidateInput::lossless("flac", false),
            soulseek(),
            "device-a",
        )
        .expect("recent");
    media
        .touch_local(&account, &recent.media_file_id, "device-a")
        .expect("touch recent");

    let budget = pinned.bytes + recent.bytes;
    let evicted = media
        .evict(&account, budget, &BTreeSet::new(), "device-a")
        .expect("evict");

    assert_eq!(
        evicted.removed_media_file_ids,
        vec![old.media_file_id.clone()]
    );
    assert!(media.local_exists(&account, &pinned.media_file_id).unwrap());
    assert!(!media.local_exists(&account, &old.media_file_id).unwrap());
    assert!(media.local_exists(&account, &recent.media_file_id).unwrap());
}

/// A listing (`resolve_many`, behind every album and track listing) states which candidate
/// `/stream` would pick from the row and one stat, without reading the file's bytes and
/// without writing its row. Before this, every listed track hashed its whole file and wrote
/// an access time: 3,832 tracks over 53 GB of real media took more than 300 s per listing.
/// Serving still verifies the digest and quarantines a tampered file.
#[test]
fn a_listing_reads_no_media_bytes_and_writes_no_row() {
    let dir = tempfile::tempdir().expect("temp dir");
    let store = Store::open(dir.path()).expect("open store");
    let media = Media::open(store.clone()).expect("open media");
    let account = AccountId::new("account-a");
    let source = dir.path().join("track.flac");
    fs::write(&source, b"original audio").expect("source");
    let imported = media
        .import_local_candidate(
            &account,
            "track-1",
            &source,
            LocalCandidateInput::lossless("flac", false),
            "device-a",
        )
        .expect("import");
    // Same length, other bytes: only a digest can tell.
    fs::write(&imported.absolute_path, b"tampered audio").expect("tamper");
    let row = |store: &Store| {
        store
            .get::<serde_json::Value>(schema::MEDIA_FILES, &account, &imported.media_file_id)
            .expect("row")
    };
    let before = row(&store);

    let mut listed = media
        .resolve_many(&account, ["track-1"], &BTreeSet::new())
        .expect("list");

    assert!(matches!(
        listed
            .remove("track-1")
            .and_then(ResolveOutcome::ready)
            .map(|c| c.location),
        Some(ResolvedLocation::Local { .. })
    ));
    assert_eq!(row(&store), before, "a listing wrote the media row");
    assert!(
        imported.absolute_path.exists(),
        "a listing quarantined the file"
    );

    // Serving reads the bytes, refuses them and quarantines the file.
    let served = media
        .resolve(&account, "track-1", &BTreeSet::new())
        .expect("resolve");
    assert_eq!(served, ResolveOutcome::Unavailable);
    assert_eq!(
        media
            .local_status(&account, &imported.media_file_id)
            .expect("status"),
        Some(MediaFileStatus::Quarantined)
    );
}

/// Timing guard for D84 on large files: ten listings of four 32 MiB files must cost less
/// than one serving pass, which reads and hashes the 128 MiB once. A listing that read the
/// bytes would cost about ten serving passes. The bound is relative, so a slow or busy
/// host does not decide it.
#[test]
fn ten_listings_of_large_files_cost_less_than_one_serving_pass() {
    let (dir, media, account) = setup();
    let chunk: Vec<u8> = (0..1024 * 1024).map(|i| (i % 251) as u8).collect();
    let tracks: Vec<String> = (0..4).map(|n| format!("large-{n}")).collect();
    for (n, track) in tracks.iter().enumerate() {
        let source = dir.path().join(format!("{track}.flac"));
        let mut bytes = Vec::with_capacity(32 * chunk.len());
        for _ in 0..32 {
            bytes.extend_from_slice(&chunk);
        }
        bytes[0] = n as u8;
        fs::write(&source, &bytes).expect("large source");
        media
            .import_local_candidate(
                &account,
                track,
                &source,
                LocalCandidateInput::lossless("flac", false),
                "device-a",
            )
            .expect("import");
        fs::remove_file(&source).expect("remove source");
    }
    let ids = || tracks.iter().map(String::as_str);

    let started = std::time::Instant::now();
    for _ in 0..10 {
        let listed = media
            .resolve_many(&account, ids(), &BTreeSet::new())
            .expect("list");
        assert!(listed
            .values()
            .all(|o| matches!(o, ResolveOutcome::Ready(_))));
    }
    let listing = started.elapsed();

    let started = std::time::Instant::now();
    for track in ids() {
        assert!(media
            .resolve(&account, track, &BTreeSet::new())
            .expect("serve")
            .ready()
            .is_some());
    }
    let serving = started.elapsed();

    assert!(
        listing < serving,
        "ten listings took {listing:?}, one serving pass over 128 MiB took {serving:?}: a listing reads media bytes"
    );
}

#[test]
fn checksum_mismatch_quarantines_the_file_instead_of_serving_it() {
    let (dir, media, account) = setup();
    let source = dir.path().join("track.flac");
    fs::write(&source, b"original audio").expect("source");
    let imported = media
        .import_local_candidate(
            &account,
            "track-1",
            &source,
            LocalCandidateInput::lossless("flac", false),
            "device-a",
        )
        .expect("import");
    fs::write(&imported.absolute_path, b"tampered audio").expect("tamper");

    let outcome = media
        .resolve(&account, "track-1", &BTreeSet::new())
        .expect("resolve");

    assert_eq!(outcome, ResolveOutcome::Unavailable);
    assert_eq!(
        media
            .local_status(&account, &imported.media_file_id)
            .expect("status"),
        Some(MediaFileStatus::Quarantined)
    );
    assert!(!imported.absolute_path.exists());
    assert!(media.quarantine_path(&imported.media_file_id).exists());
}

#[test]
fn review_unreadable_original_is_not_quarantined() {
    let (dir, media, account) = setup();
    let source = dir.path().join("track.flac");
    fs::write(&source, b"original audio").unwrap();
    let imported = media
        .import_local_candidate(
            &account,
            "track-1",
            &source,
            LocalCandidateInput::lossless("flac", false),
            "device-a",
        )
        .unwrap();
    let path = &imported.absolute_path;
    let saved = path.with_extension("saved");
    fs::rename(path, &saved).unwrap();
    std::os::unix::fs::symlink(path, path).unwrap();
    let resolve = || {
        media
            .resolve(&account, "track-1", &BTreeSet::new())
            .unwrap()
    };
    assert_eq!(resolve(), ResolveOutcome::Unavailable);
    assert_eq!(
        media
            .local_status(&account, &imported.media_file_id)
            .unwrap(),
        Some(MediaFileStatus::Ready)
    );
    fs::rename(saved, path).unwrap();
    assert_ne!(resolve(), ResolveOutcome::Unavailable);
}
