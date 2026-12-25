//! Real-process proof for D162: a plugin configured on one core of an account works on
//! every core of it, the configuration never sits in clear outside each core's vault, and
//! a core removed from the account misses every later edit.
mod federation_support;

use std::path::Path;

use federation_support::*;
use serde_json::{json, Value};

/// A source that, like Pandora, owns stations and needs a username for the account.
const ENV: [(&str, &str); 2] = [
    ("PYXIS_LAB_REQUIRE_CONFIG", "username"),
    ("PYXIS_LAB_STATION_LIST", "lab-station|Lab Radio"),
];
const PLUGIN: &str = "laboratory";

fn install_plugin(state: &Path) {
    let dir = state.join("plugins");
    std::fs::create_dir_all(&dir).unwrap();
    std::os::unix::fs::symlink(
        env!("CARGO_BIN_EXE_pyxis-plugin-laboratory"),
        dir.join("pyxis-plugin-laboratory"),
    )
    .unwrap();
}

async fn core(name: &str) -> Core {
    let mut core = Core::with_env(name, &ENV);
    install_plugin(&core.path);
    core.start().await;
    core.claim().await;
    core
}

async fn stations(core: &Core) -> Value {
    core.library(ACCOUNT, "source.station.list", json!({}))
        .await["outcome"]
        .clone()
}

/// The station names `core` lists from the laboratory, or the failure code it reports.
async fn answer(core: &Core) -> Result<Vec<String>, String> {
    let outcome = stations(core).await;
    if let Some(failure) = outcome["value"]["failures"]
        .as_array()
        .and_then(|f| f.first())
    {
        return Err(failure["failure"]["code"]
            .as_str()
            .unwrap_or("?")
            .to_string());
    }
    Ok(outcome["value"]["stations"]
        .as_array()
        .map(|s| {
            s.iter()
                .map(|s| s["name"].as_str().unwrap().into())
                .collect()
        })
        .unwrap_or_default())
}

async fn configure(core: &Core, username: &str, password: &str) {
    let set = core
        .library(
            ACCOUNT,
            "plugin.config.set",
            json!({ "pluginId": PLUGIN, "config": { "username": username, "password": password } }),
        )
        .await;
    assert_eq!(set["outcome"]["status"], "succeeded", "{set}");
}

/// Every file of a core's state, as text where it is text: what a copy of its disk holds.
fn disk(core: &Core) -> String {
    let mut text = String::new();
    let mut dirs = vec![core.state_dir().to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            // The plugin directory links the laboratory binary: not state.
            if entry.file_type().is_ok_and(|t| t.is_symlink()) {
                continue;
            }
            if path.is_dir() {
                dirs.push(path);
            } else if let Ok(bytes) = std::fs::read(&path) {
                text.push_str(&String::from_utf8_lossy(&bytes));
            }
        }
    }
    text
}

/// The decoded value of every `plugins` record in a core's federation state.
fn plugin_records(core: &Core) -> Vec<String> {
    use base64::Engine;
    fn walk(value: &Value, out: &mut Vec<String>) {
        match value {
            Value::Object(map) => {
                if map.get("domain").and_then(Value::as_str) == Some("plugins") {
                    let encoded = map["value"].as_str().expect("a record value");
                    let bytes = base64::engine::general_purpose::STANDARD
                        .decode(encoded)
                        .expect("base64");
                    out.push(String::from_utf8_lossy(&bytes).into_owned());
                }
                map.values().for_each(|v| walk(v, out));
            }
            Value::Array(items) => items.iter().for_each(|v| walk(v, out)),
            _ => {}
        }
    }
    let path = core.state_dir().join("federation/state.json");
    let state: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    let mut out = Vec::new();
    walk(&state, &mut out);
    out
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plugin_configured_on_one_core_works_on_every_core_and_never_rests_in_clear() {
    let (a, b, c) = (core("a").await, core("b").await, core("c").await);
    pair(&a, ACCOUNT, &b, ACCOUNT).await;
    pair(&a, ACCOUNT, &c, ACCOUNT).await;
    assert_eq!(
        answer(&b).await,
        Err("plugin.notConfigured".into()),
        "the core names the cause, without asking the plugin"
    );

    configure(&a, "first-user", "first-secret-6e1f").await;
    for peer in [&b, &c] {
        eventually("the configuration works on the peer", || async {
            answer(peer).await == Ok(vec!["Lab Radio for first-user".into()])
        })
        .await;
    }
    for held in [&a, &b, &c] {
        let values = plugin_records(held);
        assert!(!values.is_empty(), "{} holds the records", held.name);
        for text in values.iter().chain([&disk(held)]) {
            assert!(
                !text.contains("first-secret-6e1f"),
                "{} holds it in clear",
                held.name
            );
            assert!(
                !text.contains("first-user"),
                "{} holds it in clear",
                held.name
            );
        }
    }

    // c leaves the account: it keeps what it had and gets no later edit.
    let node = c.node().await;
    a.ok(json!({ "op": "remove", "account": ACCOUNT, "node": node }))
        .await;
    eventually("c learns its removal", || async {
        let status = c.ok(json!({ "op": "status" })).await;
        status["bindings"][0]["member"] == false
    })
    .await;
    configure(&a, "second-user", "second-secret-41d0").await;
    eventually("b takes the later edit", || async {
        answer(&b).await == Ok(vec!["Lab Radio for second-user".into()])
    })
    .await;
    // Thirty sync intervals: had c been sent the edit, it would hold it by now.
    tokio::time::sleep(std::time::Duration::from_secs(3)).await;
    assert_eq!(
        answer(&c).await,
        Ok(vec!["Lab Radio for first-user".into()])
    );
    assert!(!disk(&c).contains("second-secret-41d0"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_core_that_joins_while_the_editor_is_down_gets_it_and_a_removal_reaches_it() {
    let (mut a, b) = (core("a").await, core("b").await);
    pair(&a, ACCOUNT, &b, ACCOUNT).await;
    configure(&a, "first-user", "first-secret-6e1f").await;
    eventually("b takes it", || async {
        answer(&b).await == Ok(vec!["Lab Radio for first-user".into()])
    })
    .await;

    // The core that made the edit is gone; b seals it to the new member.
    a.kill();
    let d = core("d").await;
    pair(&b, ACCOUNT, &d, ACCOUNT).await;
    eventually("d takes it from b", || async {
        answer(&d).await == Ok(vec!["Lab Radio for first-user".into()])
    })
    .await;

    let removed = b
        .library(
            ACCOUNT,
            "plugin.config.remove",
            json!({ "pluginId": PLUGIN }),
        )
        .await;
    assert_eq!(removed["outcome"]["status"], "succeeded", "{removed}");
    eventually("the removal reaches d", || async {
        answer(&d).await == Err("plugin.notConfigured".into())
    })
    .await;
}
