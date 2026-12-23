use super::Bridge;
use crate::{
    adapters::{album, availability, clock, model, song_album},
    catalog::Catalog,
    core::{
        session::{Session, Transport},
        wire::Album,
        Client,
    },
    playback::{self, find, Control, Update},
    AppWindow, Core, Player, QueueItem,
};
use slint::{ComponentHandle, Model};
use tokio::sync::mpsc;

pub(super) fn stop(bridge: &Bridge) {
    if let Some(task) = bridge.playback.lock().unwrap().take() {
        task.abort();
    }
}
pub(super) fn install(app: &AppWindow, view: Bridge, client: Client, catalog: Catalog) {
    let player = app.global::<Player>();
    let (tx, rx) = mpsc::unbounded_channel();
    let controls = tx.downgrade();
    let send = move |action| {
        let _ = tx.send(action);
    };
    let core = app.global::<Core>();
    core.set_this_device_name(client.device_name.as_str().into());
    let select = send.clone();
    core.on_control_session(move |id| select(Control::Select(id.to_string())));
    let speaker = send.clone();
    core.on_play_on_speaker(move |id| speaker(Control::PlayOnSpeaker(id.to_string())));
    let handoff = send.clone();
    core.on_handoff(move |from, to| handoff(Control::Handoff(from.to_string(), to.to_string())));
    let volume = send.clone();
    core.on_set_volume(move |value| {
        volume(Control::Volume((value.clamp(0., 1.) * 100.).round() as u8))
    });
    let play = send.clone();
    let window = app.as_weak();
    let known = catalog.clone();
    // Library albums and provider albums opened from Search both queue by track ids.
    let request = move |id: slint::SharedString, index: usize| {
        let Some(app) = window.upgrade() else {
            return;
        };
        if !known
            .all()
            .iter()
            .any(|a| a.id == id.as_str() && index < a.tracks.len())
        {
            app.global::<Player>()
                .set_playback_error("This album has no tracks to play.".into());
            return;
        }
        play(Control::Album(id.to_string(), index));
    };
    let tracks = request.clone();
    player.on_play_tracks(move |album, _, i| tracks(album.id, i.max(0) as usize));
    let album = request.clone();
    player.on_play_album(move |a| album(a.id, 0));
    let song = request.clone();
    player.on_play_album_id(move |id| request(id, 0));
    let (found, window, known) = (view.clone(), app.as_weak(), catalog.clone());
    core.on_play_search_song(move |id| {
        let Some(value) = super::search::song(&found, id.as_str()) else {
            if let Some(app) = window.upgrade() {
                app.global::<Player>()
                    .set_playback_error("That song left the results. Search again.".into());
            }
            return;
        };
        let single = song_album(value);
        let id = single.id.clone();
        known.remember(single);
        song(id.into(), 0);
    });
    let play = send.clone();
    player.on_toggle_play(move || play(Control::Toggle));
    let play = send.clone();
    player.on_next(move || play(Control::Next));
    let play = send.clone();
    player.on_prev(move || play(Control::Previous));
    let play = send.clone();
    player.on_seek(move |fraction| play(Control::Seek(fraction)));
    let play = send.clone();
    player.on_play_queue_item(move |i| play(Control::Jump(i.max(0) as usize)));
    player.on_queue_move(move |from, to| {
        send(Control::Move(from.max(0) as usize, to.max(0) as usize))
    });
    let ui = view.clone();
    let task = view.runtime.spawn(async move {
        let media = crate::desktop::Media::attach(client.clone(), catalog.clone(), controls);
        let result = playback::run(client, catalog.clone(), rx, |event| {
            media.update(&event);
            let data = catalog.all();
            ui.post(move |app| {
                let player = app.global::<Player>();
                match event {
                    Update::Sessions(rows, selected) => {
                        let core = app.global::<Core>();
                        core.set_controlled_session_id(selected.into());
                        core.set_sessions(model(rows.iter().map(|s| row(s, &data))));
                    }
                    Update::Message(busy, message) => {
                        let core = app.global::<Core>();
                        core.set_session_busy(busy);
                        core.set_session_message(message.into());
                    }
                    Update::Seeked(_) => {}
                    Update::Position(ms) => player.set_position_ms(ms as i32),
                    Update::Problem(message) => player.set_playback_error(message.into()),
                    Update::Session(session) => show(app, &data, &session),
                }
            });
        })
        .await;
        if result.is_err() {
            ui.post(|app| {
                let p = app.global::<Player>();
                p.set_playing(false);
                p.set_playback_error(
                    "Could not open this device’s session. Refresh to try again.".into(),
                );
            });
        }
    });
    *view.playback.lock().unwrap() = Some(task);
}
fn show(app: &AppWindow, albums: &[Album], session: &Session) {
    let p = app.global::<Player>();
    let local = app.global::<Core>().get_controlled_session_id().is_empty();
    p.set_host(if local { "This device" } else { &session.name }.into());
    p.set_host_is_this(local);
    p.set_host_icon(
        if local {
            "phone"
        } else if session.output.is_some() {
            "speaker"
        } else {
            "desktop"
        }
        .into(),
    );
    p.set_volume(f32::from(session.volume) / 100.);
    p.set_playing(session.transport == Transport::Playing);
    let Some((a, t)) = session.current().and_then(|id| find(albums, id)) else {
        p.set_up_next(Default::default());
        p.set_title(
            if session.current().is_some() {
                "Unknown track"
            } else {
                ""
            }
            .into(),
        );
        p.set_album(Default::default());
        p.set_duration_ms(session.duration_ms.unwrap_or(0) as i32);
        p.set_position_ms(session.position_ms as i32);
        p.set_active(session.current().is_some());
        return;
    };
    let ui = app.global::<Core>();
    let cover = |a: &Album| {
        let open = ui.get_album();
        if open.id == a.id.as_str() && open.has_art {
            return open;
        }
        ui.get_albums()
            .iter()
            .chain(ui.get_added().iter())
            .find(|row| row.id == a.id.as_str())
            .unwrap_or_else(|| album(a))
    };
    tracing::debug!(reachable = session.reachable, "host session");
    let current = cover(a);
    let next = session
        .queue
        .iter()
        .skip(session.cursor.unwrap_or_default() + 1)
        .map(|id| {
            let Some((album, track)) = find(albums, id) else {
                return QueueItem {
                    title: "Unknown track".into(),
                    ..Default::default()
                };
            };
            let (avail, place) = availability(&track.playable_format);
            QueueItem {
                title: track.title.as_str().into(),
                artist: track.artist.as_str().into(),
                duration: clock(track.duration_ms),
                art: if album.id == a.id {
                    current.art.clone()
                } else {
                    Default::default()
                },
                tint: current.tint,
                avail,
                r#where: place,
            }
        });
    p.set_up_next(model(next));

    p.set_bookmarked(false);
    p.set_context(current.title.clone());
    p.set_album(current);
    p.set_title(t.title.as_str().into());
    p.set_track_n(t.track_number.unwrap_or_else(|| {
        a.tracks
            .iter()
            .position(|row| row.id == t.id)
            .unwrap_or_default() as u32
            + 1
    }) as i32);
    p.set_where(availability(&t.playable_format).1);
    p.set_duration_ms(t.duration_ms.or(session.duration_ms).unwrap_or_default() as i32);
    p.set_playing(session.transport == Transport::Playing);
    p.set_position_ms(session.position_ms as i32);
    p.set_active(true);
}
fn row(s: &Session, albums: &[Album]) -> crate::Session {
    let track = s.current().and_then(|id| find(albums, id)).map(|(_, t)| t);
    let (kind, icon) = match &s.output {
        Some(o) if o.plugin_id == "sonos" => ("Sonos speaker", "speaker"),
        Some(_) => ("Speaker", "speaker"),
        None => ("Device", "desktop"),
    };
    let transport = match s.transport {
        Transport::Playing => "playing",
        Transport::Paused => "paused",
        _ => "idle",
    };
    crate::Session {
        id: s.id.as_str().into(),
        name: s.name.as_str().into(),
        kind: kind.into(),
        icon: icon.into(),
        output: s.output.is_some(),
        reachable: s.reachable,
        transport: transport.into(),
        title: track
            .map_or(
                if s.current().is_some() {
                    "Unknown track"
                } else {
                    ""
                },
                |t| t.title.as_str(),
            )
            .into(),
        artist: track.map_or("", |t| t.artist.as_str()).into(),
        queue_count: s.queue.len() as i32,
        position: clock(Some(s.position_ms)),
        last_seen: format!(
            "Updated {}",
            s.updated_at.split('T').next().unwrap_or_default()
        )
        .into(),
        unavailable: s.unavailable.as_str().into(),
        ..Default::default()
    }
}
