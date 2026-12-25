use super::{
    client::CONTRACT,
    session::{Command, Session},
    Client,
};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use tokio::{
    sync::mpsc,
    time::{sleep, timeout, Duration},
};
use tokio_tungstenite::{connect_async, tungstenite::Message};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Directive {
    pub session_id: String,
    pub directive_id: String,
    pub expected_revision: Option<u64>,
    pub command: Command,
}
#[derive(Deserialize)]
#[serde(tag = "_tag", content = "payload")]
pub enum Change {
    #[serde(rename = "session.state")]
    State(Box<Session>),
    #[serde(rename = "session.retired")]
    Retired { id: String },
}
pub enum Notice {
    Connected,
    Disconnected,
    Change(Change),
    Command(Directive),
}
#[derive(Deserialize)]
#[serde(tag = "_tag", content = "payload")]
enum Frame {
    #[serde(rename = "realtime.event")]
    Event { state: Change },
    #[serde(rename = "realtime.welcome")]
    Welcome {
        #[serde(rename = "contractId")]
        contract_id: String,
    },
    #[serde(rename = "realtime.command")]
    Command(Directive),
    #[serde(rename = "realtime.failure")]
    Failure { code: String, retryable: bool },
}

impl Client {
    pub async fn realtime(&self, commands: mpsc::Sender<Notice>) {
        let mut delay = 1;
        loop {
            // Back to this host's core when it answers again, before a new socket (PD16).
            self.fail_back().await;
            // The core in use now: after a switch the socket follows it.
            let core = self.cores.url();
            let mut moved = self.cores.subscribe();
            moved.mark_unchanged();
            let mut url = self.base();
            let protocol = if url.scheme() == "https" { "wss" } else { "ws" };
            if url.set_scheme(protocol).is_err() {
                return;
            }
            url.set_path("/realtime");
            let connected = timeout(Duration::from_secs(12), connect_async(url.as_str())).await;
            if !matches!(connected, Ok(Ok(_))) {
                // Nothing to say on this core: find one that answers, so the screen and
                // the next request switch even while nobody taps.
                if self
                    .fail_over(&core, true)
                    .await
                    .is_some_and(|next| next != core)
                {
                    delay = 1;
                }
            }
            if let Ok(Ok((mut socket, _))) = connected {
                let hello = serde_json::json!({"_tag":"realtime.hello","payload":{"contractId":CONTRACT,"bearerToken":self.token,"topics":["sessions"],"sessionRetirements":true}});
                if socket
                    .send(Message::Text(hello.to_string().into()))
                    .await
                    .is_ok()
                {
                    let mut welcomed = false;
                    loop {
                        let frame = tokio::select! {
                            frame = timeout(Duration::from_secs(90), socket.next()) => frame,
                            // A switch of core, by any request: this socket is on the old
                            // one, so it closes and the next one opens on the core in use.
                            // `Cores` keeps the sender, so `changed` fails only with it.
                            Ok(()) = moved.changed() => {
                                if moved.borrow_and_update().url == core {
                                    continue;
                                }
                                tracing::info!(from = %core, "realtime follows the switch of core");
                                delay = 1;
                                break;
                            }
                        };
                        let Ok(Some(Ok(frame))) = frame else { break };
                        let Message::Text(text) = frame else { continue };
                        match serde_json::from_str::<Frame>(&text) {
                            Ok(Frame::Welcome { contract_id }) if contract_id == CONTRACT => {
                                if commands.send(Notice::Connected).await.is_err() {
                                    return;
                                }
                                welcomed = true;
                                delay = 1;
                                tracing::info!("realtime device registered");
                            }
                            Ok(Frame::Event { state }) if welcomed => {
                                if commands.send(Notice::Change(state)).await.is_err() {
                                    return;
                                }
                            }
                            Ok(Frame::Command(command)) if welcomed => {
                                if commands.send(Notice::Command(command)).await.is_err() {
                                    return;
                                }
                            }
                            Ok(Frame::Failure { code, retryable }) => {
                                tracing::warn!(%code,retryable,"realtime refused");
                                if !retryable {
                                    return;
                                }
                                break;
                            }
                            _ => tracing::warn!("unsupported realtime frame"),
                        }
                    }
                }
            }
            if commands.send(Notice::Disconnected).await.is_err() {
                return;
            }
            tracing::warn!(delay, "realtime disconnected; reconnecting");
            sleep(Duration::from_secs(delay)).await;
            delay = (delay * 2).min(30);
        }
    }
}

#[cfg(test)]
#[path = "realtime_tests.rs"]
mod tests;
