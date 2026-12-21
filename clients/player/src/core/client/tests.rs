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
