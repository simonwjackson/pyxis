//! Session calls for real-process federation tests: the public RPC with the account's
//! device token, a host device's realtime socket, and the federation pause file.

use std::path::PathBuf;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

use super::Core;

/// A host device's live realtime socket. While it is open the device is reachable on its
/// core. Directives addressed to the device arrive on `commands`.
pub struct HostSocket {
    pub commands: mpsc::UnboundedReceiver<Value>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for HostSocket {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl HostSocket {
    /// The next directive for `session`, or `None` after `wait`.
    pub async fn command_for(&mut self, session: &str, wait: Duration) -> Option<Value> {
        let deadline = tokio::time::Instant::now() + wait;
        loop {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            match tokio::time::timeout(left, self.commands.recv()).await {
                Ok(Some(command)) if command["sessionId"] == session => return Some(command),
                Ok(Some(_)) => continue,
                _ => return None,
            }
        }
    }
}

impl Core {
    /// Make this core's next start honour a pause file in its state directory.
    pub fn pausable(&mut self) {
        let file = self.pause_path();
        self.set_env("PYXIS_FEDERATION_PAUSE_FILE", file.to_str().unwrap());
    }

    fn pause_path(&self) -> PathBuf {
        self.state_dir().join("pause")
    }

    /// Cut this running core off from every peer, without stopping it. Returns once no sync
    /// round or media transfer is in flight: from then on the core exchanges nothing until
    /// it heals, however slow the machine (a round checks the pause after it registers).
    pub async fn pause(&self) {
        std::fs::write(self.pause_path(), b"").unwrap();
        if self.running() {
            super::eventually("the paused core finishes its rounds in flight", || async {
                self.ok(json!({ "op": "status" })).await["liveRounds"] == 0
            })
            .await;
        }
    }

    pub fn heal(&self) {
        let _ = std::fs::remove_file(self.pause_path());
    }

    pub async fn session_rpc(&self, account: &str, tag: &str, payload: Value) -> Value {
        let response = self
            .rpc(
                json!({ "_tag": tag, "payload": payload }),
                Some(&self.device(account)),
            )
            .await;
        response["outcome"].clone()
    }

    pub async fn create_session(&self, account: &str, name: &str) -> String {
        let created = self
            .session_rpc(account, "session.create", json!({ "name": name }))
            .await;
        assert_eq!(created["status"], "ready", "{created}");
        created["value"]["id"].as_str().unwrap().to_string()
    }

    /// Run a host command on a session this core's device hosts.
    pub async fn host(&self, account: &str, session: &str, command: Value) -> Value {
        self.session_rpc(
            account,
            "session.command.run",
            json!({ "sessionId": session, "command": command }),
        )
        .await
    }

    /// Queue tracks and play them.
    pub async fn play(&self, account: &str, session: &str, tracks: &[&str]) {
        let added = self
            .host(
                account,
                session,
                json!({ "_tag": "queue.add", "payload": { "trackIds": tracks } }),
            )
            .await;
        assert_eq!(added["status"], "applied", "{added}");
        let played = self
            .host(
                account,
                session,
                json!({ "_tag": "transport.play", "payload": {} }),
            )
            .await;
        assert_eq!(played["status"], "applied", "{played}");
    }

    /// Every session this core lists, peer views included.
    pub async fn sessions(&self, account: &str) -> Vec<Value> {
        let listed = self
            .session_rpc(
                account,
                "session.list",
                json!({ "includeUnreachable": true }),
            )
            .await;
        listed["value"].as_array().cloned().unwrap_or_default()
    }

    /// The queue this core lists for a session, or `None` when it lists no such session.
    pub async fn queue_of(&self, account: &str, session: &str) -> Option<Vec<String>> {
        self.sessions(account)
            .await
            .iter()
            .find(|s| s["id"] == session)
            .map(|s| {
                s["queue"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|t| t.as_str().unwrap().to_string())
                    .collect()
            })
    }

    /// `session.handoff`; returns the outcome status.
    pub async fn handoff(&self, account: &str, source: &str, target: &str) -> String {
        let outcome = self
            .session_rpc(
                account,
                "session.handoff",
                json!({ "sessionId": source, "targetSessionId": target }),
            )
            .await;
        outcome["status"].as_str().unwrap().to_string()
    }

    /// `session.handoff.cancel`; returns the outcome status.
    pub async fn cancel_handoff(&self, account: &str, source: &str, target: &str) -> String {
        let outcome = self
            .session_rpc(
                account,
                "session.handoff.cancel",
                json!({ "sessionId": source, "targetSessionId": target }),
            )
            .await;
        outcome["status"].as_str().unwrap().to_string()
    }

    /// `session.continue`; returns the new session id.
    pub async fn continue_from(&self, account: &str, view: &str) -> String {
        let outcome = self
            .session_rpc(account, "session.continue", json!({ "sessionId": view }))
            .await;
        assert_eq!(outcome["status"], "ready", "{outcome}");
        outcome["value"]["id"].as_str().unwrap().to_string()
    }

    /// How this core sees the host of the view `session`: `reachable`, `unreachable`,
    /// `removed`, or `None` when it holds no such view.
    pub async fn peer_host(&self, account: &str, session: &str) -> Option<String> {
        let listed = self
            .session_rpc(account, "session.peers.list", json!({}))
            .await;
        listed["value"]
            .as_array()?
            .iter()
            .find(|p| p["session"]["id"] == session)
            .map(|p| p["host"].as_str().unwrap().to_string())
    }

    /// Ids of the queues this core holds after cancelled handoffs.
    pub async fn stranded(&self, account: &str) -> Vec<String> {
        let listed = self
            .session_rpc(account, "session.stranded.list", json!({}))
            .await;
        listed["value"]
            .as_array()
            .map(|queues| {
                queues
                    .iter()
                    .map(|q| q["id"].as_str().unwrap().to_string())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// `session.stranded.continue`; returns the whole outcome.
    pub async fn continue_stranded(&self, account: &str, id: &str, continue_id: &str) -> Value {
        self.session_rpc(
            account,
            "session.stranded.continue",
            json!({ "strandedId": id, "continueId": continue_id }),
        )
        .await
    }

    /// Records this core holds for the federated account bound to `account`.
    pub async fn records(&self, account: &str) -> u64 {
        let status = self.ok(json!({ "op": "status" })).await;
        status["bindings"]
            .as_array()
            .unwrap()
            .iter()
            .find(|b| b["localAccount"] == account)
            .and_then(|b| b["records"].as_u64())
            .unwrap_or_default()
    }

    /// Open a host device socket for the account's device.
    pub async fn host_socket(&self, account: &str) -> HostSocket {
        let url = format!("ws://127.0.0.1:{}/realtime", self.http);
        let (mut socket, _) = tokio_tungstenite::connect_async(url).await.unwrap();
        let hello = json!({
            "_tag": "realtime.hello",
            "payload": {
                "bearerToken": self.device(account),
                "topics": ["sessions"],
                "contractId": pyxis::rpc::contract::CONTRACT_ID,
            }
        });
        socket.send(Message::Text(hello.to_string())).await.unwrap();
        let welcome = socket.next().await.unwrap().unwrap();
        assert!(
            welcome.to_string().contains("realtime.welcome"),
            "{welcome}"
        );
        let (sender, commands) = mpsc::unbounded_channel();
        let task = tokio::spawn(async move {
            while let Some(Ok(message)) = socket.next().await {
                let Message::Text(text) = message else {
                    continue;
                };
                let Ok(frame) = serde_json::from_str::<Value>(&text) else {
                    continue;
                };
                if frame["_tag"] == "realtime.command" {
                    let _ = sender.send(frame["payload"].clone());
                }
            }
        });
        HostSocket { commands, task }
    }
}
