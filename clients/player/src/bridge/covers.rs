use super::Bridge;
use crate::{
    core::{wire, Client},
    Album, AppWindow, Core, Nav, Player,
};
use slint::{ComponentHandle, Image, Model, ModelRc, Rgba8Pixel, SharedPixelBuffer};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    rc::Rc,
    sync::Arc,
};

#[derive(Clone)]
pub(super) struct Covers {
    albums: Arc<Vec<wire::Album>>,
    jobs: Rc<RefCell<HashMap<String, tokio::task::JoinHandle<()>>>>,
    bridge: Bridge,
    client: Client,
    viewport: Rc<std::cell::Cell<(usize, usize)>>,
    index: Arc<std::sync::Mutex<HashMap<String, usize>>>,
    slots: Arc<tokio::sync::Semaphore>,
}
impl Covers {
    pub fn new(albums: Arc<Vec<wire::Album>>, bridge: Bridge, client: Client) -> Self {
        Self {
            albums,
            viewport: Rc::new(std::cell::Cell::new((0, 24))),
            jobs: Default::default(),
            bridge,
            client,
            index: Default::default(),
            slots: Arc::new(tokio::sync::Semaphore::new(4)),
        }
    }
    pub fn refresh(&self, app: &AppWindow) {
        let rows = app.global::<Core>().get_albums();
        *self.index.lock().unwrap() = rows
            .iter()
            .enumerate()
            .map(|(i, a)| (a.id.to_string(), i))
            .collect();
        for (id, task) in self.jobs.borrow_mut().drain() {
            task.abort();
            paint(app, &id, None, self.index.lock().unwrap().get(&id).copied());
        }
        let (first, count) = self.viewport.get();
        self.update(app, first, count);
    }
    pub fn update(&self, app: &AppWindow, first: usize, count: usize) {
        self.viewport.set((first, count));
        let ui = app.global::<Core>();
        let mut wanted = HashSet::new();
        for a in ui
            .get_albums()
            .iter()
            .skip(first)
            .take(count.min(64))
            .chain(ui.get_added().iter())
            .chain(ui.get_artist_albums().iter().take(16))
        {
            wanted.insert(a.id.to_string());
        }
        for s in ui.get_home_shelves().iter() {
            for a in s.albums.iter() {
                wanted.insert(a.id.to_string());
            }
        }
        for l in ui.get_listens().iter().take(20) {
            wanted.insert(l.album.id.to_string());
        }
        wanted.insert(ui.get_album().id.to_string());
        wanted.insert(app.global::<Player>().get_album().id.to_string());
        let mut jobs = self.jobs.borrow_mut();
        jobs.retain(|id, task| {
            if wanted.contains(id) {
                true
            } else {
                task.abort();
                paint(app, id, None, self.index.lock().unwrap().get(id).copied());
                false
            }
        });
        for a in self.albums.iter().filter(|a| wanted.contains(&a.id)) {
            let Some(reference) = a.artwork_url.clone() else {
                continue;
            };
            if jobs.contains_key(&a.id) {
                continue;
            }
            let (client, bridge, id, slots) = (
                self.client.clone(),
                self.bridge.clone(),
                a.id.clone(),
                self.slots.clone(),
            );
            let index = self.index.clone();
            jobs.insert(
                a.id.clone(),
                self.bridge.runtime.spawn(async move {
                    let Ok(_permit) = slots.acquire().await else {
                        return;
                    };
                    if !bridge.current() {
                        return;
                    }
                    if let Some(img) = client.artwork(&reference).await {
                        bridge.post(move |app| {
                            let buffer = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(
                                img.as_raw(),
                                img.width(),
                                img.height(),
                            );
                            let row = index.lock().unwrap().get(&id).copied();
                            paint(app, &id, Some(Image::from_rgba8(buffer)), row);
                        });
                    }
                }),
            );
        }
    }
}
fn paint(app: &AppWindow, id: &str, img: Option<Image>, row: Option<usize>) {
    let ui = app.global::<Core>();
    let apply = |a: &mut Album| {
        if a.id != id {
            return false;
        }
        a.has_art = img.is_some();
        a.art = img.clone().unwrap_or_default();
        true
    };
    let rows = |list: ModelRc<Album>| {
        for (i, mut a) in list.iter().enumerate() {
            if apply(&mut a) {
                list.set_row_data(i, a);
            }
        }
    };
    rows(ui.get_added());
    if let Some(i) = row {
        let list = ui.get_albums();
        if let Some(mut a) = list.row_data(i) {
            if apply(&mut a) {
                list.set_row_data(i, a);
            }
        }
    }
    rows(ui.get_artist_albums());
    for s in ui.get_home_shelves().iter() {
        rows(s.albums);
    }
    let listens = ui.get_listens();
    for (i, mut l) in listens.iter().enumerate() {
        if apply(&mut l.album) {
            listens.set_row_data(i, l);
        }
    }
    let mut a = ui.get_album();
    if apply(&mut a) {
        ui.set_album(a);
    }
    let nav = app.global::<Nav>();
    let mut a = nav.get_album();
    if apply(&mut a) {
        nav.set_album(a);
    }
    let p = app.global::<Player>();
    let mut a = p.get_album();
    if apply(&mut a) {
        p.set_album(a);
    }
}
