//! Real-process proof that stores written before log lanes (D120) upgrade in place.
//!
//! `fixtures/federation-store-1301830` holds the state directories of two paired cores,
//! written by the build at commit 1301830 (before lanes): five listens, an album and the
//! device records, every record on lane zero. `fixture.json` names their nodes, record
//! counts, journals and tokens. This build opens both stores, syncs them with each other
//! and with a core that never ran the earlier build, and loses nothing.
mod federation_support;

use std::path::Path;

use federation_support::*;
use serde_json::{json, Value};

const FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/federation-store-1301830"
);

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else if entry.file_type().unwrap().is_file() {
            std::fs::copy(entry.path(), &target).unwrap();
        }
    }
}

fn state(core: &Core) -> Value {
    let path = core.state_dir().join("federation/state.json");
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

/// A core opened on one of the fixture's stores. The address book is the only thing
/// changed: it is a local routing hint, and the test ports differ from the ones the
/// fixture was written with.
fn load_fixture(core: &mut Core, meta: &Value, peer_udp: u16, peer_node: &str) {
    copy_dir(&Path::new(FIXTURE).join(&core.name), core.state_dir());
    let path = core.state_dir().join("federation/state.json");
    let mut saved: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    saved["addresses"] = json!({ peer_node: [format!("127.0.0.1:{peer_udp}")] });
    std::fs::write(&path, serde_json::to_vec(&saved).unwrap()).unwrap();
    core.tokens
        .insert(ACCOUNT.into(), meta["token"].as_str().unwrap().into());
    core.devices
        .insert(ACCOUNT.into(), meta["device"].as_str().unwrap().into());
}

async fn sorted_journal(core: &Core) -> Vec<String> {
    let mut journal = core.journal(ACCOUNT).await;
    let count = journal.len();
    journal.sort();
    journal.dedup();
    assert_eq!(journal.len(), count, "{} counted a listen twice", core.name);
    journal
}

#[tokio::test(flavor = "multi_thread")]
async fn a_store_from_before_lanes_opens_syncs_and_loses_nothing() {
    let meta: Value =
        serde_json::from_slice(&std::fs::read(Path::new(FIXTURE).join("fixture.json")).unwrap())
            .unwrap();
    let node = |name: &str| meta[name]["node"].as_str().unwrap().to_string();
    let mut old: Vec<String> = meta["a"]["journal"]
        .as_array()
        .unwrap()
        .iter()
        .map(|id| id.as_str().unwrap().to_string())
        .collect();
    old.sort();
    let held = meta["a"]["records"].as_u64().unwrap();
    let (mut a, mut b) = (Core::new("a"), Core::new("b"));
    let (udp_a, udp_b) = (a.udp, b.udp);
    load_fixture(&mut a, &meta["a"], udp_b, &node("b"));
    load_fixture(&mut b, &meta["b"], udp_a, &node("a"));
    a.start().await;
    b.start().await;

    // Both open with every record and listen of the earlier build, on lane zero.
    for core in [&a, &b] {
        assert_eq!(core.node().await, node(&core.name));
        assert_eq!(sorted_journal(core).await, old);
        assert!(core.records(ACCOUNT).await >= held);
        assert_eq!(core.albums(ACCOUNT).await.len(), 1);
        let saved = state(core);
        let logs = saved["bindings"][0]["log"]["authors"].as_object().unwrap();
        assert!(logs.contains_key(&node("a")) && logs.contains_key(&node("b")));
    }

    // Each records a listen on its first lane; the two old stores sync with each other.
    a.append(ACCOUNT, vec![listen("a-after-upgrade")]).await;
    b.append(ACCOUNT, vec![listen("b-after-upgrade")]).await;
    for core in [&a, &b] {
        eventually("the old stores sync both new listens", || async {
            core.journal(ACCOUNT).await.len() == old.len() + 2
        })
        .await;
    }

    // A core that never ran the earlier build joins and receives everything: the old
    // lane-zero records verify under their old signatures, the new ones on their lanes.
    let mut c = Core::new("c");
    c.start().await;
    c.claim().await;
    pair(&a, ACCOUNT, &c, ACCOUNT).await;
    let want = sorted_journal(&a).await;
    for core in [&a, &b, &c] {
        eventually("every core holds every listen", || async {
            sorted_journal(core).await == want
        })
        .await;
        eventually("every core holds the album", || async {
            core.albums(ACCOUNT).await.len() == 1
        })
        .await;
    }
    eventually("every core holds every record", || async {
        let counts = [
            a.records(ACCOUNT).await,
            b.records(ACCOUNT).await,
            c.records(ACCOUNT).await,
        ];
        counts.iter().all(|n| *n == counts[0])
    })
    .await;
    for core in [&a, &b, &c] {
        let conflicts = core
            .ok(json!({ "op": "conflicts", "account": ACCOUNT }))
            .await;
        assert_eq!(conflicts["conflicts"], json!([]), "{}", core.name);
        assert_eq!(conflicts["equivocations"], json!([]), "{}", core.name);
        assert_eq!(conflicts["postRemoval"], json!([]), "{}", core.name);
    }
    // The old logs keep their lane-zero keys; the new writes sit on lanes of the same
    // nodes.
    let logs: Vec<String> = state(&c)["bindings"][0]["log"]["authors"]
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect();
    assert!(
        logs.contains(&node("a")) && logs.contains(&node("b")),
        "{logs:?}"
    );
    assert!(
        logs.iter()
            .any(|l| l.starts_with(&format!("{}/", node("a")))),
        "{logs:?}"
    );
    assert!(
        logs.iter()
            .any(|l| l.starts_with(&format!("{}/", node("b")))),
        "{logs:?}"
    );
}
