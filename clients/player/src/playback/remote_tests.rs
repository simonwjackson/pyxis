use super::*;
use crate::core::Device;
use std::sync::Arc;
use tokio::sync::mpsc;

#[test]
fn speaker_queue_preserves_occurrences_and_skips_redundant_commands() {
    let queue = vec!["a".into(), "b".into(), "a".into()];
    assert!(speaker_commands(3, &[], 0).is_err());
    assert!(speaker_commands(3, &queue, 3).is_err());
    assert!(matches!(speaker_commands(3, &queue, 2).unwrap().as_slice(),
        [Clear {}, Add {track_ids, index:Some(0)}, Jump { index:2 }, Play {}] if *track_ids == queue));
    assert!(matches!(
        speaker_commands(0, &queue, 0).unwrap().as_slice(),
        [Add { index: Some(0), .. }, Play {}]
    ));
}

// No output plugin on 4591. Exercise the same queue copy and completion path
// with a real second host; unlike speakers, device hosts apply directives later.
#[tokio::test]
#[ignore = "requires two live audio players on disposable 4591"]
async fn remote_probe_queue_copy() {
    if std::env::var("PYXIS_AUDIO_PROBE").as_deref() != Ok("1") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let url = "http://127.0.0.1:4591";
    let mut client = Device::at(dir.path().join("phone"))
        .connect(url, None)
        .await
        .unwrap();
    let mut peer = Device::at(dir.path().join("peer"))
        .connect(url, None)
        .await
        .unwrap();
    let mut dest = peer.host().await.unwrap();
    let albums = Arc::new(client.albums().await.unwrap());
    let album = albums.iter().find(|a| a.title == "Test Tones").unwrap();
    dest.run(
        &peer,
        Add {
            track_ids: vec![album.tracks[0].id.clone()],
            index: None,
        },
    )
    .await
    .unwrap();
    let (tx, rx) = mpsc::unbounded_channel();
    let player = tokio::spawn(run(
        peer.clone(),
        crate::catalog::Catalog::new(albums.clone()),
        rx,
        |_| {},
    ));
    client.host().await.unwrap();
    let (events, mut updates) = mpsc::unbounded_channel();
    let mut host = Host::new(
        client,
        crate::catalog::Catalog::new(albums.clone()),
        move |update| events.send(update).unwrap(),
    );
    host.refresh(console::Refresh::Launch).await.unwrap();
    host.control(Control::Album(album.id.clone(), 1))
        .await
        .unwrap();
    host.control(Control::Seek(0.25)).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while !peer.own_session().await.unwrap().unwrap().reachable {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    assert!(host.play_on_speaker(dest.id.clone()).is_err());
    while updates.try_recv().is_ok() {}
    host.copy_queue(dest.id.clone(), dest.queue.len()).unwrap();
    assert!(
        matches!(updates.try_recv(),Ok(Update::Message(true,text)) if text == format!("Sending to {}…",dest.name))
    );
    // Single-thread runtime: no HTTP response possible yet. Selection still works.
    host.route(Control::Select(String::new())).await.unwrap();
    assert!(matches!(updates.try_recv(),Ok(Update::Sessions(_,id)) if id.is_empty()));
    assert!(host.session.transport == Transport::Playing);
    while let Some(result) = host.sends.join_next().await {
        let copy = result.unwrap().unwrap();
        if copy.is_some() {
            // An output's Play reply follows its commit. For this device host
            // wait for the real commit before issuing a revision-bound Seek.
            tokio::time::timeout(Duration::from_secs(5), async {
                while peer.own_session().await.unwrap().unwrap().transport != Transport::Playing {
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
            })
            .await
            .unwrap();
        }
        host.finish_send(Ok(copy)).await;
    }
    assert!(std::iter::from_fn(|| updates.try_recv().ok())
        .any(|e| matches!(e, Update::Message(false, text) if text.is_empty())));
    assert!(host.session.transport == Transport::Paused);
    assert_eq!(host.selected, dest.id);
    let local = host.client.own_session().await.unwrap().unwrap();
    assert!(local.position_ms >= 3000 && local.transport == Transport::Paused);
    tokio::time::timeout(Duration::from_secs(6), async {
        loop {
            let s = peer.own_session().await.unwrap().unwrap();
            if s.queue == local.queue
                && s.cursor == Some(1)
                && s.transport == Transport::Playing
                && s.position_ms >= 3000
            {
                eprintln!(
                    "confirmed copy: cursor=1, speaker path={}ms, phone paused={}ms",
                    s.position_ms, local.position_ms
                );
                break;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .unwrap();
    drop(tx);
    player.await.unwrap().unwrap();
}
