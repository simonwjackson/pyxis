use super::*;
use crate::core::Device;
use std::os::unix::fs::PermissionsExt;

#[test]
fn rejected_grants_and_protocol_errors_require_different_actions() {
    let claim = "auth.device.claim";
    let resolve = |tag: &str, outcome| Response::<()> { _tag: tag.into(), outcome }.resolve(claim);
    let failure = |code: &str| Outcome::Rejected(Failure {
        code: code.into(), message: String::new(), retryable: false,
    });
    assert_eq!(resolve(claim, Outcome::PairingRequired), Err(Error::PairingRequired));
    assert_eq!(resolve(claim, Outcome::Expired), Err(Error::Rejected));
    assert_eq!(resolve(claim, Outcome::InvalidCode), Err(Error::Rejected));
    assert_eq!(resolve("rpc.failure", failure("auth.invalidToken")), Err(Error::AuthRequired));
    assert_eq!(resolve("rpc.failure", failure("contract.mismatch")), Err(Error::Defect));
    assert_eq!(resolve("unexpected", Outcome::Ready(())), Err(Error::Defect));
}

#[tokio::test]
#[ignore = "set PYXIS_DEV_PORT to a throwaway loopback core with zero plugins"]
async fn connect_claim_seed_and_list() {
    let port: u16 = std::env::var("PYXIS_DEV_PORT").unwrap().parse().unwrap();
    let address = format!("http://127.0.0.1:{port}");
    let temp = tempfile::tempdir().unwrap();
    let device = Device::at(temp.path().to_owned());
    let probe = Client::new(&address, None).unwrap();
    assert_eq!(probe.status().await.unwrap().plugin_count, 0);
    let client = device.connect(&address, None).await.unwrap();
    let seed = serde_json::json!({"title":"Rain", "artist":"River",
        "tracks":[{"title":"Drops", "artist":"River", "durationMs":150000}]});
    let album: Album = client.call("library.album.add", seed).await.unwrap();
    let path = temp.path().join("pyxis-player/device.json");
    assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    let restored = device.connect(&device.address().unwrap().unwrap(), None).await.unwrap();
    assert!(restored.token == client.token && client.token.is_some());
    let paged = restored.albums().await.unwrap();
    let listed: Vec<Album> = restored.call("library.albums.list", Empty {}).await.unwrap();
    for albums in [paged, listed] {
        let found = albums.iter().find(|a| a.id == album.id).unwrap();
        assert_eq!(found.tracks[0].title, "Drops");
        assert!(matches!(found.tracks[0].playable_format, Format::Unavailable));
    }
    device.forget().unwrap();
    assert!(!path.exists());
}
