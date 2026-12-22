use std::path::Path;

use super::*;
use crate::federation::media::config::Capabilities;
use crate::media::{Fidelity, Media, Provenance, Replication};

fn held(path: &Path, bytes: &[u8]) -> HeldFile {
    std::fs::write(path, bytes).unwrap();
    HeldFile {
        id: path.file_name().unwrap().to_string_lossy().into_owned(),
        track_id: Some("t1".into()),
        bytes: bytes.len() as u64,
        checksum: blake3::hash(bytes).to_hex().to_string(),
        format: Some("flac".into()),
        fidelity: Fidelity {
            lossless: true,
            bitrate_kbps: None,
            sample_rate_hz: None,
        },
        status: MediaFileStatus::Ready,
        provenance: Provenance::OperatorImport,
        replication: Replication::Replicate,
        withdrawn: false,
        last_accessed_at: "2026-12-22T00:00:00Z".into(),
        provenance_evidence: None,
        mirror_version: None,
        mirror_proof: None,
        playable: true,
        absolute_path: path.to_path_buf(),
    }
}

fn hashed(mirror: &MediaMirror) -> u64 {
    let mut status = serde_json::json!({});
    mirror.describe_transfers(&AccountId::new("default"), &mut status);
    status["transfers"]["hashedBytes"].as_u64().unwrap()
}

/// D146: a peer asks for a confirmation before every transfer it starts, finishes or
/// serves. Answering one must not read every held byte again: on a large library that is
/// a full-disk read per request, which outlasts the request's own timeout.
#[test]
fn a_census_hashes_each_file_once_until_it_changes() {
    let dir = tempfile::tempdir().unwrap();
    let store = crate::db::store::Store::open(dir.path()).unwrap();
    let mirror = MediaMirror::new(
        Media::open(store).unwrap(),
        Capabilities::default(),
        &dir.path().join("federation"),
    );
    let one = held(&dir.path().join("one.flac"), &[1u8; 70_000]);
    let two = held(&dir.path().join("two.flac"), &[2u8; 30_000]);
    let files = || vec![one.clone(), two.clone()];

    let (verified, unreadable) = census(&mirror, files());
    assert_eq!(
        verified,
        [one.checksum.clone(), two.checksum.clone()].into()
    );
    assert!(unreadable.is_empty());
    assert_eq!(
        hashed(&mirror),
        100_000,
        "the first census reads every byte once"
    );
    for _ in 0..5 {
        assert_eq!(census(&mirror, files()).0.len(), 2);
    }
    assert_eq!(
        hashed(&mirror),
        100_000,
        "later censuses only stat the files"
    );

    // Bytes changed on disk move the change time: that file is read again, and fails.
    // The kernel stamps change times from a coarse clock; step past one tick of it.
    std::thread::sleep(std::time::Duration::from_millis(20));
    std::fs::write(&two.absolute_path, [9u8; 30_000]).unwrap();
    let (verified, unreadable) = census(&mirror, files());
    assert_eq!(verified, [one.checksum.clone()].into());
    assert!(unreadable.is_empty());
    assert_eq!(hashed(&mirror), 130_000);

    // A file that is gone is unreadable, never verified from the cache.
    std::fs::remove_file(&one.absolute_path).unwrap();
    let (verified, unreadable) = census(&mirror, files());
    assert!(verified.is_empty());
    assert_eq!(unreadable, [one.checksum.clone()].into());
}
