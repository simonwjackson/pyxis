use crate::db::schema::TRACK_CANDIDATES;
use crate::db::store::{AccountId, Store};
use serde_json::{json, Value};

fn store() -> (tempfile::TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    (dir, store)
}

fn row(track: &str) -> Value {
    json!({ "trackId": track, "kind": "plugin", "pluginId": "p", "externalId": "x",
            "lossless": false, "discoveredAt": "2026-12-22T00:00:00Z",
            "revision": 1, "updatedBy": "t", "updatedAt": "2026-12-22T00:00:00Z" })
}

#[test]
fn every_read_sees_a_held_row_and_only_in_its_account() {
    let (_dir, store) = store();
    let (a, b) = (AccountId::new("a"), AccountId::new("b"));
    store
        .hold_batch(TRACK_CANDIDATES, &a, &[("c1".into(), row("t1"))])
        .unwrap();
    let got: Option<Value> = store.get(TRACK_CANDIDATES, &a, "c1").unwrap();
    assert_eq!(got.unwrap()["trackId"], "t1");
    let listed: Vec<Value> = store.list(TRACK_CANDIDATES, &a).unwrap();
    assert_eq!(listed.len(), 1);
    assert!(store
        .get::<Value>(TRACK_CANDIDATES, &b, "c1")
        .unwrap()
        .is_none());
    assert!(store
        .list::<Value>(TRACK_CANDIDATES, &b)
        .unwrap()
        .is_empty());
}

#[test]
fn a_merge_write_to_a_held_row_keeps_its_fields_and_releases_it() {
    let (_dir, store) = store();
    let a = AccountId::new("a");
    store
        .hold_batch(TRACK_CANDIDATES, &a, &[("c1".into(), row("t1"))])
        .unwrap();
    // A federation alias rewrite writes only trackId over the row it listed.
    let write = Store::write(TRACK_CANDIDATES, "c1", &json!({ "trackId": "t2" })).unwrap();
    store.put_mixed_batch(&a, &[write]).unwrap();
    assert_eq!(store.held_count(TRACK_CANDIDATES), 0);
    let got: Value = store.get(TRACK_CANDIDATES, &a, "c1").unwrap().unwrap();
    assert_eq!(
        (got["trackId"].as_str(), got["externalId"].as_str()),
        (Some("t2"), Some("x"))
    );
}

#[test]
fn commit_keeps_a_row_held_again_meanwhile_and_delete_releases() {
    let (_dir, store) = store();
    let a = AccountId::new("a");
    store
        .hold_batch(TRACK_CANDIDATES, &a, &[("c1".into(), row("t1"))])
        .unwrap();
    assert_eq!(store.commit_held(TRACK_CANDIDATES, &a).unwrap(), 1);
    assert_eq!(store.held_count(TRACK_CANDIDATES), 0);
    let durable: Value = store.get(TRACK_CANDIDATES, &a, "c1").unwrap().unwrap();
    assert_eq!(durable["trackId"], "t1");
    // A row held again after a snapshot is not released by the older commit.
    store.held.hold(
        TRACK_CANDIDATES,
        "c1",
        json!({"id":"c1","accountId":"a","trackId":"t9"}),
    );
    store.held.release_if(TRACK_CANDIDATES, "c1", &durable);
    assert_eq!(store.held_count(TRACK_CANDIDATES), 1);
    assert!(store.delete(TRACK_CANDIDATES, &a, "c1").unwrap());
    assert_eq!(store.held_count(TRACK_CANDIDATES), 0);
    assert!(store
        .get::<Value>(TRACK_CANDIDATES, &a, "c1")
        .unwrap()
        .is_none());
}

/// Stops the thread it is installed on at its next durable write until told to go on, so
/// a test can hold one commit open while another writer runs.
struct PauseAtCommit {
    reached: std::sync::mpsc::Sender<()>,
    go: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
}

impl crate::ambient::Ambient for PauseAtCommit {
    fn now(&self) -> chrono::DateTime<chrono::Utc> {
        chrono::Utc::now()
    }
    fn instant(&self) -> std::time::Instant {
        std::time::Instant::now()
    }
    fn fill(&self, bytes: &mut [u8]) {
        rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, bytes);
    }
    fn durable(&self, _path: &std::path::Path) -> std::io::Result<()> {
        let _ = self.reached.send(());
        let _ = self.go.lock().unwrap().recv_timeout(LONG);
        Ok(())
    }
}

/// Bounds every wait so a broken order fails the test instead of hanging it.
const LONG: std::time::Duration = std::time::Duration::from_secs(10);

/// Run `f` on a new thread that stops at its first commit. Returns the thread, a signal
/// that it reached the commit, and the sender that lets it go on.
fn paused<T: Send + 'static>(
    f: impl FnOnce() -> T + Send + 'static,
) -> (
    std::thread::JoinHandle<T>,
    std::sync::mpsc::Receiver<()>,
    std::sync::mpsc::Sender<()>,
) {
    let (reached, at_commit) = std::sync::mpsc::channel();
    let (go, wait) = std::sync::mpsc::channel();
    let pause = std::sync::Arc::new(PauseAtCommit {
        reached,
        go: std::sync::Mutex::new(wait),
    });
    let thread = std::thread::spawn(move || crate::ambient::with(pause, f));
    (thread, at_commit, go)
}

/// The writer commits a search's held label after taking its snapshot; an album read
/// (a durable write) of the same candidate lands in between. The older snapshot must not
/// land over it. Before the write lock, the writer's snapshot B was committed last.
#[test]
fn a_held_commit_never_lands_over_a_newer_durable_write() {
    let after = |store: &Store, a: &AccountId| {
        let write = Store::write(TRACK_CANDIDATES, "c1", &json!({ "trackId": "t2" })).unwrap();
        store.put_mixed_batch(a, &[write]).unwrap();
    };
    let got = race_a_held_commit(after);
    assert_eq!(got.map(|v| v["trackId"].clone()), Some(json!("t2")));
}

/// A delete between the writer's snapshot and its commit stays a delete.
#[test]
fn a_held_commit_never_brings_back_a_record_deleted_meanwhile() {
    let after = |store: &Store, a: &AccountId| {
        assert!(store.delete(TRACK_CANDIDATES, a, "c1").unwrap());
    };
    assert_eq!(race_a_held_commit(after), None);
}

/// Hold c1, start its commit and stop it at the commit point, run `after` on another
/// thread, then let the commit go on. Returns c1 once both are done.
fn race_a_held_commit(after: fn(&Store, &AccountId)) -> Option<Value> {
    let (_dir, store) = store();
    let a = AccountId::new("a");
    store
        .hold_batch(TRACK_CANDIDATES, &a, &[("c1".into(), row("t1"))])
        .unwrap();
    let (store_w, a_w) = (store.clone(), a.clone());
    let (writer, at_commit, go) = paused(move || store_w.commit_held(TRACK_CANDIDATES, &a_w));
    at_commit
        .recv_timeout(LONG)
        .expect("the writer reached its commit");
    let (store_c, a_c) = (store.clone(), a.clone());
    let (done, finished) = std::sync::mpsc::channel();
    let other = std::thread::spawn(move || {
        after(&store_c, &a_c);
        let _ = done.send(());
    });
    // With the write lock the other writer waits for the commit, so this times out; any
    // order it then takes is correct. Without it, the other writer lands first.
    let _ = finished.recv_timeout(std::time::Duration::from_secs(1));
    go.send(()).unwrap();
    writer.join().unwrap().unwrap();
    other.join().unwrap();
    assert_eq!(store.held_count(TRACK_CANDIDATES), 0);
    store.get(TRACK_CANDIDATES, &a, "c1").unwrap()
}

/// A search that holds c1 again while a durable write of c1 commits is newer than that
/// write: its record stays held (and is committed next) instead of being dropped.
#[test]
fn a_record_held_while_a_durable_write_commits_stays_held() {
    let (_dir, store) = store();
    let a = AccountId::new("a");
    store
        .hold_batch(TRACK_CANDIDATES, &a, &[("c1".into(), row("t1"))])
        .unwrap();
    let (store_c, a_c) = (store.clone(), a.clone());
    let (other, at_commit, go) = paused(move || {
        let write = Store::write(TRACK_CANDIDATES, "c1", &json!({ "trackId": "t2" })).unwrap();
        store_c.put_mixed_batch(&a_c, &[write]).unwrap();
    });
    at_commit
        .recv_timeout(LONG)
        .expect("the write reached its commit");
    store
        .hold_batch(TRACK_CANDIDATES, &a, &[("c1".into(), row("t3"))])
        .unwrap();
    go.send(()).unwrap();
    other.join().unwrap();
    assert_eq!(store.held_count(TRACK_CANDIDATES), 1);
    assert_eq!(store.commit_held(TRACK_CANDIDATES, &a).unwrap(), 1);
    let got: Value = store.get(TRACK_CANDIDATES, &a, "c1").unwrap().unwrap();
    assert_eq!(got["trackId"], "t3");
}
