//! Real-process proof that a client subscribed on one core sees a peer's edits without
//! polling (D91): projection publishes what a local write of the same change publishes,
//! to that account's subscribers only.
mod federation_support;

use std::time::Duration;

use federation_support::*;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

/// Every realtime event a device token's socket receives.
async fn subscribe(core: &Core, bearer: &str, topics: &[&str]) -> mpsc::UnboundedReceiver<Value> {
    let url = format!("ws://127.0.0.1:{}/realtime", core.http);
    let (mut socket, _) = tokio_tungstenite::connect_async(url).await.unwrap();
    let hello = json!({
        "_tag": "realtime.hello",
        "payload": {
            "bearerToken": bearer,
            "topics": topics,
            "contractId": pyxis::rpc::contract::CONTRACT_ID,
        }
    });
    socket.send(Message::Text(hello.to_string())).await.unwrap();
    let welcome = socket.next().await.unwrap().unwrap();
    assert!(
        welcome.to_string().contains("realtime.welcome"),
        "{welcome}"
    );
    let (sender, events) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Some(Ok(Message::Text(text))) = socket.next().await {
            if let Ok(frame) = serde_json::from_str::<Value>(&text) {
                if frame["_tag"] == "realtime.event" {
                    let _ = sender.send(frame["payload"]["state"].clone());
                }
            }
        }
    });
    events
}

/// The next event whose state tag is `tag` and that `matches`, or `None` after `wait`.
async fn next(
    events: &mut mpsc::UnboundedReceiver<Value>,
    tag: &str,
    matches: impl Fn(&Value) -> bool,
    wait: Duration,
) -> Option<Value> {
    let deadline = tokio::time::Instant::now() + wait;
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, events.recv()).await {
            Ok(Some(state)) if state["_tag"] == tag && matches(&state["payload"]) => {
                return Some(state)
            }
            Ok(Some(_)) => continue,
            _ => return None,
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_on_one_core_sees_a_peers_edits_without_polling() {
    let (mut b, mut c) = (Core::new("b"), Core::new("c"));
    for core in [&mut b, &mut c] {
        core.start().await;
        core.claim().await;
    }
    // A second local account on b, unpaired: it must hear nothing of the first.
    let other = b.create_account("laure").await;
    pair(&b, ACCOUNT, &c, ACCOUNT).await;
    let mut events = subscribe(&b, &b.device(ACCOUNT), &["library", "sessions"]).await;
    let mut unrelated = subscribe(&b, &b.device(&other), &["library", "sessions"]).await;
    let wait = Duration::from_secs(30);

    let added = c.add_album(ACCOUNT, "OLAK-live", &["live-1"]).await;
    let id = added["id"].as_str().unwrap().to_string();
    let state = next(
        &mut events,
        "library.album.state",
        |a| a["id"] == id.as_str(),
        wait,
    )
    .await;
    assert!(state.is_some(), "b's subscriber never saw c's new album");

    c.set_tags(ACCOUNT, &id, &["late-night"]).await;
    let tagged = next(
        &mut events,
        "library.album.state",
        |a| a["id"] == id.as_str() && a["tags"] == json!(["late-night"]),
        wait,
    )
    .await;
    assert!(tagged.is_some(), "b's subscriber never saw c's tag edit");

    let created = c
        .session_rpc(ACCOUNT, "session.create", json!({ "name": "on c" }))
        .await;
    let session = created["value"]["id"].as_str().unwrap().to_string();
    let view = next(
        &mut events,
        "session.state",
        |s| s["id"] == session.as_str(),
        wait,
    )
    .await;
    assert!(view.is_some(), "b's subscriber never saw c's session");

    c.remove_album(ACCOUNT, &id).await;
    let removed = next(
        &mut events,
        "library.album.removed",
        |r| r["id"] == id.as_str(),
        wait,
    )
    .await;
    assert!(removed.is_some(), "b's subscriber never saw c's removal");

    // The other account on b heard none of it.
    let leaked = next(
        &mut unrelated,
        "library.album.state",
        |_| true,
        Duration::from_secs(2),
    )
    .await;
    assert!(
        leaked.is_none(),
        "another account heard a peer's edit: {leaked:?}"
    );
}
