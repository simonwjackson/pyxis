//! Settings rows below the core row, read from the core.
//!
//! A row looks tappable only when it has an action (ui/settings.slint, SettingLook), so
//! rows are made by three constructors: `info` shows a fact, `unbacked` shows a row the
//! core cannot back yet (dimmed), and `act` is the only one that sets an action. Every
//! action it may set is in ACTIONS, and `actions.rs` handles each of them.
use super::Bridge;
use crate::adapters::{message, model};
use crate::core::cores::Current;
use crate::core::{wire, Client, Error};
use crate::{AppWindow, Core, Setting};
use slint::ComponentHandle;
use std::sync::{Arc, Mutex};

mod actions;
mod pending;

type Answer<T> = Result<T, Error>;

/// Every action a row can carry. A tap hands it to `Core.settings-action`, except two
/// that open in place: `rename` arrives through `Core.settings-edit`, and `source-order`
/// opens the list whose arrows call `Core.move-source`.
pub(super) const ACTIONS: [&str; 3] = ["pair", pending::SOURCE_ORDER, "rename"];

/// What the core said about the account, its sources and its speakers.
pub(super) struct Facts {
    pub accounts: Answer<Vec<wire::Account>>,
    pub plugins: Answer<Vec<wire::Plugin>>,
    pub priority: Answer<Vec<String>>,
    /// Each output plugin's name and how many rooms it reaches.
    pub speakers: Vec<(String, Answer<usize>)>,
    /// The cores of the account this device knows, and the one in use (PD14).
    pub cores: Current,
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
            cores: client.cores().current(),
        }
    }
}

fn has(plugin: &wire::Plugin, capability: &str) -> bool {
    plugin.capabilities.iter().any(|c| c == capability)
}

fn setting(group: &str, label: &str, value: &str, icon: &str, available: bool) -> Setting {
    Setting {
        group: group.into(),
        label: label.into(),
        value: value.into(),
        icon: icon.into(),
        available,
        action: Default::default(),
    }
}

/// A fact from the core. Never tappable.
fn info(group: &str, label: &str, value: &str, icon: &str) -> Setting {
    setting(group, label, value, icon, true)
}

/// A row the core cannot back now (no RPC, or the read failed). Dimmed, never tappable.
fn unbacked(group: &str, label: &str, value: &str, icon: &str) -> Setting {
    setting(group, label, value, icon, false)
}

/// The only way a row gets an action.
fn act(group: &str, label: &str, value: &str, icon: &str, action: &str) -> Setting {
    debug_assert!(
        ACTIONS.contains(&action),
        "unhandled settings action {action}"
    );
    Setting {
        action: action.into(),
        ..info(group, label, value, icon)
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

/// The source ids in priority order: the saved priority first, then any source it omits.
pub(super) fn source_order(priority: &[String], plugins: &[wire::Plugin]) -> Vec<String> {
    let sources: Vec<&wire::Plugin> = plugins.iter().filter(|p| has(p, "source")).collect();
    let mut order: Vec<String> = priority
        .iter()
        .filter(|id| sources.iter().any(|p| &p.id == *id))
        .cloned()
        .collect();
    for p in &sources {
        if !order.contains(&p.id) {
            order.push(p.id.clone());
        }
    }
    order
}

/// `order` with the item at `from` moved one place, up or down. `None` when there is no
/// such item or no place to go. Neighbour moves reach every order.
pub(super) fn moved<T: Clone>(order: &[T], from: usize, up: bool) -> Option<Vec<T>> {
    let to = if up { from.checked_sub(1)? } else { from + 1 };
    if from.max(to) >= order.len() {
        return None;
    }
    let mut next = order.to_vec();
    next.swap(from, to);
    Some(next)
}

pub(super) fn order_names(order: &[String], plugins: &[wire::Plugin]) -> String {
    order
        .iter()
        .map(|id| {
            let name = plugins.iter().find(|p| &p.id == id).map(|p| &p.name);
            name.unwrap_or(id).as_str()
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn sources(rows: &mut Vec<Setting>, facts: &Facts) {
    let plugins = match &facts.plugins {
        Ok(plugins) => plugins,
        Err(e) => return rows.push(unbacked("Sources", "Sources", message(*e), "fetch")),
    };
    let listed: Vec<_> = plugins.iter().filter(|p| has(p, "source")).collect();
    for p in &listed {
        rows.push(info("Sources", &p.name, &source_state(p), "fetch"));
    }
    if listed.is_empty() {
        rows.push(info("Sources", "Sources", "None installed", "fetch"));
    }
    let label = "Source order for equal quality";
    rows.push(match &facts.priority {
        Ok(priority) => {
            let order = source_order(priority, plugins);
            let value = order_names(&order, plugins);
            match order.len() {
                0 => info("Sources", label, "No sources", "sort"),
                1 => info("Sources", label, &value, "sort"),
                _ => act("Sources", label, &value, "sort", pending::SOURCE_ORDER),
            }
        }
        Err(e) => unbacked("Sources", label, message(*e), "sort"),
    });
}

/// One read-only row per core: its name, and "In use" or its address (PD14).
fn cores(rows: &mut Vec<Setting>, current: &Current) {
    for core in &current.known {
        let value = if core.url == current.url {
            "In use"
        } else {
            core.url
                .split_once("://")
                .map_or(core.url.as_str(), |(_, rest)| rest)
        };
        rows.push(info("Cores", &core.name(), value, "desktop"));
    }
}

/// The rows in screen order. Pure, so the mapping is tested without a core.
pub(super) fn rows(facts: &Facts, device: &str) -> Vec<Setting> {
    let mut rows = Vec::new();
    rows.push(match &facts.accounts {
        Ok(list) if list.len() == 1 => info("Account", "Account", &list[0].name, "person"),
        Ok(list) => {
            let value = format!("One of {} accounts", list.len());
            info("Account", "Account", &value, "person")
        }
        Err(e) => unbacked("Account", "Account", message(*e), "person"),
    });
    rows.push(act(
        "Account",
        "Pair a new device",
        "Show a code",
        "phone",
        "pair",
    ));
    cores(&mut rows, &facts.cores);
    sources(&mut rows, facts);
    for (name, rooms) in &facts.speakers {
        rows.push(match rooms {
            Ok(n) => info("Speakers", name, &plural(*n, "room", "rooms"), "speaker"),
            // The core answered; its output plugin could not reach any speaker.
            Err(Error::Unavailable) => unbacked("Speakers", name, "No speakers found", "speaker"),
            Err(e) => unbacked("Speakers", name, message(*e), "speaker"),
        });
    }
    let name = if device.is_empty() {
        "This phone"
    } else {
        device
    };
    rows.push(act("This device", "Name", name, "laptop", "rename"));
    let later = "Not available yet";
    rows.push(unbacked("This device", "Kept on this device", later, "pin"));
    rows.push(unbacked("This device", "Sleep timer fade", later, "volume"));
    rows
}

pub(super) fn clear(ui: &Core<'_>) {
    ui.on_settings_action(|_| {});
    ui.on_settings_edit(|_, _| {});
    ui.on_move_source(|_, _| {});
    ui.set_settings(Default::default());
    ui.set_source_order(Default::default());
    ui.set_settings_message("".into());
}

pub(super) fn install(bridge: &Bridge, app: &AppWindow, client: Client) {
    let ui = app.global::<Core>();
    clear(&ui);
    let edits: pending::Shared =
        Arc::new(Mutex::new(pending::Edits::new(client.device_name.clone())));
    // Saves run one at a time, in the order they were made.
    let turns = actions::Turns::default();
    let (view, rpc) = (bridge.clone(), client.clone());
    ui.on_settings_action(move |action| match action.as_str() {
        "pair" => view.pair(rpc.clone()),
        other => tracing::warn!(action = other, "unknown settings action"),
    });
    let save = actions::Save::new(bridge, &client, &edits, &turns);
    ui.on_move_source(move |from, up| {
        if let Ok(from) = usize::try_from(from) {
            save.clone().move_source(from, up);
        }
    });
    let save = actions::Save::new(bridge, &client, &edits, &turns);
    ui.on_settings_edit(move |action, text| match action.as_str() {
        "rename" => save.clone().rename(text.to_string()),
        other => tracing::warn!(action = other, "unknown settings edit"),
    });
    bridge.reload(client.clone(), edits.clone());
    // The core rows and the speakers follow a switch of core (PD14).
    let (view, mut changes) = (bridge.clone(), client.cores().subscribe());
    changes.mark_unchanged();
    bridge.runtime.spawn(async move {
        while changes.changed().await.is_ok() && view.current() {
            changes.mark_unchanged();
            view.reload(client.clone(), edits.clone());
        }
    });
}

impl Bridge {
    /// Read the facts again and redraw the rows, keeping the values of saves in flight.
    /// A save that begins or ends meanwhile makes this read stale; its end reads again.
    fn reload(&self, client: Client, edits: pending::Shared) {
        let view = self.clone();
        let epoch = edits.lock().unwrap().epoch();
        self.runtime.spawn(async move {
            let facts = Facts::read(&client).await;
            view.post(move |app| {
                let mut state = edits.lock().unwrap();
                if state.epoch() != epoch {
                    return;
                }
                if let (Ok(plugins), Ok(priority)) = (&facts.plugins, &facts.priority) {
                    state.read(
                        source_order(priority, plugins)
                            .into_iter()
                            .map(|id| (id.clone(), order_names(&[id], plugins)))
                            .collect(),
                    );
                }
                let ui = app.global::<Core>();
                ui.set_settings(model(state.overlay(rows(&facts, &state.name))));
                actions::draw_order(&ui, &state);
            });
        });
    }

    fn note(&self, text: String) {
        self.post(move |app| app.global::<Core>().set_settings_message(text.into()));
    }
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

#[cfg(test)]
mod tests;
