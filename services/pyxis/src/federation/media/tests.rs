use std::collections::BTreeSet;
use std::path::PathBuf;

use super::plan::plan;
use super::plan::tests::{held, manifest, Book, Node};
use super::readiness::{assess, Reason};
use super::values::{Released, Value};
use super::*;
use crate::media::Fidelity;

fn file(id: &str, track: &str, bytes: &[u8], provenance: Provenance) -> HeldFile {
    let replication = crate::media::provenance::default_replication(&provenance);
    HeldFile {
        id: id.into(),
        track_id: Some(track.into()),
        bytes: bytes.len() as u64,
        checksum: blake3::hash(bytes).to_hex().to_string(),
        format: Some("flac".into()),
        fidelity: Fidelity {
            lossless: true,
            bitrate_kbps: None,
            sample_rate_hz: None,
        },
        status: MediaFileStatus::Ready,
        provenance,
        replication,
        withdrawn: false,
        last_accessed_at: "2026-12-20T00:00:00Z".into(),
        provenance_evidence: None,
        mirror_version: None,
        mirror_proof: None,
        playable: true,
        absolute_path: PathBuf::from("/never/sent"),
    }
}

fn kinds(values: &[Value]) -> Vec<char> {
    values
        .iter()
        .map(|v| v.key().chars().next().unwrap())
        .collect()
}

#[test]
fn each_file_exports_exactly_what_its_provenance_and_state_allow() {
    let own = file("v1", "t1", b"own", Provenance::OperatorImport);
    let exported = exports_of(&own);
    assert_eq!(kinds(&exported), vec!['m', 'h']);
    let Value::Manifest(m) = &exported[0] else {
        panic!("manifest first")
    };
    assert_eq!(m.digest, own.checksum);
    assert_eq!(m.permission, "replicate");
    let encoded = String::from_utf8(exported[0].encode()).unwrap();
    assert!(!encoded.contains("/never/sent"), "no path in a manifest");

    let soulseek = file(
        "v2",
        "t2",
        b"dl",
        Provenance::ProviderDownload {
            plugin_id: "soulseek".into(),
        },
    );
    assert_eq!(
        kinds(&exports_of(&soulseek)),
        vec!['m', 'h'],
        "D89: downloads copy between the account's cores"
    );
    let mut forbidden = soulseek.clone();
    forbidden.replication = Replication::LocalOnly;
    assert!(
        exports_of(&forbidden).is_empty(),
        "--forbid keeps a download local"
    );
    assert!(exports_of(&file("v3", "t3", b"old", Provenance::Unknown)).is_empty());

    let mut withdrawn = own.clone();
    withdrawn.withdrawn = true;
    withdrawn.replication = Replication::LocalOnly;
    assert_eq!(kinds(&exports_of(&withdrawn)), vec!['w', 'x']);

    let mut evicted = own.clone();
    evicted.status = MediaFileStatus::Released;
    assert_eq!(kinds(&exports_of(&evicted)), vec!['x']);

    let origin = Node::new();
    let mut copy = file(
        "c1",
        "t1",
        b"own",
        Provenance::Mirror {
            origin: origin.id().to_string(),
        },
    );
    copy.mirror_version = Some("v1".into());
    assert_eq!(kinds(&exports_of(&copy)), vec!['h']);
    copy.status = MediaFileStatus::Quarantined;
    assert_eq!(kinds(&exports_of(&copy)), vec!['h', 'x']);

    let mut untracked = own;
    untracked.track_id = None;
    assert!(exports_of(&untracked).is_empty());
}

#[test]
fn validation_refuses_anything_that_is_not_one_canonical_value_for_its_key() {
    let m = manifest("t1", "v1", b"x", true);
    let good = Value::Manifest(m.clone()).encode();
    assert!(Value::decode(&m.key(), &good).is_ok());
    let spaced = String::from_utf8(good.clone()).unwrap().replace(',', ", ");
    assert!(Value::decode(&m.key(), spaced.as_bytes()).is_err());
    assert!(
        Value::decode("m/v2/t1", &good).is_err(),
        "key of another value"
    );
    assert!(Value::decode("q/v1/t1", &good).is_err());
    let mut extra: serde_json::Value = serde_json::from_slice(&good).unwrap();
    extra["path"] = "/srv/music/x.flac".into();
    assert!(Value::decode(&m.key(), &serde_json::to_vec(&extra).unwrap()).is_err());
    let mut bad = m.clone();
    bad.digest = "nothex".into();
    assert!(Value::decode(&bad.key(), &Value::Manifest(bad.clone()).encode()).is_err());
    let mut empty = m;
    empty.bytes = 0;
    assert!(Value::decode(&empty.key(), &Value::Manifest(empty.clone()).encode()).is_err());
}

fn library(tracks: &[&str]) -> Vec<String> {
    tracks.iter().map(|t| t.to_string()).collect()
}

#[test]
fn retiring_an_origin_whose_only_other_copy_is_partial_or_released_loses_the_track() {
    let (a, b) = (Node::new(), Node::new());
    let members: BTreeSet<_> = [a.id(), b.id()].into();
    let mut book = Book::default();
    let own = file("v1", "t1", b"bytes", Provenance::OperatorImport);
    let m = manifest("t1", "v1", b"bytes", true);
    book.write(&a, Value::Manifest(m.clone()));
    book.write(&a, held("v1", &m, None));
    // b only has a partial file: the manifest exists on b, no held record does.
    let partial = assess(
        &a.id(),
        &plan(&book.heads(), &members),
        std::slice::from_ref(&own),
        &library(&["t1"]),
        &BTreeSet::new(),
    );
    assert_eq!(partial.uncopied_bytes, 5);
    assert_eq!(partial.unavailable["t1"], Reason::NotCopied);
    // b publishes a copy: a may retire.
    book.write(&b, held("fb", &m, Some(&a)));
    let copied = assess(
        &a.id(),
        &plan(&book.heads(), &members),
        std::slice::from_ref(&own),
        &library(&["t1"]),
        &BTreeSet::new(),
    );
    assert_eq!(copied.uncopied_bytes, 0);
    assert!(copied.unavailable.is_empty());
    // b releases its copy (quarantine, replacement or withdrawal): lost again.
    book.write(&b, Value::Released(Released { file: "fb".into() }));
    let released = assess(
        &a.id(),
        &plan(&book.heads(), &members),
        &[own],
        &library(&["t1"]),
        &BTreeSet::new(),
    );
    assert_eq!(released.uncopied_versions, 1);
    assert_eq!(released.unavailable["t1"], Reason::NotCopied);
}

#[test]
fn a_mirror_judges_its_own_copy_without_counting_itself() {
    let (a, b) = (Node::new(), Node::new());
    let members: BTreeSet<_> = [a.id(), b.id()].into();
    let mut book = Book::default();
    let m = manifest("t1", "v1", b"bytes", true);
    book.write(&a, Value::Manifest(m.clone()));
    book.write(&b, held("fb", &m, Some(&a)));
    let mut copy = file(
        "fb",
        "t1",
        b"bytes",
        Provenance::Mirror {
            origin: a.id().to_string(),
        },
    );
    copy.mirror_version = Some("v1".into());
    // a never published a held record (its file is gone or it never had one): b is the
    // only holder, so retiring b loses the bytes.
    let alone = assess(
        &b.id(),
        &plan(&book.heads(), &members),
        std::slice::from_ref(&copy),
        &library(&["t1"]),
        &BTreeSet::new(),
    );
    assert_eq!(alone.uncopied_versions, 1);
    book.write(&a, held("v1", &m, None));
    let shared = assess(
        &b.id(),
        &plan(&book.heads(), &members),
        &[copy],
        &library(&["t1"]),
        &BTreeSet::new(),
    );
    assert_eq!(shared.uncopied_versions, 0);
}

#[test]
fn every_other_track_is_listed_with_why_it_would_be_unavailable() {
    let a = Node::new();
    let members: BTreeSet<_> = [a.id()].into();
    let soulseek = file(
        "v2",
        "t2",
        b"dl",
        Provenance::ProviderDownload {
            plugin_id: "soulseek".into(),
        },
    );
    let mut quarantined = file("v5", "t5", b"bad", Provenance::OperatorImport);
    quarantined.status = MediaFileStatus::Quarantined;
    let mut kept = file(
        "v6",
        "t6",
        b"kept",
        Provenance::ProviderDownload {
            plugin_id: "soulseek".into(),
        },
    );
    kept.replication = Replication::LocalOnly;
    let report = assess(
        &a.id(),
        &plan(&Book::default().heads(), &members),
        &[soulseek, quarantined, kept],
        &library(&["t2", "t3", "t4", "t5", "t6"]),
        &["t3".to_string()].into(),
    );
    // D89: a Soulseek file is permitted bytes that must be copied, not a file left behind.
    assert_eq!(report.unavailable["t2"], Reason::NotCopied);
    assert_eq!(report.unavailable["t3"], Reason::ProviderOnly);
    assert_eq!(report.unavailable["t4"], Reason::Missing);
    assert_eq!(report.unavailable["t5"], Reason::Missing);
    assert_eq!(
        report.unavailable["t6"],
        Reason::ExcludedByPermission,
        "forbidden"
    );
    assert_eq!(
        report.uncopied_bytes, 2,
        "the download's bytes must be copied"
    );
    assert_eq!(report.uncopied_versions, 1);
}

#[test]
fn two_manifests_on_one_key_project_as_a_conflict() {
    let mirror = MediaMirror::new(
        test_media(),
        super::config::Capabilities::default(),
        tempfile::tempdir().unwrap().path(),
    );
    let (a, b) = (Node::new(), Node::new());
    let one = Value::Manifest(manifest("t1", "v1", b"one", true)).encode();
    let two = Value::Manifest(manifest("t1", "v1", b"two", true)).encode();
    let head = |n: &Node, value: Vec<u8>| Head {
        author: n.id(),
        version: [(n.id(), 1)].into(),
        value,
    };
    let account = AccountId::new("a");
    assert_eq!(
        mirror
            .project(&account, "m/v1/t1", &[head(&a, one.clone())])
            .unwrap(),
        Projection::Unchanged
    );
    assert!(matches!(
        mirror
            .project(&account, "m/v1/t1", &[head(&a, one), head(&b, two)])
            .unwrap(),
        Projection::Conflict(_)
    ));
}

fn test_media() -> Media {
    let dir = tempfile::tempdir().unwrap().keep();
    Media::open(crate::db::store::Store::open(&dir).unwrap()).unwrap()
}

#[test]
fn an_offer_is_judged_against_the_origins_own_record() {
    use super::channel::Frame;
    use super::fetch::judge;
    let (a, relay) = (Node::new(), Node::new());
    let mut book = Book::default();
    let m = manifest("t1", "v1", b"bytes", true);
    let proof = book.write(&a, Value::Manifest(m.clone()));
    let offer = super::plan::Offer {
        key: m.key(),
        origin: a.id(),
        manifest: m.clone(),
        proof: proof.clone(),
    };
    let frame =
        |proof: crate::federation::records::Record, offset: u64, length: u64| Frame::Offer {
            proof,
            offset,
            length,
        };
    assert_eq!(judge(&offer, &frame(proof.clone(), 0, 5), 0), Ok(()));
    assert_eq!(judge(&offer, &frame(proof.clone(), 3, 5), 3), Ok(()));
    // Corrupt: the record no longer verifies.
    let mut tampered = proof.clone();
    tampered.value = Value::Manifest(manifest("t1", "v1", b"other", true)).encode();
    assert_eq!(
        judge(&offer, &frame(tampered, 0, 5), 0),
        Err("proofSignature")
    );
    // A relay that signs the same manifest itself is not the origin.
    let mut other = Book::default();
    let resigned = other.write(&relay, Value::Manifest(m.clone()));
    assert_eq!(
        judge(&offer, &frame(resigned, 0, 5), 0),
        Err("proofMismatch")
    );
    // Stale: the proof of another version of the track.
    let older = book.write(&a, Value::Manifest(manifest("t1", "v0", b"old", false)));
    assert_eq!(judge(&offer, &frame(older, 0, 5), 0), Err("proofMismatch"));
    // Truncated or overlong length, and an offset we did not ask for.
    assert_eq!(judge(&offer, &frame(proof.clone(), 0, 4), 0), Err("length"));
    assert_eq!(judge(&offer, &frame(proof, 0, 5), 2), Err("offset"));
    let refused = Frame::Refused {
        reason: "notMember".into(),
    };
    assert_eq!(judge(&offer, &refused, 0), Err("notAnOffer"));
}

#[test]
fn readiness_counts_files_and_bytes_per_provenance_and_permission() {
    let own = file("v1", "t1", b"own", Provenance::OperatorImport);
    let dl = file(
        "v2",
        "t2",
        b"download",
        Provenance::ProviderDownload {
            plugin_id: "soulseek".into(),
        },
    );
    let mut granted = file("v3", "t3", b"granted", Provenance::Unknown);
    granted.replication = Replication::Replicate;
    let mut gone = file("v4", "t4", b"gone", Provenance::OperatorImport);
    gone.status = MediaFileStatus::Released;
    let table = super::readiness::by_provenance(&[own, dl, granted, gone]);
    assert_eq!(table["operatorImport"]["replicate"]["files"], 1);
    assert_eq!(table["operatorImport"]["replicate"]["bytes"], 3);
    assert_eq!(table["providerDownload"]["replicate"]["bytes"], 8);
    assert_eq!(table["unknown"]["replicate"]["files"], 1);
    assert!(
        table["operatorImport"].get("localOnly").is_none(),
        "released rows hold no bytes"
    );
}

/// A version its origin's better version of the same track supersedes (stale, D72) is
/// never copied, so it must not block readiness forever: once a peer holds the current
/// version nothing playable is lost, and the superseded bytes are a consequence (D94).
/// Found by the real-data trial: 8 of 1,766 files were such versions and readiness stayed
/// `false` after every other file was copied.
#[test]
fn a_superseded_version_is_a_consequence_not_a_blocker() {
    let (a, b) = (Node::new(), Node::new());
    let members: BTreeSet<_> = [a.id(), b.id()].into();
    let mut book = Book::default();
    let mut old = file("v1", "t1", b"lossy", Provenance::OperatorImport);
    old.fidelity.lossless = false;
    let new = file("v2", "t1", b"lossless", Provenance::OperatorImport);
    let old_manifest = manifest("t1", "v1", b"lossy", false);
    let new_manifest = manifest("t1", "v2", b"lossless", true);
    book.write(&a, Value::Manifest(old_manifest));
    book.write(&a, Value::Manifest(new_manifest.clone()));
    book.write(&b, held("fb", &new_manifest, Some(&a)));
    let report = assess(
        &a.id(),
        &plan(&book.heads(), &members),
        &[old, new],
        &library(&["t1"]),
        &BTreeSet::new(),
    );
    assert_eq!(report.uncopied_versions, 0, "{report:?}");
    assert_eq!(report.superseded, (1, 5));
    assert!(report.unavailable.is_empty());
}

#[test]
fn eviction_takes_the_least_recently_played_unprotected_copy_held_elsewhere() {
    use super::placement::{evictions, Targets};
    let copy = |id: &str, track: &str, played: &str| {
        let mut f = file(
            id,
            track,
            b"123456",
            Provenance::Mirror {
                origin: "origin".into(),
            },
        );
        f.mirror_version = Some(format!("v-{id}"));
        f.last_accessed_at = played.into();
        f
    };
    let old = copy("old", "t1", "2026-01-01T00:00:00Z");
    let newer = copy("newer", "t2", "2026-06-01T00:00:00Z");
    let pinned = copy("pinned", "t3", "2025-01-01T00:00:00Z");
    let only_here = copy("only", "t4", "2024-01-01T00:00:00Z");
    let mut original = file("orig", "t5", b"123456", Provenance::OperatorImport);
    original.last_accessed_at = "2020-01-01T00:00:00Z".into();
    let files = [newer.clone(), old.clone(), pinned, only_here, original];
    let mut targets = Targets::default();
    targets.pinned.tracks.insert("t3".into());
    let elsewhere = |f: &HeldFile| f.id != "only";
    let chosen = evictions(&files, &targets, elsewhere, 5).unwrap();
    assert_eq!(
        chosen.iter().map(|f| f.id.as_str()).collect::<Vec<_>>(),
        ["old"]
    );
    let both = evictions(&files, &targets, elsewhere, 12).unwrap();
    assert_eq!(both.len(), 2);
    assert!(
        evictions(&files, &targets, elsewhere, 13).is_none(),
        "pinned, sole and original copies are never evicted"
    );
}

#[test]
fn review_unconfirmed_preferred_does_not_cover_the_last_old_file() {
    let a = Node::new();
    let mut book = Book::default();
    book.write(&a, Value::Manifest(manifest("t1", "v1", b"old", false)));
    book.write(&a, Value::Manifest(manifest("t1", "v2", b"new", true)));
    let old = file("v1", "t1", b"old", Provenance::OperatorImport);
    let p = plan(&book.heads(), &[a.id()].into());
    let report = assess(&a.id(), &p, &[old], &library(&["t1"]), &BTreeSet::new());
    assert_eq!(report.uncopied_versions, 1, "{report:?}");
}

#[test]
fn review_cached_single_version_never_authorizes_release() {
    let (a, b) = (Node::new(), Node::new());
    let mut book = Book::default();
    let m = manifest("t1", "v1", b"old", true);
    book.write(&a, Value::Manifest(m.clone()));
    book.write(&a, held("v1", &m, None));
    let p = plan(&book.heads(), &[a.id(), b.id()].into());
    let id = (a.id(), "v1".to_string());
    assert!(p.held_elsewhere(&id, &b.id()));
    let evidence = crate::federation::sync::confirmation::Evidence::default();
    assert!(!evidence.can_release(&p, &id, b.id()));
}

/// D146: held files are checked through `MediaMirror::intact`, which hashes a file again
/// only when it changed on disk. A direct digest check over held files elsewhere reads the
/// whole library on every call. Only these single-file checks call it directly: the cache
/// itself, a peer stream's one file, and a finished partial before it is published.
#[test]
fn federation_checks_held_files_only_through_the_verification_cache() {
    fn walk(dir: &std::path::Path, found: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, found);
            } else if path.extension().is_some_and(|e| e == "rs") {
                found.push(path);
            }
        }
    }
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/federation");
    let mut files = Vec::new();
    walk(&root, &mut files);
    let allowed = ["media/mod.rs", "media/peer.rs", "media/transfer.rs"];
    let mut direct: Vec<String> = files
        .iter()
        .filter(|path| !path.to_string_lossy().ends_with("tests.rs"))
        .filter(|path| {
            let text = std::fs::read_to_string(path).unwrap();
            text.contains("matches_digest(") || text.contains("store::checksum(")
        })
        .map(|path| {
            let relative = path.strip_prefix(&root).unwrap();
            relative.to_string_lossy().into_owned()
        })
        .collect();
    direct.sort();
    assert_eq!(direct, allowed, "check held files with MediaMirror::intact");
}

/// D158: every write of media bytes in federation passes the one storage check. Only the
/// byte channel's receiver (`fetch`, which fills a partial) opens a media file for writing,
/// and only `media_publish` turns bytes into a copy; both take an `Admission`, which only
/// `space::Ledger::admit` makes after `space::check`. `guard.rs` creates the federation
/// directory's lock file, which is not media. A new writer must take an admission too, and
/// join this list.
#[test]
fn every_media_write_in_federation_passes_the_storage_check() {
    fn walk(dir: &std::path::Path, found: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, found);
            } else if path.extension().is_some_and(|e| e == "rs") {
                found.push(path);
            }
        }
    }
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/federation");
    let mut files = Vec::new();
    walk(&root, &mut files);
    let shipping: Vec<(String, String)> = files
        .iter()
        .map(|path| {
            let relative = path
                .strip_prefix(&root)
                .unwrap()
                .to_string_lossy()
                .into_owned();
            (relative, std::fs::read_to_string(path).unwrap())
        })
        .filter(|(name, _)| !name.ends_with("tests.rs") && !name.starts_with("simulation/"))
        .collect();
    let mut writers: Vec<&str> = shipping
        .iter()
        .filter(|(_, text)| {
            ["OpenOptions", "File::create", "fs::copy(", "publish_copy("]
                .iter()
                .any(|call| text.contains(call))
        })
        .map(|(name, _)| name.as_str())
        .collect();
    writers.sort();
    assert_eq!(
        writers,
        ["guard.rs", "media/fetch.rs", "media/transfer.rs"],
        "a new media writer must take a space::Admission"
    );
    let text = |name: &str| &shipping.iter().find(|(n, _)| n == name).unwrap().1;
    let signature = |name: &str, function: &str| {
        let body = text(name);
        let start = body.find(&format!("fn {function}")).unwrap();
        body[start..start + body[start..].find('{').unwrap()].to_string()
    };
    assert!(signature("media/fetch.rs", "fetch").contains("admission: &Admission"));
    assert!(signature("media/transfer.rs", "media_publish").contains("admission: &Admission"));
    assert_eq!(
        text("media/transfer.rs").matches("publish_copy(").count(),
        1
    );
    // One check: no other file does the arithmetic or makes an admission.
    let checking: Vec<&str> = shipping
        .iter()
        .filter(|(_, text)| text.contains("check(limits") || text.contains("Admission {"))
        .map(|(name, _)| name.as_str())
        .collect();
    assert_eq!(checking, ["media/space.rs"]);
}

/// D160: a version only this core holds is `stuck` only when no confirmed member that holds
/// media is free to copy it and no such member is unconfirmed.
#[test]
fn a_version_is_stuck_only_when_no_member_that_holds_media_may_copy_it() {
    use crate::federation::sync::confirmation::Evidence;
    let (a, b) = (Node::new(), Node::new());
    let mut book = Book::default();
    book.write(&a, Value::Manifest(manifest("t1", "v1", b"only", true)));
    let p = plan(&book.heads(), &[a.id(), b.id()].into());
    let only = super::readiness::OnlyHere {
        file: "v1".into(),
        track: "t1".into(),
        origin: a.id().to_string(),
        version: "v1".into(),
        bytes: 4,
        digest: blake3::hash(b"only").to_hex().to_string(),
    };
    let stuck = |evidence: &Evidence| {
        super::readiness::held_back_on_peers(&p, evidence, std::slice::from_ref(&only))["stuck"]
            ["versions"]
            .as_u64()
            .unwrap()
    };
    // b did not answer: it may have room, so nothing is stuck.
    let unconfirmed = Evidence {
        missing: vec![b.id().to_string()],
        ..Evidence::default()
    };
    assert_eq!(stuck(&unconfirmed), 0);
    // No other member at all: nobody will copy it.
    assert_eq!(stuck(&Evidence::default()), 1);
}
