//! What each Settings action does: pair, source-order and rename.
use super::super::Bridge;
use super::pending::{show, Shared};
use super::{next_order, order_names, pairing_note, source_order};
use crate::adapters::message;
use crate::core::{Client, Device, Error};
use crate::Core;
use slint::ComponentHandle;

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

    /// Show `value` on the row with `action` now and hold it while `save` runs. A refusal
    /// puts the shown value back and says why; either way the rows are read again after.
    fn save<F>(&self, client: Client, edits: Shared, action: &'static str, value: String, save: F)
    where
        F: std::future::Future<Output = Result<(String, String), String>> + Send + 'static,
    {
        let Some(app) = self.window.upgrade() else {
            return;
        };
        edits.lock().unwrap().begin(action, &value);
        let before = show(&app.global::<Core>().get_settings(), action, &value);
        let view = self.clone();
        self.runtime.spawn(async move {
            let result = save.await;
            let (state, again) = (edits.clone(), view.clone());
            view.post(move |app| {
                let ui = app.global::<Core>();
                state.lock().unwrap().end(action);
                let note = match result {
                    Ok((shown, note)) => {
                        show(&ui.get_settings(), action, &shown);
                        note
                    }
                    Err(note) => {
                        if let Some(before) = before {
                            show(&ui.get_settings(), action, &before);
                        }
                        note
                    }
                };
                ui.set_settings_message(note.into());
                again.reload(client, state);
            });
        });
    }

    /// Move the first source to the end of the equal-quality order. A change made
    /// elsewhere in between is read again and the tap applied to it, once.
    pub(in crate::bridge) fn reorder(&self, client: Client, edits: Shared) {
        let shown = {
            let state = edits.lock().unwrap();
            let mut order = state.order.clone();
            if !order.is_empty() {
                order.rotate_left(1);
            }
            order
                .into_iter()
                .map(|(_, name)| name)
                .collect::<Vec<_>>()
                .join(", ")
        };
        let rpc = client.clone();
        self.save(client, edits, "source-order", shown, async move {
            let mut result = Err(Error::Changed);
            for _ in 0..2 {
                result = async {
                    let (settings, plugins) = tokio::join!(rpc.account_settings(), rpc.plugins());
                    let (settings, plugins) = (settings?, plugins?);
                    let next = next_order(&source_order(&settings.source_priority, &plugins));
                    rpc.set_source_priority(settings.revision, &next).await?;
                    Ok(order_names(&next, &plugins))
                }
                .await;
                if !matches!(result, Err(Error::Changed)) {
                    break;
                }
            }
            match result {
                Ok(names) => {
                    let note = format!("Equal-quality sources now go in this order: {names}.");
                    Ok((names, note))
                }
                Err(e) => Err(format!("Could not change the source order. {}", message(e))),
            }
        });
    }

    /// Rename this device on the core, then keep the accepted name on this device too.
    pub(in crate::bridge) fn rename(&self, client: Client, edits: Shared, text: String) {
        let (rpc, state, view) = (client.clone(), edits.clone(), self.clone());
        let typed = text.trim().to_owned();
        self.save(client, edits, "rename", typed, async move {
            match rpc.rename_device(&text).await {
                Ok(renamed) => {
                    state.lock().unwrap().name = renamed.clone();
                    if let Err(e) = Device::local().and_then(|d| d.rename(&rpc, &renamed)) {
                        tracing::warn!(?e, "could not save the new device name locally");
                    }
                    let shown = renamed.clone();
                    view.post(move |app| {
                        app.global::<Core>()
                            .set_this_device_name(shown.as_str().into())
                    });
                    let note = format!("This device is now called {renamed}.");
                    Ok((renamed, note))
                }
                Err(e) => Err(format!("Could not rename this device. {}", message(e))),
            }
        });
    }
}
