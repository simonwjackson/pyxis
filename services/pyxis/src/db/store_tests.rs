use super::*;
use serde::Deserialize;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AlbumRecord {
    id: String,
    account_id: String,
    title: String,
    artist: String,
    normalized_title: String,
    normalized_artist: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    year: Option<u32>,
    added_at: String,
    revision: u64,
    updated_by: String,
    updated_at: String,
}

fn album(title: &str) -> AlbumRecord {
    AlbumRecord {
        id: String::new(),
        account_id: String::new(),
        title: title.to_string(),
        artist: "Boards of Canada".into(),
        normalized_title: title.to_lowercase(),
        normalized_artist: "boards of canada".into(),
        year: Some(1998),
        added_at: "2026-08-21T00:00:00Z".into(),
        revision: 1,
        updated_by: "device-a".into(),
        updated_at: "2026-08-21T00:00:00Z".into(),
    }
}

fn temp_store() -> (tempfile::TempDir, Store) {
    let dir = tempfile::tempdir().expect("temp dir");
    let store = Store::open(dir.path()).expect("open store");
    (dir, store)
}

#[test]
fn writes_and_reads_back_within_one_account() {
    let (_dir, store) = temp_store();
    let account = AccountId::new("acct-1");

    store
        .put(
            schema::ALBUMS,
            &account,
            "album-1",
            &album("Music Has the Right"),
        )
        .expect("put");

    let found: Option<AlbumRecord> = store.get(schema::ALBUMS, &account, "album-1").expect("get");

    assert_eq!(found.expect("record").title, "Music Has the Right");
}

#[test]
fn put_stamps_the_scope_so_callers_cannot_misfile_a_record() {
    let (_dir, store) = temp_store();
    let account = AccountId::new("acct-1");

    store
        .put(schema::ALBUMS, &account, "album-1", &album("Geogaddi"))
        .expect("put");

    let found: AlbumRecord = store
        .get(schema::ALBUMS, &account, "album-1")
        .expect("get")
        .expect("record");

    assert_eq!(found.account_id, "acct-1");
    assert_eq!(found.id, "album-1");
}

#[test]
fn one_account_cannot_read_another_accounts_record_by_id() {
    let (_dir, store) = temp_store();
    let mine = AccountId::new("acct-1");
    let theirs = AccountId::new("acct-2");

    store
        .put(schema::ALBUMS, &mine, "album-1", &album("Geogaddi"))
        .expect("put");

    let leaked: Option<AlbumRecord> = store.get(schema::ALBUMS, &theirs, "album-1").expect("get");

    assert!(leaked.is_none());
}

#[test]
fn scoped_writes_cannot_take_an_id_from_another_account() {
    let (_dir, store) = temp_store();
    let first = AccountId::new("acct-1");
    let second = AccountId::new("acct-2");
    store
        .put(schema::ALBUMS, &first, "shared-id", &album("Geogaddi"))
        .expect("first put");

    store
        .put(schema::ALBUMS, &second, "shared-id", &album("Stolen"))
        .expect_err("single put must reject cross-account id collision");
    store
        .put_batch(
            schema::ALBUMS,
            &second,
            &[("shared-id".into(), album("Stolen in batch"))],
        )
        .expect_err("batch put must reject cross-account id collision");

    let owner: AlbumRecord = store
        .get(schema::ALBUMS, &first, "shared-id")
        .expect("get owner")
        .expect("owner record");
    let thief: Option<AlbumRecord> = store
        .get(schema::ALBUMS, &second, "shared-id")
        .expect("get thief");
    assert_eq!(owner.title, "Geogaddi");
    assert!(thief.is_none());
}

#[test]
fn identically_titled_albums_in_two_accounts_do_not_collide() {
    let (_dir, store) = temp_store();
    let first = AccountId::new("acct-1");
    let second = AccountId::new("acct-2");

    store
        .put(schema::ALBUMS, &first, "a", &album("Geogaddi"))
        .expect("put first");
    store
        .put(schema::ALBUMS, &second, "b", &album("Geogaddi"))
        .expect("put second");

    let first_albums: Vec<AlbumRecord> = store.list(schema::ALBUMS, &first).expect("list");
    let second_albums: Vec<AlbumRecord> = store.list(schema::ALBUMS, &second).expect("list");

    assert_eq!(first_albums.len(), 1);
    assert_eq!(second_albums.len(), 1);
    assert_eq!(first_albums[0].id, "a");
    assert_eq!(second_albums[0].id, "b");
}

#[test]
fn deleting_another_accounts_record_is_a_no_op() {
    let (_dir, store) = temp_store();
    let mine = AccountId::new("acct-1");
    let theirs = AccountId::new("acct-2");

    store
        .put(schema::ALBUMS, &mine, "album-1", &album("Geogaddi"))
        .expect("put");

    let removed = store
        .delete(schema::ALBUMS, &theirs, "album-1")
        .expect("delete");
    let survivor: Option<AlbumRecord> = store.get(schema::ALBUMS, &mine, "album-1").expect("get");

    assert!(!removed);
    assert!(survivor.is_some());
}

#[test]
fn records_survive_reopening_the_store() {
    let dir = tempfile::tempdir().expect("temp dir");
    let account = AccountId::new("acct-1");

    {
        let store = Store::open(dir.path()).expect("open");
        store
            .put(
                schema::ALBUMS,
                &account,
                "album-1",
                &album("Campfire Headphase"),
            )
            .expect("put");
        store.close().expect("close");
    }

    let reopened = Store::open(dir.path()).expect("reopen");
    let found: Option<AlbumRecord> = reopened
        .get(schema::ALBUMS, &account, "album-1")
        .expect("get");

    assert_eq!(found.expect("record").title, "Campfire Headphase");
}

#[test]
fn store_created_before_later_collections_reopens_with_current_descriptors() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = Store::path_for(dir.path());
    std::fs::create_dir_all(path.parent().expect("db parent")).expect("db dir");
    let later = [
        schema::ALBUM_SOURCE_REFS,
        schema::ALBUM_TRACKS,
        schema::MATCH_OVERRIDES,
    ];
    let original = NativeRuntime::open(NativeRuntimeConfig {
        path: path.to_string_lossy().into_owned(),
        collections: schema::all()
            .into_iter()
            .filter(|descriptor| !later.contains(&descriptor.name.as_str()))
            .map(NativeCollectionConfig::new)
            .collect(),
    })
    .expect("open pre-library store");
    original.close().expect("close pre-library store");

    let reopened = Store::open(dir.path()).expect("reopen with current schema");
    for collection in later {
        let records: Vec<Value> = reopened
            .list(collection, &AccountId::new("acct-1"))
            .expect("list later collection");
        assert!(records.is_empty(), "{collection} must open empty");
    }
}

#[test]
fn updating_an_existing_record_replaces_it_rather_than_duplicating() {
    let (_dir, store) = temp_store();
    let account = AccountId::new("acct-1");

    store
        .put(schema::ALBUMS, &account, "album-1", &album("Geogaddi"))
        .expect("first put");

    let mut revised = album("Geogaddi");
    revised.title = "Revised".into();
    revised.revision = 2;
    store
        .put(schema::ALBUMS, &account, "album-1", &revised)
        .expect("second put");

    let all: Vec<AlbumRecord> = store.list(schema::ALBUMS, &account).expect("list");

    assert_eq!(all.len(), 1);
    assert_eq!(all[0].title, "Revised");
    assert_eq!(all[0].revision, 2);
}

#[test]
fn a_corrupt_record_surfaces_a_typed_decode_error_rather_than_panicking() {
    let (_dir, store) = temp_store();
    let account = AccountId::new("acct-1");

    store
        .put(schema::ALBUMS, &account, "album-1", &album("Geogaddi"))
        .expect("put");

    #[derive(Debug, Deserialize)]
    struct Incompatible {
        #[allow(dead_code)]
        title: u64,
    }

    let error = store
        .get::<Incompatible>(schema::ALBUMS, &account, "album-1")
        .expect_err("decode should fail");

    assert!(matches!(error, StoreError::Decode { .. }));
}

#[test]
fn listing_an_empty_account_returns_no_records() {
    let (_dir, store) = temp_store();

    let all: Vec<AlbumRecord> = store
        .list(schema::ALBUMS, &AccountId::new("nobody"))
        .expect("list");

    assert!(all.is_empty());
}
