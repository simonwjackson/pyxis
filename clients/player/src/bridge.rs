use crate::adapters::{failed, feed, message};
use crate::catalog::Catalog;
use crate::core::{Client, Device, Error};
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
#[cfg(test)]
mod probe_tests;
mod search;
mod settings;

#[derive(Clone)]
struct Bridge {
    window: Weak<AppWindow>,
    runtime: Handle,
    generation: Arc<AtomicUsize>,
    search: search::Shared,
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
            // No core accepted the token: the device pairs on the listed core that answered.
            let pairing_at = matches!(result, Err(Error::PairingRequired))
                .then(|| Device::local().and_then(|d| d.address()).ok().flatten())
                .flatten();
            let active = session.clone();
            session.post(move |app| match result {
                Ok(client) => active.ready(app, client),
                Err(error) => {
                    if let Some(url) = pairing_at {
                        app.global::<Core>().set_core_address(url.into());
                    }
                    problem(app, error, code.is_some())
                }
            });
        });
    }

    fn forget(&self) {
        player::stop(self);
        let session = self.next();
        self.runtime.spawn(async move {
            let _guard = session.device_lock.lock().await;
            let result = Device::local().and_then(|d| d.forget());
            let active = session.clone();
            session.post(move |app| {
                let ui = app.global::<Core>();
                if let Err(e) = result {
                    return problem(app, e, false);
                }
                ui.set_core_address("".into());
                ui.set_connection_message("".into());
                ui.set_connection(Connection::NoCore);
                ui.on_refresh(|| {});
                search::clear(&active, &ui);
                settings::clear(&ui);
                library::clear(&ui);
                app.global::<Player>().set_active(false);
                let filter = app.global::<crate::LibraryView>();
                filter.set_shelf("".into());
                filter.set_tag("".into());
            });
        });
    }

    /// Open the saved core, or show the address entry when none is saved.
    fn start(&self, app: &AppWindow) {
        app.global::<Player>().set_active(false);
        match Device::local().and_then(|d| d.address()) {
            Ok(Some(address)) => self.connect(address, None),
            Ok(None) => app.global::<Core>().set_connection(Connection::NoCore),
            Err(e) => problem(app, e, false),
        }
    }

    /// The live/sample switch. Sample data hides the core's models without dropping them;
    /// back to live, a player that never reached a core opens the saved one.
    fn fixtures(&self, on: bool) {
        let Some(app) = self.window.upgrade() else {
            return;
        };
        let ui = app.global::<Core>();
        ui.set_use_fixtures(on);
        if !on && ui.get_connection() == Connection::NoCore {
            self.start(&app);
        }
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
        search::install(self, app, client.clone(), Catalog::default());
        settings::install(self, app, client.clone());
        ui.set_core_address(client.cores().url().into());
        self.follow(client.clone());
        ui.set_connection(Connection::Ready);
        let session = self.clone();
        let rpc = client.clone();
        self.runtime.spawn(async move {
            let stations = rpc.stations().await;
            session.post(move |app| {
                let ui = app.global::<Core>();
                ui.set_stations(Default::default());
                ui.set_stations_failures(Default::default());
                match stations {
                    // What came back, and a line per source that failed (D163).
                    Ok(answer) => {
                        let shown = crate::adapters::stations(answer);
                        ui.set_stations_feed(shown.feed);
                        ui.set_stations(shown.stations);
                        ui.set_stations_failures(shown.failures);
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
                let catalog =
                    library::populate(app, albums, shelves, events, active.clone(), client.clone());
                player::install(app, active.clone(), client.clone(), catalog.clone());
                search::install(&active, app, client, catalog);
            });
        });
    }
}

impl Bridge {
    /// Show the core in use whenever the client switches (PD14). Library, playback and
    /// settings keep their client: every clone already uses the new core.
    fn follow(&self, client: Client) {
        let session = self.clone();
        let mut changes = client.cores().subscribe();
        changes.mark_unchanged();
        self.runtime.spawn(async move {
            while changes.changed().await.is_ok() {
                if !session.current() {
                    return;
                }
                let url = changes.borrow_and_update().url.clone();
                session.post(move |app| app.global::<Core>().set_core_address(url.into()));
            }
        });
        // A switch lasts while the first core is down, not for good (PD16).
        let session = self.clone();
        self.runtime.spawn(async move {
            client
                .return_home(crate::core::RETURN_EVERY, || session.current())
                .await;
        });
    }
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
    let bridge = Bridge {
        window: app.as_weak(),
        runtime: runtime.handle().clone(),
        generation: Default::default(),
        search: Default::default(),
        device_lock: Default::default(),
        playback: Default::default(),
        epoch: 0,
    };
    let switch = bridge.clone();
    ui.on_set_fixtures(move |on| switch.fixtures(on));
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
    if !preview {
        bridge.start(app);
    }
}
