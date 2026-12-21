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
    let media = Media::attach(client.clone(), albums.clone(), tx.downgrade());
    let host = tokio::spawn(playback::run(client, albums.clone(), rx, move |update| {
        if let Update::Problem(ref s) = update {
            eprintln!("problem: {s}");
        }
        media.update(&update);
    }));
    let second = tokio::spawn(playback::run(other, albums, input, |_| {}));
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
