//! A Settings row shows its new value the moment the person saves or taps, and keeps it
//! while the core works. Only a refusal puts the old value back. Every editable row goes
//! through here: `begin` holds the value against rows re-read meanwhile, `end` lets go of
//! it once the core answered. A later save of the same row takes the hold over, and rows
//! read before a save began or ended are stale, so they never reach the screen.
use crate::Setting;
use slint::{Model, ModelRc};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

pub(in crate::bridge) const SOURCE_ORDER: &str = "source-order";

/// One source: its id and its name.
pub(in crate::bridge) type Source = (String, String);

/// What Settings knows between reads: the values the core accepted, the source order on
/// screen, and the values shown for saves still running, by row action.
#[derive(Default)]
pub(in crate::bridge) struct Edits {
    /// This device's name on the core.
    pub name: String,
    /// The sources in the order the list shows.
    pub order: Vec<Source>,
    /// The order the core has.
    accepted: Vec<Source>,
    pending: HashMap<&'static str, (u64, String)>,
    /// Counts every begin and end; a read that spans one of them is stale.
    epoch: u64,
}

pub(in crate::bridge) type Shared = Arc<Mutex<Edits>>;

impl Edits {
    pub fn new(name: String) -> Self {
        Self {
            name,
            ..Default::default()
        }
    }

    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    /// A save for `action` started: `value` shows until its `end`, whatever is re-read.
    /// The ticket names this save.
    pub fn begin(&mut self, action: &'static str, value: &str) -> u64 {
        self.epoch += 1;
        self.pending.insert(action, (self.epoch, value.into()));
        self.epoch
    }

    /// Whether `ticket` is the latest save of `action`.
    pub fn holds(&self, action: &str, ticket: u64) -> bool {
        self.pending.get(action).is_some_and(|(t, _)| *t == ticket)
    }

    /// The core answered the save `ticket`: the value it has now, to show. `None` when a
    /// later save of the same row holds it.
    pub fn end(&mut self, action: &str, ticket: u64) -> Option<String> {
        if !self.holds(action, ticket) {
            return None;
        }
        self.pending.remove(action);
        self.epoch += 1;
        if action == SOURCE_ORDER {
            self.order = self.accepted.clone();
            return Some(names(&self.accepted));
        }
        Some(self.name.clone())
    }

    /// The core has this order now.
    pub fn accept(&mut self, order: Vec<Source>) {
        self.accepted = order;
    }

    /// The order as just read. While a save runs, the list keeps what the person chose.
    pub fn read(&mut self, order: Vec<Source>) {
        if !self.pending.contains_key(SOURCE_ORDER) {
            self.order = order.clone();
            self.accepted = order;
        }
    }

    /// Rows read from the core, with the values of saves still running on top.
    pub fn overlay(&self, mut rows: Vec<Setting>) -> Vec<Setting> {
        for row in &mut rows {
            if let Some((_, value)) = self.pending.get(row.action.as_str()) {
                row.value = value.as_str().into();
            }
        }
        rows
    }
}

/// The names in order, as the source order row shows them.
pub(in crate::bridge) fn names(order: &[Source]) -> String {
    let names: Vec<&str> = order.iter().map(|(_, name)| name.as_str()).collect();
    names.join(", ")
}

/// Put `value` on the row with `action` in the model on screen.
pub(in crate::bridge) fn show(rows: &ModelRc<Setting>, action: &str, value: &str) {
    let Some(index) = rows.iter().position(|row| row.action == action) else {
        return;
    };
    if let Some(mut row) = rows.row_data(index) {
        row.value = value.into();
        rows.set_row_data(index, row);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::model;

    fn row(label: &str, value: &str, action: &str) -> Setting {
        Setting {
            label: label.into(),
            value: value.into(),
            action: action.into(),
            available: true,
            ..Default::default()
        }
    }

    fn order(ids: &str) -> Vec<Source> {
        ids.chars()
            .map(|c| (c.to_string(), c.to_uppercase().to_string()))
            .collect()
    }

    #[test]
    fn a_saved_value_shows_at_once_survives_a_reread_and_goes_back_only_on_refusal() {
        let screen = model([
            row("Name", "Old phone", "rename"),
            row("Account", "default", ""),
        ]);
        let mut edits = Edits::new("Old phone".into());

        // Enter: the typed name shows before any answer.
        let save = edits.begin("rename", "New phone");
        show(&screen, "rename", "New phone");
        assert_eq!(screen.row_data(0).unwrap().value, "New phone");

        // Rows re-read while the save runs still carry the old name: the typed one stays.
        let reread = edits.overlay(vec![row("Name", "Old phone", "rename")]);
        assert_eq!(reread[0].value, "New phone");

        // The core refuses: the old name comes back.
        assert_eq!(edits.end("rename", save).as_deref(), Some("Old phone"));
        assert_eq!(
            edits.overlay(vec![row("Name", "Old phone", "rename")])[0].value,
            "Old phone"
        );
        show(&screen, "missing", "x");
    }

    #[test]
    fn a_second_move_keeps_the_list_until_its_own_answer() {
        let mut edits = Edits::default();
        edits.read(order("abc"));
        edits.order = order("acb");
        let first = edits.begin(SOURCE_ORDER, "A, C, B");
        edits.order = order("cab");
        let second = edits.begin(SOURCE_ORDER, "C, A, B");

        // The core took the first move; the screen already shows the second.
        edits.accept(order("acb"));
        assert_eq!(edits.end(SOURCE_ORDER, first), None);
        edits.read(order("acb"));
        assert_eq!(edits.order, order("cab"));

        // It refuses the second: the list goes back to the order the core has.
        assert_eq!(edits.end(SOURCE_ORDER, second).as_deref(), Some("A, C, B"));
        assert_eq!(edits.order, order("acb"));
    }

    #[test]
    fn a_read_that_spans_a_save_is_stale() {
        let mut edits = Edits::default();
        let before = edits.epoch();
        let save = edits.begin(SOURCE_ORDER, "B, A");
        assert_ne!(edits.epoch(), before, "it began before the tap");
        let during = edits.epoch();
        edits.accept(order("ba"));
        edits.end(SOURCE_ORDER, save);
        assert_ne!(edits.epoch(), during, "it may have read the old order");
    }
}
