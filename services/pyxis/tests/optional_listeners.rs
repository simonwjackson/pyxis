//! A core whose optional listeners cannot bind still serves (D149).
//!
//! Found 2026-12-22 on unzen: after a reboot DHCP gave the host another address, the LAN
//! stream could not bind `PYXIS_LAN_BASE_URL`, and the core exited on every start.

mod federation_support;

use std::net::{TcpListener, UdpSocket};

use federation_support::*;
use serde_json::{json, Value};

/// A core with the laboratory plugin playing a Sonos output, without federation unless
/// the caller turns it on.
fn sonos_core(name: &str, lan_base_url: &str) -> Core {
    let mut core = Core::new(name);
    let plugins = core.state_dir().join("plugins");
    std::fs::create_dir_all(&plugins).unwrap();
    std::os::unix::fs::symlink(
        env!("CARGO_BIN_EXE_pyxis-plugin-laboratory"),
        plugins.join("pyxis-plugin-laboratory"),
    )
    .unwrap();
    let state = core.state_dir().join("output-state");
    core.set_env("PYXIS_FEDERATION", "off");
    core.set_env("PYXIS_LAN_BASE_URL", lan_base_url);
    core.set_env("PYXIS_LAB_ID", "sonos");
    core.set_env("PYXIS_LAB_CAPABILITY", "output");
    core.set_env("PYXIS_LAB_OUTPUT_STATE_FILE", state.to_str().unwrap());
    core
}

async fn device(core: &Core) -> String {
    let claim = core
        .rpc(
            json!({ "_tag": "auth.device.claim", "payload": { "name": core.name } }),
            None,
        )
        .await;
    claim["outcome"]["value"]["bearerToken"]
        .as_str()
        .expect("device token")
        .to_string()
}

async fn targets(core: &Core, bearer: &str) -> Value {
    core.rpc(
        json!({ "_tag": "output.targets.list", "payload": { "pluginId": "sonos" } }),
        Some(bearer),
    )
    .await["outcome"]
        .clone()
}

/// Poll `read` until `done` holds for its answer or `WAIT` passes; return that answer.
async fn poll<Fut>(
    what: &str,
    mut read: impl FnMut() -> Fut,
    done: impl Fn(&Value) -> bool,
) -> Value
where
    Fut: std::future::Future<Output = Value>,
{
    let deadline = std::time::Instant::now() + WAIT;
    loop {
        let value = read().await;
        if done(&value) {
            return value;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting: {what}: {value}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}

/// The rooms of a ready topology, once the plugin is live.
async fn ready_targets(core: &Core, bearer: &str) -> Value {
    poll(
        "the sonos plugin lists rooms",
        || targets(core, bearer),
        |t| t["status"] == "ready",
    )
    .await["value"]
        .clone()
}

#[tokio::test]
async fn a_lan_address_not_on_this_host_leaves_the_core_serving_and_outputs_name_it() {
    // TEST-NET-1 (RFC 5737): never an address of this host.
    let mut core = sonos_core("lan-elsewhere", "http://192.0.2.1:9000");
    core.start().await;
    let bearer = device(&core).await;

    let health = reqwest::get(format!("http://127.0.0.1:{}/healthz", core.http))
        .await
        .expect("healthz");
    assert!(health.status().is_success());

    let topology = ready_targets(&core, &bearer).await;
    assert_eq!(topology["groups"][0]["rooms"][0]["name"], "Test Room");
    let reason = topology["streamUnavailable"].as_str().expect("a reason");
    assert!(
        reason.starts_with("LAN stream cannot bind: 192.0.2.1:9000: "),
        "{reason}"
    );
    assert!(reason.ends_with("; retrying"), "{reason}");
    // `output_lan_stream.rs` checks that a play fails with this reason.
}

#[tokio::test]
async fn the_lan_stream_binds_once_its_port_frees_up() {
    let port = ports::hold(ports::Kind::Tcp);
    let occupant = TcpListener::bind(("127.0.0.1", port.port)).expect("occupy the LAN port");
    let mut core = sonos_core("lan-busy", &format!("http://127.0.0.1:{}", port.port));
    core.start().await;
    let bearer = device(&core).await;

    let topology = ready_targets(&core, &bearer).await;
    let reason = topology["streamUnavailable"].as_str().expect("a reason");
    assert!(
        reason.contains(&format!("127.0.0.1:{}", port.port)),
        "{reason}"
    );

    drop(occupant);
    eventually("the LAN stream binds", || async {
        targets(&core, &bearer).await["value"]["streamUnavailable"].is_null()
    })
    .await;
    // The core's own listener answers on the LAN port now: a stream without a token.
    let answer = reqwest::get(format!("http://127.0.0.1:{}/stream/track-1", port.port))
        .await
        .expect("the LAN stream answers");
    assert_eq!(answer.status(), reqwest::StatusCode::UNAUTHORIZED);
}

/// The same layer, outside the reported place: a federation endpoint whose UDP port is
/// taken leaves the core serving and binds once the port frees up.
#[tokio::test]
async fn the_federation_endpoint_binds_once_its_port_frees_up() {
    let mut core = Core::new("fed-busy");
    let occupant = UdpSocket::bind(("127.0.0.1", core.udp)).expect("occupy the UDP port");
    core.start_api().await;

    let status = poll(
        "status names the failed bind",
        || core.ok(json!({ "op": "status" })),
        |s| s["endpoint"]["state"] == "unbound",
    )
    .await;
    assert!(status["addrs"].is_null(), "{status}");

    drop(occupant);
    eventually("the endpoint binds", || async {
        let status = core.ok(json!({ "op": "status" })).await;
        status["endpoint"]["state"] == "bound" && status["addrs"].is_array()
    })
    .await;
}
