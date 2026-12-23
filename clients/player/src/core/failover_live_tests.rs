//! Live failover against two real, federated `pyxis` cores on loopback (PD14, PD15).
//!
//! `PYXIS_BIN` names the core binary (`cargo build --bin pyxis` at the repository root).
//! The test starts cores a and b in temporary state directories, federates them through
//! `pyxis federation` (invite, join, admit), pairs this device on a, and then kills one
//! core at a time: the player keeps one token and moves between them.
use crate::core::Device;
use serde_json::{json, Value};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct LiveCore {
    bin: String,
    dir: tempfile::TempDir,
    http: u16,
    udp: u16,
    child: Option<Child>,
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn free_udp() -> u16 {
    std::net::UdpSocket::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

impl LiveCore {
    fn new(bin: &str) -> Self {
        LiveCore {
            bin: bin.into(),
            dir: tempfile::tempdir().unwrap(),
            http: free_port(),
            udp: free_udp(),
            child: None,
        }
    }
    fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.http)
    }
    async fn start(&mut self) {
        let child = Command::new(&self.bin)
            .arg("--state-dir")
            .arg(self.dir.path())
            .arg("--port")
            .arg(self.http.to_string())
            .env("PYXIS_LOG", "warn")
            .env("PYXIS_FEDERATION", "on")
            .env("PYXIS_FEDERATION_RELAY", "disabled")
            .env("PYXIS_FEDERATION_BIND", format!("127.0.0.1:{}", self.udp))
            .env("PYXIS_FEDERATION_INTERVAL_MS", "100")
            .env("PYXIS_FEDERATION_MEDIA_RESERVE_BYTES", "0")
            .env_remove("PYXIS_API_URL")
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("start pyxis");
        self.child = Some(child);
        let deadline = Instant::now() + Duration::from_secs(30);
        while self
            .control(&["status"])
            .get("addrs")
            .is_none_or(Value::is_null)
        {
            assert!(Instant::now() < deadline, "core did not start");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        while self
            .rpc("system.status.get", json!({}), None)
            .await
            .is_err()
        {
            assert!(Instant::now() < deadline, "API did not start");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
    fn kill(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
    /// `pyxis federation <args>` against this core's control socket.
    fn control(&self, args: &[&str]) -> Value {
        let out = Command::new(&self.bin)
            .arg("federation")
            .arg("--state-dir")
            .arg(self.dir.path())
            .args(args)
            .output()
            .unwrap();
        serde_json::from_slice(&out.stdout).unwrap_or(Value::Null)
    }
    async fn rpc(&self, tag: &str, payload: Value, token: Option<&str>) -> Result<Value, String> {
        let mut req = reqwest::Client::new()
            .post(format!("{}/rpc", self.url()))
            .header("x-pyxis-contract", super::super::client::CONTRACT)
            .json(&json!({ "_tag": tag, "payload": payload }));
        if let Some(token) = token {
            req = req.bearer_auth(token);
        }
        let response = req.send().await.map_err(|e| e.to_string())?;
        response.json().await.map_err(|e| e.to_string())
    }
    async fn claim(&self) -> String {
        let claim = self
            .rpc("auth.device.claim", json!({ "name": "owner" }), None)
            .await
            .unwrap();
        claim["outcome"]["value"]["bearerToken"]
            .as_str()
            .expect("claim")
            .into()
    }
}

impl Drop for LiveCore {
    fn drop(&mut self) {
        self.kill();
    }
}

async fn eventually<F: std::future::Future<Output = bool>>(
    what: &str,
    mut check: impl FnMut() -> F,
) {
    let deadline = Instant::now() + Duration::from_secs(45);
    while !check().await {
        assert!(Instant::now() < deadline, "timed out: {what}");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "starts two real cores: set PYXIS_BIN to the pyxis binary"]
async fn live_failover_between_two_federated_cores_keeps_the_token_and_the_queue() {
    let bin = std::env::var("PYXIS_BIN").expect("PYXIS_BIN");
    let (mut a, mut b) = (LiveCore::new(&bin), LiveCore::new(&bin));
    a.start().await;
    b.start().await;
    // D49: each core needs a device before it can invite or join.
    let owner = a.claim().await;
    b.claim().await;
    let ticket = a.control(&["invite", "--account", "default"])["ticket"]
        .as_str()
        .expect("ticket")
        .to_string();
    let joined = b.control(&[
        "join",
        "--account",
        "default",
        "--ticket",
        &ticket,
        "--label",
        "b",
    ]);
    let code = joined["code"].as_str().expect("join code").to_string();
    a.control(&["admit", "--account", "default", "--code", &code]);
    eventually("b joins a's account", || async {
        b.control(&["join-status", "--account", "default"])["phase"] == "joined"
    })
    .await;

    // This device pairs on a with a code made there, as a person would.
    let pairing = a
        .rpc("auth.pairing.create", json!({}), Some(&owner))
        .await
        .unwrap();
    let pairing = pairing["outcome"]["value"]["code"]
        .as_str()
        .unwrap()
        .to_string();
    let home = tempfile::tempdir().unwrap();
    let device = Device::at(home.path().to_owned());
    let mut client = device.connect(&a.url(), Some(&pairing)).await.unwrap();
    eventually("the device learns both cores", || async {
        client.refresh_cores().await;
        client.cores().current().known.len() == 2
    })
    .await;
    let labels: Vec<String> = client
        .cores()
        .current()
        .known
        .iter()
        .map(|k| k.name())
        .collect();
    assert!(labels.contains(&"b".to_string()), "{labels:?}");

    // A queue on a, hosted by this device.
    let album: Value = client
        .call(
            "library.album.add",
            json!({"title":"Rain", "artist":"River",
                "sourceReference":{"pluginId":"live-failover","externalId":"rain"},
                "tracks":[{"title":"Drops", "artist":"River", "durationMs":150000},
                          {"title":"Puddles", "artist":"River", "durationMs":160000}]}),
        )
        .await
        .unwrap();
    let tracks: Vec<String> = album["tracks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["id"].as_str().unwrap().to_string())
        .collect();
    let mut session = client.host().await.unwrap();
    session
        .run(
            &client,
            crate::core::session::Command::Add {
                track_ids: tracks.clone(),
                index: None,
            },
        )
        .await
        .unwrap();
    let on_b = client
        .authorized_at(&b.url())
        .await
        .expect("b proves its node id");
    eventually("b holds a view of the session", || async {
        on_b.peer_sessions()
            .await
            .is_ok_and(|views| views.iter().any(|v| v.session.id == session.id))
    })
    .await;

    // a goes away: the same client, the same token, now on b.
    a.kill();
    let albums = client.albums().await.unwrap();
    assert!(albums.iter().any(|x| x.title == "Rain"));
    assert_eq!(client.cores().url(), b.url());
    let saved: Value = serde_json::from_slice(
        &std::fs::read(home.path().join("pyxis-player/device.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(saved["address"], b.url(), "the device file follows");

    // The session's queue survives as a view on b, and continues there.
    let views = client.peer_sessions().await.unwrap();
    let view = views.iter().find(|v| v.session.id == session.id).unwrap();
    assert_eq!(view.session.queue, tracks);
    let continued = client.continue_view(&session.id).await.unwrap();
    assert_eq!(continued.queue, tracks);
    assert_eq!(continued.host_device_id, session.host_device_id);

    // And back: a returns, b goes away.
    a.start().await;
    b.kill();
    let albums = client.albums().await.unwrap();
    assert!(albums.iter().any(|x| x.title == "Rain"));
    assert_eq!(client.cores().url(), a.url());
}
