//! A Settings row shows its new value the moment the person saves or taps, and keeps it
//! while the core works. Only a refusal puts the old value back. Every editable row goes
//! through here: `begin` shows the value and holds it against rows re-read meanwhile,
//! `end` lets go of it once the core answered.
use crate::Setting;
use slint::{Model, ModelRc, SharedString};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// What Settings knows between reads: this device's accepted name, the source order
/// on screen, and the values shown for saves still running, by row action.
#[derive(Default)]
pub(in crate::bridge) struct Edits {
    pub name: String,
    /// Source ids and names in the order the row shows.
    pub order: Vec<(String, String)>,
    pending: HashMap<String, String>,
}

pub(in crate::bridge) type Shared = Arc<Mutex<Edits>>;

impl Edits {
    pub fn new(name: String) -> Self {
        Self {
            name,
            ..Default::default()
        }
    }

    /// A save for `action` started: `value` shows until `end`, whatever is re-read.
    pub fn begin(&mut self, action: &str, value: &str) {
        self.pending.insert(action.into(), value.into());
    }

    pub fn end(&mut self, action: &str) {
        self.pending.remove(action);
    }

    /// Rows read from the core, with the values of saves still running on top.
    pub fn overlay(&self, mut rows: Vec<Setting>) -> Vec<Setting> {
        for row in &mut rows {
            if let Some(value) = self.pending.get(row.action.as_str()) {
                row.value = value.as_str().into();
            }
        }
        rows
    }
}

/// Put `value` on the row with `action` in the model on screen; the value it replaced.
pub(in crate::bridge) fn show(
    rows: &ModelRc<Setting>,
    action: &str,
    value: &str,
) -> Option<SharedString> {
    let index = rows.iter().position(|row| row.action == action)?;
    let mut row = rows.row_data(index)?;
    let before = std::mem::replace(&mut row.value, value.into());
    rows.set_row_data(index, row);
    Some(before)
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

    #[test]
    fn a_saved_value_shows_at_once_survives_a_reread_and_goes_back_only_on_refusal() {
        let screen = model([
            row("Name", "Old phone", "rename"),
            row("Account", "default", ""),
        ]);
        let mut edits = Edits::default();

        // Enter: the typed name shows before any answer.
        edits.begin("rename", "New phone");
        let before = show(&screen, "rename", "New phone");
        assert_eq!(before.as_deref(), Some("Old phone"));
        assert_eq!(screen.row_data(0).unwrap().value, "New phone");

        // Rows re-read while the save runs still carry the old name: the typed one stays.
        let reread = edits.overlay(vec![row("Name", "Old phone", "rename")]);
        assert_eq!(reread[0].value, "New phone");
        let screen = model(reread);

        // The core refuses: the old name comes back.
        edits.end("rename");
        show(&screen, "rename", before.as_deref().unwrap());
        assert_eq!(screen.row_data(0).unwrap().value, "Old phone");
        assert_eq!(
            edits.overlay(vec![row("Name", "Old phone", "rename")])[0].value,
            "Old phone"
        );
        assert!(show(&screen, "missing", "x").is_none());
    }
}
