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
    album: Album,
    title: SharedString,
    artist: SharedString,
    n: i32,
    ms: i32,
    avail: Avail,
    place: SharedString,
}

/// A fixture queue entry, resolved against the library when the app starts.
struct Seed(&'static str, i32, &'static str, i32, Avail, &'static str);

fn q(album: &'static str, n: i32, title: &'static str, ms: i32, avail: Avail, place: &'static str) -> Seed {
    Seed(album, n, title, ms, avail, place)
}

fn fake_queue() -> Vec<Seed> {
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

fn resolve(app: &AppWindow, seeds: Vec<Seed>) -> Vec<Queued> {
    seeds
        .into_iter()
        .filter_map(|Seed(id, n, title, ms, avail, place)| {
            let album = find_album(app, id)?;
            Some(Queued { artist: album.artist.clone(), album, title: title.into(), n, ms, avail, place: place.into() })
        })
        .collect()
}

/// "4:28" or "1:02:03" to milliseconds.
fn parse_clock(s: &str) -> i32 {
    s.split(':').filter_map(|p| p.trim().parse::<i32>().ok()).fold(0, |acc, p| acc * 60 + p) * 1000
}

fn from_tracks(album: &Album, tracks: &ModelRc<Track>) -> Vec<Queued> {
    tracks
        .iter()
        .map(|t| Queued {
            album: album.clone(),
            artist: if t.artist.is_empty() { album.artist.clone() } else { t.artist.clone() },
            title: t.title.clone(),
            n: t.n,
            ms: if t.secs > 0 { t.secs * 1000 } else { parse_clock(&t.duration) },
            avail: t.avail,
            place: t.r#where.clone(),
        })
        .collect()
}

/// Push the current track and the rest of the queue into the UI.
fn show(app: &AppWindow, pb: &Playback) {
    let player = app.global::<Player>();
    let Some(cur) = pb.queue.get(pb.cursor) else { return };
    player.set_active(true);
    player.set_album(cur.album.clone());
    player.set_title(cur.title.clone());
    player.set_track_n(cur.n);
    player.set_where(cur.place.clone());
    player.set_duration_ms(cur.ms);

    let next: Vec<QueueItem> = pb.queue[pb.cursor + 1..]
        .iter()
        .map(|t| QueueItem {
            title: t.title.clone(),
            artist: t.artist.clone(),
            duration: clock(t.ms),
            art: t.album.art.clone(),
            tint: t.album.tint,
            avail: t.avail,
            r#where: t.place.clone(),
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

/// The fixture shelves as tag queries (RpcShelf.tagExpression), or a single tag.
fn shelf_match(shelf: &str, tag: &str, a: &Album) -> bool {
    let has = |t: &str| a.tags.iter().any(|x| x == t);
    match (shelf, tag) {
        ("", "") => true,
        ("", t) => has(t),
        ("rotation", _) => has("rotation"),
        ("late", _) => has("late-night") && !has("loud"),
        ("emo", _) => has("midwest-emo"),
        ("loud", _) => has("loud") && !has("comfort"),
        _ => true,
    }
}

fn main() -> Result<(), slint::PlatformError> {
    let app = AppWindow::new()?;
    let pb = Rc::new(RefCell::new(Playback { queue: resolve(&app, fake_queue()), cursor: 2 }));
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

    let (w, p) = (app.as_weak(), pb.clone());
    let start = move |app: &AppWindow, queue: Vec<Queued>, at: usize| {
        if queue.is_empty() {
            return;
        }
        {
            let mut pb = p.borrow_mut();
            pb.queue = queue;
            pb.cursor = at.min(pb.queue.len() - 1);
            if pb.queue[pb.cursor].avail == Avail::Unavailable {
                step(&mut pb, true);
            }
        }
        show(app, &p.borrow());
        let player = app.global::<Player>();
        player.set_position_ms(0);
        player.set_playing(true);
    };
    let start = Rc::new(start);

    let (w2, st) = (w.clone(), start.clone());
    player.on_play_tracks(move |album, tracks, at| {
        let app = w2.unwrap();
        st(&app, from_tracks(&album, &tracks), at.max(0) as usize);
    });

    let (w2, st) = (w.clone(), start.clone());
    player.on_play_album(move |album| {
        let app = w2.unwrap();
        let tracks = app.global::<Tracks>().invoke_for_album(album.id.clone());
        st(&app, from_tracks(&album, &tracks), 0);
    });

    let (w2, st) = (w.clone(), start.clone());
    player.on_play_album_id(move |id| {
        let app = w2.unwrap();
        let Some(album) = find_album(&app, &id) else { return };
        let tracks = app.global::<Tracks>().invoke_for_album(album.id.clone());
        st(&app, from_tracks(&album, &tracks), 0);
    });

    let w2 = w.clone();
    app.global::<LibraryView>().on_refilter(move || {
        let app = w2.unwrap();
        let view = app.global::<LibraryView>();
        let (shelf, tag) = (view.get_shelf(), view.get_tag());
        let all = app.global::<Library>().get_albums();
        let kept: Vec<Album> = all.iter().filter(|a| shelf_match(&shelf, &tag, a)).collect();
        view.set_albums(ModelRc::new(VecModel::from(kept)));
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

    // Development aid: PYXIS_TAPS="x,y x,y ..." taps those logical points, one every
    // 700 ms, through the real event path. Used to reproduce crashes headless.
    let _taps = scripted_taps(&app);

    app.run()
}

fn scripted_taps(app: &AppWindow) -> Option<slint::Timer> {
    use slint::platform::{PointerEventButton, WindowEvent};
    let spec = std::env::var("PYXIS_TAPS").ok()?;
    let points: Vec<(f32, f32)> = spec
        .split_whitespace()
        .filter_map(|p| {
            let (x, y) = p.split_once(',')?;
            Some((x.parse().ok()?, y.parse().ok()?))
        })
        .collect();
    let w = app.as_weak();
    let step = Rc::new(RefCell::new(0usize));
    let timer = slint::Timer::default();
    timer.start(slint::TimerMode::Repeated, Duration::from_millis(700), move || {
        let Some(app) = w.upgrade() else { return };
        let mut i = step.borrow_mut();
        let Some(&(x, y)) = points.get(*i) else {
            eprintln!("taps: done after {}", *i);
            *i += 1;
            return;
        };
        let position = slint::LogicalPosition::new(x, y);
        let window = app.window();
        window.dispatch_event(WindowEvent::PointerMoved { position });
        window.dispatch_event(WindowEvent::PointerPressed { position, button: PointerEventButton::Left });
        window.dispatch_event(WindowEvent::PointerReleased { position, button: PointerEventButton::Left });
        window.dispatch_event(WindowEvent::PointerExited);
        eprintln!("taps: {} at {x},{y}", *i + 1);
        *i += 1;
    });
    Some(timer)
}
