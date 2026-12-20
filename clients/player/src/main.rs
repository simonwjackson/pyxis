//! Pyxis player mock-up. Fake data, no connection to the core: the window, a playback
//! clock, and a queue you can step through and reorder.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use slint::{Model, ModelRc, SharedString, VecModel};

slint::include_modules!();

/// One queued track: the album it comes from (a library id) and how it plays.
#[derive(Clone)]
struct Queued {
    album: &'static str,
    title: &'static str,
    n: i32,
    ms: i32,
    avail: Avail,
    place: &'static str,
}

fn q(album: &'static str, n: i32, title: &'static str, ms: i32, avail: Avail, place: &'static str) -> Queued {
    Queued { album, title, n, ms, avail, place }
}

fn fake_queue() -> Vec<Queued> {
    use Avail::*;
    vec![
        q("sunbather", 1, "Dream House", 554_000, Local, "FLAC 24/96"),
        q("sunbather", 2, "Irresistible", 194_000, Local, "FLAC 24/96"),
        q("sunbather", 3, "Sunbather", 616_000, Local, "FLAC 24/96"),
        q("sunbather", 4, "Please Remember", 375_000, Unavailable, "Unavailable"),
        q("sunbather", 5, "Vertigo", 867_000, Device, "unzen"),
        q("sunbather", 6, "Windows", 229_000, Fetch, "YouTube Music"),
        q("sunbather", 7, "The Pecan Tree", 693_000, Local, "FLAC 24/96"),
        q("give-up", 2, "Such Great Heights", 266_000, Local, "MP3 320"),
        q("american-football", 1, "Never Meant", 268_000, Local, "FLAC 24/48"),
        q("transatlanticism", 3, "Title and Registration", 219_000, Local, "FLAC 16/44.1"),
        q("dive", 2, "Coastal Brake", 354_000, Fetch, "YouTube Music"),
        q("menos-el-oso", 1, "Memphis & 53rd", 231_000, Local, "FLAC 16/44.1"),
    ]
}

fn clock(ms: i32) -> SharedString {
    let s = ms / 1000;
    format!("{}:{:02}", s / 60, s % 60).into()
}

struct Playback {
    queue: Vec<Queued>,
    cursor: usize,
}

fn find_album(app: &AppWindow, id: &str) -> Option<Album> {
    app.global::<Library>().get_all().iter().find(|a| a.id == id)
}

/// Push the current track and the rest of the queue into the UI.
fn show(app: &AppWindow, pb: &Playback) {
    let player = app.global::<Player>();
    let cur = &pb.queue[pb.cursor];
    if let Some(album) = find_album(app, cur.album) {
        player.set_album(album);
    }
    player.set_title(cur.title.into());
    player.set_track_n(cur.n);
    player.set_where(cur.place.into());
    player.set_duration_ms(cur.ms);

    let next: Vec<QueueItem> = pb.queue[pb.cursor + 1..]
        .iter()
        .filter_map(|t| {
            let album = find_album(app, t.album)?;
            Some(QueueItem {
                title: t.title.into(),
                artist: album.artist.clone(),
                duration: clock(t.ms),
                art: album.art.clone(),
                tint: album.tint,
                avail: t.avail,
                r#where: t.place.into(),
            })
        })
        .collect();
    player.set_up_next(ModelRc::new(VecModel::from(next)));
}

/// Step to the next playable track; unavailable ones are skipped, never hidden.
fn step(pb: &mut Playback, forward: bool) {
    let len = pb.queue.len();
    for _ in 0..len {
        pb.cursor = if forward { (pb.cursor + 1) % len } else { (pb.cursor + len - 1) % len };
        if pb.queue[pb.cursor].avail != Avail::Unavailable {
            return;
        }
    }
}

fn main() -> Result<(), slint::PlatformError> {
    let app = AppWindow::new()?;
    let pb = Rc::new(RefCell::new(Playback { queue: fake_queue(), cursor: 2 }));
    show(&app, &pb.borrow());
    app.global::<Player>().set_position_ms(242_000);

    let player = app.global::<Player>();

    let (w, p) = (app.as_weak(), pb.clone());
    player.on_next(move || {
        let app = w.unwrap();
        step(&mut p.borrow_mut(), true);
        show(&app, &p.borrow());
        app.global::<Player>().set_position_ms(0);
    });

    let (w, p) = (app.as_weak(), pb.clone());
    player.on_prev(move || {
        let app = w.unwrap();
        let player = app.global::<Player>();
        // Like every player: back to the start first, then the previous track.
        if player.get_position_ms() > 3_000 {
            player.set_position_ms(0);
            return;
        }
        step(&mut p.borrow_mut(), false);
        show(&app, &p.borrow());
        player.set_position_ms(0);
    });

    let w = app.as_weak();
    player.on_seek(move |fraction| {
        let app = w.unwrap();
        let player = app.global::<Player>();
        let ms = (player.get_duration_ms() as f32 * fraction.clamp(0.0, 1.0)) as i32;
        player.set_position_ms(ms);
    });

    let (w, p) = (app.as_weak(), pb.clone());
    player.on_queue_move(move |from, to| {
        let app = w.unwrap();
        {
            let mut pb = p.borrow_mut();
            let base = pb.cursor + 1;
            let (from, to) = (base + from.max(0) as usize, base + to.max(0) as usize);
            if from < pb.queue.len() && to < pb.queue.len() {
                let t = pb.queue.remove(from);
                pb.queue.insert(to, t);
            }
        }
        show(&app, &p.borrow());
    });

    let (w, p) = (app.as_weak(), pb.clone());
    player.on_play_queue_item(move |i| {
        let app = w.unwrap();
        {
            let mut pb = p.borrow_mut();
            let target = pb.cursor + 1 + i.max(0) as usize;
            if target < pb.queue.len() && pb.queue[target].avail != Avail::Unavailable {
                pb.cursor = target;
            }
        }
        show(&app, &p.borrow());
        let player = app.global::<Player>();
        player.set_position_ms(0);
        player.set_playing(true);
    });

    // The playback clock. A track that ends moves the queue on.
    let (w, p) = (app.as_weak(), pb.clone());
    let tick = slint::Timer::default();
    tick.start(slint::TimerMode::Repeated, Duration::from_millis(200), move || {
        let Some(app) = w.upgrade() else { return };
        let player = app.global::<Player>();
        if !player.get_playing() || !player.get_active() {
            return;
        }
        let pos = player.get_position_ms() + 200;
        if pos < player.get_duration_ms() {
            player.set_position_ms(pos);
        } else {
            step(&mut p.borrow_mut(), true);
            show(&app, &p.borrow());
            player.set_position_ms(0);
        }
    });

    app.run()
}
