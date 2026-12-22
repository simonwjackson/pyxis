//! Real-process proof that a core restored from an older copy of its disk loses nothing
//! (D120, once limit G): every record of both starts reaches every core, and each listen
//! counts once.
mod federation_support;

use std::collections::BTreeSet;
use std::path::Path;

use federation_support::*;
use serde_json::{json, Value};

/// Copy the regular files of a state directory: what a person's backup of it holds. The
/// instance lock belongs to the running process.
fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let kind = entry.file_type().unwrap();
        let target = to.join(entry.file_name());
        if kind.is_dir() {
            copy_dir(&entry.path(), &target);
        } else if kind.is_file() && entry.file_name() != "instance.lock" {
            std::fs::copy(entry.path(), &target).unwrap();
        }
    }
}

fn restore(copy: &Path, to: &Path) {
    for entry in std::fs::read_dir(to).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            std::fs::remove_dir_all(&path).unwrap();
        } else {
            std::fs::remove_file(&path).unwrap();
        }
    }
    copy_dir(copy, to);
}

async fn journal(core: &Core) -> BTreeSet<String> {
    let events = core.journal(ACCOUNT).await;
    let unique: BTreeSet<String> = events.iter().cloned().collect();
    assert_eq!(
        unique.len(),
        events.len(),
        "{} counted a listen twice",
        core.name
    );
    unique
}

/// The logs of one node in a core's durable state: lane zero is the node id alone, any
/// other lane is `node/lane`.
fn own_logs(core: &Core, node: &str) -> usize {
    let path = core.state_dir().join("federation/state.json");
    let state: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    state["bindings"][0]["log"]["authors"]
        .as_object()
        .unwrap()
        .keys()
        .filter(|log| *log == node || log.starts_with(&format!("{node}/")))
        .count()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restored_core_keeps_every_record_of_both_starts() {
    let (mut a, mut b, mut c) = (Core::new("a"), Core::new("b"), Core::new("c"));
    for core in [&mut a, &mut b, &mut c] {
        core.pausable();
        core.start().await;
        core.claim().await;
    }
    pair(&a, ACCOUNT, &b, ACCOUNT).await;
    pair(&a, ACCOUNT, &c, ACCOUNT).await;
    let first = listen("before-the-copy");
    let first_id = event_id_of(&first);
    a.append(ACCOUNT, vec![first]).await;
    for core in [&a, &b, &c] {
        eventually("every core holds the first listen", || async {
            journal(core).await.contains(&first_id)
        })
        .await;
    }
    let node_a = a.node().await;
    eventually("a's records settled everywhere", || async {
        let n = a.records(ACCOUNT).await;
        b.records(ACCOUNT).await == n && c.records(ACCOUNT).await == n
    })
    .await;

    // 1. A copy of a's disk is taken while a runs.
    let backup = tempfile::tempdir().unwrap();
    copy_dir(a.state_dir(), backup.path());

    // 2. a records r while b is cut off: r reaches c only.
    b.pause().await;
    let r = listen("after-the-copy");
    let r_id = event_id_of(&r);
    a.append(ACCOUNT, vec![r]).await;
    eventually("c holds r", || async { journal(&c).await.contains(&r_id) }).await;

    // 3. a is killed, its disk restored from the copy, and it starts again hearing only b,
    //    which never got r.
    a.kill();
    restore(backup.path(), a.state_dir());
    c.pause().await;
    b.heal();
    a.start().await;
    assert!(!journal(&a).await.contains(&r_id), "the copy predates r");

    // 4. a records l. Before lanes it took r's position, and neither ever reached the
    //    other side.
    let l = listen("after-the-restore");
    let l_id = event_id_of(&l);
    a.append(ACCOUNT, vec![l]).await;
    eventually("b holds l", || async { journal(&b).await.contains(&l_id) }).await;

    // 5. c returns: every core holds every listen of both starts, each once.
    c.heal();
    let want: BTreeSet<String> = [first_id, r_id, l_id].into_iter().collect();
    for core in [&a, &b, &c] {
        eventually("every core holds both starts' listens", || async {
            journal(core).await == want
        })
        .await;
    }
    eventually("every core holds every record", || async {
        let n = a.records(ACCOUNT).await;
        b.records(ACCOUNT).await == n && c.records(ACCOUNT).await == n
    })
    .await;
    for core in [&a, &b, &c] {
        assert_eq!(own_logs(core, &node_a), 2, "{}: a's two starts", core.name);
        let conflicts = core
            .ok(json!({ "op": "conflicts", "account": ACCOUNT }))
            .await;
        assert_eq!(conflicts["conflicts"], json!([]), "{}", core.name);
        assert_eq!(conflicts["equivocations"], json!([]), "{}", core.name);
    }
}

fn event_id_of(event: &Value) -> String {
    event["id"].as_str().unwrap().to_string()
}
