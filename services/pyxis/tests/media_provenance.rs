//! Provenance and replication permission of local media (U76, D70, D79).

use std::fs;

use pyxis::db::schema;
use pyxis::db::store::{AccountId, Store};
use pyxis::media::{
    CopyInput, Fidelity, HeldFile, LocalCandidateInput, Media, MediaFileStatus, PermitError,
    PluginCandidateInput, Provenance, Replication, ResolveOutcome,
};
use serde_json::json;

fn setup() -> (tempfile::TempDir, Store, Media, AccountId) {
    let dir = tempfile::tempdir().expect("temp dir");
    let store = Store::open(dir.path()).expect("open store");
    let media = Media::open(store.clone()).expect("open media");
    (dir, store, media, AccountId::new("account-a"))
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

fn held(media: &Media, account: &AccountId, id: &str) -> HeldFile {
    media
        .held_files(account)
        .unwrap()
        .into_iter()
        .find(|f| f.id == id)
        .unwrap_or_else(|| panic!("no row {id}"))
}

#[test]
fn each_provenance_gets_its_policy_permission() {
    let (dir, _store, media, account) = setup();
    let own = import(
        &dir,
        &media,
        &account,
        "t1",
        b"own",
        Provenance::OperatorImport,
    );
    let soulseek = import(
        &dir,
        &media,
        &account,
        "t2",
        b"downloaded",
        Provenance::ProviderDownload {
            plugin_id: "soulseek".into(),
        },
    );
    let unstated = media
        .import_local_candidate(
            &account,
            "t3",
            &{
                let path = dir.path().join("t3.flac");
                fs::write(&path, b"unstated").unwrap();
                path
            },
            LocalCandidateInput::lossless("flac", false),
            "test",
        )
        .unwrap()
        .media_file_id;
    let own = held(&media, &account, &own);
    assert_eq!(own.provenance, Provenance::OperatorImport);
    assert_eq!(own.replication, Replication::Replicate);
    assert_eq!(own.track_id.as_deref(), Some("t1"));
    assert!(own.playable);
    assert_eq!(
        own.checksum,
        blake3::hash(b"own").to_hex().to_string(),
        "the digest a manifest states is the store's checksum"
    );
    assert_eq!(
        held(&media, &account, &soulseek).replication,
        Replication::LocalOnly,
        "Soulseek downloads stay local by default (D79)"
    );
    let unstated = held(&media, &account, &unstated);
    assert_eq!(unstated.provenance, Provenance::Unknown);
    assert_eq!(unstated.replication, Replication::LocalOnly);
}

#[test]
fn a_row_from_before_provenance_reads_as_unknown_and_local_only() {
    let (dir, store, media, account) = setup();
    let media_dir = dir.path().join("media").join("account-a");
    fs::create_dir_all(&media_dir).unwrap();
    fs::write(media_dir.join("old.flac"), b"old bytes").unwrap();
    let row = json!({
        "id": "old", "path": "account-a/old.flac", "bytes": 9,
        "checksum": blake3::hash(b"old bytes").to_hex().to_string(), "format": "flac",
        "lastAccessedAt": "2026-01-01T00:00:00Z", "pinned": false, "status": "ready",
        "revision": 1, "updatedBy": "v2", "updatedAt": "2026-01-01T00:00:00Z",
    });
    store
        .put(schema::MEDIA_FILES, &account, "old", &row)
        .unwrap();
    let old = held(&media, &account, "old");
    assert_eq!(old.provenance, Provenance::Unknown);
    assert_eq!(old.replication, Replication::LocalOnly);
    assert_eq!(old.track_id, None);
}

#[test]
fn plugin_candidates_are_provider_streams_that_never_copy() {
    let (_dir, _store, media, account) = setup();
    let candidate = media
        .add_plugin_candidate(
            &account,
            "t1",
            PluginCandidateInput {
                plugin_id: "ytmusic".into(),
                external_id: "x".into(),
                format: None,
                fidelity: Fidelity {
                    lossless: false,
                    bitrate_kbps: Some(160),
                    sample_rate_hz: None,
                },
            },
            "test",
        )
        .unwrap();
    assert_eq!(
        candidate.provenance,
        Provenance::ProviderStream {
            plugin_id: "ytmusic".into()
        }
    );
    assert!(media.held_files(&account).unwrap().is_empty());
    assert_eq!(
        media.tracks_with_streams(&account).unwrap(),
        ["t1".to_string()].into()
    );
}

#[test]
fn an_operator_grant_and_withdrawal_are_explicit() {
    let (dir, _store, media, account) = setup();
    let id = import(
        &dir,
        &media,
        &account,
        "t1",
        b"downloaded",
        Provenance::ProviderDownload {
            plugin_id: "soulseek".into(),
        },
    );
    assert_eq!(
        media
            .set_permission(&account, &id, true, "operator")
            .unwrap(),
        Replication::Replicate
    );
    let granted = held(&media, &account, &id);
    assert_eq!(granted.replication, Replication::Replicate);
    assert!(!granted.withdrawn);
    media
        .set_permission(&account, &id, false, "operator")
        .unwrap();
    let taken = held(&media, &account, &id);
    assert_eq!(taken.replication, Replication::LocalOnly);
    assert!(
        taken.withdrawn,
        "a taken-back grant is a withdrawal to sign"
    );
    // A file that was never permitted is not withdrawn: nothing was ever announced.
    let never = import(&dir, &media, &account, "t2", b"x", Provenance::Unknown);
    media
        .set_permission(&account, &never, false, "operator")
        .unwrap();
    assert!(!held(&media, &account, &never).withdrawn);
    assert!(matches!(
        media.set_permission(&account, "missing", true, "operator"),
        Err(PermitError::Unknown(_))
    ));
}

#[test]
fn eviction_keeps_a_released_row_for_a_file_that_may_have_been_announced() {
    let (dir, _store, media, account) = setup();
    let shared = import(
        &dir,
        &media,
        &account,
        "t1",
        b"shared!!",
        Provenance::OperatorImport,
    );
    let private = import(
        &dir,
        &media,
        &account,
        "t2",
        b"private!",
        Provenance::Unknown,
    );
    let eviction = media
        .evict(&account, 0, &Default::default(), "test")
        .unwrap();
    assert_eq!(eviction.removed_media_file_ids.len(), 2);
    let rows = media.held_files(&account).unwrap();
    assert_eq!(rows.len(), 1, "only the announced file leaves a row");
    assert_eq!(rows[0].id, shared);
    assert_eq!(rows[0].status, MediaFileStatus::Released);
    assert!(!rows[0].playable);
    assert!(!rows.iter().any(|r| r.id == private));
}

fn copy_input(bytes: &[u8], version: &str) -> CopyInput {
    CopyInput {
        track_id: "t1".into(),
        origin: "origin-node".into(),
        version: version.into(),
        digest: blake3::hash(bytes).to_hex().to_string(),
        bytes: bytes.len() as u64,
        format: Some("flac".into()),
        fidelity: Fidelity {
            lossless: true,
            bitrate_kbps: None,
            sample_rate_hz: None,
        },
        proof: "{\"signed\":true}".into(),
    }
}

#[test]
fn a_copy_is_published_once_and_a_crash_between_steps_is_finished_by_a_retry() {
    let (_dir, _store, media, account) = setup();
    let bytes = b"mirrored audio";
    let partials = media.mirror_partials(&account);
    fs::create_dir_all(&partials).unwrap();
    let partial = partials.join("p");
    fs::write(&partial, bytes).unwrap();
    // A crash after the rename and before the row: the final file is in place, no row.
    let target = media.copy_path(&account, "origin-node", "v1", Some("flac"));
    fs::rename(&partial, &target).unwrap();
    assert!(media.held_files(&account).unwrap().is_empty());
    assert_eq!(
        media.resolve(&account, "t1", &Default::default()).unwrap(),
        ResolveOutcome::Unavailable,
        "a file without a row and a candidate is never playable"
    );
    let id = media
        .publish_copy(&account, copy_input(bytes, "v1"), &partial, "mirror")
        .unwrap();
    let again = media
        .publish_copy(&account, copy_input(bytes, "v1"), &partial, "mirror")
        .unwrap();
    assert_eq!(id, again, "publication is idempotent");
    let copy = held(&media, &account, &id);
    assert_eq!(
        copy.provenance,
        Provenance::Mirror {
            origin: "origin-node".into()
        }
    );
    assert_eq!(copy.mirror_version.as_deref(), Some("v1"));
    assert_eq!(copy.mirror_proof.as_deref(), Some("{\"signed\":true}"));
    assert!(copy.playable);
    let resolved = media
        .resolve(&account, "t1", &Default::default())
        .unwrap()
        .ready()
        .unwrap();
    assert_eq!(resolved.format.as_deref(), Some("flac"));
    // A copy is outside the acquisition budget and is never evicted.
    let eviction = media
        .evict(&account, 0, &Default::default(), "test")
        .unwrap();
    assert!(eviction.removed_media_file_ids.is_empty());
    assert_eq!(eviction.bytes_after, 0);
    // Release stops playback and keeps a released row as evidence.
    assert!(media.release_file(&account, &id, "mirror").unwrap());
    assert_eq!(
        held(&media, &account, &id).status,
        MediaFileStatus::Released
    );
    assert_eq!(
        media.resolve(&account, "t1", &Default::default()).unwrap(),
        ResolveOutcome::Unavailable
    );
    assert!(!target.exists());
    assert!(matches!(
        media.set_permission(&account, &id, true, "operator"),
        Err(PermitError::Copy(_))
    ));
}

#[test]
fn a_copy_that_does_not_match_its_manifest_is_never_published() {
    let (_dir, _store, media, account) = setup();
    let partials = media.mirror_partials(&account);
    fs::create_dir_all(&partials).unwrap();
    let partial = partials.join("p");
    fs::write(&partial, b"tampered bytes").unwrap();
    assert!(media
        .publish_copy(
            &account,
            copy_input(b"original bytes", "v1"),
            &partial,
            "mirror"
        )
        .is_err());
    assert!(media.held_files(&account).unwrap().is_empty());
    assert!(!media
        .copy_path(&account, "origin-node", "v1", Some("flac"))
        .exists());
}
