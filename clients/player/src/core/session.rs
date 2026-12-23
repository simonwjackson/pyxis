use super::{Client, Device, Error};
use serde::{Deserialize, Serialize};
use ulid::Ulid;
#[derive(Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Output {
    pub plugin_id: String,
}

#[derive(Deserialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct Session {
    pub name: String,
    pub volume: u8,
    pub output: Option<Output>,
    pub updated_at: String,
    pub id: String,
    pub host_device_id: String,
    pub revision: u64,
    pub reachable: bool,
    pub queue: Vec<String>,
    pub cursor: Option<usize>,
    pub transport: Transport,
    pub position_ms: u32,
    pub duration_ms: Option<u32>,
    /// For a view of a session another core hosts: that core's node id (PD15).
    #[serde(skip)]
    pub host_core: Option<String>,
    /// Why this session cannot be controlled now; empty when it can.
    #[serde(skip)]
    pub unavailable: String,
}
#[derive(Clone, Copy, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub enum Transport {
    Playing,
    #[default]
    Stopped,
    Paused,
    Ended,
}
#[derive(Serialize, Deserialize)]
#[serde(tag = "_tag", content = "payload", rename_all_fields = "camelCase")]
pub enum Command {
    #[serde(rename = "queue.clear")]
    Clear {},
    #[serde(rename = "queue.add")]
    Add {
        track_ids: Vec<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        index: Option<usize>,
    },
    #[serde(rename = "queue.remove")]
    Remove { index: usize },
    #[serde(rename = "cursor.jump")]
    Jump { index: usize },
    #[serde(rename = "transport.play")]
    Play {},
    #[serde(rename = "transport.pause")]
    Pause {},
    #[serde(rename = "volume.set")]
    Volume { volume: u8 },
    #[serde(rename = "transport.stop")]
    Stop {
        #[serde(skip_serializing_if = "Option::is_none")]
        sleep_timer_id: Option<String>,
    },
    #[serde(rename = "transport.trackEnded")]
    End {},
    #[serde(rename = "position.report")]
    Report {
        position_ms: u32,
        #[serde(skip_serializing_if = "Option::is_none")]
        duration_ms: Option<u32>,
    },
    #[serde(rename = "transport.seek")]
    Seek { position_ms: u32 },
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Run<'a> {
    session_id: &'a str,
    command_id: String,
    command: Command,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Event {
    pub id: String,
    pub device_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub album_id: Option<String>,
    pub track_id: String,
    pub listened_at: String,
    pub played_ms: u32,
    pub completed: bool,
    pub context: &'static str,
}
impl Session {
    pub fn current(&self) -> Option<&str> {
        self.queue.get(self.cursor?).map(String::as_str)
    }
    pub async fn run(&mut self, client: &Client, command: Command) -> Result<(), Error> {
        self.apply(client, command, Ulid::new().to_string()).await
    }
    pub async fn apply(
        &mut self,
        client: &Client,
        command: Command,
        command_id: String,
    ) -> Result<(), Error> {
        let data = Run {
            session_id: &self.id,
            command_id,
            command,
        };
        let mut result = client.call("session.command.run", &data).await;
        if matches!(result, Err(Error::Timeout | Error::Unreachable)) {
            result = client.call("session.command.run", &data).await;
        }
        *self = result?;
        Ok(())
    }
}
impl Client {
    #[cfg(test)]
    pub async fn own_session(&self) -> Result<Option<Session>, Error> {
        let Some(device) = self.device_id.as_ref() else {
            return Ok(None);
        };
        Ok(self
            .sessions()
            .await?
            .into_iter()
            .find(|s| s.host_device_id == *device))
    }
    pub fn local(&self, s: &Session) -> bool {
        self.device_id.as_ref() == Some(&s.host_device_id)
    }
    pub async fn sessions(&self) -> Result<Vec<Session>, Error> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct List {
            include_unreachable: bool,
        }
        let list: Vec<Session> = self
            .call(
                "session.list",
                List {
                    include_unreachable: true,
                },
            )
            .await?;
        Ok(list)
    }
    pub async fn send(&self, id: &str, command: Command) -> Result<(), Error> {
        self.dispatch(Run {
            session_id: id,
            command_id: Ulid::new().to_string(),
            command,
        })
        .await
    }
    pub async fn handoff(
        &self,
        session_id: &str,
        target_session_id: &str,
    ) -> Result<Session, Error> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Move<'a> {
            session_id: &'a str,
            target_session_id: &'a str,
        }
        self.call(
            "session.handoff",
            Move {
                session_id,
                target_session_id,
            },
        )
        .await
    }
    pub async fn host(&mut self) -> Result<Session, Error> {
        #[derive(Serialize)]
        struct Create {
            name: &'static str,
        }
        let session: Session = self
            .call(
                "session.create",
                Create {
                    name: "Pyxis player",
                },
            )
            .await?;
        if self.device_id.is_none() {
            // Slice 1 stored only the bearer. The core returns our device id on session creation.
            Device::local()?.identify(self, session.host_device_id.clone())?;
            self.device_id = Some(session.host_device_id.clone());
        }
        Ok(session)
    }
    pub async fn listen(&self, event: &Event) -> Result<(), Error> {
        #[derive(Serialize)]
        struct Append<'a> {
            events: [&'a Event; 1],
        }
        self.call::<serde::de::IgnoredAny>("listen.events.append", Append { events: [event] })
            .await?;
        Ok(())
    }
}

/// How the core in use sees the core that hosts a view.
#[derive(Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "camelCase")]
pub enum PeerHost {
    Reachable,
    Unreachable,
    Removed,
}

/// A session another core of the account hosts, as the core in use sees it.
#[derive(Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct PeerSession {
    pub session: Session,
    pub host_core: String,
    pub host: PeerHost,
}

impl Client {
    /// Views of sessions other cores host. Empty from a core without federation.
    pub async fn peer_sessions(&self) -> Result<Vec<PeerSession>, Error> {
        self.call("session.peers.list", super::wire::Empty {}).await
    }
    /// A new session hosted here by this device, copied from a view's queue, cursor and
    /// position (`session.continue`, D68).
    pub async fn continue_view(&self, view: &str) -> Result<Session, Error> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Continue<'a> {
            session_id: &'a str,
        }
        self.call("session.continue", Continue { session_id: view })
            .await
    }
}
