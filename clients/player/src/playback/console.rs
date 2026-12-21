use super::*;
use crate::core::{
    realtime::{Change, Notice},
    session::Command,
};

pub(super) enum Refresh {
    Launch,
    Reconnect,
}

impl<F: Fn(Update)> Host<F> {
    pub(super) fn message(&self, busy: bool, text: &str) {
        (self.notify)(Update::Message(busy, text.into()));
    }
    fn list(&self) {
        (self.notify)(Update::Sessions(
            self.others.values().cloned().collect(),
            self.selected.clone(),
        ));
    }
    fn project(&self) {
        self.list();
        if self.selected.is_empty() {
            (self.notify)(Update::Session(self.session.clone()));
        } else if let Some(s) = self.others.get(&self.selected) {
            (self.notify)(Update::Session(s.clone()));
        } else {
            self.message(
                false,
                "This session no longer exists. Select this device to return.",
            );
            (self.notify)(Update::Session(Session::default()));
        }
    }
    pub(super) async fn refresh(&mut self, reason: Refresh) -> Result<(), Error> {
        let mut own = None;
        let rows = self.client.sessions().await?;
        self.others.clear();
        for s in rows {
            if self.client.local(&s) {
                own = Some(s);
            } else {
                self.others.insert(s.id.clone(), s);
            }
        }
        let mut session = own.unwrap_or_default();
        // A saved Playing snapshot is not a new Play command. Pause before
        // sync_local can open audio or publish the snapshot to MPRIS.
        if matches!(reason, Refresh::Launch) && session.transport == Transport::Playing {
            session.run(&self.client, Pause {}).await?;
            tracing::info!(
                position_ms = session.position_ms,
                "restored playback paused"
            );
        }
        self.sync_local(session).await;
        self.project();
        Ok(())
    }
    async fn sync_local(&mut self, s: Session) {
        let changed = self.session.current() != s.current()
            || self.session.cursor != s.cursor
            || self.session.position_ms != s.position_ms
            || self.session.transport != s.transport;
        if changed {
            self.close(false);
        }
        self.session = s;
        if !self.selected.is_empty() {
            return;
        }
        if changed && self.session.transport == Transport::Playing && self.ensure_output().await {
            self.start();
        } else if let Some(a) = &self.audio {
            a.volume(f32::from(self.session.volume) / 100.);
        }
    }
    pub(super) async fn notice(&mut self, event: Notice) -> Result<(), Error> {
        match event {
            Notice::Connected => {
                self.message(false, "");
                return self.refresh(Refresh::Reconnect).await;
            }
            Notice::Disconnected => {
                self.message(false, "Session updates disconnected. Reconnecting…");
                return Ok(());
            }
            Notice::Change(Change::Retired { id }) => {
                if id == self.session.id {
                    self.sync_local(Session::default()).await;
                } else {
                    self.others.remove(&id);
                }
            }
            Notice::Change(Change::State(s)) if self.client.local(&s) => {
                if self.session.id == s.id && self.session.revision >= s.revision {
                    return Ok(());
                }
                self.sync_local(s).await;
                if !self.selected.is_empty() {
                    return Ok(());
                }
            }
            Notice::Change(Change::State(s)) => {
                if self
                    .others
                    .get(&s.id)
                    .is_some_and(|old| old.revision > s.revision)
                {
                    return Ok(());
                }
                let selected = self.selected == s.id;
                if self
                    .pending_seek
                    .as_ref()
                    .is_some_and(|(id, rev, _)| *id == s.id && *rev < s.revision)
                {
                    if let Some((_, _, pos)) = self.pending_seek.take() {
                        if selected && pos == s.position_ms {
                            (self.notify)(Update::Seeked(pos));
                        }
                    }
                }
                self.others.insert(s.id.clone(), s);
                if !selected {
                    self.list();
                    return Ok(());
                }
            }
            Notice::Command(_) => unreachable!(),
        }
        self.project();
        Ok(())
    }
    async fn select(&mut self, id: String) -> Result<(), Error> {
        if !id.is_empty() && !self.others.contains_key(&id) {
            return Err(Error::Session("This session no longer exists."));
        }
        if !id.is_empty() && self.selected.is_empty() {
            if self.session.transport == Transport::Playing {
                self.control(Control::Toggle).await?;
            }
            self.close(false);
            self.device = None;
        }
        self.selected = id;
        self.project();
        Ok(())
    }
    async fn handoff(&mut self, from: String, to: String) -> Result<(), Error> {
        if (from.is_empty() || to.is_empty()) && self.session.id.is_empty() {
            self.session = self.client.host().await?;
        }
        if from.is_empty()
            && self.audio.is_some()
            && !self.others.get(&to).is_some_and(|s| s.output.is_some())
        {
            self.report().await?;
        }
        let local = self.session.id.clone();
        let target = self
            .client
            .handoff(
                if from.is_empty() { &local } else { &from },
                if to.is_empty() { &local } else { &to },
            )
            .await?;
        if from.is_empty() {
            self.close(false);
            self.device = None;
        }
        if !to.is_empty() && !from.is_empty() && self.selected.is_empty() {
            self.select(to.clone()).await?;
        }
        self.selected = to;
        if self.selected.is_empty() {
            self.sync_local(target).await;
        } else {
            self.others.insert(target.id.clone(), target);
        }
        self.project();
        Ok(())
    }
    pub(super) async fn route(&mut self, action: Control) -> Result<(), Error> {
        let action = if let Control::Playing(want) = action {
            let s = if self.selected.is_empty() {
                &self.session
            } else if let Some(s) = self.others.get(&self.selected) {
                s
            } else {
                return Ok(());
            };
            if s.queue.is_empty() || want == (s.transport == Transport::Playing) {
                return Ok(());
            }
            Control::Toggle
        } else {
            action
        };
        self.message(
            true,
            if matches!(action, Control::Handoff(..)) {
                "Moving music…"
            } else {
                ""
            },
        );
        let result = match action {
            Control::Select(id) => self.select(id).await,
            Control::Handoff(from, to) => self.handoff(from, to).await,
            a if !self.selected.is_empty() => self.remote(a).await,
            a => {
                if self.session.id.is_empty() {
                    match self.client.host().await {
                        Ok(s) => self.session = s,
                        Err(e) => {
                            self.message(false, "Could not open the local session.");
                            return Err(e);
                        }
                    }
                }
                let r = self.control(a).await;
                self.message(false, "");
                return r;
            }
        };
        if let Err(e) = result {
            self.message(
                false,
                match e {
                    Error::Session(t) => t,
                    Error::Timeout => {
                        "The core has not confirmed the request. Check the session before retrying."
                    }
                    _ => "Could not control the session. Check the connection and try again.",
                },
            );
        } else {
            self.message(false, "");
        }
        Ok(())
    }
    async fn remote(&mut self, action: Control) -> Result<(), Error> {
        let s = self
            .others
            .get(&self.selected)
            .ok_or(Error::Session("Select an available session."))?;
        if !s.reachable && s.output.is_none() {
            return Err(Error::Session("This device is offline."));
        }
        let cursor = s.cursor.unwrap_or_default();
        let len = s.queue.len();
        let index = |offset| {
            target(cursor, len, offset)
                .ok_or(Error::Session("There is no such track in the queue."))
        };
        // A stopped output may belong to another app. Only a deliberate Play
        // (including Play album) may replace that stream, never navigation.
        let jump = |index| {
            let mut commands = vec![Jump { index }];
            if s.output.is_none() || s.transport == Transport::Playing {
                commands.push(Play {});
            }
            commands
        };
        let commands: Vec<Command> = match action {
            Control::Stop => vec![Stop {
                sleep_timer_id: None,
            }],
            Control::Toggle if s.transport == Transport::Playing => vec![Pause {}],
            Control::Toggle => vec![Play {}],
            Control::Volume(volume) => vec![Volume { volume }],
            Control::Seek(f) => {
                let duration = s
                    .duration_ms
                    .or_else(|| find(&self.albums, s.current()?)?.1.duration_ms)
                    .filter(|&d| d > 0)
                    .ok_or(Error::Session("This track has no known duration."))?;
                vec![Seek {
                    position_ms: seek_position(f, duration),
                }]
            }
            Control::Next => jump(index(0)?),
            Control::Previous => jump(previous(cursor, s.position_ms)),
            Control::Jump(i) => jump(index(i)?),
            Control::Move(from, to) => {
                let from = index(from)?;
                let to = index(to)?;
                vec![
                    Remove { index: from },
                    Add {
                        track_ids: vec![s.queue[from].clone()],
                        index: Some(to),
                    },
                ]
            }
            Control::Album(id, i) => {
                let album = self
                    .albums
                    .iter()
                    .find(|a| a.id == id && i < a.tracks.len())
                    .ok_or(Error::Rejected)?;
                let mut commands = Vec::new();
                if len > 0 {
                    commands.push(Clear {});
                }
                commands.push(Add {
                    track_ids: album.tracks.iter().map(|t| t.id.clone()).collect(),
                    index: None,
                });
                commands.extend([Jump { index: i }, Play {}]);
                commands
            }
            _ => unreachable!(),
        };
        for command in commands {
            let seek = if let Seek { position_ms } = &command {
                Some(*position_ms)
            } else {
                None
            };
            self.client.send(&s.id, command).await?;
            if let Some(pos) = seek {
                self.pending_seek = Some((s.id.clone(), s.revision, pos));
            }
        }
        Ok(())
    }
}
