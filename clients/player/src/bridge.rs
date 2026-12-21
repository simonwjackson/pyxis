use crate::adapters::{failed, feed, message, model, results};
use crate::core::{wire, Client, Device, Error};
use crate::{AppWindow, Connection, Core, Feed, Load, Player};
use slint::{ComponentHandle, Weak};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use tokio::runtime::{Handle, Runtime};
use tokio::sync::Mutex;

mod covers;
mod library;
mod player;

#[derive(Clone)]
struct Bridge {
    window: Weak<AppWindow>,
    runtime: Handle,
    generation: Arc<AtomicUsize>,
    search_sequence: Arc<AtomicUsize>,
    device_lock: Arc<Mutex<()>>,
    playback: Arc<std::sync::Mutex<Option<tokio::task::JoinHandle<()>>>>,
    epoch: usize,
}

impl Bridge {
    fn next(&self) -> Self {
        Self {
            epoch: self.generation.fetch_add(1, Ordering::SeqCst) + 1,
            ..self.clone()
        }
    }

    fn current(&self) -> bool {
        self.generation.load(Ordering::SeqCst) == self.epoch
    }

    fn post(&self, update: impl FnOnce(&AppWindow) + Send + 'static) {
        let bridge = self.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if bridge.current() {
                if let Some(app) = bridge.window.upgrade() {
                    update(&app);
                }
            }
        });
    }

    fn connect(&self, address: String, code: Option<String>) {
        player::stop(self);
        let Some(app) = self.window.upgrade() else {
            return;
        };
        let ui = app.global::<Core>();
        ui.set_core_address(address.trim().into());
        ui.set_connection_message("".into());
        ui.set_connection(Connection::Connecting);
        app.global::<Player>().set_active(false);
        let session = self.next();
        self.runtime.spawn(async move {
            let _guard = session.device_lock.lock().await;
            if !session.current() {
                return;
            }
            let result = match Device::local() {
                Ok(device) => device.connect(&address, code.as_deref()).await,
                Err(e) => Err(e),
            };
            let active = session.clone();
            session.post(move |app| match result {
                Ok(client) => active.ready(app, client),
                Err(error) => problem(app, error, code.is_some()),
            });
        });
    }

    fn forget(&self) {
        player::stop(self);
        let session = self.next();
        self.runtime.spawn(async move {
            let _guard = session.device_lock.lock().await;
            let result = Device::local().and_then(|d| d.forget());
            session.post(move |app| {
                let ui = app.global::<Core>();
                if let Err(e) = result {
                    return problem(app, e, false);
                }
                ui.set_core_address("".into());
                ui.set_connection_message("".into());
                ui.set_connection(Connection::NoCore);
                ui.on_search(|_| {});
                ui.on_refresh(|| {});
                clear_search(&ui);
                library::clear(&ui);
                app.global::<Player>().set_active(false);
                let filter = app.global::<crate::LibraryView>();
                filter.set_shelf("".into());
                filter.set_tag("".into());
            });
        });
    }

    fn ready(&self, app: &AppWindow, client: Client) {
        let ui = app.global::<Core>();
        let session = self.clone();
        let rpc = client.clone();
        ui.on_refresh(move || {
            if let Some(app) = session.window.upgrade() {
                let next = session.next();
                player::stop(&session);
                next.ready(&app, rpc.clone());
            }
        });
        ui.set_albums_feed(loading());
        ui.set_listens_feed(loading());
        ui.set_shelves_feed(loading());
        ui.set_stations_feed(loading());
        self.search(app, client.clone(), Arc::default());
        ui.set_connection(Connection::Ready);
        let session = self.clone();
        let rpc = client.clone();
        self.runtime.spawn(async move {
            let stations = rpc.stations().await;
            session.post(move |app| {
                let ui = app.global::<Core>();
                ui.set_stations(Default::default());
                match stations {
                    Ok(data) if data.stations.is_empty() && !data.failures.is_empty() => {
                        ui.set_stations_feed(failed(Error::Rejected))
                    }
                    Ok(data) => {
                        ui.set_stations_feed(feed(data.stations.len()));
                        ui.set_stations(model(
                            data.stations.into_iter().map(crate::adapters::station),
                        ));
                    }
                    Err(Error::NoSources) => ui.set_stations_feed(feed(0)),
                    Err(e) => ui.set_stations_feed(failed(e)),
                }
            });
        });
        let session = self.clone();
        self.runtime.spawn(async move {
            let (albums, shelves, events) =
                tokio::join!(client.albums(), client.shelves(), client.listens());
            let active = session.clone();
            session.post(move |app| {
                if matches!(albums, Err(Error::AuthRequired)) {
                    return problem(app, Error::AuthRequired, false);
                }
                let library =
                    library::populate(app, albums, shelves, events, active.clone(), client.clone());
                player::install(app, active.clone(), client.clone(), library.clone());
                active.search(app, client, library);
            });
        });
    }

    fn search(&self, app: &AppWindow, client: Client, library: Arc<Vec<wire::Album>>) {
        let session = self.clone();
        let ui = app.global::<Core>();
        let sequence = self.search_sequence.clone();
        ui.on_search(move |query| {
            let Some(app) = session.window.upgrade() else {
                return;
            };
            let ui = app.global::<Core>();
            let generation = sequence.fetch_add(1, Ordering::SeqCst) + 1;
            clear_search(&ui);
            ui.set_search_query(query.clone());
            let query = query.trim().to_owned();
            if query.is_empty() {
                return;
            }
            ui.set_search_feed(loading());
            let (rpc, seq, view, albums) = (
                client.clone(),
                sequence.clone(),
                session.clone(),
                library.clone(),
            );
            session.runtime.spawn(async move {
                let result = rpc.search(&query).await;
                view.post(move |app| {
                    if seq.load(Ordering::SeqCst) != generation {
                        return;
                    }
                    let ui = app.global::<Core>();
                    match result {
                        Ok(data) => {
                            let rows = results(data, &albums);
                            ui.set_search_albums(rows.albums);
                            ui.set_search_artists(rows.artists);
                            ui.set_search_songs(rows.songs);
                            ui.set_search_failures(rows.failures);
                            ui.set_search_feed(rows.feed);
                        }
                        Err(Error::NoSources) => ui.set_search_feed(feed(0)),
                        Err(e) => ui.set_search_feed(failed(e)),
                    }
                });
            });
        });
        if !ui.get_search_query().is_empty() {
            ui.invoke_search(ui.get_search_query());
        }
    }
}

fn clear_search(ui: &Core<'_>) {
    ui.set_search_query("".into());
    ui.set_search_albums(Default::default());
    ui.set_search_artists(Default::default());
    ui.set_search_songs(Default::default());
    ui.set_search_failures(Default::default());
    ui.set_search_feed(feed(0));
}

fn loading() -> Feed {
    Feed {
        state: Load::Loading,
        message: "".into(),
    }
}

fn problem(app: &AppWindow, error: Error, pairing: bool) {
    let ui = app.global::<Core>();
    let (state, text) = match error {
        Error::PairingRequired => (Connection::NeedsPairingCode, ""),
        Error::InvalidCode | Error::ExpiredCode if pairing => {
            (Connection::NeedsPairingCode, message(error))
        }
        Error::Timeout | Error::Unreachable => (Connection::Unreachable, message(error)),
        _ => (Connection::Error, message(error)),
    };
    ui.set_connection_message(text.into());
    ui.set_connection(state);
}

pub fn install(app: &AppWindow, runtime: &Runtime, preview: bool) {
    let ui = app.global::<Core>();
    ui.set_use_fixtures(preview);
    if preview {
        return;
    }
    app.global::<Player>().set_active(false);
    let bridge = Bridge {
        window: app.as_weak(),
        runtime: runtime.handle().clone(),
        generation: Default::default(),
        search_sequence: Default::default(),
        device_lock: Default::default(),
        playback: Default::default(),
        epoch: 0,
    };
    let connect = bridge.clone();
    ui.on_connect(move |address| connect.connect(address.to_string(), None));
    let pair = bridge.clone();
    ui.on_submit_pairing_code(move |code| {
        if let Some(app) = pair.window.upgrade() {
            pair.connect(
                app.global::<Core>().get_core_address().to_string(),
                Some(code.trim().to_owned()),
            );
        }
    });
    let forget = bridge.clone();
    ui.on_forget_core(move || forget.forget());
    match Device::local().and_then(|d| d.address()) {
        Ok(Some(address)) => bridge.connect(address, None),
        Ok(None) => ui.set_connection(Connection::NoCore),
        Err(e) => problem(app, e, false),
    }
}
