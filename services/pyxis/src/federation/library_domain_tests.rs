//! The register contract of the library domain without a network: what export names as
//! a basis, and what projection does while a local edit is unexported.

use super::*;
use crate::db::store::Store;
use crate::library::fact::TagSet;
use crate::library::{AlbumInput, SourceReference, TrackInput};

struct Core {
    _dir: tempfile::TempDir,
    library: Library,
    domain: LibraryDomain,
    me: NodeId,
    account: AccountId,
}

fn core() -> Core {
    let dir = tempfile::tempdir().unwrap();
    let library = Library::open(Store::open(dir.path()).unwrap());
    library.replica().bind(&AccountId::new("default"));
    let me = iroh::SecretKey::generate().public();
    Core {
        domain: LibraryDomain::new(library.clone(), me),
        library,
        me,
        _dir: dir,
        account: AccountId::new("default"),
    }
}

fn input() -> AlbumInput {
    AlbumInput {
        title: "Geogaddi".into(),
        artist: "Boards of Canada".into(),
        year: Some(2002),
        artwork_url: None,
        source_reference: Some(SourceReference {
            plugin_id: "ytmusic".into(),
            external_id: "OLAK5uy_geogaddi".into(),
        }),
        tracks: vec![TrackInput {
            id: None,
            title: "Music Is Math".into(),
            artist: "Boards of Canada".into(),
            duration_ms: Some(1000),
            track_number: Some(1),
        }],
    }
}

fn version(entries: &[(NodeId, u64)]) -> Version {
    entries.iter().copied().collect()
}

fn head(author: NodeId, version: Version, value: Vec<u8>) -> Head {
    Head {
        author,
        version,
        value,
    }
}

fn tags(value: &[u8]) -> Vec<String> {
    match decode(value).unwrap() {
        AlbumValue::Live(fact) => fact.tags.tags(),
        AlbumValue::Removed { .. } => panic!("removed"),
    }
}

fn only_export(core: &Core) -> Export {
    let mut exports = core.domain.export(&core.account, &[]).unwrap();
    assert_eq!(exports.len(), 1, "{exports:?}");
    exports.remove(0)
}

/// Add an album and settle its first export, so the key has a basis held by this core.
fn settled(core: &Core) -> (String, String, Version) {
    let album = core
        .library
        .add_album(&core.account, input(), "test")
        .unwrap();
    let export = only_export(core);
    assert_eq!(export.basis, Basis::Supersedes(vec![]));
    let v0 = version(&[(core.me, 1)]);
    let projected = core
        .domain
        .project(
            &core.account,
            &export.key,
            &[head(core.me, v0.clone(), export.value)],
        )
        .unwrap();
    assert!(
        matches!(projected, Projection::Applied | Projection::Unchanged),
        "{projected:?}"
    );
    assert!(
        core.domain.export(&core.account, &[]).unwrap().is_empty(),
        "settled"
    );
    (album.id, export.key, v0)
}

#[test]
fn a_peer_edit_between_commit_and_export_survives_beside_the_local_edit() {
    let core = core();
    let (album, key, v0) = settled(&core);
    core.library
        .set_tags(&core.account, &album, vec!["night".into()], "test")
        .unwrap();

    // A peer's edit of the same key arrives after the local commit, before the export.
    let peer = iroh::SecretKey::generate().public();
    let base = core
        .library
        .replica()
        .basis(&core.account, &key)
        .unwrap()
        .unwrap();
    let AlbumValue::Live(mut theirs) = decode(&base.value).unwrap() else {
        panic!()
    };
    theirs.tags = theirs.tags.edit(&["rain".to_string()], "peer-origin");
    let theirs = fact::canonical(&AlbumValue::Live(theirs));
    let p = version(&[(core.me, 1), (peer, 1)]);
    let held = core
        .domain
        .project(
            &core.account,
            &key,
            &[head(peer, p.clone(), theirs.clone())],
        )
        .unwrap();
    assert_eq!(
        held,
        Projection::Unchanged,
        "an unexported edit is never overwritten"
    );
    let album_now = core
        .library
        .get_album(&core.account, &album)
        .unwrap()
        .unwrap();
    assert_eq!(album_now.tags, vec!["night".to_string()]);

    // The export names exactly the basis captured at commit time, not the peer's head.
    let export = only_export(&core);
    assert_eq!(export.basis, Basis::Supersedes(vec![v0.clone()]));
    assert_eq!(tags(&export.value), vec!["night".to_string()]);

    // The engine writes it concurrent with the peer's head; projection merges both.
    let mine = version(&[(core.me, 2)]);
    let merged = core
        .domain
        .project(
            &core.account,
            &key,
            &[head(peer, p, theirs), head(core.me, mine, export.value)],
        )
        .unwrap();
    assert_eq!(merged, Projection::Applied);
    let album_now = core
        .library
        .get_album(&core.account, &album)
        .unwrap()
        .unwrap();
    assert_eq!(
        album_now.tags,
        vec!["night".to_string(), "rain".to_string()]
    );
    assert!(core.domain.export(&core.account, &[]).unwrap().is_empty());
}

#[test]
fn a_peer_head_with_the_same_value_stays_a_peer_head_and_settles_nothing() {
    let core = core();
    let (album, key, v0) = settled(&core);
    core.library
        .set_tags(&core.account, &album, vec!["night".into()], "test")
        .unwrap();
    let pending = only_export(&core);
    // The peer happens to write byte-identical tags on its own basis, concurrent with
    // ours: it does not cover the captured basis, so it carries nothing.
    let peer = iroh::SecretKey::generate().public();
    let p = version(&[(peer, 1)]);
    let held = core
        .domain
        .project(&core.account, &key, &[head(peer, p, pending.value.clone())])
        .unwrap();
    assert_eq!(held, Projection::Unchanged);
    let still = only_export(&core);
    assert_eq!(
        still.basis,
        Basis::Supersedes(vec![v0]),
        "no peer version is folded in"
    );
    assert_eq!(still.value, pending.value);
}

/// D104, from campaign seed 677: two cores removed one album on the same basis, so their
/// removals are byte-identical. The engine writes no record for an edit that a head with
/// the same value covering its whole basis carries (`engine::carried`); the pending row
/// must settle on that head, or the key never projects again.
#[test]
fn a_peer_head_that_carries_the_edit_settles_it() {
    let core = core();
    let (album, key, v0) = settled(&core);
    core.library
        .set_tags(&core.account, &album, vec!["night".into()], "test")
        .unwrap();
    let pending = only_export(&core);
    let Basis::Supersedes(basis) = pending.basis.clone() else {
        panic!()
    };
    let peer = iroh::SecretKey::generate().public();
    let p = version(&[(core.me, 1), (peer, 1)]);
    assert!(carries(&p, &pending.value, &pending.value, &basis));
    let projected = core
        .domain
        .project(&core.account, &key, &[head(peer, p, pending.value.clone())])
        .unwrap();
    assert!(
        matches!(projected, Projection::Applied | Projection::Unchanged),
        "{projected:?}"
    );
    assert!(
        core.domain.export(&core.account, &[]).unwrap().is_empty(),
        "the carried edit is settled"
    );
    let _ = v0;
}

#[test]
fn an_own_earlier_edit_is_folded_into_the_basis_of_the_next() {
    let core = core();
    let (album, key, v0) = settled(&core);
    core.library
        .set_tags(&core.account, &album, vec!["one".into()], "test")
        .unwrap();
    let first = only_export(&core);
    // A second edit lands between the engine writing the first and projecting it.
    core.library
        .set_tags(
            &core.account,
            &album,
            vec!["one".into(), "two".into()],
            "test",
        )
        .unwrap();
    let mine = version(&[(core.me, 2)]);
    core.domain
        .project(
            &core.account,
            &key,
            &[head(core.me, mine.clone(), first.value)],
        )
        .unwrap();
    let second = only_export(&core);
    let Basis::Supersedes(basis) = second.basis else {
        panic!()
    };
    assert_eq!(basis, vec![v0, mine], "the own earlier edit is an ancestor");
    assert_eq!(
        tags(&second.value),
        vec!["one".to_string(), "two".to_string()]
    );
}

#[test]
fn a_removal_is_exported_as_a_tombstone_and_a_concurrent_edit_keeps_the_album() {
    let core = core();
    let (album, key, v0) = settled(&core);
    let base = core
        .library
        .replica()
        .basis(&core.account, &key)
        .unwrap()
        .unwrap();
    assert!(core.library.remove_album(&core.account, &album).unwrap());
    let export = only_export(&core);
    assert_eq!(export.basis, Basis::Supersedes(vec![v0]));
    assert!(matches!(
        decode(&export.value),
        Some(AlbumValue::Removed { .. })
    ));
    assert_eq!(core.library.retired(&core.account).unwrap()[0].id, album);

    // A peer tagged the album without seeing the removal: the album comes back.
    let peer = iroh::SecretKey::generate().public();
    let AlbumValue::Live(mut edited) = decode(&base.value).unwrap() else {
        panic!()
    };
    edited.tags = TagSet::default().edit(&["keep".to_string()], "peer-origin");
    let edited = fact::canonical(&AlbumValue::Live(edited));
    let outcome = core
        .domain
        .project(
            &core.account,
            &key,
            &[
                head(core.me, version(&[(core.me, 2)]), export.value),
                head(peer, version(&[(core.me, 1), (peer, 1)]), edited),
            ],
        )
        .unwrap();
    assert!(
        matches!(outcome, Projection::Conflict(ref r) if r.contains("removed on one core")),
        "{outcome:?}"
    );
    let back = core
        .library
        .get_album(&core.account, &album)
        .unwrap()
        .unwrap();
    assert_eq!(back.tags, vec!["keep".to_string()]);
    assert!(
        core.library.retired(&core.account).unwrap().is_empty(),
        "live again"
    );
}

#[test]
fn values_from_peers_must_be_canonical_and_match_their_key() {
    let core = core();
    let (_album, key, _) = settled(&core);
    let base = core
        .library
        .replica()
        .basis(&core.account, &key)
        .unwrap()
        .unwrap();
    assert!(core.domain.validate(&key, &base.value).is_ok());
    let mut spaced = base.value.clone();
    spaced.push(b' ');
    assert!(core.domain.validate(&key, &spaced).is_err());
    assert!(core.domain.validate("album/0000", &base.value).is_err());
    assert!(core.domain.validate("shelf/x", &base.value).is_err());
}
