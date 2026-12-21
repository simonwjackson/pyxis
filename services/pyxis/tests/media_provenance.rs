//! Provenance and replication permission of local media (U76, D70, D89).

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
        Replication::Replicate,
        "Soulseek downloads copy between the account's cores (D89)"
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
fn eviction_keeps_a_released_row_for_a_download_that_may_have_been_announced() {
    let (dir, _store, media, account) = setup();
    let shared = import(
        &dir,
        &media,
        &account,
        "t1",
        b"shared!!",
        Provenance::ProviderDownload {
            plugin_id: "soulseek".into(),
        },
    );
    // The user's own originals are never evicted (D145).
    let own = import(
        &dir,
        &media,
        &account,
        "t2",
        b"own!!!!!",
        Provenance::OperatorImport,
    );
    let private = import(
        &dir,
        &media,
        &account,
        "t3",
        b"private!",
        Provenance::Unknown,
    );
    let eviction = media
        .evict(&account, 0, &Default::default(), "test")
        .unwrap();
    assert_eq!(eviction.removed_media_file_ids, vec![shared.clone()]);
    let rows = media.held_files(&account).unwrap();
    let row = |id: &str| rows.iter().find(|r| r.id == id).unwrap();
    assert_eq!(row(&shared).status, MediaFileStatus::Released);
    assert!(!row(&shared).playable);
    assert_eq!(row(&own).status, MediaFileStatus::Ready);
    assert_eq!(row(&private).status, MediaFileStatus::Ready);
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

/// Rows as the code before D70 wrote them: no provenance, the importer's `updatedBy`.
fn pre_provenance_store(dir: &std::path::Path) {
    let store = Store::open(dir).expect("store");
    store
        .put_account(
            "account-a",
            &json!({ "id": "account-a", "name": "a", "isDefault": true, "createdAt": "2026-01-01T00:00:00Z" }),
        )
        .unwrap();
    let account = AccountId::new("account-a");
    let media_dir = dir.join("media").join("account-a");
    fs::create_dir_all(&media_dir).unwrap();
    for (file, track, by, revision) in [
        ("imported", "t-import", "operator:zao-import-20261124", 3),
        ("downloaded", "t-soulseek", "provider:soulseek", 1),
        ("mystery", "t-mystery", "device-a", 1),
    ] {
        let bytes = format!("{file} bytes");
        fs::write(media_dir.join(format!("{file}.flac")), &bytes).unwrap();
        // A played row: `revision` and `updatedBy` no longer name the importer.
        let row = json!({
            "id": file, "path": format!("account-a/{file}.flac"), "bytes": bytes.len(),
            "checksum": blake3::hash(bytes.as_bytes()).to_hex().to_string(), "format": "flac",
            "lastAccessedAt": "2026-11-25T00:00:00Z", "pinned": false, "status": "ready",
            "revision": revision, "updatedBy": if revision == 1 { by } else { "system" },
            "updatedAt": "2026-11-25T00:00:00Z",
        });
        store
            .put(schema::MEDIA_FILES, &account, file, &row)
            .unwrap();
        let candidate = json!({
            "id": format!("c-{file}"), "trackId": track, "kind": "local", "mediaFileId": file,
            "format": "flac", "lossless": true, "discoveredAt": "2026-11-24T00:00:00Z",
            "revision": 1, "updatedBy": by, "updatedAt": "2026-11-24T00:00:00Z",
        });
        store
            .put(
                schema::TRACK_CANDIDATES,
                &account,
                &format!("c-{file}"),
                &candidate,
            )
            .unwrap();
    }
    let job = json!({
        "id": "soulseek:t-soulseek", "providerId": "soulseek", "trackId": "t-soulseek",
        "status": "satisfied", "attempts": 2, "nextAttemptAt": "2026-12-01T00:00:00Z",
        "revision": 3, "updatedBy": "provider:soulseek", "updatedAt": "2026-11-24T00:00:00Z",
    });
    store
        .put(
            schema::FIDELITY_UPGRADE_JOBS,
            &account,
            "soulseek:t-soulseek",
            &job,
        )
        .unwrap();
    store.close().unwrap();
}

fn copy_dir(from: &std::path::Path, to: &std::path::Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap().flatten() {
        let target = to.join(entry.file_name());
        if entry.path().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

#[test]
fn rows_from_before_provenance_are_classified_once_from_store_evidence() {
    let original = tempfile::tempdir().unwrap();
    pre_provenance_store(original.path());
    // Work on a copy, as an operator would before touching the real store.
    let copy = tempfile::tempdir().unwrap();
    copy_dir(original.path(), copy.path());
    let account = AccountId::new("account-a");
    let rows = |media: &Media| -> Vec<HeldFile> {
        let mut rows = media.held_files(&account).unwrap();
        rows.sort_by(|a, b| a.id.cmp(&b.id));
        rows
    };
    let first = {
        let store = Store::open(copy.path()).unwrap();
        let media = Media::open(store.clone()).unwrap();
        let first = rows(&media);
        store.close().unwrap();
        first
    };
    let by_id = |id: &str| first.iter().find(|f| f.id == id).unwrap().clone();
    let imported = by_id("imported");
    assert_eq!(imported.provenance, Provenance::OperatorImport);
    assert_eq!(imported.replication, Replication::Replicate);
    assert_eq!(imported.track_id.as_deref(), Some("t-import"));
    assert!(imported
        .provenance_evidence
        .as_deref()
        .unwrap()
        .contains("operator:zao-import-20261124"));
    let downloaded = by_id("downloaded");
    assert_eq!(
        downloaded.provenance,
        Provenance::ProviderDownload {
            plugin_id: "soulseek".into()
        }
    );
    assert_eq!(
        downloaded.replication,
        Replication::Replicate,
        "D89: an existing Soulseek row copies without a grant"
    );
    assert!(downloaded
        .provenance_evidence
        .as_deref()
        .unwrap()
        .contains("soulseek:t-soulseek status satisfied"));
    let mystery = by_id("mystery");
    assert_eq!(mystery.provenance, Provenance::Unknown);
    assert_eq!(mystery.replication, Replication::LocalOnly);
    assert_eq!(mystery.provenance_evidence.as_deref(), Some("none"));
    // The candidates restate it.
    let store = Store::open(copy.path()).unwrap();
    let candidate: serde_json::Value = store
        .get(schema::TRACK_CANDIDATES, &account, "c-imported")
        .unwrap()
        .unwrap();
    assert_eq!(candidate["provenance"], "operatorImport");
    assert_eq!(candidate["replication"], "replicate");
    // Reopening twice changes nothing.
    let before: serde_json::Value = store
        .get(schema::MEDIA_FILES, &account, "mystery")
        .unwrap()
        .unwrap();
    for _ in 0..2 {
        let media = Media::open(store.clone()).unwrap();
        assert_eq!(rows(&media), first);
    }
    let after: serde_json::Value = store
        .get(schema::MEDIA_FILES, &account, "mystery")
        .unwrap()
        .unwrap();
    assert_eq!(
        before["revision"], after["revision"],
        "an unknown row is not rewritten"
    );
    store.close().unwrap();
    // The original store was never touched.
    let untouched = Store::open(original.path()).unwrap();
    let raw: serde_json::Value = untouched
        .get(schema::MEDIA_FILES, &account, "imported")
        .unwrap()
        .unwrap();
    assert!(raw.get("provenance").is_none());
    untouched.close().unwrap();
}

#[test]
fn a_bulk_grant_by_provenance_lists_its_changes_first_and_withdraws_explicitly() {
    let (dir, _store, media, account) = setup();
    let import_all = |tracks: &[&str], provenance: Provenance| -> Vec<String> {
        tracks
            .iter()
            .map(|track| {
                import(
                    &dir,
                    &media,
                    &account,
                    track,
                    track.as_bytes(),
                    provenance.clone(),
                )
            })
            .collect()
    };
    let unknown = import_all(&["t1", "t2"], Provenance::Unknown);
    let downloads = import_all(
        &["t3", "t4"],
        Provenance::ProviderDownload {
            plugin_id: "soulseek".into(),
        },
    );
    let own = import_all(&["t5"], Provenance::OperatorImport).remove(0);
    let replication = |id: &String| held(&media, &account, id).replication;
    // Unknown rows need a grant; a dry run lists it and changes nothing.
    let planned = media
        .set_permission_by_kind(&account, "unknown", true, true, "operator")
        .unwrap();
    assert_eq!(planned.len(), 2);
    assert_eq!(planned[0].from, Replication::LocalOnly);
    assert!(
        unknown
            .iter()
            .all(|id| replication(id) == Replication::LocalOnly),
        "a dry run changes nothing"
    );
    let granted = media
        .set_permission_by_kind(&account, "unknown", true, false, "operator")
        .unwrap();
    assert_eq!(granted, planned);
    assert!(unknown
        .iter()
        .all(|id| replication(id) == Replication::Replicate));
    // Soulseek downloads copy by default (D89); a bulk --forbid keeps them local.
    assert!(downloads
        .iter()
        .all(|id| replication(id) == Replication::Replicate));
    let taken = media
        .set_permission_by_kind(&account, "providerDownload", false, false, "operator")
        .unwrap();
    assert_eq!(taken.len(), 2);
    assert!(downloads.iter().all(
        |id| replication(id) == Replication::LocalOnly && held(&media, &account, id).withdrawn
    ));
    assert_eq!(
        replication(&own),
        Replication::Replicate,
        "another kind is untouched"
    );
    assert!(!held(&media, &account, &own).withdrawn);
    assert!(matches!(
        media.set_permission_by_kind(&account, "mirror", true, true, "operator"),
        Err(PermitError::Kind(_))
    ));
}

/// A withdrawal is signed and never taken back (D72), so a grant of a withdrawn original
/// would report it permitted while no peer ever copies it again. Both grant paths refuse
/// it instead (D99): the single grant says so, the bulk grant leaves it out. Found by the
/// federation fault campaign (seed 92: publish, withdraw, grant, and no copy anywhere).
#[test]
fn a_withdrawn_original_is_never_granted_again() {
    let (dir, _store, media, account) = setup();
    let id = import(
        &dir,
        &media,
        &account,
        "t1",
        b"mine",
        Provenance::OperatorImport,
    );
    assert_eq!(
        held(&media, &account, &id).replication,
        Replication::Replicate
    );
    media
        .set_permission(&account, &id, false, "operator")
        .unwrap();
    assert!(held(&media, &account, &id).withdrawn);
    assert!(matches!(
        media.set_permission(&account, &id, true, "operator"),
        Err(PermitError::Withdrawn(_))
    ));
    let changes = media
        .set_permission_by_kind(&account, "operatorImport", true, false, "operator")
        .unwrap();
    assert!(changes.is_empty(), "{changes:?}");
    let after = held(&media, &account, &id);
    assert_eq!(after.replication, Replication::LocalOnly);
    assert!(after.withdrawn);
}

#[test]
fn review_publication_retries_instead_of_overwriting_an_unreadable_target() {
    let (_dir, _store, media, account) = setup();
    let bytes = b"mirrored audio";
    let partials = media.mirror_partials(&account);
    fs::create_dir_all(&partials).unwrap();
    let partial = partials.join("p");
    let target = media.copy_path(&account, "origin-node", "v1", Some("flac"));
    std::os::unix::fs::symlink(&target, &target).unwrap();
    let publish = || media.publish_copy(&account, copy_input(bytes, "v1"), &partial, "mirror");
    assert!(publish().is_err());
    assert!(target.is_symlink());
    fs::write(&partial, bytes).unwrap();
    assert!(publish().is_err());
    assert!(target.is_symlink());
    assert_eq!(fs::read(&partial).unwrap(), bytes);
    fs::remove_file(target).unwrap();
    publish().unwrap();
}
