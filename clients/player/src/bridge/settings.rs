//! Settings rows below the core row, read from the core. A row the core cannot back yet
//! stays visible with `available: false`; the device name is read-only (no rename RPC).
use super::Bridge;
use crate::adapters::{message, model};
use crate::core::{wire, Client, Error};
use crate::{AppWindow, Core, Setting};
use slint::ComponentHandle;

type Answer<T> = Result<T, Error>;

/// What the core said about the account, its sources and its speakers.
pub(super) struct Facts {
    pub accounts: Answer<Vec<wire::Account>>,
    pub plugins: Answer<Vec<wire::Plugin>>,
    pub priority: Answer<Vec<String>>,
    /// Each output plugin's name and how many rooms it reaches.
    pub speakers: Vec<(String, Answer<usize>)>,
}

impl Facts {
    pub(super) async fn read(client: &Client) -> Self {
        let (accounts, plugins, settings) = tokio::join!(
            client.accounts(),
            client.plugins(),
            client.account_settings()
        );
        let mut speakers = Vec::new();
        for plugin in plugins.iter().flatten().filter(|p| has(p, "output")) {
            let rooms = client
                .output_targets(&plugin.id)
                .await
                .map(|t| t.groups.iter().map(|g| g.rooms.len()).sum::<usize>());
            speakers.push((plugin.name.clone(), rooms));
        }
        Self {
            accounts,
            plugins,
            priority: settings.map(|s| s.source_priority),
            speakers,
        }
    }
}

fn has(plugin: &wire::Plugin, capability: &str) -> bool {
    plugin.capabilities.iter().any(|c| c == capability)
}

fn row(group: &str, label: &str, value: &str, icon: &str, available: bool) -> Setting {
    Setting {
        group: group.into(),
        label: label.into(),
        value: value.into(),
        icon: icon.into(),
        available,
        action: Default::default(),
    }
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

fn source_state(p: &wire::Plugin) -> String {
    match (p.status.as_str(), p.configured) {
        ("live", true) => "Connected".into(),
        (_, false) => "Needs setup".into(),
        ("starting" | "restarting", _) => "Starting".into(),
        _ => p.reason.clone().unwrap_or_else(|| "Stopped".into()),
    }
}

/// The rows in screen order. Pure, so the mapping is tested without a core.
pub(super) fn rows(facts: &Facts, device: &str) -> Vec<Setting> {
    let mut rows = Vec::new();
    let account = match &facts.accounts {
        Ok(list) if list.len() == 1 => row("Account", "Account", &list[0].name, "person", true),
        Ok(list) => {
            let value = format!("One of {} accounts", list.len());
            row("Account", "Account", &value, "person", true)
        }
        Err(e) => row("Account", "Account", message(*e), "person", false),
    };
    rows.push(account);
    rows.push(Setting {
        action: "pair".into(),
        ..row("Account", "Pair a new device", "Show a code", "phone", true)
    });
    match &facts.plugins {
        Ok(plugins) => {
            let sources: Vec<_> = plugins.iter().filter(|p| has(p, "source")).collect();
            for p in &sources {
                rows.push(row("Sources", &p.name, &source_state(p), "fetch", true));
            }
            if sources.is_empty() {
                rows.push(row("Sources", "Sources", "None installed", "fetch", true));
            }
            let order = match &facts.priority {
                Ok(ids) if ids.is_empty() => Ok("Not set".to_owned()),
                Ok(ids) => Ok(ids
                    .iter()
                    .map(|id| {
                        let name = plugins.iter().find(|p| &p.id == id).map(|p| &p.name);
                        name.unwrap_or(id).as_str()
                    })
                    .collect::<Vec<_>>()
                    .join(", ")),
                Err(e) => Err(message(*e).to_owned()),
            };
            let (value, ok) = match order {
                Ok(v) => (v, true),
                Err(v) => (v, false),
            };
            rows.push(row(
                "Sources",
                "Source order for equal quality",
                &value,
                "sort",
                ok,
            ));
        }
        Err(e) => rows.push(row("Sources", "Sources", message(*e), "fetch", false)),
    }
    for (name, rooms) in &facts.speakers {
        let (value, ok) = match rooms {
            Ok(n) => (plural(*n, "room", "rooms"), true),
            // The core answered; its output plugin could not reach any speaker.
            Err(Error::Unreachable | Error::Timeout) => ("No speakers found".to_owned(), false),
            Err(e) => (message(*e).to_owned(), false),
        };
        rows.push(row("Speakers", name, &value, "speaker", ok));
    }
    let name = if device.is_empty() {
        "This phone"
    } else {
        device
    };
    rows.push(row("This device", "Name", name, "laptop", true));
    let later = "Not available yet";
    rows.push(row(
        "This device",
        "Kept on this device",
        later,
        "pin",
        false,
    ));
    rows.push(row(
        "This device",
        "Sleep timer fade",
        later,
        "volume",
        false,
    ));
    rows
}

pub(super) fn clear(ui: &Core<'_>) {
    ui.on_settings_action(|_| {});
    ui.set_settings(Default::default());
    ui.set_settings_message("".into());
}

pub(super) fn install(bridge: &Bridge, app: &AppWindow, client: Client) {
    let ui = app.global::<Core>();
    clear(&ui);
    let (view, rpc) = (bridge.clone(), client.clone());
    ui.on_settings_action(move |action| match action.as_str() {
        "pair" => view.pair(rpc.clone()),
        other => tracing::warn!(action = other, "unknown settings action"),
    });
    let view = bridge.clone();
    bridge.runtime.spawn(async move {
        let facts = Facts::read(&client).await;
        let device = client.device_name.clone();
        view.post(move |app| {
            app.global::<Core>()
                .set_settings(model(rows(&facts, &device)));
        });
    });
}

/// The pairing note, with the code's expiry in local time.
pub(super) fn pairing_note(code: &wire::PairingCode) -> String {
    let until = chrono::DateTime::parse_from_rfc3339(&code.expires_at)
        .map(|t| {
            t.with_timezone(&chrono::Local)
                .format(" before %H:%M")
                .to_string()
        })
        .unwrap_or_default();
    format!(
        "Pairing code {}. On the new device, connect to this core and type the code{until}.",
        code.code
    )
}

impl Bridge {
    fn pair(&self, client: Client) {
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
            view.post(move |app| app.global::<Core>().set_settings_message(note.into()));
        });
    }
}

#[cfg(test)]
mod tests;
