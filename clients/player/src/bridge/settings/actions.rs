//! What each Settings action does: pair, source-order and rename.
use super::super::Bridge;
use super::{next_order, order_names, pairing_note, source_order, Name};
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

    /// Move the first source to the end of the equal-quality order. A change made
    /// elsewhere in between is read again and the tap applied to it, once.
    pub(in crate::bridge) fn reorder(&self, client: Client, name: Name) {
        let view = self.clone();
        self.runtime.spawn(async move {
            let mut result = Err(Error::Changed);
            for _ in 0..2 {
                result = async {
                    let (settings, plugins) =
                        tokio::join!(client.account_settings(), client.plugins());
                    let (settings, plugins) = (settings?, plugins?);
                    let next = next_order(&source_order(&settings.source_priority, &plugins));
                    client.set_source_priority(settings.revision, &next).await?;
                    Ok(order_names(&next, &plugins))
                }
                .await;
                if !matches!(result, Err(Error::Changed)) {
                    break;
                }
            }
            view.note(match result {
                Ok(names) => format!("Equal-quality sources now go in this order: {names}."),
                Err(e) => format!("Could not change the source order. {}", message(e)),
            });
            view.reload(client, name);
        });
    }

    /// Rename this device on the core, then keep the accepted name on this device too.
    pub(in crate::bridge) fn rename(&self, client: Client, name: Name, text: String) {
        let view = self.clone();
        self.runtime.spawn(async move {
            let result = client.rename_device(&text).await;
            let note = match &result {
                Ok(renamed) => {
                    *name.lock().unwrap() = renamed.clone();
                    if let Err(e) = Device::local().and_then(|d| d.rename(&client, renamed)) {
                        tracing::warn!(?e, "could not save the new device name locally");
                    }
                    format!("This device is now called {renamed}.")
                }
                Err(e) => format!("Could not rename this device. {}", message(*e)),
            };
            if let Ok(renamed) = result {
                view.post(move |app| {
                    app.global::<Core>()
                        .set_this_device_name(renamed.as_str().into())
                });
            }
            view.note(note);
            view.reload(client, name);
        });
    }
}
