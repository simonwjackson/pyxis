use super::*;
use crate::{
    core::{
        session::{Command, Session, Transport},
        Device,
    },
    playback::{self, Control, Update},
};
use std::sync::Arc;
use tokio::{
    sync::mpsc,
    time::{timeout, Duration},
};

struct Player {
    client: Client,
    id: String,
    actions: mpsc::UnboundedSender<Control>,
    events: mpsc::UnboundedReceiver<Update>,
}
impl Player {
    async fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut client = Device::at(dir.path().to_owned())
            .connect("http://127.0.0.1:4591", None)
            .await
            .unwrap();
        let id = client.host().await.unwrap().id;
        let albums = Arc::new(client.albums().await.unwrap());
        let (actions, rx) = mpsc::unbounded_channel();
        let (tx, events) = mpsc::unbounded_channel();
        tokio::spawn(playback::run(
            client.clone(),
            crate::catalog::Catalog::new(albums),
            rx,
            move |e| {
                let _ = tx.send(e);
            },
        ));
        Self {
            client,
            id,
            actions,
            events,
        }
    }
    fn act(&self, a: Control) {
        self.actions.send(a).unwrap();
    }
    async fn wait(&mut self, step: &str, accept: impl Fn(&Update) -> bool) {
        timeout(Duration::from_secs(8), async {
            while let Some(event) = self.events.recv().await {
                if accept(&event) {
                    eprintln!("confirmed {step}");
                    return;
                }
                match event {
                    Update::Problem(s) => panic!("{step}: {s}"),
                    Update::Message(false, s) if !s.is_empty() => panic!("{step}: {s}"),
                    Update::Position(0) => continue,
                    Update::Position(_) => panic!("{step}: unexpected local audio clock"),
                    _ => {}
                }
            }
            panic!("{step}: player exited");
        })
        .await
        .unwrap_or_else(|_| panic!("{step}: timed out"));
    }
    async fn state(&mut self, step: &str, id: &str, accept: impl Fn(&Session) -> bool) {
        self.wait(
            step,
            |u| matches!(u,Update::Session(s) if s.id==id && accept(s)),
        )
        .await;
    }
}

#[tokio::test]
#[ignore = "explicit dev audio probe on disposable 4591 only"]
async fn remote_probe() {
    if std::env::var("PYXIS_AUDIO_PROBE").as_deref() != Ok("1") {
        return;
    }
    let _ = tracing_subscriber::fmt()
        .with_env_filter("info,pyxis_player=debug")
        .try_init();
    let mut a = Player::start().await;
    let mut b = Player::start().await;
    let local = a.id.clone();
    let remote = b.id.clone();
    let album = a
        .client
        .albums()
        .await
        .unwrap()
        .into_iter()
        .find(|a| a.title == "Test Tones")
        .unwrap();
    a.wait("second host reachable",|u|matches!(u,Update::Sessions(rows,selected) if selected.is_empty() && rows.iter().any(|s|s.id==remote && s.reachable))).await;
    a.act(Control::Select(remote.clone()));
    a.state("selected", &remote, |s| s.reachable).await;
    a.act(Control::Album(album.id, 0));
    a.state("remote play", &remote, |s| {
        s.transport == Transport::Playing
    })
    .await;
    b.wait(
        "remote clock",
        |u| matches!(u,Update::Position(ms) if *ms>0),
    )
    .await;
    a.act(Control::Volume(37));
    a.state("remote volume", &remote, |s| s.volume == 37).await;
    a.act(Control::Toggle);
    a.state("remote pause", &remote, |s| {
        s.transport == Transport::Paused
    })
    .await;
    a.act(Control::Seek(0.5));
    a.state("remote seek", &remote, |s| s.position_ms == 6000)
        .await;
    a.act(Control::Next);
    a.state("remote next", &remote, |s| {
        s.cursor == Some(1) && s.transport == Transport::Playing
    })
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    a.act(Control::Previous);
    a.state("remote previous", &remote, |s| {
        s.cursor == Some(0) && s.transport == Transport::Playing
    })
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(a
        .client
        .own_session()
        .await
        .unwrap()
        .unwrap()
        .queue
        .is_empty());
    a.act(Control::Handoff(remote.clone(), String::new()));
    a.state("moved to this device", &local, |s| {
        s.transport == Transport::Playing && s.queue.len() == 2
    })
    .await;
    a.wait(
        "local clock after handoff",
        |u| matches!(u,Update::Position(ms) if *ms>0),
    )
    .await;
    a.act(Control::Handoff(String::new(), remote.clone()));
    a.state("moved back", &remote, |s| {
        s.transport == Transport::Playing && s.queue.len() == 2
    })
    .await;
    a.act(Control::Toggle);
    a.state("paused again", &remote, |s| {
        s.transport == Transport::Paused
    })
    .await;
    let mut own = a.client.own_session().await.unwrap().unwrap();
    own.run(
        &a.client,
        Command::Add {
            track_ids: vec![album.tracks[0].id.clone()],
            index: None,
        },
    )
    .await
    .unwrap();
    a.act(Control::Handoff(remote.clone(), String::new()));
    a.wait(
        "busy target refusal",
        |u| matches!(u,Update::Message(false,text) if text.contains("already has a queue")),
    )
    .await;
    drop(b);
    a.wait("disconnected session retained",|u|matches!(u,Update::Sessions(rows,_) if rows.iter().any(|s|s.id==remote && !s.reachable))).await;
}

#[test]
fn output_handoff_is_a_visible_refusal_not_a_play_command() {
    let reply: Response<Session> = serde_json::from_str(
        r#"{"_tag":"session.handoff","outcome":{"status":"outputUnsupported"}}"#,
    )
    .unwrap();
    assert!(
        matches!(reply.resolve("session.handoff"),Err(Error::Session(text)) if text.contains("speaker"))
    );
}
