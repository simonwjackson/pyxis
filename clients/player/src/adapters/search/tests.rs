use super::*;
use crate::Avail;
use slint::Model;

fn library() -> Vec<wire::Album> {
    serde_json::from_value(serde_json::json!([
        {"id":"lib-rain","title":"Rain","artist":"River","year":2001,"addedAt":"2026-01-02T00:00:00Z","tags":[],
         "tracks":[{"id":"t1","title":"Drops","artist":"River"}]},
        {"id":"lib-sun","title":"Sun","artist":"Sky","addedAt":"2026-01-02T00:00:00Z","tags":[],"tracks":[]}
    ]))
    .unwrap()
}

fn provider() -> wire::Search {
    serde_json::from_value(serde_json::json!({
        "albums":[
            {"externalId":"MP1","title":"rain ","artist":"RIVER","sourcePluginId":"ytmusic"},
            {"externalId":"MP2","title":"Fog","artist":"River","year":2004,"releaseType":"ep","sourcePluginId":"ytmusic","artworkUrl":"https://img/fog.jpg"}
        ],
        "artists":[{"externalId":"UC9","name":"River","sourcePluginId":"ytmusic","artworkUrl":"https://img/river.jpg"}],
        "tracks":[{"id":"trk_1","title":"Mist","artist":"River","album":"Fog","durationMs":61000,
                   "sourcePluginId":"ytmusic","playableFormat":{"status":"atFetch","value":{"candidateId":"c"}}}],
        "failures":[
            {"pluginId":"pandora","failure":{"code":"x","message":"Pandora did not answer.","retryable":true}},
            {"pluginId":"pandora","failure":{"code":"y","message":"again","retryable":false}}
        ]
    }))
    .unwrap()
}

#[test]
fn library_hits_come_first_and_provider_copies_of_library_albums_open_the_library() {
    let library = library();
    let hits = vec![library[1].clone()];
    let rows = results(hits, provider(), &library);
    let albums: Vec<_> = rows.albums.iter().collect();
    let ids: Vec<_> = albums.iter().map(|a| a.id.to_string()).collect();
    assert_eq!(ids, ["lib-sun", "lib-rain", "source:ytmusic:MP2"]);
    assert!(albums[0].in_library && albums[1].in_library && !albums[2].in_library);
    assert_eq!(albums[2].source, "ytmusic");
    assert_eq!(albums[2].kind, "ep");
    assert_eq!(rows.artists.row_data(0).unwrap().id, "source:ytmusic:UC9");
    let song = rows.songs.row_data(0).unwrap();
    assert_eq!(
        (song.id.as_str(), song.duration.as_str()),
        ("trk_1", "1:01")
    );
    assert_eq!(song.avail, Avail::Fetch);
    assert_eq!(rows.failures.row_count(), 1);
    assert_eq!(rows.found[0].id, "trk_1");
    assert_eq!(rows.feed.state, crate::Load::Ready);
    let covers: Vec<_> = rows
        .art
        .iter()
        .map(|a| (a.row, a.index, a.reference.as_str()))
        .collect();
    let ids: Vec<_> = rows.art.iter().map(|a| a.id.as_str()).collect();
    assert_eq!(ids, ["source:ytmusic:MP2", "source:ytmusic:UC9"]);
    assert_eq!(
        covers,
        [
            (Row::Album, 2, "https://img/fog.jpg"),
            (Row::Artist, 0, "https://img/river.jpg")
        ]
    );
}

#[test]
fn a_library_hit_is_not_listed_twice_and_nothing_found_is_empty() {
    let library = library();
    let rows = results(vec![library[0].clone()], provider(), &library);
    assert_eq!(rows.albums.row_count(), 2);
    let none = results(vec![], wire::Search::default(), &library);
    assert_eq!(none.feed.state, crate::Load::Empty);
}

#[test]
fn provider_albums_and_songs_queue_by_core_track_ids() {
    let value: wire::SourceAlbum = serde_json::from_value(serde_json::json!({
        "externalId":"MP2","title":"Fog","artist":"River","sourcePluginId":"ytmusic",
        "tracks":[
            {"id":"trk_1","title":"Mist","artist":"River","trackNumber":1,"sourcePluginId":"ytmusic","playableFormat":{"status":"unavailable"}},
            {"id":"trk_2","title":"Haze","artist":"River","trackNumber":2,"sourcePluginId":"ytmusic","playableFormat":{"status":"atFetch","value":{"candidateId":"c"}}}
        ]
    }))
    .unwrap();
    let album = source_album("source:ytmusic:MP2", value);
    assert_eq!(album.id, "source:ytmusic:MP2");
    let ids: Vec<_> = album.tracks.iter().map(|t| t.id.as_str()).collect();
    assert_eq!(ids, ["trk_1", "trk_2"]);
    let rows = super::super::tracks(&album);
    assert_eq!(rows.row_data(0).unwrap().avail, Avail::Unavailable);
    let single = song_album(provider().tracks.remove(0));
    assert_eq!(single.id, "song:trk_1");
    assert_eq!(single.title, "Fog");
    assert_eq!(single.tracks[0].id, "trk_1");
}

#[test]
fn discography_keeps_library_rows_and_adds_provider_albums_once() {
    let library = library();
    let shown = vec![album(&library[0])];
    let provider = provider().albums;
    let rows = discography(shown.into_iter(), provider, &library);
    let ids: Vec<_> = rows.iter().map(|a| a.id.to_string()).collect();
    assert_eq!(ids, ["lib-rain", "source:ytmusic:MP2"]);
    assert_eq!(rows[1].year, 2004);
}
