use super::*;
use crate::accounts::Accounts;
use crate::library::{AlbumInput, Library, PlaylistInput, TrackInput};

#[test]
fn local_writes_leave_both_replica_collections_empty() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let replica = Replica::new(store.clone());
    let accounts = Accounts::open_with_replica(store.clone(), replica.clone()).unwrap();
    let library = Library::open_with_replica(replica.clone(), store);
    let grant = accounts.create_account("listener", "phone").unwrap();
    let auth = accounts.authenticate(&grant.bearer_token).unwrap().unwrap();
    let account = &auth.account_id;
    let assert_local = || {
        assert!(replica.all_pending(account).unwrap().is_empty());
        assert!(replica.basis_keys(account, "").unwrap().is_empty());
    };
    assert_local();
    accounts
        .set_settings(&auth, 0, vec!["music".into()])
        .unwrap();
    assert_local();
    let input = AlbumInput {
        title: "Album".into(),
        artist: "Artist".into(),
        year: None,
        artwork_url: None,
        source_reference: None,
        tracks: vec![TrackInput {
            id: None,
            title: "Track".into(),
            artist: "Artist".into(),
            duration_ms: None,
            track_number: None,
        }],
    };
    let album = library.add_album(account, input, "phone").unwrap();
    library
        .set_tags(account, &album.id, vec!["new".into()], "phone")
        .unwrap();
    assert_local();
    let playlist = PlaylistInput {
        title: "Playlist".into(),
        track_ids: vec![],
    };
    let playlist = library.create_playlist(account, playlist, "phone").unwrap();
    assert_local();
    let tracks = vec![album.tracks[0].id.clone()];
    let edited = library
        .add_playlist_tracks(account, &playlist.id, tracks.clone(), "append", "phone")
        .unwrap()
        .unwrap();
    assert_eq!(edited.track_ids, tracks);
    assert_local();
}
