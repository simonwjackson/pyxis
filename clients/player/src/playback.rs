mod console;
mod own;
mod remote;
use crate::{
    audio::{Audio, Device, Status},
    catalog::Catalog,
    core::{
        session::{Command::*, Event, Session, Transport},
        wire::{Album, Track},
        Client, Error,
    },
};
use std::time::Duration;
use tokio::sync::mpsc::UnboundedReceiver;
use ulid::Ulid;

const HEARTBEAT_MS: u32 = 20_000;

pub enum Control {
    Select(String),
    PlayOnSpeaker(String),
    Handoff(String, String),
    Volume(u8),
    Album(String, usize),
    Toggle,
    Playing(bool),
    Stop,
    Seek(f32),
    Next,
    Previous,
    Jump(usize),
    Move(usize, usize),
}
pub enum Update {
    Sessions(Vec<Session>, String),
    Message(bool, String),
    Session(Session),
    Position(u32),
    Seeked(u32),
    Problem(String),
}

pub fn find<'a>(albums: &'a [Album], id: &str) -> Option<(&'a Album, &'a Track)> {
    albums
        .iter()
        .find_map(|a| a.tracks.iter().find(|t| t.id == id).map(|t| (a, t)))
}
fn target(cursor: usize, len: usize, offset: usize) -> Option<usize> {
    cursor
        .checked_add(1)?
        .checked_add(offset)
        .filter(|i| *i < len)
}
fn seek_position(fraction: f32, duration: u32) -> u32 {
    ((fraction.clamp(0., 1.) * duration as f32).round() as u32).min(duration.saturating_sub(1))
}
fn previous(cursor: usize, position: u32) -> usize {
    if position > 3000 {
        cursor
    } else {
        cursor.saturating_sub(1)
    }
}

struct Host<F> {
    client: Client,
    catalog: Catalog,
    session: Session,
    others: std::collections::BTreeMap<String, Session>,
    /// Sessions other cores host, by id: the host core's node id and how the core in use
    /// sees it (PD15).
    views: std::collections::BTreeMap<String, (String, crate::core::session::PeerHost)>,
    selected: String,
    sends: tokio::task::JoinSet<remote::Completion>,
    pending_seek: Option<(String, u64, u32)>,
    audio: Option<Audio>,
    stream: Option<(String, crate::core::Stream)>,
    device: Option<Device>,
    played: u32,
    last_report: u32,
    notify: F,
    failed: usize,
}
impl<F: Fn(Update)> Host<F> {
    fn new(client: Client, catalog: Catalog, notify: F) -> Self {
        Self {
            client,
            catalog,
            session: Session::default(),
            others: Default::default(),
            views: Default::default(),
            selected: String::new(),
            sends: Default::default(),
            pending_seek: None,
            audio: None,
            stream: None,
            device: None,
            played: 0,
            last_report: 0,
            notify,
            failed: 0,
        }
    }
    async fn ensure_output(&mut self) -> bool {
        if self.device.as_ref().is_some_and(|d| !d.failed()) {
            return true;
        }
        self.device = Device::open().await.ok();
        if self.device.is_some() {
            return true;
        }
        self.output_problem().await;
        false
    }
    async fn output_problem(&mut self) {
        self.audio = None;
        self.device = None;
        (self.notify)(Update::Problem(
            "Cannot open audio output. Check the sound device and try again.".into(),
        ));
        if self.session.transport == Transport::Playing {
            let _ = self.session.run(&self.client, Pause {}).await;
        }
        (self.notify)(Update::Session(self.session.clone()));
    }
    fn start(&mut self) {
        self.last_report = self.session.position_ms;
        self.audio = None;
        if !self.selected.is_empty() {
            return;
        }
        if self.session.transport == Transport::Playing {
            if let Some(id) = self.session.current() {
                let Some(device) = self.device.as_mut() else {
                    return;
                };
                if !self.stream.as_ref().is_some_and(|(key, _)| key == id) {
                    self.stream = Some((id.to_owned(), self.client.stream(id)));
                }
                self.audio = Audio::start(
                    device,
                    self.stream.as_ref().unwrap().1.clone(),
                    self.session.position_ms,
                    f32::from(self.session.volume) / 100.,
                    false,
                )
                .ok();
                if self.audio.is_none() {
                    device.mark_failed();
                }
            }
        }
        (self.notify)(Update::Session(self.session.clone()));
    }
    fn close(&mut self, completed: bool) {
        self.stream = None;
        let elapsed = self.audio.take().map_or(0, |a| a.elapsed());
        let played_ms = std::mem::take(&mut self.played).saturating_add(elapsed);
        let Some(id) = self.session.current() else {
            return;
        };
        if played_ms == 0 {
            return;
        }
        let albums = self.catalog.all();
        let Some((album, _)) = find(&albums, id) else {
            return;
        };
        let event = Event {
            id: Ulid::new().to_string(),
            device_id: self.session.host_device_id.clone(),
            album_id: Catalog::in_library(&album.id).then(|| album.id.clone()),
            track_id: id.into(),
            listened_at: chrono::Utc::now().to_rfc3339(),
            played_ms,
            completed,
            context: "album",
        };
        let rpc = self.client.clone();
        tokio::spawn(async move {
            for delay in [0, 1, 3] {
                tokio::time::sleep(Duration::from_secs(delay)).await;
                if !matches!(
                    rpc.listen(&event).await,
                    Err(Error::Unreachable | Error::Timeout)
                ) {
                    break;
                }
            }
        });
    }
    fn duration(&self) -> Option<u32> {
        self.session.duration_ms.or_else(|| {
            find(&self.catalog.all(), self.session.current()?)?
                .1
                .duration_ms
        })
    }
    fn position(&self) -> u32 {
        self.audio
            .as_ref()
            .map_or(self.session.position_ms, Audio::position)
            .min(self.duration().unwrap_or(u32::MAX))
    }
    async fn report(&mut self) -> Result<(), Error> {
        self.last_report = self.position();
        tracing::debug!(position = self.position(), "report playback position");
        self.session
            .run(
                &self.client,
                Report {
                    position_ms: self.position(),
                    duration_ms: self.duration(),
                },
            )
            .await
    }
    async fn jump(&mut self, index: usize) -> Result<(), Error> {
        self.close(false);
        self.session.run(&self.client, Jump { index }).await?;
        self.session.run(&self.client, Play {}).await?;
        self.start();
        Ok(())
    }
    async fn control(&mut self, action: Control) -> Result<(), Error> {
        if !matches!(action, Control::Volume(_) | Control::Stop) && !self.ensure_output().await {
            return Ok(());
        }
        let cursor = self.session.cursor.unwrap_or_default();
        let len = self.session.queue.len();
        self.failed = 0;
        match action {
            Control::Volume(volume) => {
                self.session.run(&self.client, Volume { volume }).await?;
                if let Some(a) = &self.audio {
                    a.volume(f32::from(volume) / 100.);
                }
                (self.notify)(Update::Session(self.session.clone()));
            }
            Control::Select(_) | Control::PlayOnSpeaker(_) | Control::Handoff(..) => unreachable!(),
            Control::Album(id, index) => {
                let albums = self.catalog.all();
                let album = albums.iter().find(|a| a.id == id).ok_or(Error::Rejected)?;
                if index >= album.tracks.len() {
                    return Err(Error::Rejected);
                }
                let track_ids = album.tracks.iter().map(|t| t.id.clone()).collect();
                self.close(false);
                for command in remote::replace(len, track_ids, index) {
                    self.session.run(&self.client, command).await?;
                }
                self.start();
            }
            Control::Next | Control::Jump(_) => {
                let off = if let Control::Jump(i) = action { i } else { 0 };
                if let Some(index) = target(cursor, len, off) {
                    self.jump(index).await?;
                } else if self.session.transport == Transport::Playing {
                    self.advance(false).await?;
                }
            }
            Control::Previous => self.jump(previous(cursor, self.position())).await?,
            Control::Stop => {
                self.close(false);
                self.device = None;
                self.session
                    .run(
                        &self.client,
                        Stop {
                            sleep_timer_id: None,
                        },
                    )
                    .await?;
                self.start();
            }
            Control::Playing(_) => unreachable!(),
            Control::Toggle => {
                if self.session.transport == Transport::Playing {
                    if let Some(audio) = &self.audio {
                        audio.pause(true);
                    }
                    self.report().await?;
                    self.session.run(&self.client, Pause {}).await?;
                } else {
                    self.session.run(&self.client, Play {}).await?;
                    if let Some(audio) = &self.audio {
                        audio.pause(false);
                    } else {
                        self.start();
                    }
                }
                (self.notify)(Update::Session(self.session.clone()));
            }
            Control::Seek(fraction) => {
                let duration = self.duration().filter(|d| *d > 0).ok_or(Error::Rejected)?;
                let position_ms = seek_position(fraction, duration);
                self.session.run(&self.client, Seek { position_ms }).await?;
                (self.notify)(Update::Seeked(position_ms));
                if let Some(audio) = self.audio.take() {
                    self.played = self.played.saturating_add(audio.elapsed());
                }
                self.start();
            }
            Control::Move(from, to) => {
                let (Some(from), Some(to)) = (target(cursor, len, from), target(cursor, len, to))
                else {
                    return Ok(());
                };
                let id = self.session.queue[from].clone();
                self.session
                    .run(&self.client, Remove { index: from })
                    .await?;
                self.session
                    .run(
                        &self.client,
                        Add {
                            track_ids: vec![id],
                            index: Some(to),
                        },
                    )
                    .await?;
                (self.notify)(Update::Session(self.session.clone()));
            }
        }
        Ok(())
    }
    async fn directed(&mut self, d: crate::core::realtime::Directive) -> Result<(), Error> {
        if self.session.id != d.session_id
            || d.expected_revision
                .is_some_and(|r| r != self.session.revision)
        {
            return Ok(());
        }
        if matches!(d.command, Play {})
            && (!self.selected.is_empty() || !self.ensure_output().await)
        {
            return Ok(());
        }
        let previous = self.session.clone();
        let seeking = matches!(d.command, Seek { .. });
        let pausing = matches!(d.command, Pause {}) && self.audio.is_some();
        if matches!(d.command, Pause {} | Stop { .. }) {
            if let Some(a) = &self.audio {
                a.pause(true);
            }
        }
        // Publish the final clock first. A console may seek immediately on Pause,
        // and a later report would invalidate the seek revision.
        if pausing {
            self.report().await?;
        }
        self.session
            .apply(&self.client, d.command, d.directive_id)
            .await?;
        if !self.selected.is_empty() {
            return Ok(());
        }
        if seeking {
            (self.notify)(Update::Seeked(self.session.position_ms));
        }
        if previous.cursor != self.session.cursor
            || previous.current() != self.session.current()
            || (!pausing && previous.position_ms != self.session.position_ms)
        {
            self.start();
        } else if let Some(a) = &self.audio {
            a.volume(f32::from(self.session.volume) / 100.);
            a.pause(self.session.transport != Transport::Playing);
            (self.notify)(Update::Session(self.session.clone()));
        } else {
            self.start();
        }
        Ok(())
    }
    async fn advance(&mut self, complete: bool) -> Result<(), Error> {
        self.close(complete);
        self.session.run(&self.client, End {}).await?;
        self.start();
        Ok(())
    }
    async fn tick(&mut self) -> Result<(), Error> {
        if self.device.as_ref().is_some_and(Device::failed) {
            self.output_problem().await;
            return Ok(());
        }
        let Some(audio) = self.audio.as_ref() else {
            return Ok(());
        };
        if self.session.transport != Transport::Playing {
            return Ok(());
        }
        match audio.status() {
            Status::Running => {
                let pos = self.position();
                (self.notify)(Update::Position(pos));
                if pos.saturating_sub(self.last_report) >= HEARTBEAT_MS
                    && self.report().await.is_err()
                {
                    tracing::warn!("position heartbeat failed");
                }
            }
            Status::Finished => {
                self.failed = 0;
                self.advance(true).await?;
            }
            Status::Failed => {
                tracing::error!(cursor=?self.session.cursor,"audio stream failed");
                self.failed += 1;
                let albums = self.catalog.all();
                let title = self
                    .session
                    .current()
                    .and_then(|id| find(&albums, id))
                    .map(|(_, t)| t.title.as_str())
                    .unwrap_or("this track");
                (self.notify)(Update::Problem(format!("Could not play {title}.")));
                if self.failed >= self.session.queue.len() {
                    self.close(false);
                    self.session.run(&self.client, Pause {}).await?;
                    self.start();
                } else if let Some(index) = target(
                    self.session.cursor.unwrap_or_default(),
                    self.session.queue.len(),
                    0,
                ) {
                    self.jump(index).await?;
                } else {
                    self.advance(false).await?;
                }
            }
        }
        Ok(())
    }
}

pub async fn run(
    client: Client,
    catalog: Catalog,
    mut input: UnboundedReceiver<Control>,
    notify: impl Fn(Update),
) -> Result<(), Error> {
    let (commands, mut directives) = tokio::sync::mpsc::channel(32);
    let rpc = client.clone();
    let mut socket = tokio::task::JoinSet::new();
    socket.spawn(async move {
        rpc.realtime(commands).await;
    });
    let mut seen = std::collections::VecDeque::new();
    let mut host = Host::new(client, catalog, notify);
    host.refresh(console::Refresh::Launch).await?;
    let mut tick = tokio::time::interval(Duration::from_millis(125));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        let result = tokio::select! {
            Some(done)=host.sends.join_next(), if !host.sends.is_empty()=>{
                host.finish_send(done.unwrap_or(Err(Error::Defect))).await;
                continue;
            },
            action=input.recv()=>match action{Some(a)=>host.route(a).await,None=>break},
            Some(event)=directives.recv()=>{
                let d=match event {
                    crate::core::realtime::Notice::Command(d)=>d,
                    other=>{if host.notice(other).await.is_err(){host.message(false,"Could not refresh sessions.");} continue;}
                };
                if seen.contains(&d.directive_id){continue;}
                let id=d.directive_id.clone();
                let result=host.directed(d).await;
                if result.is_ok(){if seen.len()==256{seen.pop_front();}seen.push_back(id);}
                result
            },
            _=tick.tick()=>host.tick().await,
        };
        if result.is_err() {
            (host.notify)(Update::Problem(
                "Could not update this device’s session.".into(),
            ));
            // The session may now be a view on another core: refresh picks or continues
            // this device's own session on the core in use (PD15).
            // While no core answers, the loop keeps the queue and tries again.
            let before = host.session.id.clone();
            match host.refresh(console::Refresh::Reconnect).await {
                Ok(()) if host.session.id == before => host.start(),
                Ok(()) => {}
                Err(error) => {
                    tracing::warn!(?error, "no core answers; trying again");
                    tokio::time::sleep(Duration::from_secs(2)).await;
                }
            }
        }
    }
    host.close(false);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn seek_roundtrip_preserves_milliseconds() {
        assert_eq!(seek_position(1585000. / 12000000., 12000), 1585);
    }
    #[test]
    fn queue_offsets_are_relative_to_the_current_occurrence() {
        assert_eq!(target(0, 3, 1), Some(2));
        assert_eq!(target(1, 3, 0), Some(2));
        assert_eq!(target(2, 3, 0), None);
        assert_eq!(target(0, 0, 0), None);
        assert_eq!(previous(2, 3001), 2);
        assert_eq!(previous(2, 3000), 1);
        assert_eq!(previous(0, 0), 0);
    }
}
