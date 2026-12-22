//! Search as the person types: every edit reaches `query`, which waits for a pause in
//! typing, cancels the search still in flight and drops answers to older text.
use super::{loading, Bridge};
use crate::adapters::{failed, feed, message, results, Art, Row};
use crate::catalog::Catalog;
use crate::core::{wire, Client, Error};
use crate::{AppWindow, Core, Load};
use futures_util::StreamExt;
use slint::{ComponentHandle, Image, Model, Rgba8Pixel, SharedPixelBuffer};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// How long typing must pause before a search starts.
pub(super) const DEBOUNCE: Duration = Duration::from_millis(250);

/// The search in flight and the songs of the results on screen, by id.
#[derive(Default)]
pub(super) struct State {
    sequence: usize,
    task: Option<tokio::task::JoinHandle<()>>,
    songs: HashMap<String, wire::Song>,
}

pub(super) type Shared = Arc<Mutex<State>>;

/// The song behind a `FoundTrack.id` of the results on screen.
pub(super) fn song(bridge: &Bridge, id: &str) -> Option<wire::Song> {
    bridge.search.lock().unwrap().songs.get(id).cloned()
}

pub(super) fn install(bridge: &Bridge, app: &AppWindow, client: Client, catalog: Catalog) {
    let ui = app.global::<Core>();
    let session = bridge.clone();
    ui.on_search(move |text| session.query(text.as_str(), &client, &catalog));
    let text = ui.get_search_query();
    if !text.is_empty() {
        ui.invoke_search(text);
    }
}

pub(super) fn clear(bridge: &Bridge, ui: &Core<'_>) {
    ui.on_search(|_| {});
    cancel(&mut bridge.search.lock().unwrap());
    clear_rows(ui);
    ui.set_search_query("".into());
}

/// Stop the search in flight and start a new sequence; older answers no longer show.
fn cancel(state: &mut State) -> usize {
    if let Some(task) = state.task.take() {
        task.abort();
    }
    state.songs.clear();
    state.sequence += 1;
    state.sequence
}

fn clear_rows(ui: &Core<'_>) {
    ui.set_search_albums(Default::default());
    ui.set_search_artists(Default::default());
    ui.set_search_songs(Default::default());
    ui.set_search_failures(Default::default());
    ui.set_search_feed(feed(0));
}

impl Bridge {
    fn query(&self, text: &str, client: &Client, catalog: &Catalog) {
        let Some(app) = self.window.upgrade() else {
            return;
        };
        let ui = app.global::<Core>();
        ui.set_search_query(text.into());
        let mut state = self.search.lock().unwrap();
        let sequence = cancel(&mut state);
        let query = text.trim().to_owned();
        if query.is_empty() {
            clear_rows(&ui);
            return;
        }
        // Results of the previous text stay on screen until the new ones arrive.
        if ui.get_search_feed().state != Load::Ready {
            ui.set_search_feed(loading());
        }
        let (rpc, view, library) = (client.clone(), self.clone(), catalog.library().clone());
        state.task = Some(self.runtime.spawn(async move {
            tokio::time::sleep(DEBOUNCE).await;
            let (hits, provider) = tokio::join!(rpc.library_search(&query), rpc.search(&query));
            tracing::debug!(query, "search answered");
            let (shared, covers) = (view.search.clone(), view.clone());
            view.post(move |app| {
                let mut state = shared.lock().unwrap();
                if state.sequence != sequence {
                    return;
                }
                let art = show(app, &mut state, hits, provider, &library);
                state.task = (!art.is_empty()).then(|| covers.load_art(rpc, sequence, art));
            });
        }));
    }
}

type Answer<T> = Result<T, Error>;

fn show(
    app: &AppWindow,
    state: &mut State,
    hits: Answer<Vec<wire::Album>>,
    provider: Answer<wire::Search>,
    library: &[wire::Album],
) -> Vec<Art> {
    let ui = app.global::<Core>();
    let (hits, provider) = match (hits, provider) {
        (Err(e), Err(_)) | (Err(e @ Error::AuthRequired), _) => {
            clear_rows(&ui);
            ui.set_search_feed(failed(e));
            return vec![];
        }
        (Ok(hits), Ok(found)) => (hits, found),
        (Ok(hits), Err(Error::NoSources)) => (hits, wire::Search::default()),
        (Ok(hits), Err(e)) => (
            hits,
            wire::Search {
                failures: vec![unanswered("Sources", e)],
                ..Default::default()
            },
        ),
        (Err(e), Ok(mut found)) => {
            found.failures.push(unanswered("Library", e));
            (vec![], found)
        }
    };
    let rows = results(hits, provider, library);
    state.songs = rows.found.into_iter().map(|s| (s.id.clone(), s)).collect();
    ui.set_search_albums(rows.albums);
    ui.set_search_artists(rows.artists);
    ui.set_search_songs(rows.songs);
    ui.set_search_failures(rows.failures);
    ui.set_search_feed(rows.feed);
    rows.art
}

/// Covers loaded at once for one search; the rows past them keep their tint.
const ART_LIMIT: usize = 36;

impl Bridge {
    /// Load the result rows' covers, four at a time, and paint each into its row while
    /// the same search is on screen.
    fn load_art(
        &self,
        client: Client,
        sequence: usize,
        art: Vec<Art>,
    ) -> tokio::task::JoinHandle<()> {
        let view = self.clone();
        self.runtime.spawn(async move {
            let loads = art.into_iter().take(ART_LIMIT).map(|item| {
                let client = client.clone();
                async move { (client.artwork(&item.reference).await, item) }
            });
            let mut loads = futures_util::stream::iter(loads).buffer_unordered(4);
            while let Some((image, item)) = loads.next().await {
                let Some(image) = image else { continue };
                let shared = view.search.clone();
                view.post(move |app| {
                    if shared.lock().unwrap().sequence == sequence {
                        paint(app, &item, image);
                    }
                });
            }
        })
    }
}

fn paint(app: &AppWindow, item: &Art, image: image::RgbaImage) {
    let buffer = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(
        image.as_raw(),
        image.width(),
        image.height(),
    );
    let art = Image::from_rgba8(buffer);
    let ui = app.global::<Core>();
    match item.row {
        Row::Album => patch(ui.get_search_albums(), item.index, |a| {
            a.art = art;
            a.has_art = true;
        }),
        Row::Artist => patch(ui.get_search_artists(), item.index, |a| {
            a.art = art;
            a.has_art = true;
        }),
        Row::Song => patch(ui.get_search_songs(), item.index, |a| {
            a.art = art;
            a.has_art = true;
        }),
    }
}

fn patch<T: Clone + 'static>(rows: slint::ModelRc<T>, index: usize, change: impl FnOnce(&mut T)) {
    if let Some(mut row) = rows.row_data(index) {
        change(&mut row);
        rows.set_row_data(index, row);
    }
}

/// One failure line for a part of the search that did not answer.
fn unanswered(part: &str, error: Error) -> wire::SourceFailure {
    wire::SourceFailure {
        plugin_id: part.into(),
        failure: wire::Failure {
            code: "player.unanswered".into(),
            message: format!("{part}: {}", message(error)),
            retryable: true,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[tokio::test]
    async fn a_new_edit_cancels_the_waiting_search_and_retires_its_sequence() {
        let mut state = State::default();
        let first = cancel(&mut state);
        let fired = Arc::new(AtomicBool::new(false));
        let flag = fired.clone();
        state.task = Some(tokio::spawn(async move {
            tokio::time::sleep(DEBOUNCE).await;
            flag.store(true, Ordering::SeqCst);
        }));
        state.songs.insert(
            "old".into(),
            serde_json::from_value(serde_json::json!({
            "id":"old","title":"t","artist":"a","sourcePluginId":"p"}))
            .unwrap(),
        );
        tokio::time::sleep(DEBOUNCE / 2).await;
        let second = cancel(&mut state);
        tokio::time::sleep(DEBOUNCE * 2).await;
        assert!(!fired.load(Ordering::SeqCst), "the stale search still ran");
        assert!(second > first && state.task.is_none() && state.songs.is_empty());
    }
}
