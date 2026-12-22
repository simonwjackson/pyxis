use crate::adapters::{album, failed, feed, listens, matches, model, shelf, tracks};
use crate::catalog::Catalog;
use crate::core::{wire, Error};
use crate::{AppWindow, Core, ShelfRow};
use slint::{ComponentHandle, Model};
use std::{collections::HashMap, sync::Arc};

mod source;

type Rows<T> = Result<Vec<T>, Error>;

pub fn clear(ui: &Core<'_>) {
    ui.set_sessions(Default::default());
    ui.set_controlled_session_id(Default::default());
    ui.set_session_message(Default::default());
    ui.set_session_busy(false);
    ui.on_control_session(|_| {});
    ui.on_handoff(|_, _| {});
    ui.on_set_volume(|_| {});
    ui.on_open_album(|_| {});
    ui.on_open_artist(|_| {});
    ui.on_open_search_artist(|_| {});
    ui.on_play_search_song(|_| {});
    ui.on_filter_albums(|_, _| {});
    ui.on_visible_albums(|_, _| {});
    ui.set_album(Default::default());
    ui.set_album_tracks(Default::default());
    ui.set_album_seconds(0);
    ui.set_album_unavailable(0);
    ui.set_artist_albums(Default::default());
    ui.set_albums(Default::default());
    ui.set_albums_total(0);
    ui.set_tags(Default::default());
    ui.set_added(Default::default());
    ui.set_shelves(Default::default());
    ui.set_home_shelves(Default::default());
    ui.set_listens(Default::default());
    ui.set_stations(Default::default());
    ui.set_album_feed(feed(0));
    ui.set_artist_feed(feed(0));
}

pub fn populate(
    app: &AppWindow,
    albums: Rows<wire::Album>,
    shelves: Rows<wire::Shelf>,
    events: Rows<wire::Event>,
    bridge: super::Bridge,
    client: crate::core::Client,
) -> Catalog {
    let ui = app.global::<Core>();
    let albums = match albums {
        Ok(items) => Arc::new(items),
        Err(e) => {
            ui.set_albums_feed(failed(e));
            ui.set_shelves_feed(failed(e));
            ui.set_listens_feed(failed(e));
            return Catalog::default();
        }
    };
    let catalog = Catalog::new(albums.clone());
    let covers = super::covers::Covers::new(catalog.clone(), bridge.clone(), client.clone());
    ui.set_albums_total(albums.len() as i32);
    ui.set_added(model(albums.iter().take(8).map(album)));
    let mut counts = HashMap::new();
    for tag in albums.iter().flat_map(|a| &a.tags) {
        *counts.entry(tag).or_insert(0usize) += 1;
    }
    let mut tags = counts.into_iter().collect::<Vec<_>>();
    tags.sort_by_key(|(tag, count)| (std::cmp::Reverse(*count), *tag));
    ui.set_tags(model(tags.into_iter().map(|(tag, _)| tag.as_str().into())));
    match events {
        Ok(items) => {
            let rows = listens(items, &albums, chrono::Utc::now().date_naive());
            ui.set_listens_feed(feed(rows.len()));
            ui.set_listens(model(rows));
        }
        Err(e) => ui.set_listens_feed(failed(e)),
    }
    let shelves = match shelves {
        Ok(items) => {
            ui.set_shelves_feed(feed(items.len()));
            ui.set_shelves(model(items.iter().map(|s| shelf(s, &albums))));
            ui.set_home_shelves(model(items.iter().take(2).map(|s| {
                ShelfRow {
                    shelf: shelf(s, &albums),
                    albums: model(
                        albums
                            .iter()
                            .filter(|a| matches(&s.tag_expression, &a.tags))
                            .take(8)
                            .map(album),
                    ),
                }
            })));
            items
        }
        Err(e) => {
            ui.set_shelves_feed(failed(e));
            vec![]
        }
    };
    let window = app.as_weak();
    let items = albums.clone();
    let grid = covers.clone();
    ui.on_filter_albums(move |id, tag| {
        let Some(app) = window.upgrade() else { return };
        let ui = app.global::<Core>();
        let shelf = shelves.iter().find(|s| s.id == id.as_str());
        let rows = model(
            items
                .iter()
                .filter(|a| {
                    (id.is_empty() || shelf.is_some_and(|s| matches(&s.tag_expression, &a.tags)))
                        && (tag.is_empty() || a.tags.iter().any(|t| t == tag.as_str()))
                })
                .map(album),
        );
        ui.set_albums_feed(feed(rows.row_count()));
        ui.set_albums(rows);
        grid.refresh(&app);
    });
    let viewport = covers.clone();
    let window = app.as_weak();
    ui.on_visible_albums(move |first, count| {
        if let Some(app) = window.upgrade() {
            viewport.update(&app, first.max(0) as usize, count.max(0) as usize);
        }
    });
    let filter = app.global::<crate::LibraryView>();
    ui.invoke_filter_albums(filter.get_shelf(), filter.get_tag());
    let window = app.as_weak();
    let items = albums.clone();
    let artist = covers.clone();
    let opened = source::Opened::default();
    let page = opened.clone();
    ui.on_open_artist(move |name| {
        let Some(app) = window.upgrade() else { return };
        page.artist();
        let ui = app.global::<Core>();
        let rows = model(
            items
                .iter()
                .filter(|a| a.artist == name.as_str())
                .map(album),
        );
        ui.set_artist_feed(feed(rows.row_count()));
        ui.set_artist_albums(rows);
        artist.refresh(&app);
    });
    let source = source::Source {
        bridge,
        client,
        catalog: catalog.clone(),
        covers: covers.clone(),
        opened,
    };
    let artists = source.clone();
    ui.on_open_search_artist(move |id| artists.open_artist(id.as_str()));
    let window = app.as_weak();
    let items = albums.clone();
    ui.on_open_album(move |id| {
        let Some(app) = window.upgrade() else { return };
        let ui = app.global::<Core>();
        if source.open_album(&app, id.as_str()) {
            return;
        }
        let Some(item) = items.iter().find(|a| a.id == id.as_str()) else {
            ui.set_album_feed(feed(0));
            return;
        };
        show_album(&ui, item);
        covers.refresh(&app);
    });
    catalog
}

/// Fill the open album and its tracks.
fn show_album(ui: &Core<'_>, item: &wire::Album) {
    let rows = tracks(item);
    ui.set_album(album(item));
    ui.set_album_seconds(rows.iter().map(|t| t.secs).sum());
    ui.set_album_unavailable(
        rows.iter()
            .filter(|t| t.avail == crate::Avail::Unavailable)
            .count() as i32,
    );
    ui.set_album_tracks(rows);
    ui.set_album_feed(feed(item.tracks.len()));
}
