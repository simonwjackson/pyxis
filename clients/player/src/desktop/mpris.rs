use super::{Event, Snapshot};
use crate::{core::Client, playback::Control};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
use tokio::sync::mpsc::{UnboundedReceiver, WeakUnboundedSender};
use zbus::{
    interface,
    object_server::SignalEmitter,
    zvariant::{ObjectPath, Value},
};
const PATH: &str = "/org/mpris/MediaPlayer2";
struct Root;
#[interface(name = "org.mpris.MediaPlayer2")]
impl Root {
    fn raise(&self) {}
    fn quit(&self) {}
    #[zbus(property)]
    fn can_quit(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn can_raise(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn has_track_list(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn identity(&self) -> &str {
        "Pyxis"
    }
    #[zbus(property)]
    fn desktop_entry(&self) -> &str {
        "io.github.simonwjackson.Pyxis"
    }
    #[zbus(property, name = "SupportedUriSchemes")]
    fn supported_uri_schemes(&self) -> Vec<String> {
        vec![]
    }
    #[zbus(property)]
    fn supported_mime_types(&self) -> Vec<String> {
        vec![]
    }
}
#[derive(Clone)]
struct Player {
    state: Arc<Mutex<Snapshot>>,
    controls: WeakUnboundedSender<Control>,
}
impl Player {
    fn send(&self, c: Control) {
        if let Some(tx) = self.controls.upgrade() {
            let _ = tx.send(c);
        }
    }
    fn seek_to(&self, us: i64) {
        let len = self.state.lock().unwrap().length;
        if len > 0 && (0..=len).contains(&us) {
            self.send(Control::Seek(us as f32 / len as f32));
        }
    }
}
#[interface(name = "org.mpris.MediaPlayer2.Player")]
impl Player {
    fn play(&self) {
        self.send(Control::Playing(true));
    }
    fn pause(&self) {
        self.send(Control::Playing(false));
    }
    fn play_pause(&self) {
        if self.can_play() {
            self.send(Control::Toggle);
        }
    }
    fn stop(&self) {
        if self.can_play() {
            self.send(Control::Stop);
        }
    }
    fn next(&self) {
        if self.can_go_next() {
            self.send(Control::Next);
        }
    }
    fn previous(&self) {
        if self.can_go_previous() {
            self.send(Control::Previous);
        }
    }
    fn seek(&self, offset: i64) {
        let target = self.position().saturating_add(offset).max(0);
        if target > self.state.lock().unwrap().length {
            self.next();
        } else {
            self.seek_to(target);
        }
    }
    fn set_position(&self, track_id: ObjectPath<'_>, position: i64) {
        if track_id.as_str() == self.state.lock().unwrap().path {
            self.seek_to(position);
        }
    }
    #[zbus(signal)]
    async fn seeked(emitter: &SignalEmitter<'_>, position: i64) -> zbus::Result<()>;
    #[zbus(property)]
    fn playback_status(&self) -> String {
        self.state.lock().unwrap().status().into()
    }
    #[zbus(property(emits_changed_signal = "false"))]
    fn position(&self) -> i64 {
        self.state.lock().unwrap().position
    }
    #[zbus(property)]
    fn volume(&self) -> f64 {
        f64::from(self.state.lock().unwrap().volume) / 100.
    }
    #[zbus(property)]
    fn set_volume(&mut self, value: f64) {
        if value.is_finite() {
            self.send(Control::Volume((value.clamp(0., 1.) * 100.).round() as u8));
        }
    }
    #[zbus(property)]
    fn can_control(&self) -> bool {
        true
    }
    #[zbus(property)]
    fn can_go_next(&self) -> bool {
        self.state.lock().unwrap().next
    }
    #[zbus(property)]
    fn can_go_previous(&self) -> bool {
        self.state.lock().unwrap().queued
    }
    #[zbus(property)]
    fn can_play(&self) -> bool {
        self.state.lock().unwrap().queued
    }
    #[zbus(property)]
    fn can_pause(&self) -> bool {
        self.can_play()
    }
    #[zbus(property)]
    fn can_seek(&self) -> bool {
        self.state.lock().unwrap().length > 0
    }
    #[zbus(property)]
    fn rate(&self) -> f64 {
        1.
    }
    #[zbus(property)]
    fn minimum_rate(&self) -> f64 {
        1.
    }
    #[zbus(property)]
    fn maximum_rate(&self) -> f64 {
        1.
    }
    #[zbus(property)]
    fn metadata(&self) -> HashMap<String, Value<'static>> {
        let s = self.state.lock().unwrap();
        let mut m = HashMap::new();
        if let Ok(path) = ObjectPath::try_from(s.path.clone()) {
            m.insert("mpris:trackid".into(), Value::from(path));
            m.insert("mpris:length".into(), Value::from(s.length));
            m.insert("xesam:title".into(), Value::from(s.title.clone()));
            m.insert("xesam:artist".into(), Value::from(vec![s.artist.clone()]));
            m.insert("xesam:album".into(), Value::from(s.album.clone()));
            if let Some(uri) = &s.uri {
                m.insert("mpris:artUrl".into(), Value::from(uri.clone()));
            }
        }
        m
    }
}
impl Player {
    async fn publish(&self, e: &SignalEmitter<'_>, mut s: Snapshot) -> zbus::Result<bool> {
        let old = {
            let mut state = self.state.lock().unwrap();
            if state.art == s.art {
                s.uri = state.uri.clone();
            }
            if state.path == s.path && state.playing && s.playing && state.local && s.local {
                s.position = state.position;
            }
            std::mem::replace(&mut *state, s.clone())
        };
        if old.status() != s.status() {
            self.playback_status_changed(e).await?;
        }
        if old.volume != s.volume {
            self.volume_changed(e).await?;
        }
        if old.queued != s.queued {
            self.can_play_changed(e).await?;
            self.can_pause_changed(e).await?;
            self.can_go_previous_changed(e).await?;
        }
        if old.next != s.next {
            self.can_go_next_changed(e).await?;
        }
        if old.length != s.length {
            self.can_seek_changed(e).await?;
        }
        if old.path != s.path || old.length != s.length || old.art != s.art {
            self.metadata_changed(e).await?;
        }
        Ok(old.art != s.art)
    }
}
pub(super) async fn run(
    client: Client,
    controls: WeakUnboundedSender<Control>,
    mut rx: UnboundedReceiver<Event>,
) -> zbus::Result<()> {
    let p = Player {
        controls,
        state: Default::default(),
    };
    let conn = zbus::connection::Builder::session()?
        .name("org.mpris.MediaPlayer2.pyxis")?
        .serve_at(PATH, Root)?
        .serve_at(PATH, p.clone())?
        .build()
        .await?;
    let iface = conn.object_server().interface::<_, Player>(PATH).await?;
    let e = iface.signal_emitter();
    let mut covers = tokio::task::JoinSet::new();
    tracing::info!("MPRIS ready");
    loop {
        tokio::select! {
            event=rx.recv()=>match event{
                None=>return Ok(()),
                Some(Event::Position(pos))=>p.state.lock().unwrap().position=pos,
                Some(Event::Seeked(pos))=>{p.state.lock().unwrap().position=pos;Player::seeked(e,pos).await?;}
                Some(Event::State(s))=>{
                    let art=s.art.clone();
                    if p.publish(e,s).await? {
                        covers.abort_all();
                        if let Some(key)=art{let rpc=client.clone();covers.spawn(async move{let uri=rpc.art_uri(&key).await;(key,uri)});}
                    }
                }
            },
            Some(result)=covers.join_next(),if !covers.is_empty()=>{
                if let Ok((key,Some(uri)))=result {
                    {let mut state=p.state.lock().unwrap();if state.art.as_ref()!=Some(&key){continue;}state.uri=Some(uri);}
                    p.metadata_changed(e).await?;
                }
            }
        }
    }
}
