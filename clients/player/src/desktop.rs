#[cfg(test)]
mod app_id_tests;
mod inhibit;
pub mod insets;
mod mpris;

/// The desktop id the player is installed under (Flatpak app-id, desktop file, AppStream id).
/// The window's Wayland app_id must equal it: shells such as Denial match a launched desktop
/// entry to its window by this id, and wait for their launch timeout when nothing matches.
pub const APP_ID: &str = "io.github.simonwjackson.Pyxis";
use crate::{
    catalog::Catalog,
    core::{
        session::{Session, Transport},
        wire::Album,
        Client,
    },
    playback::{find, Control, Update},
};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use tokio::sync::mpsc;
#[derive(Default, Clone)]
struct Snapshot {
    path: String,
    title: String,
    artist: String,
    album: String,
    art: Option<String>,
    uri: Option<String>,
    position: i64,
    length: i64,
    volume: u8,
    playing: bool,
    queued: bool,
    next: bool,
    local: bool,
}
impl Snapshot {
    fn status(&self) -> &'static str {
        if !self.queued {
            "Stopped"
        } else if self.playing {
            "Playing"
        } else {
            "Paused"
        }
    }
    fn new(s: &Session, albums: &[Album], local: bool) -> Self {
        let mut state = Self {
            local,
            queued: !s.queue.is_empty(),
            playing: s.transport == Transport::Playing,
            position: i64::from(s.position_ms) * 1000,
            volume: s.volume,
            next: s.cursor.is_some_and(|i| i + 1 < s.queue.len()),
            length: i64::from(s.duration_ms.unwrap_or_default()) * 1000,
            ..Default::default()
        };
        if let Some(id) = s.current() {
            let key = |v: &str| {
                v.chars()
                    .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
                    .collect::<String>()
            };
            state.path = format!(
                "/org/mpris/MediaPlayer2/track/{}/{}/{}",
                key(&s.id),
                s.cursor.unwrap_or_default(),
                key(id)
            );
            if let Some((album, track)) = find(albums, id) {
                state.title = track.title.clone();
                state.artist = track.artist.clone();
                state.album = album.title.clone();
                state.art = album.artwork_url.clone();
                if state.length == 0 {
                    state.length = i64::from(track.duration_ms.unwrap_or_default()) * 1000;
                }
            }
        }
        state
    }
}
enum Event {
    State(Snapshot),
    Position(i64),
    Seeked(i64),
}
pub struct Media {
    catalog: Catalog,
    local: AtomicBool,
    tx: mpsc::UnboundedSender<Event>,
    inhibit: tokio::sync::watch::Sender<inhibit::Intent>,
}
impl Media {
    pub fn attach(
        client: Client,
        catalog: Catalog,
        controls: mpsc::WeakUnboundedSender<Control>,
    ) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            if let Err(err) = mpris::run(client, controls, rx).await {
                tracing::warn!(%err,"MPRIS unavailable");
            }
        });
        Self {
            catalog,
            local: AtomicBool::new(true),
            inhibit: inhibit::start(),
            tx,
        }
    }
    fn set_intent(&self, next: inhibit::Intent) {
        self.inhibit.send_if_modified(|value| {
            if *value == next {
                return false;
            }
            *value = next;
            true
        });
    }
    pub fn update(&self, update: &Update) {
        let event = match update {
            Update::Sessions(_, id) => {
                self.local.store(id.is_empty(), Relaxed);
                if !id.is_empty() {
                    self.set_intent(inhibit::Intent::Remote);
                }
                return;
            }
            Update::Session(s) => {
                self.set_intent(inhibit::decide(
                    self.local.load(Relaxed),
                    s.transport,
                    !s.queue.is_empty(),
                    s.current().is_none(),
                ));
                Event::State(Snapshot::new(
                    s,
                    &self.catalog.all(),
                    self.local.load(Relaxed),
                ))
            }
            Update::Position(ms) => Event::Position(i64::from(*ms) * 1000),
            Update::Seeked(ms) => Event::Seeked(i64::from(*ms) * 1000),
            _ => return,
        };
        let _ = self.tx.send(event);
    }
}
