//! What each Settings action does: pair, move a source and rename.
use super::super::Bridge;
use super::pending::{names, show, Edits, Shared, SOURCE_ORDER};
use super::{moved, pairing_note};
use crate::adapters::{message, model};
use crate::core::{Client, Device, Error};
use crate::Core;
use slint::{ComponentHandle, SharedString};
use std::sync::Arc;

impl Bridge {
    pub(in crate::bridge) fn pair(&self, client: Client) {
        if let Some(app) = self.window.upgrade() {
            app.global::<Core>()
                .set_settings_message("Making a pairing code…".into());
        }
        let view = self.clone();
        self.runtime.spawn(async move {
            let note = match client.pairing_code().await {
                Ok(code) => pairing_note(&code),
                Err(e) => format!("Could not make a pairing code. {}", message(e)),
            };
            view.note(note);
        });
    }
}

/// The queue of saves: tokio's lock is fair, so they reach the core in the order made.
pub(super) type Turns = Arc<tokio::sync::Mutex<()>>;

/// Draw the open source order list.
pub(super) fn draw_order(ui: &Core<'_>, edits: &Edits) {
    let names = edits.order.iter().map(|(_, name)| SharedString::from(name));
    ui.set_source_order(model(names));
}

/// What an edited row needs to save itself.
#[derive(Clone)]
pub(super) struct Save {
    view: Bridge,
    client: Client,
    edits: Shared,
    turns: Turns,
}

impl Save {
    pub(super) fn new(view: &Bridge, client: &Client, edits: &Shared, turns: &Turns) -> Self {
        Self {
            view: view.clone(),
            client: client.clone(),
            edits: edits.clone(),
            turns: turns.clone(),
        }
    }

    /// Show `value` on the row with `action` now and hold it while `save` runs; `save`
    /// answers the note to show. Then the row shows what the core has: the new value, or
    /// after a refusal the old one. A later save of the same row takes its place, and a
    /// save still waiting for its turn by then is never sent.
    fn run<F>(self, action: &'static str, value: String, save: F)
    where
        F: std::future::Future<Output = String> + Send + 'static,
    {
        let Some(app) = self.view.window.upgrade() else {
            return;
        };
        let ticket = self.edits.lock().unwrap().begin(action, &value);
        show(&app.global::<Core>().get_settings(), action, &value);
        self.view.runtime.clone().spawn(async move {
            let _turn = self.turns.lock().await;
            if !self.edits.lock().unwrap().holds(action, ticket) {
                return;
            }
            let note = save.await;
            let view = self.view.clone();
            view.post(move |app| {
                let ui = app.global::<Core>();
                {
                    let mut edits = self.edits.lock().unwrap();
                    let Some(shown) = edits.end(action, ticket) else {
                        return;
                    };
                    show(&ui.get_settings(), action, &shown);
                    draw_order(&ui, &edits);
                }
                ui.set_settings_message(note.into());
                self.view.reload(self.client, self.edits);
            });
        });
    }

    /// Move the source at `from` one place in the equal-quality order. The whole order on
    /// screen is saved, so a change made elsewhere in between is read again and replaced
    /// by the order the person sees, once.
    pub(super) fn move_source(self, from: usize, up: bool) {
        let Some(app) = self.view.window.upgrade() else {
            return;
        };
        let order = {
            let mut edits = self.edits.lock().unwrap();
            let Some(order) = moved(&edits.order, from, up) else {
                return;
            };
            edits.order = order.clone();
            draw_order(&app.global::<Core>(), &edits);
            order
        };
        let (rpc, edits, shown) = (self.client.clone(), self.edits.clone(), names(&order));
        self.run(SOURCE_ORDER, shown.clone(), async move {
            let ids: Vec<String> = order.iter().map(|(id, _)| id.clone()).collect();
            let mut result = Err(Error::Changed);
            for _ in 0..2 {
                result = async {
                    let revision = rpc.account_settings().await?.revision;
                    rpc.set_source_priority(revision, &ids).await
                }
                .await;
                if !matches!(result, Err(Error::Changed)) {
                    break;
                }
            }
            match result {
                Ok(_) => {
                    edits.lock().unwrap().accept(order);
                    format!("Equal-quality sources now go in this order: {shown}.")
                }
                Err(e) => format!("Could not change the source order. {}", message(e)),
            }
        });
    }

    /// Rename this device on the core, then keep the accepted name on this device too.
    pub(super) fn rename(self, text: String) {
        let (rpc, edits, view) = (self.client.clone(), self.edits.clone(), self.view.clone());
        self.run("rename", text.trim().to_owned(), async move {
            match rpc.rename_device(&text).await {
                Ok(renamed) => {
                    edits.lock().unwrap().name = renamed.clone();
                    if let Err(e) = Device::local().and_then(|d| d.rename(&rpc, &renamed)) {
                        tracing::warn!(?e, "could not save the new device name locally");
                    }
                    let shown = renamed.clone();
                    view.post(move |app| {
                        app.global::<Core>()
                            .set_this_device_name(shown.as_str().into())
                    });
                    format!("This device is now called {renamed}.")
                }
                Err(e) => format!("Could not rename this device. {}", message(e)),
            }
        });
    }
}
