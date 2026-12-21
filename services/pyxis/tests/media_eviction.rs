//! Acquisition eviction removes only bytes this core can get back (D145).
//!
//! The provider-acquisition budget counts and evicts provider downloads only. An operator
//! import or a file of unknown origin is the user's own original: it never counts toward the
//! budget and no automatic path removes its bytes.

use std::collections::BTreeSet;
use std::fs;

use pyxis::db::store::{AccountId, Store};
use pyxis::media::{LocalCandidateInput, Media, MediaFileStatus, Provenance};

fn setup() -> (tempfile::TempDir, Media, AccountId) {
    let dir = tempfile::tempdir().expect("temp dir");
    let store = Store::open(dir.path()).expect("open store");
    let media = Media::open(store).expect("open media");
    (dir, media, AccountId::new("account-a"))
}

fn soulseek() -> Provenance {
    Provenance::ProviderDownload {
        plugin_id: "soulseek".into(),
    }
}

fn import(
    dir: &tempfile::TempDir,
    media: &Media,
    account: &AccountId,
    track: &str,
    bytes: &[u8],
    provenance: Provenance,
) -> String {
    let source = dir.path().join(format!("{track}.flac"));
    fs::write(&source, bytes).unwrap();
    media
        .import_local_candidate_from(
            account,
            track,
            &source,
            LocalCandidateInput::lossless("flac", false),
            provenance,
            "test",
        )
        .unwrap()
        .media_file_id
}

fn playable(media: &Media, account: &AccountId, track: &str) -> bool {
    media
        .resolve(account, track, &BTreeSet::new())
        .unwrap()
        .ready()
        .is_some()
}

#[test]
fn acquisition_eviction_never_removes_an_operator_import_or_an_unknown_file() {
    let (dir, media, account) = setup();
    // Imported first, so least recently played: the old rule evicted these first.
    let own = import(
        &dir,
        &media,
        &account,
        "own",
        b"the user's own original",
        Provenance::OperatorImport,
    );
    let unknown = import(
        &dir,
        &media,
        &account,
        "old",
        b"a row from before provenance",
        Provenance::Unknown,
    );
    let download = import(&dir, &media, &account, "dl", b"soulseek!", soulseek());

    let eviction = media
        .evict(&account, 0, &BTreeSet::new(), "test")
        .expect("evict");

    assert_eq!(eviction.removed_media_file_ids, vec![download.clone()]);
    assert_eq!(eviction.bytes_after, 0);
    assert!(media.local_exists(&account, &own).unwrap());
    assert!(media.local_exists(&account, &unknown).unwrap());
    assert!(playable(&media, &account, "own"));
    assert!(playable(&media, &account, "old"));
    assert!(!media.local_exists(&account, &download).unwrap());
}

#[test]
fn imports_do_not_count_toward_the_acquisition_budget() {
    let (dir, media, account) = setup();
    let big = vec![7_u8; 4096];
    let own = import(
        &dir,
        &media,
        &account,
        "own",
        &big,
        Provenance::OperatorImport,
    );
    let unknown = import(&dir, &media, &account, "old", &big, Provenance::Unknown);
    let download = import(&dir, &media, &account, "dl", b"0123456789", soulseek());

    // Ten bytes of provider downloads fit a ten-byte budget, whatever the imports weigh.
    let eviction = media
        .evict(&account, 10, &BTreeSet::new(), "test")
        .expect("evict");

    assert!(eviction.removed_media_file_ids.is_empty());
    assert_eq!(eviction.bytes_after, 10, "only provider downloads count");
    for id in [&own, &unknown, &download] {
        assert!(media.local_exists(&account, id).unwrap());
    }
}

#[test]
fn eviction_takes_provider_downloads_least_recently_played_first_and_keeps_retained_ones() {
    let (dir, media, account) = setup();
    let old = import(&dir, &media, &account, "t-old", b"old-old", soulseek());
    let active = import(&dir, &media, &account, "t-active", b"active!", soulseek());
    let recent = import(&dir, &media, &account, "t-recent", b"recent!", soulseek());
    media.touch_local(&account, &recent, "test").unwrap();
    let retain: BTreeSet<String> = [active.clone()].into_iter().collect();

    let eviction = media.evict(&account, 14, &retain, "test").expect("evict");

    assert_eq!(eviction.removed_media_file_ids, vec![old.clone()]);
    assert_eq!(eviction.bytes_after, 14);
    assert!(media.local_exists(&account, &active).unwrap());
    assert!(media.local_exists(&account, &recent).unwrap());
}

#[test]
fn an_evicted_replicated_download_keeps_a_released_row() {
    let (dir, media, account) = setup();
    let shared = import(&dir, &media, &account, "t1", b"shared!!", soulseek());
    let private = import(&dir, &media, &account, "t2", b"private!", soulseek());
    media
        .set_permission(&account, &private, false, "operator")
        .unwrap();

    let eviction = media.evict(&account, 0, &BTreeSet::new(), "test").unwrap();

    assert_eq!(eviction.removed_media_file_ids.len(), 2);
    let rows = media.held_files(&account).unwrap();
    let status = |id: &str| rows.iter().find(|r| r.id == id).map(|r| r.status);
    assert_eq!(status(&shared), Some(MediaFileStatus::Released));
    // A forbid of a granted file marks it withdrawn, so its release is signed too.
    assert_eq!(status(&private), Some(MediaFileStatus::Released));
}

/// Guard: every removal of media bytes in the media module goes through a path this file
/// tests or names. A new `remove_file` there must pass `MediaFileRecord::removable` and be
/// added here on purpose.
#[test]
fn media_bytes_are_removed_only_by_the_known_paths() {
    let known = [
        // `delete` and `forget`: both refuse a file that is not removable.
        ("store.rs", 2),
        // A copy that fails its manifest check, and `finish_releases` (mirror copies only).
        ("copies.rs", 2),
        // A just-staged import whose row and candidate failed to commit.
        ("mod.rs", 1),
    ];
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/media");
    for entry in fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let source = fs::read_to_string(&path).unwrap();
        let found = source.matches("remove_file(").count();
        let expected = known
            .iter()
            .find(|(file, _)| *file == name)
            .map_or(0, |(_, count)| *count);
        assert_eq!(
            found, expected,
            "media/{name}: a new path removes media bytes"
        );
    }
}

#[test]
fn releasing_an_operator_import_or_an_unknown_file_is_refused() {
    let (dir, media, account) = setup();
    let own = import(
        &dir,
        &media,
        &account,
        "own",
        b"the user's own original",
        Provenance::OperatorImport,
    );
    let unknown = import(
        &dir,
        &media,
        &account,
        "old",
        b"no evidence",
        Provenance::Unknown,
    );

    for (id, track) in [(&own, "own"), (&unknown, "old")] {
        assert!(media.release_file(&account, id, "test").is_err());
        assert!(media.begin_release(&account, id, "test").is_err());
        media.finish_releases(&account).unwrap();
        assert!(media.local_exists(&account, id).unwrap());
        assert_eq!(
            media.local_status(&account, id).unwrap(),
            Some(MediaFileStatus::Ready)
        );
        assert!(playable(&media, &account, track), "its candidate stays");
    }
}
