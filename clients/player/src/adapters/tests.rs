use super::*;
use slint::Model;

#[test]
fn album_tracks_preserve_order_and_unknown_format_is_not_unavailable() {
    let value: wire::Album = serde_json::from_str(r#"{
      "id":"a","title":"Rain","artist":"River","addedAt":"2026-01-02T00:00:00Z","tags":[],"tracks":[
        {"id":"t","title":"Drops","artist":"River","durationMs":123000,"playableFormat":{"status":"known","value":{"format":"flac","fidelity":{"sampleRateHz":44100}}}},
        {"id":"u","title":"Storm","artist":"Sky","playableFormat":{"status":"unrecorded","value":{"candidateId":"c"}}},
        {"id":"v","title":"Fog","artist":"Sky","playableFormat":{"status":"unavailable"}}
      ]}"#).unwrap();
    let list = tracks(&value);
    assert_eq!(album(&value).track_count, 3);
    let first = list.row_data(0).unwrap();
    assert_eq!(first.r#where, "FLAC 44.1 kHz");
    assert_eq!(first.duration, "2:03");
    assert!(first.artist.is_empty());
    let second = list.row_data(1).unwrap();
    assert_eq!(second.start, 123);
    assert_eq!(second.avail, Avail::Local);
    assert_eq!(list.row_data(2).unwrap().avail, Avail::Unavailable);
    let event = wire::Event::TrackPlayed(wire::Listen {
        track_id: "t".into(),
        album_id: None,
        listened_at: "2026-01-02T23:00:00Z".into(),
    });
    let rows = listens(
        vec![event],
        &[value],
        NaiveDate::from_ymd_opt(2026, 1, 3).unwrap(),
    );
    assert_eq!(rows[0].day, "Yesterday");
    assert_eq!(rows[0].note, "Drops");
}

#[test]
fn missing_format_does_not_hide_library_or_search_rows() {
    let album: wire::Album = serde_json::from_str(
        r#"{
        "id":"a","title":"Rain","artist":"River","addedAt":"2026-01-02T00:00:00Z","tags":[],
        "tracks":[{"id":"t","title":"Drops","artist":"River"}]
    }"#,
    )
    .unwrap();
    let search: wire::Search = serde_json::from_str(
        r#"{
        "albums":[],"artists":[],"failures":[],
        "tracks":[{"id":"s","title":"Drops","artist":"River","sourcePluginId":"source"}]
    }"#,
    )
    .unwrap();
    let track = tracks(&album).row_data(0).unwrap();
    let song = results(vec![], search, &[album]).songs.row_data(0).unwrap();
    assert!(track.r#where.is_empty());
    assert_eq!(song.r#where, track.r#where);
    assert_eq!(track.avail, Avail::Fetch);
    assert_eq!(song.avail, Avail::Fetch);
}
