use super::*;
use crate::core::Device;
use std::os::unix::fs::PermissionsExt;

#[test]
fn rejected_grants_and_protocol_errors_require_different_actions() {
    let claim = "auth.device.claim";
    let resolve = |tag: &str, outcome| {
        Response::<()> {
            _tag: tag.into(),
            outcome,
        }
        .resolve(claim)
    };
    let failure = |code: &str| {
        Outcome::Rejected(Failure {
            code: code.into(),
            message: String::new(),
            retryable: false,
        })
    };
    assert_eq!(
        resolve(claim, Outcome::PairingRequired),
        Err(Error::PairingRequired)
    );
    assert_eq!(resolve(claim, Outcome::Expired), Err(Error::ExpiredCode));
    assert_eq!(
        resolve(claim, Outcome::InvalidCode),
        Err(Error::InvalidCode)
    );
    assert_eq!(
        resolve("rpc.failure", failure("auth.invalidToken")),
        Err(Error::AuthRequired)
    );
    assert_eq!(
        resolve("rpc.failure", failure("contract.mismatch")),
        Err(Error::Defect)
    );
    assert_eq!(
        resolve("unexpected", Outcome::Ready(())),
        Err(Error::Defect)
    );
}

#[tokio::test]
#[ignore = "requires a disposable loopback Pyxis core"]
async fn connect_claim_seed_and_list() {
    let address = std::env::var("PYXIS_DEV_CORE").unwrap();
    let url = Url::parse(&address).unwrap();
    assert!(matches!(url.host_str(), Some("127.0.0.1" | "localhost")) && url.scheme() == "http");
    let temp = tempfile::tempdir().unwrap();
    let device = Device::at(temp.path().to_owned());
    let probe = Client::new(&address, None).unwrap();
    assert_eq!(probe.status().await.unwrap().plugin_count, 0);
    let client = device.connect(&address, None).await.unwrap();
    let seed = serde_json::json!({"title":"Rain", "artist":"River", "sourceReference":{"pluginId":"player-test","externalId":"rain"},
        "tracks":[{"title":"Drops", "artist":"River", "durationMs":150000}]});
    let initial = client.albums().await.unwrap();
    let seeded = initial.is_empty();
    let album: Album = if seeded {
        client.call("library.album.add", seed).await.unwrap()
    } else {
        initial.into_iter().next().unwrap()
    };
    let path = temp.path().join("pyxis-player/device.json");
    assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    let restored = device
        .connect(&device.address().unwrap().unwrap(), None)
        .await
        .unwrap();
    assert!(restored.token == client.token && client.token.is_some());
    let paged = restored.albums().await.unwrap();
    let listed: Vec<Album> = restored
        .call("library.albums.list", Empty {})
        .await
        .unwrap();
    for albums in [paged, listed] {
        let found = albums.iter().find(|a| a.id == album.id).unwrap();
        assert_eq!(found.title, album.title);
        if !seeded {
            continue;
        }
        assert_eq!(found.tracks[0].title, "Drops");
        assert!(matches!(
            found.tracks[0].playable_format,
            Some(Format::Unavailable) | None
        ));
    }
    device.forget().unwrap();
    assert!(!path.exists());
    if let Ok(copy) = std::env::var("PYXIS_LIBRARY_COPY_CORE") {
        assert_eq!(copy, "http://127.0.0.1:4590");
        let library = device.connect(&copy, None).await.unwrap();
        let albums = library.albums().await.unwrap();
        let all: Vec<Album> = library.call("library.albums.list", Empty {}).await.unwrap();
        assert_eq!(albums.len(), all.len());
        assert!(albums.len() > 100);
        let detail = albums.iter().find(|a| !a.tracks.is_empty()).unwrap();
        assert!(!detail.tracks[0].title.is_empty());
        let shelves = library.shelves().await.unwrap();
        let listens = library.listens().await.unwrap();
        assert!(matches!(library.stations().await, Err(Error::NoSources)));
        assert!(matches!(
            library.search("Rain").await,
            Err(Error::NoSources)
        ));
        eprintln!(
            "dev copy: {} albums, {} tracks on selected album, {} shelves, {} recent listens",
            albums.len(),
            detail.tracks.len(),
            shelves.len(),
            listens.len()
        );
    }
}

#[tokio::test]
#[ignore = "set PYXIS_AUDIO_PROBE=1 to play the dev files through the default output"]
async fn output_probe() {
    if std::env::var("PYXIS_AUDIO_PROBE").as_deref() != Ok("1") {
        return;
    }
    let _ = tracing_subscriber::fmt()
        .with_env_filter("info,pyxis_player=debug")
        .try_init();
    use crate::{
        audio::{Audio, Status},
        core::session::Transport,
        playback::{self, Control, Update},
    };
    use tokio::time::{sleep, timeout, Duration};
    let temp = tempfile::tempdir().unwrap();
    let device = Device::at(temp.path().to_owned());
    let client = device.connect("http://127.0.0.1:4591", None).await.unwrap();
    let albums = std::sync::Arc::new(client.albums().await.unwrap());
    let album = albums.iter().find(|a| a.title == "Test Tones").unwrap();
    let (send, rx) = tokio::sync::mpsc::unbounded_channel();
    let (updates, mut events) = tokio::sync::mpsc::unbounded_channel();
    send.send(Control::Album(album.id.clone(), 0)).unwrap();
    let task = tokio::spawn(playback::run(
        client.clone(),
        crate::catalog::Catalog::new(albums),
        rx,
        move |e| {
            let _ = updates.send(e);
        },
    ));
    if std::env::var_os("PYXIS_EXPECT_OUTPUT_FAILURE").is_some() {
        let update = timeout(Duration::from_secs(12), async {
            loop {
                let e = events.recv().await?;
                if !matches!(
                    e,
                    Update::Session(_) | Update::Sessions(..) | Update::Message(..)
                ) {
                    return Some(e);
                }
            }
        })
        .await
        .unwrap()
        .unwrap();
        assert!(matches!(update,Update::Problem(ref text) if text.contains("audio output")));
        let state = client.own_session().await.unwrap().unwrap();
        assert!(state.queue.is_empty() && state.cursor.is_none());
        drop(send);
        task.await.unwrap().unwrap();
        return;
    }
    let mut cursor = 0;
    let mut reachable = false;
    let mut phase = 0;
    timeout(Duration::from_secs(35), async {
        while let Some(event) = events.recv().await {
            match event {
                Update::Seeked(_) | Update::Sessions(..) | Update::Message(..) => continue,
                Update::Problem(s) => panic!("{s}"),
                Update::Session(s) => {
                    if s.cursor.is_none() {
                        continue;
                    }
                    cursor = s.cursor.unwrap();
                    reachable |= s.reachable;
                    eprintln!("queue index {cursor}, position {}", s.position_ms);
                    if s.transport == Transport::Ended {
                        break;
                    }
                    if phase == 1 && s.transport == Transport::Paused {
                        sleep(Duration::from_millis(400)).await;
                        send.send(Control::Toggle).unwrap();
                        phase = 2;
                    }
                }
                Update::Position(ms) => {
                    if phase == 0 && ms >= 1800 {
                        send.send(Control::Toggle).unwrap();
                        phase = 1;
                    }
                    if phase == 2 && ms >= 2600 {
                        send.send(Control::Seek(0.7)).unwrap();
                        phase = 3;
                    }
                    if phase == 3 && cursor == 1 && ms >= 3000 {
                        send.send(Control::Seek(0.9)).unwrap();
                        phase = 4;
                    }
                }
            }
        }
    })
    .await
    .unwrap();
    assert_eq!((cursor, phase), (1, 4));
    assert!(reachable, "realtime did not register the session host");
    drop(send);
    task.await.unwrap().unwrap();
    sleep(Duration::from_millis(350)).await;
    assert!(client.listens().await.unwrap().len() >= 2);
    assert!(client
        .own_session()
        .await
        .unwrap()
        .is_some_and(|s| s.transport == Transport::Ended));
    let mut output = crate::audio::Device::open().await.unwrap();
    let opus = Audio::start(
        &mut output,
        crate::core::Stream::opus_fixture(),
        0,
        1.,
        false,
    )
    .unwrap();
    timeout(Duration::from_secs(18), async {
        while opus.status() == Status::Running {
            sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap();
    eprintln!("Opus: {} ms rendered", opus.elapsed());
    assert_eq!(opus.status(), Status::Finished);
    assert!(opus.elapsed() >= 11900);
}

#[test]
fn each_rpc_waits_as_long_as_the_core_promises() {
    use std::time::Duration;
    assert_eq!(deadline("library.albums.query"), Duration::from_secs(20));
    assert_eq!(deadline("source.album.get"), Duration::from_secs(32));
    // The search deadline, then the one provider call the core may still finish.
    assert_eq!(deadline("source.search.run"), Duration::from_secs(40));
}
