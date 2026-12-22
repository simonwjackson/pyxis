//! Live probe of Search typing and Settings rows against a disposable core.
//! Run: PYXIS_DEV_CORE=http://127.0.0.1:4591 cargo test search_and_settings_probe -- --ignored --nocapture
use super::{search, settings};
use crate::adapters::{results, source_album};
use crate::core::{Device, Error, SourceRef};
use slint::Model;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[tokio::test]
#[ignore = "requires a disposable loopback Pyxis core (PYXIS_DEV_CORE)"]
async fn search_and_settings_probe() {
    let address = std::env::var("PYXIS_DEV_CORE").unwrap();
    assert!(
        address.starts_with("http://127.0.0.1:"),
        "loopback cores only"
    );
    let temp = tempfile::tempdir().unwrap();
    let client = Device::at(temp.path().to_owned())
        .connect(&address, None)
        .await
        .unwrap();
    let library = client.albums().await.unwrap();
    if !library.iter().any(|a| a.title == "Rain") {
        let seed = serde_json::json!({"title":"Rain", "artist":"River",
            "sourceReference":{"pluginId":"player-test","externalId":"rain"},
            "tracks":[{"title":"Drops", "artist":"River", "durationMs":150000}]});
        client.add_album(seed).await.unwrap();
    }
    let library = Arc::new(client.albums().await.unwrap());

    // Typing "rain" fast through the bridge's debounce: one search, for the whole word.
    let state: search::Shared = Default::default();
    let answers = Arc::new(Mutex::new(Vec::new()));
    let (log, rpc) = (answers.clone(), client.clone());
    let last =
        search::tests::type_text(&state, "rain", Duration::from_millis(70), move |seq, q| {
            let (log, rpc) = (log.clone(), rpc.clone());
            Box::pin(async move {
                let (hits, provider) = tokio::join!(rpc.library_search(&q), rpc.search(&q));
                log.lock().unwrap().push((seq, q, hits, provider));
            })
        })
        .await;
    tokio::time::sleep(Duration::from_secs(8)).await;
    let mut answers = std::mem::take(&mut *answers.lock().unwrap());
    assert_eq!(answers.len(), 1, "one search for four edits");
    let (seq, query, hits, provider) = answers.remove(0);
    assert_eq!((seq, query.as_str()), (last, "rain"));
    eprintln!("typed \"rain\" in 4 edits 70 ms apart; 1 search sent");
    let hits = hits.unwrap();
    assert!(hits.iter().any(|a| a.title == "Rain"), "library hit");
    let provider = match provider {
        Err(Error::NoSources) => {
            eprintln!("provider search: no sources on this core");
            Default::default()
        }
        other => other.unwrap(),
    };
    let rows = results(hits, provider, &library);
    let albums: Vec<_> = rows.albums.iter().collect();
    eprintln!(
        "results: {} albums ({} in library), {} artists, {} songs, {} failures, feed {:?}",
        albums.len(),
        albums.iter().filter(|a| a.in_library).count(),
        rows.artists.row_count(),
        rows.songs.row_count(),
        rows.failures.row_count(),
        rows.feed.state
    );
    for a in albums.iter().take(6) {
        eprintln!(
            "  album {:?} by {:?} id={} in_library={}",
            a.title, a.artist, a.id, a.in_library
        );
    }
    for s in rows.found.iter().take(3) {
        eprintln!("  song {:?} by {:?} id={}", s.title, s.artist, s.id);
    }
    assert_eq!(albums[0].title, "Rain");
    assert!(albums[0].in_library);

    // A provider album opens without being added, and queues by the core's track ids.
    if let Some(found) = albums.iter().find(|a| !a.in_library) {
        let reference = SourceRef::decode(&found.id).unwrap();
        let album = source_album(&found.id, client.source_album(&reference).await.unwrap());
        eprintln!(
            "opened provider album {:?}: {} tracks, first id {:?}",
            album.title,
            album.tracks.len(),
            album.tracks.first().map(|t| &t.id)
        );
        assert!(!album.tracks.is_empty());
        let after = client.albums().await.unwrap();
        assert_eq!(after.len(), library.len(), "opening did not add it");
    }

    // Settings rows from the same core.
    let facts = settings::Facts::read(&client).await;
    let rows = settings::rows(&facts, &client.device_name);
    for r in &rows {
        eprintln!(
            "  setting [{}] {} = {:?} available={} action={:?}",
            r.group, r.label, r.value, r.available, r.action
        );
    }
    assert!(rows.iter().any(|r| r.action == "pair" && r.available));
    assert!(rows.iter().any(|r| r.label == "Name" && r.available));
    assert!(rows.iter().filter(|r| !r.available).count() >= 2);
    let code = client.pairing_code().await.unwrap();
    let note = settings::pairing_note(&code);
    eprintln!("pair: {note}");
    assert_eq!(code.code.len(), 6);

    // Name edits in place through auth.device.rename.
    let renamed = client.rename_device("  Probe phone ").await.unwrap();
    assert_eq!(renamed, "Probe phone");
    eprintln!("rename: {renamed}");
    assert!(matches!(
        client.rename_device("   ").await,
        Err(Error::Session(_))
    ));

    // Source order: one tap moves the first source to the end; a stale revision is Changed.
    let (now, plugins) = (
        client.account_settings().await.unwrap(),
        client.plugins().await.unwrap(),
    );
    let order = settings::source_order(&now.source_priority, &plugins);
    let next = settings::next_order(&order);
    let saved = client
        .set_source_priority(now.revision, &next)
        .await
        .unwrap();
    assert_eq!(saved.source_priority, next);
    eprintln!("source order: {:?} -> {:?}", order, saved.source_priority);
    assert!(matches!(
        client.set_source_priority(now.revision, &order).await,
        Err(Error::Changed)
    ));
}
