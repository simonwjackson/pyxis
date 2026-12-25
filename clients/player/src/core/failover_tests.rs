//! Failover against in-process cores that speak the RPC wire: each one answers
//! `system.status.get`, `account.cores.list` and `account.settings.get`, accepts one
//! device token, and can be stopped and started again on its port.
use super::*;
use crate::core::Device;
use ed25519_dalek::Signer;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const TOKEN: &str = "pyx_dev_failover";

/// The node key of the core labelled `label`, the same on every start.
fn key(label: &str) -> ed25519_dalek::SigningKey {
    use sha2::Digest;
    ed25519_dalek::SigningKey::from_bytes(&sha2::Sha256::digest(label.as_bytes()).into())
}

fn node_hex(label: &str) -> String {
    crate::core::identity::hex(key(label).verifying_key().as_bytes())
}

/// One core: its port, the token it accepts, what it lists, and how many RPCs it served.
struct LoopbackCore {
    port: u16,
    label: String,
    accepts: Arc<Mutex<String>>,
    lists: Arc<Mutex<Vec<(String, String)>>>,
    served: Arc<AtomicUsize>,
    /// Every RPC tag with the bearer it carried (empty: none).
    seen: Arc<Mutex<Vec<(String, String)>>>,
    /// The HTTP status every answer has; 200 answers RPCs, anything else only the status.
    reply: Arc<Mutex<u16>>,
    /// Whose node key answers `system.identity.prove`: its own label, another core's, or
    /// none (a process that is not a core of this account).
    identity: Arc<Mutex<Option<String>>>,
    task: Option<tokio::task::JoinHandle<()>>,
}

impl LoopbackCore {
    async fn start(label: &str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let mut core = LoopbackCore {
            port,
            label: label.into(),
            accepts: Arc::new(Mutex::new(TOKEN.into())),
            lists: Default::default(),
            served: Default::default(),
            seen: Default::default(),
            reply: Arc::new(Mutex::new(200)),
            identity: Arc::new(Mutex::new(Some(label.into()))),
            task: None,
        };
        core.serve(listener);
        core
    }
    fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
    fn known(&self) -> Known {
        Known {
            url: self.url(),
            label: self.label.clone(),
            node_id: Some(node_hex(&self.label)),
        }
    }
    fn served(&self) -> usize {
        self.served.load(Ordering::SeqCst)
    }
    /// List these cores in `account.cores.list`.
    fn list(&self, cores: &[&LoopbackCore]) {
        *self.lists.lock().unwrap() = cores.iter().map(|c| (c.url(), c.label.clone())).collect();
    }
    fn stop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
    async fn restart(&mut self) {
        self.stop();
        tokio::task::yield_now().await;
        let listener = TcpListener::bind(("127.0.0.1", self.port)).await.unwrap();
        self.serve(listener);
    }
    fn serve(&mut self, listener: TcpListener) {
        let (accepts, lists, served, seen, reply) = (
            self.accepts.clone(),
            self.lists.clone(),
            self.served.clone(),
            self.seen.clone(),
            self.reply.clone(),
        );
        let identity = self.identity.clone();
        let label = self.label.clone();
        self.task = Some(tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let (accepts, lists, served, label) = (
                    accepts.clone(),
                    lists.clone(),
                    served.clone(),
                    label.clone(),
                );
                let (seen, reply, identity) = (seen.clone(), reply.clone(), identity.clone());
                tokio::spawn(async move {
                    let request = read_request(&mut socket).await;
                    let token = accepts.lock().unwrap().clone();
                    let lists = lists.lock().unwrap().clone();
                    seen.lock().unwrap().push(tag_and_bearer(&request));
                    let status = *reply.lock().unwrap();
                    let body = if status == 200 {
                        let identity = identity.lock().unwrap().clone();
                        answer(&request, &token, &lists, &label, identity.as_deref())
                    } else {
                        String::new()
                    };
                    served.fetch_add(1, Ordering::SeqCst);
                    let reply = format!(
                        "HTTP/1.1 {status} OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = socket.write_all(reply.as_bytes()).await;
                });
            }
        }));
    }
}

impl Drop for LoopbackCore {
    fn drop(&mut self) {
        self.stop();
    }
}

async fn read_request(socket: &mut tokio::net::TcpStream) -> String {
    let mut data = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let n = socket.read(&mut buf).await.unwrap_or(0);
        if n == 0 {
            break;
        }
        data.extend_from_slice(&buf[..n]);
        let text = String::from_utf8_lossy(&data);
        if let Some(end) = text.find("\r\n\r\n") {
            let length = text[..end]
                .lines()
                .find_map(|l| {
                    let (k, v) = l.split_once(':')?;
                    k.eq_ignore_ascii_case("content-length")
                        .then(|| v.trim().parse::<usize>().ok())?
                })
                .unwrap_or(0);
            if data.len() >= end + 4 + length {
                break;
            }
        }
    }
    String::from_utf8_lossy(&data).into_owned()
}

/// The RPC tag and bearer of one request.
fn tag_and_bearer(request: &str) -> (String, String) {
    let (head, body) = request.split_once("\r\n\r\n").unwrap_or_default();
    let rpc: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
    let bearer = head
        .lines()
        .find_map(|l| l.strip_prefix("authorization: Bearer "))
        .unwrap_or_default();
    (
        rpc["_tag"].as_str().unwrap_or_default().into(),
        bearer.into(),
    )
}

impl LoopbackCore {
    fn tags(&self) -> Vec<String> {
        self.seen
            .lock()
            .unwrap()
            .iter()
            .map(|(t, _)| t.clone())
            .collect()
    }
    fn saw_token(&self) -> bool {
        self.seen.lock().unwrap().iter().any(|(_, b)| b == TOKEN)
    }
}

fn answer(
    request: &str,
    token: &str,
    lists: &[(String, String)],
    label: &str,
    identity: Option<&str>,
) -> String {
    let (head, body) = request.split_once("\r\n\r\n").unwrap_or_default();
    let rpc: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
    let tag = rpc["_tag"].as_str().unwrap_or_default();
    let bearer = head
        .lines()
        .find_map(|l| l.strip_prefix("authorization: Bearer "))
        .unwrap_or_default();
    let ready = |value: serde_json::Value| serde_json::json!({ "_tag": tag, "outcome": { "status": "ready", "value": value } });
    let reply = match tag {
        "system.status.get" => ready(
            serde_json::json!({ "contractId": super::super::client::CONTRACT, "pluginCount": 0 }),
        ),
        "system.identity.prove" => match identity {
            Some(signer) => {
                let nonce = crate::core::identity::unhex::<32>(
                    rpc["payload"]["nonce"].as_str().unwrap_or_default(),
                )
                .unwrap();
                let signature = key(signer).sign(&crate::core::identity::framed(&nonce));
                ready(serde_json::json!({ "nodeId": node_hex(signer),
                    "signature": crate::core::identity::hex(&signature.to_bytes()) }))
            }
            None => serde_json::json!({ "_tag": "rpc.failure", "outcome": { "status": "rejected",
                "value": { "code": "rpc.unknownOperation", "message": "", "retryable": false } } }),
        },
        _ if bearer != token => {
            serde_json::json!({ "_tag": "rpc.failure", "outcome": { "status": "rejected",
            "value": { "code": "auth.invalidToken", "message": "", "retryable": false } } })
        }
        // What asama's core answers when no Sonos speaker replies to its search.
        "output.targets.list" | "session.command.run" => {
            serde_json::json!({ "_tag": tag, "outcome": { "status": "unavailable",
                "value": { "code": "sonos.unavailable", "message": "", "retryable": true } } })
        }
        "account.cores.list" => ready(serde_json::Value::Array(
            lists
                .iter()
                .enumerate()
                .map(|(i, (url, l))| {
                    serde_json::json!({ "nodeId": node_hex(l), "label": l, "apiUrl": url,
                        "thisCore": i == 0 && l == label })
                })
                .collect(),
        )),
        _ => ready(serde_json::json!({ "core": label })),
    };
    reply.to_string()
}

fn client(cores: &[&LoopbackCore]) -> Client {
    let known: Vec<Known> = cores.iter().map(|c| c.known()).collect();
    let first = known[0].url.clone();
    Client::over(Cores::new(&first, known), Some(TOKEN.into())).unwrap()
}

/// The core that answered an ordinary read.
async fn served_by(client: &Client) -> Result<String, Error> {
    let answer: serde_json::Value = client.call("account.settings.get", Empty {}).await?;
    Ok(answer["core"].as_str().unwrap_or_default().to_string())
}

#[tokio::test]
async fn fails_over_from_a_dead_core_to_a_live_one_and_back() {
    let mut a = LoopbackCore::start("a").await;
    let mut b = LoopbackCore::start("b").await;
    let c = LoopbackCore::start("c").await;
    for core in [&a, &b, &c] {
        core.list(&[&a, &b, &c]);
    }
    let client = client(&[&a, &b, &c]);
    let mut changes = client.cores().subscribe();
    assert_eq!(served_by(&client).await.unwrap(), "a");

    a.stop();
    // The same request reaches b: nothing was sent to a, so it is sent once more.
    assert_eq!(served_by(&client).await.unwrap(), "b");
    assert_eq!(client.cores().url(), b.url());
    assert!(
        changes.has_changed().unwrap(),
        "the screen hears the switch"
    );
    assert_eq!(changes.borrow_and_update().url, b.url());
    // Every clone follows: library, playback and realtime hold clones.
    let clone = client.clone();
    assert_eq!(served_by(&clone).await.unwrap(), "b");

    a.restart().await;
    b.stop();
    assert_eq!(
        served_by(&client).await.unwrap(),
        "a",
        "back to the first in order"
    );

    a.stop();
    assert_eq!(
        served_by(&client).await.unwrap(),
        "c",
        "a third core takes over"
    );
    assert_eq!(client.cores().current().known.len(), 3);
    drop(c);
    assert_eq!(served_by(&client).await, Err(Error::Unreachable));
}

/// The two answers that mean "not now" from a live core: a retryable failure and a 500.
#[tokio::test]
async fn a_core_that_answers_not_now_is_unavailable_and_never_failed_over() {
    let a = LoopbackCore::start("a").await;
    let b = LoopbackCore::start("b").await;
    for core in [&a, &b] {
        core.list(&[&a, &b]);
    }
    let client = client(&[&a, &b]);
    let speakers = client.output_targets("sonos").await.map(|_| ());
    assert_eq!(speakers, Err(Error::Unavailable));
    assert_eq!(a.tags(), ["output.targets.list"], "asked once, no probe");

    // A session command is still sent a second time, as before.
    let mut session = crate::core::session::Session::default();
    let play = crate::core::session::Command::Play {};
    let played = session.run(&client, play).await;
    assert_eq!(played, Err(Error::Unavailable));
    let sent = |core: &LoopbackCore, tag| core.tags().iter().filter(|t| *t == tag).count();
    assert_eq!(sent(&a, "session.command.run"), 2);

    *a.reply.lock().unwrap() = 500;
    assert_eq!(served_by(&client).await, Err(Error::Unavailable));
    assert_eq!(client.cores().url(), a.url());
    assert_eq!(b.served(), 0, "the other core was never asked");
}

#[tokio::test]
async fn a_core_that_refuses_the_token_is_skipped() {
    let mut a = LoopbackCore::start("a").await;
    let b = LoopbackCore::start("b").await;
    let c = LoopbackCore::start("c").await;
    *b.accepts.lock().unwrap() = "another device".into();
    for core in [&a, &b, &c] {
        core.list(&[&a, &b, &c]);
    }
    let client = client(&[&a, &b, &c]);
    a.stop();
    assert_eq!(served_by(&client).await.unwrap(), "c");
    assert_eq!(client.cores().url(), c.url());
    assert!(b.served() >= 1, "b answered, then refused the token");
}

#[tokio::test]
async fn more_than_two_cores_are_learned_from_any_core_and_kept() {
    let a = LoopbackCore::start("a").await;
    let (b, c, d) = (
        LoopbackCore::start("b").await,
        LoopbackCore::start("c").await,
        LoopbackCore::start("d").await,
    );
    a.list(&[&a, &b, &c, &d]);
    let client = client(&[&a]);
    assert_eq!(client.choose().await, Choice::Use(a.url()));
    let known = client.cores().current().known;
    assert_eq!(known.len(), 4, "{known:?}");
    assert_eq!(client.cores().name_of(&node_hex("d")).as_deref(), Some("d"));
}

#[tokio::test]
async fn an_address_only_device_file_keeps_working_and_learns_the_list() {
    let mut a = LoopbackCore::start("a").await;
    let b = LoopbackCore::start("b").await;
    a.list(&[&a, &b]);
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("pyxis-player/device.json");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let old = serde_json::json!({"name": "phone", "address": a.url(), "token": TOKEN, "device_id": "01DEV"});
    std::fs::write(&file, old.to_string()).unwrap();

    let device = Device::at(dir.path().to_owned());
    let client = device.connect(&a.url(), None).await.unwrap();
    assert_eq!(client.cores().url(), a.url());
    let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(saved["cores"].as_array().unwrap().len(), 2, "{saved}");
    assert_eq!(saved["token"], TOKEN);
    assert_eq!(saved["device_id"], "01DEV");

    // Next start with a gone: the saved list leads to b, and the file says so.
    a.stop();
    let client = device
        .connect(&device.address().unwrap().unwrap(), None)
        .await
        .unwrap();
    assert_eq!(served_by(&client).await.unwrap(), "b");
    let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(saved["address"], b.url());
}

#[test]
fn a_refusing_core_is_offered_for_pairing_and_a_listed_one_first() {
    let listed = Known::address("http://127.0.0.1:2");
    let local = Known::address(cores::LOCAL_CORE);
    let order = vec![local.clone(), listed.clone()];
    let refused = [Probe::Refused, Probe::Refused];
    assert_eq!(
        pick(&order, &refused, std::slice::from_ref(&listed), ""),
        Choice::Refused(listed.url.clone())
    );
    // Only this host's unlisted core answers: a pairing code made there still works.
    let only_local = [Probe::Refused, Probe::Down];
    assert_eq!(
        pick(&order, &only_local, &[listed], ""),
        Choice::Refused(local.url.clone())
    );
    assert_eq!(
        pick(&order, &[Probe::Down, Probe::Down], &[], ""),
        Choice::Down
    );
    let healthy = [Probe::Down, Probe::Healthy(Vec::new())];
    assert_eq!(
        pick(&order, &healthy, &[], ""),
        Choice::Use("http://127.0.0.1:2".into())
    );
}

#[tokio::test]
async fn when_no_core_accepts_the_token_the_device_pairs_where_one_answers_and_keeps_the_rest() {
    let mut a = LoopbackCore::start("a").await;
    let b = LoopbackCore::start("b").await;
    *b.accepts.lock().unwrap() = "another device".into();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("pyxis-player/device.json");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let old = serde_json::json!({"address": a.url(), "token": TOKEN, "cores": [b.known()]});
    std::fs::write(&file, old.to_string()).unwrap();
    a.stop();

    let device = Device::at(dir.path().to_owned());
    let refused = device.connect(&a.url(), None).await.err();
    assert_eq!(refused, Some(Error::PairingRequired));
    let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(saved["address"], b.url(), "the pairing prompt names b");
    let kept: Vec<&str> = saved["cores"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["url"].as_str().unwrap())
        .collect();
    assert!(kept.contains(&a.url().as_str()), "a stays known: {kept:?}");
    assert_eq!(
        saved["token"], TOKEN,
        "the token is kept until a code replaces it"
    );
}

fn saved_device(dir: &std::path::Path, saved: serde_json::Value) -> Device {
    let file = dir.join("pyxis-player/device.json");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, saved.to_string()).unwrap();
    Device::at(dir.to_owned())
}

#[tokio::test]
async fn a_typed_address_the_account_never_listed_never_gets_the_saved_token() {
    let a = LoopbackCore::start("a").await;
    let stranger = LoopbackCore::start("stranger").await;
    let dir = tempfile::tempdir().unwrap();
    let device = saved_device(
        dir.path(),
        serde_json::json!({"address": a.url(), "token": TOKEN}),
    );
    let _ = device.connect(&stranger.url(), None).await;
    assert!(!stranger.tags().is_empty(), "the typed core was asked");
    assert!(!stranger.saw_token(), "{:?}", stranger.seen.lock().unwrap());
}

#[tokio::test]
async fn a_pairing_code_goes_only_to_the_typed_core() {
    let mut a = LoopbackCore::start("a").await;
    let b = LoopbackCore::start("b").await;
    let dir = tempfile::tempdir().unwrap();
    let device = saved_device(
        dir.path(),
        serde_json::json!({"address": a.url(), "token": TOKEN, "cores": [b.known()]}),
    );
    a.stop();
    let paired = device.connect(&a.url(), Some("123456")).await;
    assert_eq!(paired.err(), Some(Error::Unreachable));
    assert!(
        !b.tags().iter().any(|t| t.starts_with("auth.")),
        "{:?}",
        b.tags()
    );
}

#[tokio::test]
async fn this_hosts_unlisted_core_is_asked_without_the_token() {
    let local = LoopbackCore::start("local").await;
    let listed = Known::address("http://unzen.invalid");
    let cores = Cores::new(&listed.url, vec![listed.clone()]).with_local(&local.url());
    let client = Client::over(cores, Some(TOKEN.into())).unwrap();
    assert_eq!(client.choose().await, Choice::Refused(local.url()));
    assert!(!local.tags().is_empty(), "the local core was probed");
    assert!(!local.saw_token(), "{:?}", local.seen.lock().unwrap());
}

#[tokio::test]
async fn a_gateway_timeout_is_not_sent_again_to_another_core() {
    let a = LoopbackCore::start("a").await;
    let b = LoopbackCore::start("b").await;
    for core in [&a, &b] {
        core.list(&[&a, &b]);
    }
    *a.reply.lock().unwrap() = 504;
    let client = client(&[&a, &b]);
    assert_eq!(served_by(&client).await, Err(Error::Timeout));
    assert!(
        !b.tags().iter().any(|t| t == "account.settings.get"),
        "{:?}",
        b.tags()
    );
}

/// The core in use is an https core that is down; the account also lists `local`, a
/// plain-http core on this host, under its node id.
async fn after_https_core_dies(local: &LoopbackCore) -> Choice {
    let gone = Known {
        url: "https://unzen.invalid".into(),
        label: "unzen".into(),
        node_id: Some(node_hex("unzen")),
    };
    let cores = Cores::new(&gone.url, vec![gone.clone(), local.known()]);
    let client = Client::over(cores, Some(TOKEN.into())).unwrap();
    client.choose().await
}

#[tokio::test]
async fn a_process_on_a_listed_http_port_that_cannot_prove_the_node_id_gets_no_token() {
    let local = LoopbackCore::start("asama").await;
    *local.identity.lock().unwrap() = None;
    assert_eq!(
        after_https_core_dies(&local).await,
        Choice::Refused(local.url())
    );
    assert!(!local.saw_token(), "{:?}", local.seen.lock().unwrap());
}

#[tokio::test]
async fn a_core_proving_another_node_id_gets_no_token() {
    let local = LoopbackCore::start("asama").await;
    *local.identity.lock().unwrap() = Some("someone else".into());
    assert_eq!(
        after_https_core_dies(&local).await,
        Choice::Refused(local.url())
    );
    assert!(!local.saw_token(), "{:?}", local.seen.lock().unwrap());
}

#[tokio::test]
async fn a_listed_http_core_that_proves_its_node_id_gets_the_token() {
    let local = LoopbackCore::start("asama").await;
    local.list(&[&local]);
    assert_eq!(
        after_https_core_dies(&local).await,
        Choice::Use(local.url())
    );
    let tags = local.tags();
    let proved = tags
        .iter()
        .position(|t| t == "system.identity.prove")
        .unwrap();
    let first_token = local
        .seen
        .lock()
        .unwrap()
        .iter()
        .position(|(_, b)| b == TOKEN)
        .unwrap();
    assert!(
        proved < first_token,
        "the proof comes before the token: {tags:?}"
    );
}

#[tokio::test]
async fn a_session_on_a_listed_http_core_that_cannot_prove_the_node_id_gets_no_token() {
    let a = LoopbackCore::start("a").await;
    let host = LoopbackCore::start("asama").await;
    *host.identity.lock().unwrap() = None;
    let client = client(&[&a, &host]);
    let refused = client.session_core(&node_hex("asama")).await.err();
    assert_eq!(
        refused,
        Some(Error::Session(
            "The core that runs this session cannot be reached now."
        ))
    );
    assert!(!host.saw_token(), "{:?}", host.seen.lock().unwrap());

    // The same core once it proves its node id: commands reach it with the token.
    *host.identity.lock().unwrap() = Some("asama".into());
    let routed = client.session_core(&node_hex("asama")).await.unwrap();
    let answer: serde_json::Value = routed.call("account.settings.get", Empty {}).await.unwrap();
    assert_eq!(answer["core"], "asama");
}

#[tokio::test]
async fn the_core_in_use_over_plain_http_proves_its_node_id_again_on_every_start() {
    let local = LoopbackCore::start("asama").await;
    *local.identity.lock().unwrap() = None;
    let client = client(&[&local]);
    assert_eq!(client.choose().await, Choice::Refused(local.url()));
    assert!(!local.saw_token(), "{:?}", local.seen.lock().unwrap());
}

/// Every client that carries the token to a URL is made by `authorized_at` (D155, D157).
/// The guard reads the player's sources (tests excluded) and finds every line that could
/// put the token on a request: a new core list, a token copied or assigned, a bearer
/// header, a realtime hello, a switch of core. Each such line is pinned here, with the
/// file it is in and why it is safe; a new one, a moved one or a second copy fails.
#[test]
fn no_code_outside_authorized_at_attaches_the_token_to_a_new_url() {
    fn sources(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                sources(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
    }
    /// A line that can carry the token somewhere. Declarations and clearing are not.
    fn risky(code: &str) -> bool {
        let token_field = code.contains("token: ")
            && !code.contains("token: None")
            && !code.contains("token: Option<String>");
        let token_assigned = code.contains(".token = ") && !code.contains(".token = None");
        code.contains("at_core(")
            || code.contains("Cores::new(")
            || code.contains("cores.set(")
            || code.contains("bearer_auth(")
            || code.contains("bearerToken")
            || token_field
            || token_assigned
    }
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    sources(&root, &mut files);
    let mut found = Vec::new();
    for file in files {
        let name = file.file_name().unwrap().to_string_lossy().into_owned();
        if name.ends_with("_tests.rs") || name == "tests.rs" {
            continue;
        }
        let text = std::fs::read_to_string(&file).unwrap();
        for line in text.lines() {
            let code = line.trim();
            if !code.starts_with("//") && risky(code) {
                found.push(format!("{name}: {code}"));
            }
        }
    }
    let mut allowed = vec![
        // The one copy of the token into a client for a URL, after the trust table.
        "failover.rs: token: self.token.clone(),",
        // anonymous_at: a client for a URL, without the token.
        "failover.rs: cores: Cores::new(url, Vec::new()),",
        // adopt: switch to a core a probe found healthy through authorized_at.
        "failover.rs: self.cores.set(url, known.clone());",
        // connect: the saved cores, the core in use first; a typed address clears it.
        "device.rs: let mut client = Client::over(Cores::new(&typed, known.clone()), token.clone())?;",
        // The device file keeps the token the core in use accepted.
        "device.rs: token: client.token.clone(),",
        // Client::new, tests only.
        "client.rs: Self::over(Cores::new(&url, Vec::new()), token)",
        // sign_in: the grant of the typed core, on a client pinned to it.
        "client.rs: self.token = Some(grant.bearer_token);",
        // request: every RPC goes to the core in use (`cores.url()`).
        "client.rs: req = req.bearer_auth(token);",
        // A cover from the core in use (`base()`); never to a provider CDN.
        "artwork.rs: request = request.bearer_auth(self.token.as_ref()?);",
        // Client::stream and its download thread: a stream from the core in use (`base()`).
        "media.rs: token: self.token.clone(),",
        "media.rs: token: self.token.clone(),",
        "media.rs: req = req.bearer_auth(token);",
        // The realtime hello to the core in use (`base()`).
        r#"realtime.rs: let hello = serde_json::json!({"_tag":"realtime.hello","payload":{"contractId":CONTRACT,"bearerToken":self.token,"topics":["sessions"],"sessionRetirements":true}});"#,
        // The grant's wire shape.
        "wire.rs: pub bearer_token: String,",
    ];
    found.sort();
    allowed.sort();
    assert_eq!(
        found, allowed,
        "a line that can carry the token moved or appeared"
    );
}

/// asama, 2026-12-25: a deploy restarted this host's core, the player switched to unzen, and
/// stayed there after this host's core came back a second later. Its own session, hosted
/// here, was only a view on unzen, so the player had no session of its own and "Play
/// phone's music here" refused without sending anything (PD16).
#[tokio::test]
async fn returns_to_the_first_core_once_it_answers_again() {
    let mut a = LoopbackCore::start("a").await;
    let b = LoopbackCore::start("b").await;
    for core in [&a, &b] {
        core.list(&[&a, &b]);
    }
    let client = client(&[&a, &b]);
    a.stop();
    assert_eq!(served_by(&client).await.unwrap(), "b");
    assert_eq!(client.fail_back().await, None, "a is still down");
    assert_eq!(client.cores().url(), b.url());

    a.restart().await;
    let changes = client.cores().subscribe();
    assert_eq!(client.fail_back().await, Some(a.url()));
    assert_eq!(client.cores().url(), a.url());
    assert!(changes.has_changed().unwrap(), "realtime hears the switch");
    assert_eq!(served_by(&client).await.unwrap(), "a");

    let asked = a.served() + b.served();
    assert_eq!(client.fail_back().await, None, "already on the first core");
    assert_eq!(a.served() + b.served(), asked, "nothing is probed at home");
}

#[tokio::test]
async fn an_earlier_core_that_refuses_the_token_is_not_returned_to() {
    let mut a = LoopbackCore::start("a").await;
    let b = LoopbackCore::start("b").await;
    for core in [&a, &b] {
        core.list(&[&a, &b]);
    }
    let client = client(&[&a, &b]);
    a.stop();
    assert_eq!(served_by(&client).await.unwrap(), "b");
    *a.accepts.lock().unwrap() = "another device".into();
    a.restart().await;
    assert_eq!(client.fail_back().await, None);
    assert_eq!(client.cores().url(), b.url());
}

#[tokio::test]
async fn the_return_loop_goes_home_without_any_request_and_stops_when_told() {
    let mut a = LoopbackCore::start("a").await;
    let b = LoopbackCore::start("b").await;
    for core in [&a, &b] {
        core.list(&[&a, &b]);
    }
    let client = client(&[&a, &b]);
    a.stop();
    assert_eq!(served_by(&client).await.unwrap(), "b");
    let keep = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let (home, on) = (client.clone(), keep.clone());
    let task = tokio::spawn(async move {
        home.return_home(Duration::from_millis(20), move || on.load(Ordering::SeqCst))
            .await
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(client.cores().url(), b.url(), "a is still down");
    a.restart().await;
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while client.cores().url() != a.url() {
        assert!(std::time::Instant::now() < deadline, "never went home");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    keep.store(false, Ordering::SeqCst);
    tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .expect("the loop stops when the app no longer uses the client")
        .unwrap();
}
