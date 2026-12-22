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

/// How long typing must pause before the sources are asked. Library matches come from the
/// core alone and show after DEBOUNCE; a source search costs plugin calls the core runs one
/// at a time per source, so it waits until the person has likely stopped typing. Measured
/// 2026-12-22 on a disposable core: a key every 400 ms with a search per key made the last
/// search take 8-36 s against 3 s alone.
pub(super) const SOURCE_PAUSE: Duration = Duration::from_millis(700);

/// The search in flight and the songs of the results on screen, by id.
#[derive(Default)]
pub(super) struct State {
    sequence: usize,
    task: Option<tokio::task::JoinHandle<()>>,
    songs: HashMap<String, wire::Song>,
    /// Cover loads for the results on screen, and the pictures they already asked for.
    art: Vec<tokio::task::JoinHandle<()>>,
    asked: std::collections::HashSet<String>,
}

pub(super) type Shared = Arc<Mutex<State>>;

impl State {
    /// Make `search` the only search in flight: it starts after DEBOUNCE unless another
    /// edit comes first, and gets the sequence its answer must still match.
    pub(super) fn schedule<F>(
        &mut self,
        runtime: &tokio::runtime::Handle,
        search: impl FnOnce(usize) -> F,
    ) -> usize
    where
        F: std::future::Future<Output = ()> + Send + 'static,
    {
        let sequence = cancel(self);
        let run = search(sequence);
        self.task = Some(runtime.spawn(async move {
            tokio::time::sleep(DEBOUNCE).await;
            run.await;
        }));
        sequence
    }

    pub(super) fn current(&self, sequence: usize) -> bool {
        self.sequence == sequence
    }

    /// Load the covers of rows just shown, except pictures this search already asked for:
    /// library rows get theirs with the library answer, not after the sources answer.
    fn start_art(&mut self, bridge: &Bridge, client: Client, sequence: usize, art: Vec<Art>) {
        let fresh: Vec<Art> = art
            .into_iter()
            .filter(|item| self.asked.insert(item.reference.clone()))
            .collect();
        if !fresh.is_empty() {
            self.art.push(bridge.load_art(client, sequence, fresh));
        }
    }
}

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
    for task in state.art.drain(..) {
        task.abort();
    }
    state.asked.clear();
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
        let query = text.trim().to_owned();
        if query.is_empty() {
            cancel(&mut state);
            clear_rows(&ui);
            return;
        }
        // Results of the previous text stay on screen until the new ones arrive.
        if ui.get_search_feed().state != Load::Ready {
            ui.set_search_feed(loading());
        }
        let (rpc, view, library) = (client.clone(), self.clone(), catalog.library().clone());
        state.schedule(&self.runtime, move |sequence| async move {
            // Library matches answer in about 100 ms; sources can take seconds. Show the
            // library as soon as it answers, then everything once the sources do.
            let started = std::time::Instant::now();
            let early = (view.clone(), library.clone(), rpc.clone());
            let own = async {
                let hits = rpc.library_search(&query).await;
                if let Ok(rows) = &hits {
                    let (rows, (view, library, client)) = (rows.clone(), early);
                    let (shared, covers) = (view.search.clone(), view.clone());
                    view.post(move |app| {
                        let mut state = shared.lock().unwrap();
                        if state.current(sequence) {
                            let art = show(app, &mut state, Ok(rows), None, &library);
                            state.start_art(&covers, client, sequence, art);
                        }
                    });
                }
                tracing::debug!(
                    ms = started.elapsed().as_millis() as u64,
                    "library search answered"
                );
                hits
            };
            let sources = async {
                tokio::time::sleep(SOURCE_PAUSE - DEBOUNCE).await;
                rpc.search(&query).await
            };
            let (hits, provider) = tokio::join!(own, sources);
            tracing::debug!(
                ms = started.elapsed().as_millis() as u64,
                "source search answered"
            );
            let (shared, covers) = (view.search.clone(), view.clone());
            view.post(move |app| {
                let mut state = shared.lock().unwrap();
                if !state.current(sequence) {
                    return;
                }
                state.task = None;
                let art = show(app, &mut state, hits, Some(provider), &library);
                state.start_art(&covers, rpc, sequence, art);
            });
        });
    }
}

type Answer<T> = Result<T, Error>;

fn show(
    app: &AppWindow,
    state: &mut State,
    hits: Answer<Vec<wire::Album>>,
    // None while the sources are still searching.
    provider: Option<Answer<wire::Search>>,
    library: &[wire::Album],
) -> Vec<Art> {
    let ui = app.global::<Core>();
    let pending = provider.is_none();
    let (hits, provider) = match (hits, provider.unwrap_or(Ok(wire::Search::default()))) {
        (Err(e), Err(_)) | (Err(e @ Error::AuthRequired), _) => {
            clear_rows(&ui);
            ui.set_search_feed(failed(e));
            return vec![];
        }
        // Sources failed and the library has nothing: the failure is the answer, with retry.
        (Ok(hits), Err(e)) if hits.is_empty() && e != Error::NoSources => {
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
    // The library answered first and found nothing: keep waiting for the sources.
    if pending && hits.is_empty() {
        return vec![];
    }
    let rows = results(hits, provider, library);
    state.songs = rows.found.into_iter().map(|s| (s.id.clone(), s)).collect();
    // Rows already on screen keep the covers they painted.
    keep_art(
        &ui.get_search_albums(),
        &rows.albums,
        |a| (a.id.clone(), a.art.clone(), a.has_art),
        |a, art| {
            a.art = art;
            a.has_art = true;
        },
    );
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
        let queued = std::time::Instant::now();
        self.runtime.spawn(async move {
            let loads = art.into_iter().take(ART_LIMIT).map(|item| {
                let client = client.clone();
                async move {
                    let start = queued.elapsed();
                    let image = client.artwork(&item.reference).await;
                    (image, item, start)
                }
            });
            let mut loads = futures_util::stream::iter(loads).buffer_unordered(4);
            while let Some((image, item, start)) = loads.next().await {
                let loaded = queued.elapsed();
                let Some(image) = image else {
                    tracing::debug!(id = %item.id, "search cover failed");
                    continue;
                };
                let shared = view.search.clone();
                view.post(move |app| {
                    if shared.lock().unwrap().current(sequence) {
                        paint(app, &item, image);
                        tracing::debug!(
                            id = %item.id,
                            started_ms = start.as_millis() as u64,
                            loaded_ms = loaded.as_millis() as u64,
                            painted_ms = queued.elapsed().as_millis() as u64,
                            "search cover painted"
                        );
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
        Row::Album => patch(
            ui.get_search_albums(),
            item.index,
            &item.id,
            |a| a.id.clone(),
            |a| {
                a.art = art;
                a.has_art = true;
            },
        ),
        Row::Artist => patch(
            ui.get_search_artists(),
            item.index,
            &item.id,
            |a| a.id.clone(),
            |a| {
                a.art = art;
                a.has_art = true;
            },
        ),
        Row::Song => patch(
            ui.get_search_songs(),
            item.index,
            &item.id,
            |a| a.id.clone(),
            |a| {
                a.art = art;
                a.has_art = true;
            },
        ),
    }
}

/// Copy painted covers from rows on screen to the same rows (by id) in their replacement.
fn keep_art<T: Clone + 'static>(
    old: &slint::ModelRc<T>,
    new: &slint::ModelRc<T>,
    read: impl Fn(&T) -> (slint::SharedString, Image, bool),
    write: impl Fn(&mut T, Image),
) {
    let painted: HashMap<_, _> = old
        .iter()
        .map(|row| read(&row))
        .filter(|(_, _, has)| *has)
        .map(|(id, art, _)| (id, art))
        .collect();
    for i in 0..new.row_count() {
        let Some(mut row) = new.row_data(i) else {
            continue;
        };
        if let Some(art) = painted.get(&read(&row).0) {
            write(&mut row, art.clone());
            new.set_row_data(i, row);
        }
    }
}

/// Change the row whose id is `id`, wherever it sits now; `index` is where it was made.
fn patch<T: Clone + 'static>(
    rows: slint::ModelRc<T>,
    index: usize,
    id: &str,
    row_id: impl Fn(&T) -> slint::SharedString,
    change: impl FnOnce(&mut T),
) {
    let at = match rows.row_data(index) {
        Some(row) if row_id(&row) == id => Some(index),
        _ => rows.iter().position(|row| row_id(&row) == id),
    };
    if let Some(i) = at {
        let mut row = rows.row_data(i).expect("row");
        change(&mut row);
        rows.set_row_data(i, row);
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
pub(super) mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Type `text` one character at a time, `gap` apart, as the field's edits do.
    pub(in crate::bridge) async fn type_text(
        state: &Shared,
        text: &str,
        gap: Duration,
        search: impl Fn(
            usize,
            String,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>,
    ) -> usize {
        let mut last = 0;
        for end in 1..=text.len() {
            let prefix = text[..end].to_owned();
            let run = &search;
            last = state
                .lock()
                .unwrap()
                .schedule(&tokio::runtime::Handle::current(), |seq| run(seq, prefix));
            tokio::time::sleep(gap).await;
        }
        last
    }

    #[tokio::test]
    async fn fast_typing_sends_one_search_for_the_last_text() {
        let state: Shared = Default::default();
        let sent = Arc::new(Mutex::new(Vec::new()));
        let log = sent.clone();
        let last = type_text(&state, "rain", Duration::from_millis(60), move |seq, q| {
            let log = log.clone();
            Box::pin(async move { log.lock().unwrap().push((seq, q)) })
        })
        .await;
        tokio::time::sleep(DEBOUNCE * 2).await;
        assert_eq!(*sent.lock().unwrap(), [(last, "rain".to_owned())]);
        assert!(state.lock().unwrap().current(last));
    }

    #[tokio::test]
    async fn a_pause_longer_than_the_debounce_sends_each_text() {
        let state: Shared = Default::default();
        let count = Arc::new(AtomicUsize::new(0));
        let seen = count.clone();
        type_text(&state, "ab", DEBOUNCE * 2, move |_, _| {
            let seen = seen.clone();
            Box::pin(async move {
                seen.fetch_add(1, Ordering::SeqCst);
            })
        })
        .await;
        assert_eq!(count.load(Ordering::SeqCst), 2);
        let older = cancel(&mut state.lock().unwrap());
        assert!(!state.lock().unwrap().current(older - 1));
    }
}
