//! Real `pyxis` processes with distinct state directories and node keys, paired over
//! iroh with direct loopback addresses (relay disabled).
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

mod library;
pub mod ports;
pub mod sessions;

/// Mounts the media tmpfs, starts the optional filler, then runs the core in its place.
const MEDIA_TMPFS: &str = r#"
set -e
mkdir -p "$PYXIS_TEST_MEDIA"
mount -t tmpfs -o "size=$PYXIS_TEST_MEDIA_SIZE" tmpfs "$PYXIS_TEST_MEDIA"
if [ -n "$PYXIS_TEST_MEDIA_FILL" ]; then
  (
    until ls "$PYXIS_TEST_MEDIA"/*/.mirror-partials/*.partial >/dev/null 2>&1; do sleep 0.02; done
    head -c 1G /dev/zero > "$PYXIS_TEST_MEDIA/filler" 2>/dev/null || true
    sleep 3
    rm -f "$PYXIS_TEST_MEDIA/filler"
  ) &
fi
exec "$@"
"#;

pub const ACCOUNT: &str = "default";
pub const WAIT: Duration = Duration::from_secs(45);

pub struct Core {
    pub name: String,
    dir: Option<tempfile::TempDir>,
    pub path: PathBuf,
    pub http: u16,
    pub udp: u16,
    /// Both ports stay held for the core's whole life, so a restart finds them free.
    _ports: [ports::HeldPort; 2],
    env: Vec<(String, String)>,
    child: Option<Child>,
    client: reqwest::Client,
    /// API tokens per local account id.
    pub tokens: std::collections::BTreeMap<String, String>,
    /// Device tokens per local account id.
    pub devices: std::collections::BTreeMap<String, String>,
    /// A small tmpfs mounted on the media directory, in a private user and mount namespace
    /// (size, and whether to fill it once a mirror transfer starts).
    media_tmpfs: Option<(String, bool)>,
}

impl Core {
    pub fn new(name: &str) -> Core {
        Core::with_env(name, &[])
    }

    pub fn with_env(name: &str, env: &[(&str, &str)]) -> Core {
        let dir = tempfile::Builder::new().prefix("pyx").tempdir().unwrap();
        let (http, udp) = (ports::hold(ports::Kind::Tcp), ports::hold(ports::Kind::Udp));
        Core {
            name: name.into(),
            path: dir.path().to_path_buf(),
            dir: Some(dir),
            http: http.port,
            udp: udp.port,
            _ports: [http, udp],
            env: env
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            child: None,
            client: reqwest::Client::new(),
            tokens: Default::default(),
            devices: Default::default(),
            media_tmpfs: None,
        }
    }

    /// Run the core with a `size` tmpfs (such as `32m`) on its media directory. With `fill`,
    /// a helper fills that filesystem as soon as a mirror partial appears and frees it 3 s
    /// later: a disk that fills up in the middle of a transfer.
    pub fn mount_media_tmpfs(&mut self, size: &str, fill: bool) {
        self.media_tmpfs = Some((size.into(), fill));
    }

    pub fn set_env(&mut self, key: &str, value: &str) {
        self.env.retain(|(k, _)| k != key);
        self.env.push((key.into(), value.into()));
    }

    pub async fn start(&mut self) {
        self.spawn();
        let federated = !self
            .env
            .iter()
            .any(|(k, v)| k == "PYXIS_FEDERATION" && v == "off");
        self.wait_until_started(federated).await;
    }

    /// Start and return once the API answers, without waiting for the federation
    /// endpoint: for a core whose endpoint cannot bind yet (D149).
    pub async fn start_api(&mut self) {
        self.spawn();
        self.wait_until_started(false).await;
    }

    fn spawn(&mut self) {
        assert!(self.child.is_none(), "{} already runs", self.name);
        let mut command = match &self.media_tmpfs {
            None => Command::new(env!("CARGO_BIN_EXE_pyxis")),
            Some((size, fill)) => {
                let mut wrapped = Command::new("unshare");
                wrapped
                    .args([
                        "--user",
                        "--map-root-user",
                        "--mount",
                        "sh",
                        "-c",
                        MEDIA_TMPFS,
                        "sh",
                    ])
                    .arg(env!("CARGO_BIN_EXE_pyxis"))
                    .env("PYXIS_TEST_MEDIA", self.path.join("media"))
                    .env("PYXIS_TEST_MEDIA_SIZE", size)
                    .env("PYXIS_TEST_MEDIA_FILL", if *fill { "1" } else { "" });
                wrapped
            }
        };
        command
            .arg("--state-dir")
            .arg(&self.path)
            .arg("--port")
            .arg(self.http.to_string())
            .env(
                "PYXIS_LOG",
                std::env::var("PYXIS_TEST_LOG").unwrap_or_else(|_| "warn".into()),
            )
            .env("PYXIS_FEDERATION", "on")
            .env("PYXIS_FEDERATION_RELAY", "disabled")
            .env("PYXIS_FEDERATION_BIND", format!("127.0.0.1:{}", self.udp))
            .env("PYXIS_FEDERATION_INTERVAL_MS", "100")
            // Test machines share small temporary filesystems; a test that wants the D111
            // reserve sets it.
            .env("PYXIS_FEDERATION_MEDIA_RESERVE_BYTES", "0")
            .env_remove("PYXIS_LAN_BASE_URL")
            .env_remove("PYXIS_LAN_STREAM_PORT")
            .stdout(if std::env::var("PYXIS_TEST_LOG").is_ok() {
                Stdio::inherit()
            } else {
                Stdio::null()
            })
            .stderr(if std::env::var("PYXIS_TEST_LOG").is_ok() {
                Stdio::inherit()
            } else {
                Stdio::null()
            });
        for (key, value) in &self.env {
            command.env(key, value);
        }
        self.child = Some(command.spawn().expect("start pyxis"));
    }

    async fn wait_until_started(&self, federated: bool) {
        let deadline = Instant::now() + WAIT;
        loop {
            if self
                .try_rpc(json!({ "_tag": "system.status.get", "payload": {} }), None)
                .await
                .is_ok()
                && (!federated
                    || self
                        .control(json!({ "op": "status" }))
                        .await
                        .is_ok_and(|s| s["addrs"].is_array()))
            {
                return;
            }
            assert!(Instant::now() < deadline, "{} did not start", self.name);
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// SIGKILL: no graceful shutdown, as after a crash or a power cut.
    pub fn kill(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    pub fn running(&self) -> bool {
        self.child.is_some()
    }

    /// The process id of the running core.
    pub fn pid(&self) -> u32 {
        self.child.as_ref().expect("core runs").id()
    }

    /// Send a signal by name (`STOP`, `CONT`) to the running process: `STOP` makes a core
    /// that hangs without closing a single socket.
    pub fn signal(&self, name: &str) {
        let pid = self.child.as_ref().expect("core runs").id();
        let status = Command::new("kill")
            .arg(format!("-{name}"))
            .arg(pid.to_string())
            .status()
            .expect("run kill");
        assert!(status.success(), "kill -{name} {pid}");
    }

    /// Delete the whole state directory: the destroyed-disk case.
    pub fn destroy(&mut self) {
        self.kill();
        if let Some(dir) = self.dir.take() {
            dir.close().unwrap();
        }
    }

    pub fn state_dir(&self) -> &Path {
        &self.path
    }

    async fn try_rpc(&self, body: Value, bearer: Option<&str>) -> Result<Value, String> {
        let mut request = self
            .client
            .post(format!("http://127.0.0.1:{}/rpc", self.http))
            .header("x-pyxis-contract", pyxis::rpc::contract::CONTRACT_ID)
            .timeout(Duration::from_secs(10))
            .header("content-type", "application/json")
            .body(body.to_string());
        if let Some(bearer) = bearer {
            request = request.bearer_auth(bearer);
        }
        let response = request.send().await.map_err(|e| e.to_string())?;
        let bytes = response.bytes().await.map_err(|e| e.to_string())?;
        serde_json::from_slice(&bytes).map_err(|e| e.to_string())
    }

    pub async fn rpc(&self, body: Value, bearer: Option<&str>) -> Value {
        self.try_rpc(body, bearer)
            .await
            .unwrap_or_else(|e| panic!("{} rpc: {e}", self.name))
    }

    pub async fn control(&self, request: Value) -> Result<Value, String> {
        pyxis::federation::control::request(&self.path, request, Duration::from_secs(1)).await
    }

    pub async fn ok(&self, request: Value) -> Value {
        let op = request["op"].clone();
        self.control(request)
            .await
            .unwrap_or_else(|e| panic!("{} {op}: {e}", self.name))
    }

    /// Claim the only account with a device, then make an API token for listens.
    pub async fn claim(&mut self) -> String {
        let claim = self
            .rpc(
                json!({ "_tag": "auth.device.claim", "payload": { "name": self.name } }),
                None,
            )
            .await;
        let device = claim["outcome"]["value"]["bearerToken"]
            .as_str()
            .expect("claim")
            .to_string();
        let account = claim["outcome"]["value"]["account"]["id"]
            .as_str()
            .unwrap()
            .to_string();
        self.api_token(&account, &device).await
    }

    /// Create another local account (and its device), then an API token in it.
    pub async fn create_account(&mut self, name: &str) -> String {
        let bearer = self.devices.values().next().expect("claim first").clone();
        let created = self
            .rpc(
                json!({ "_tag": "account.create", "payload": { "name": name, "deviceName": self.name } }),
                Some(&bearer),
            )
            .await;
        let device = created["outcome"]["value"]["bearerToken"]
            .as_str()
            .expect("account")
            .to_string();
        let account = created["outcome"]["value"]["account"]["id"]
            .as_str()
            .unwrap()
            .to_string();
        self.api_token(&account, &device).await;
        account
    }

    async fn api_token(&mut self, account: &str, device: &str) -> String {
        self.devices.insert(account.into(), device.into());
        let token = self
            .rpc(
                json!({ "_tag": "auth.token.create", "payload": { "name": "listens", "scopes": ["listen:read", "listen:write"] } }),
                Some(device),
            )
            .await;
        let bearer = token["outcome"]["value"]["bearerToken"]
            .as_str()
            .expect("api token")
            .to_string();
        self.tokens.insert(account.into(), bearer.clone());
        bearer
    }

    pub fn token(&self, account: &str) -> String {
        self.tokens
            .get(account)
            .unwrap_or_else(|| panic!("{} has no token for {account}", self.name))
            .clone()
    }

    pub async fn append(&self, account: &str, events: Vec<Value>) -> Value {
        self.rpc(
            json!({ "_tag": "listen.events.append", "payload": { "events": events } }),
            Some(&self.token(account)),
        )
        .await
    }

    /// Event ids in this core's journal for one account.
    pub async fn journal(&self, account: &str) -> Vec<String> {
        self.journal_events(account)
            .await
            .iter()
            .map(|e| e["event"]["id"].as_str().unwrap().to_string())
            .collect()
    }

    pub async fn journal_events(&self, account: &str) -> Vec<Value> {
        let page = self
            .rpc(
                json!({ "_tag": "listen.journal.list", "payload": { "limit": 1000 } }),
                Some(&self.token(account)),
            )
            .await;
        page["outcome"]["value"]["events"]
            .as_array()
            .cloned()
            .unwrap_or_default()
    }

    pub async fn node(&self) -> String {
        self.ok(json!({ "op": "status" })).await["node"]
            .as_str()
            .unwrap()
            .to_string()
    }

    /// Member node ids of the federated account bound to `account`.
    pub async fn members(&self, account: &str) -> Vec<String> {
        let status = self.ok(json!({ "op": "status" })).await;
        status["bindings"]
            .as_array()
            .unwrap()
            .iter()
            .find(|b| b["localAccount"] == account)
            .map(|b| {
                b["members"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|m| m["node"].as_str().unwrap().to_string())
                    .collect()
            })
            .unwrap_or_default()
    }
}

impl Drop for Core {
    fn drop(&mut self) {
        self.kill();
    }
}

/// A listen event with a fresh ULID.
pub fn listen(track: &str) -> Value {
    listen_with_id(&ulid::Ulid::new().to_string(), track, 180_000)
}

pub fn listen_with_id(id: &str, track: &str, played_ms: u32) -> Value {
    json!({
        "id": id,
        "trackId": track,
        "albumId": "album-1",
        "deviceId": "phone",
        "listenedAt": "2026-12-20T10:00:00Z",
        "playedMs": played_ms,
        "completed": true,
        "context": "album",
    })
}

/// Poll `check` until it holds or `WAIT` passes.
pub async fn eventually<F, Fut>(what: &str, mut check: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let deadline = Instant::now() + WAIT;
    while !check().await {
        assert!(Instant::now() < deadline, "timed out waiting: {what}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Invite on `host` for `host_account`, join from `joiner` for `joiner_account`, check
/// that both cores show the same code, admit it, and wait until the joiner is bound.
pub async fn pair(host: &Core, host_account: &str, joiner: &Core, joiner_account: &str) {
    let invite = host
        .ok(json!({ "op": "invite", "account": host_account }))
        .await;
    let ticket = invite["ticket"].as_str().unwrap();
    let joined = joiner
        .ok(json!({ "op": "join", "account": joiner_account, "ticket": ticket, "label": joiner.name }))
        .await;
    assert_eq!(joined["phase"], "waiting", "{joined}");
    let code = joined["code"].as_str().unwrap().to_string();
    host.ok(json!({ "op": "admit", "account": host_account, "code": code }))
        .await;
    eventually("the joiner binds its account", || async {
        joiner
            .ok(json!({ "op": "joinStatus", "account": joiner_account }))
            .await["phase"]
            == "joined"
    })
    .await;
}

pub fn ids(ids: &[&String]) -> Vec<String> {
    ids.iter().map(|s| s.to_string()).collect()
}

pub async fn has_exactly(core: &Core, account: &str, mut want: Vec<String>) -> bool {
    let mut held = core.journal(account).await;
    held.sort();
    want.sort();
    held == want
}

pub fn event_id(event: &Value) -> String {
    event["id"].as_str().unwrap().to_string()
}
