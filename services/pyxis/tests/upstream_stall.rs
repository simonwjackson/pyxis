use std::time::Duration;

use pyxis::stream::cache::StreamCache;
use pyxis::stream::proxy::{fetch_to_cache, RemoteStreamDescriptor};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[tokio::test]
async fn stalled_remote_body_releases_cache_and_removes_partial() {
    let dir = tempfile::tempdir().unwrap();
    let cache = StreamCache::open(dir.path()).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let descriptor = RemoteStreamDescriptor {
        url: format!("http://{}/", listener.local_addr().unwrap()),
        kind: "remote".into(),
        headers: Default::default(),
        format: None,
        bitrate_kbps: None,
        sample_rate_hz: None,
        lossless: false,
    };
    let client = reqwest::Client::new();
    let fetch = fetch_to_cache(&cache, "key", &descriptor, &client);
    tokio::pin!(fetch);
    let peer = async {
        let (mut socket, _) = listener.accept().await.unwrap();
        socket.read_exact(&mut [0; 4]).await.unwrap();
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 12\r\n\r\na")
            .await
            .unwrap();
        while !std::fs::read_dir(cache.root())
            .unwrap()
            .flatten()
            .any(|entry| entry.metadata().unwrap().len() > 0)
        {
            tokio::task::yield_now().await;
        }
        socket
    };
    let _socket = tokio::select! {
        socket = tokio::time::timeout(Duration::from_secs(5), peer) => socket.unwrap(),
        result = &mut fetch => panic!("early fetch: {result:?}"),
    };
    tokio::time::pause();
    let failure = tokio::time::timeout(Duration::from_secs(125), fetch)
        .await
        .expect("unbounded body")
        .unwrap_err();
    assert!(failure.started);
    assert_eq!(failure.error.code(), "upstream.stalled");
    assert_eq!(std::fs::read_dir(cache.root()).unwrap().count(), 0);
}
