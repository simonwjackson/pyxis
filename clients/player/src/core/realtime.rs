use super::{client::CONTRACT, session::Command, Client};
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
enum Frame {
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
    pub async fn realtime(&self, commands: mpsc::Sender<Directive>) {
        let mut url = self.url.clone();
        let protocol = if url.scheme() == "https" { "wss" } else { "ws" };
        if url.set_scheme(protocol).is_err() {
            return;
        }
        url.set_path("/realtime");
        let mut delay = 1;
        loop {
            if let Ok(Ok((mut socket, _))) =
                timeout(Duration::from_secs(12), connect_async(url.as_str())).await
            {
                // Directed commands do not require a topic. RPC owns state and revisions.
                let hello = serde_json::json!({"_tag":"realtime.hello","payload":{"contractId":CONTRACT,"bearerToken":self.token,"topics":[]}});
                if socket
                    .send(Message::Text(hello.to_string().into()))
                    .await
                    .is_ok()
                {
                    let mut welcomed = false;
                    while let Ok(Some(Ok(frame))) =
                        timeout(Duration::from_secs(90), socket.next()).await
                    {
                        let Message::Text(text) = frame else { continue };
                        match serde_json::from_str::<Frame>(&text) {
                            Ok(Frame::Welcome { contract_id }) if contract_id == CONTRACT => {
                                welcomed = true;
                                delay = 1;
                                tracing::info!("realtime device registered");
                            }
                            Ok(Frame::Command(command)) if welcomed => {
                                if commands.send(command).await.is_err() {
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
            tracing::warn!(delay, "realtime disconnected; reconnecting");
            sleep(Duration::from_secs(delay)).await;
            delay = (delay * 2).min(30);
        }
    }
}
