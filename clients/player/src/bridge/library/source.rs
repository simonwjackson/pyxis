//! Provider albums and artists opened from Search. They open without being added to the
//! library: `source.album.get` fills the album page, and the catalog keeps the album so
//! Play queues its tracks by the core's track ids.
use super::{super::covers::Covers, super::Bridge, show_album};
use crate::adapters::{discography, failed, feed, model, source_album};
use crate::catalog::Catalog;
use crate::core::{Client, SourceRef};
use crate::{AppWindow, Core};
use slint::{ComponentHandle, Model};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};

/// Counts album and artist pages opened, so a slow answer never fills a later page.
#[derive(Clone, Default)]
pub(super) struct Opened {
    albums: Arc<AtomicUsize>,
    artists: Arc<AtomicUsize>,
}

impl Opened {
    pub(super) fn artist(&self) -> usize {
        self.artists.fetch_add(1, Ordering::SeqCst) + 1
    }
    fn album(&self) -> usize {
        self.albums.fetch_add(1, Ordering::SeqCst) + 1
    }
}

#[derive(Clone)]
pub(super) struct Source {
    pub(super) bridge: Bridge,
    pub(super) client: Client,
    pub(super) catalog: Catalog,
    pub(super) covers: Covers,
    pub(super) opened: Opened,
}

impl Source {
    /// Run `fetch` on the runtime, then `show` its answer on the UI thread, where the
    /// covers live, unless the player reached another core meanwhile.
    fn answer<T: Send + 'static>(
        &self,
        fetch: impl std::future::Future<Output = T> + Send + 'static,
        show: impl FnOnce(&AppWindow, T) + 'static,
    ) {
        let task = self.bridge.runtime.spawn(fetch);
        let bridge = self.bridge.clone();
        let _ = slint::spawn_local(async move {
            let Ok(value) = task.await else {
                return;
            };
            if let Some(app) = bridge.window.upgrade().filter(|_| bridge.current()) {
                show(&app, value);
            }
        });
    }

    /// Open a provider album by its SourceRef. False for any other id.
    pub fn open_album(&self, app: &AppWindow, id: &str) -> bool {
        let Some(reference) = SourceRef::decode(id) else {
            return false;
        };
        let turn = self.opened.album();
        let ui = app.global::<Core>();
        ui.set_album_tracks(Default::default());
        ui.set_album_feed(super::super::loading());
        let (client, view, id) = (self.client.clone(), self.clone(), id.to_owned());
        let fetch = async move { client.source_album(&reference).await };
        self.answer(fetch, move |app, result| {
            if view.opened.albums.load(Ordering::SeqCst) != turn {
                return;
            }
            let ui = app.global::<Core>();
            match result {
                Ok(value) => {
                    let album = source_album(&id, value);
                    show_album(&ui, &album);
                    view.catalog.remember(album);
                    view.covers.refresh(app);
                }
                Err(e) => ui.set_album_feed(failed(e)),
            }
        });
        true
    }

    /// Add a provider artist's albums after the library's albums by the same name.
    pub fn open_artist(&self, id: &str) {
        let Some(reference) = SourceRef::decode(id) else {
            return;
        };
        let Some(app) = self.bridge.window.upgrade() else {
            return;
        };
        let turn = self.opened.artists.load(Ordering::SeqCst);
        let ui = app.global::<Core>();
        if ui.get_artist_albums().row_count() == 0 {
            ui.set_artist_feed(super::super::loading());
        }
        let (client, view) = (self.client.clone(), self.clone());
        let fetch = async move { client.discography(&reference).await };
        self.answer(fetch, move |app, result| {
            if view.opened.artists.load(Ordering::SeqCst) != turn {
                return;
            }
            let ui = app.global::<Core>();
            let shown = ui.get_artist_albums();
            match result {
                Ok(items) => {
                    let rows = discography(shown.iter(), items, view.catalog.library());
                    ui.set_artist_feed(feed(rows.len()));
                    ui.set_artist_albums(model(rows));
                    view.covers.refresh(app);
                }
                Err(e) if shown.row_count() == 0 => ui.set_artist_feed(failed(e)),
                Err(e) => tracing::warn!(?e, "artist albums from the source failed"),
            }
        });
    }
}
