use crate::{
    core::Device,
    desktop::Media,
    playback::{self, Control, Update},
};
use std::sync::Arc;
use tokio::{
    sync::mpsc,
    time::{sleep, Duration},
};

// Run with an isolated loopback account. Drive the real MPRIS interfaces from
// busctl while this host is alive. The second player has no desktop services.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "interactive session bus probe on aka"]
async fn media_probe() {
    if std::env::var("PYXIS_MEDIA_PROBE").as_deref() != Ok("1") {
        return;
    }
    let _ = tracing_subscriber::fmt()
        .with_env_filter("info,pyxis_player=debug")
        .try_init();
    let dir = tempfile::tempdir().unwrap();
    let address = "http://127.0.0.1:4591";
    let mut client = Device::at(dir.path().join("a"))
        .connect(address, None)
        .await
        .unwrap();
    let _ = client.host().await.unwrap();
    let mut other = Device::at(dir.path().join("b"))
        .connect(address, None)
        .await
        .unwrap();
    let target = other.host().await.unwrap().id;
    let albums = Arc::new(client.albums().await.unwrap());
    let album = albums
        .iter()
        .find(|a| a.title == "Test Tones")
        .unwrap()
        .id
        .clone();
    let (tx, rx) = mpsc::unbounded_channel();
    let (peer, input) = mpsc::unbounded_channel();
    let media = Media::attach(
        client.clone(),
        crate::catalog::Catalog::new(albums.clone()),
        tx.downgrade(),
    );
    let host = tokio::spawn(playback::run(
        client,
        crate::catalog::Catalog::new(albums.clone()),
        rx,
        move |update| {
            if let Update::Problem(ref s) = update {
                eprintln!("problem: {s}");
            }
            media.update(&update);
        },
    ));
    let second = tokio::spawn(playback::run(
        other,
        crate::catalog::Catalog::new(albums),
        input,
        |_| {},
    ));
    sleep(Duration::from_millis(700)).await;
    tx.send(Control::Album(album, 0)).unwrap();
    sleep(Duration::from_secs(12)).await;
    tx.send(Control::Handoff(String::new(), target)).unwrap();
    eprintln!("handoff requested");
    sleep(Duration::from_secs(10)).await;
    drop(tx);
    drop(peer);
    host.await.unwrap().unwrap();
    second.await.unwrap().unwrap();
}

#[tokio::test]
#[ignore = "requires the disposable Test Tones core on 4591"]
async fn launch_pauses_saved_playback_without_resetting_position() {
    use crate::core::session::{Command, Transport};
    use tokio::time::timeout;
    assert_eq!(
        std::env::var("PYXIS_DEV_CORE").unwrap(),
        "http://127.0.0.1:4591"
    );
    let dir = tempfile::tempdir().unwrap();
    let device = Device::at(dir.path().to_owned());
    let address = "http://127.0.0.1:4591";
    let mut client = device.connect(address, None).await.unwrap();
    let mut saved = client.host().await.unwrap();
    let albums = Arc::new(client.albums().await.unwrap());
    let album = albums.iter().find(|a| a.title == "Test Tones").unwrap();
    for command in [
        Command::Add {
            track_ids: album.tracks.iter().map(|t| t.id.clone()).collect(),
            index: None,
        },
        Command::Jump { index: 1 },
        Command::Play {},
        Command::Seek { position_ms: 4567 },
    ] {
        saved.run(&client, command).await.unwrap();
    }
    assert!(saved.transport == Transport::Playing);
    let restored = device.connect(address, None).await.unwrap();
    let (tx, rx) = mpsc::unbounded_channel();
    let (send, mut updates) = mpsc::unbounded_channel();
    let task = tokio::spawn(playback::run(
        restored,
        crate::catalog::Catalog::new(albums),
        rx,
        move |e| {
            let _ = send.send(e);
        },
    ));
    // Check both the initial load and the fresh snapshot after realtime welcome.
    timeout(Duration::from_secs(8), async {
        let mut projections = 0;
        while projections < 2 {
            match updates.recv().await.unwrap() {
                Update::Session(s) => {
                    assert!(s.transport == Transport::Paused);
                    assert_eq!(
                        (&s.id, &s.queue, s.cursor, s.position_ms),
                        (&saved.id, &saved.queue, Some(1), 4567)
                    );
                    projections += 1;
                }
                Update::Position(_) | Update::Problem(_) => panic!("startup attempted audio"),
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    let actual = client.own_session().await.unwrap().unwrap();
    assert!(actual.transport == Transport::Paused);
    assert_eq!(
        (actual.position_ms, actual.revision),
        (4567, saved.revision + 1)
    );
    drop(tx);
    task.await.unwrap().unwrap();
}
