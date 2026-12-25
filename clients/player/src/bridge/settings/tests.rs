use super::*;

fn plugins() -> Vec<wire::Plugin> {
    serde_json::from_value(serde_json::json!([
        {"id":"ytmusic","name":"YouTube Music","capabilities":["source"],"status":"live","configured":true},
        {"id":"pandora","name":"Pandora","capabilities":["source"],"status":"live","configured":false},
        {"id":"sonos","name":"Sonos","capabilities":["output"],"status":"live","configured":true}
    ]))
    .unwrap()
}

fn account(name: &str) -> wire::Account {
    serde_json::from_value(serde_json::json!({ "name": name })).unwrap()
}

fn find<'a>(rows: &'a [Setting], label: &str) -> &'a Setting {
    rows.iter().find(|r| r.label == label).unwrap()
}

#[test]
fn rows_report_the_core_and_mark_unbacked_rows_unavailable() {
    let facts = Facts {
        accounts: Ok(vec![account("default")]),
        plugins: Ok(plugins()),
        priority: Ok(vec!["pandora".into(), "ytmusic".into()]),
        speakers: vec![("Sonos".into(), Ok(2))],
        cores: Default::default(),
    };
    let rows = rows(&facts, "asama");
    let groups: Vec<_> = rows.iter().map(|r| r.group.as_str()).collect();
    assert_eq!(
        groups,
        [
            "Account",
            "Account",
            "Sources",
            "Sources",
            "Sources",
            "Speakers",
            "This device",
            "This device",
            "This device"
        ]
    );
    assert_eq!(find(&rows, "Account").value, "default");
    let pair = find(&rows, "Pair a new device");
    assert!(pair.available && pair.action == "pair");
    assert_eq!(find(&rows, "YouTube Music").value, "Connected");
    assert_eq!(find(&rows, "Pandora").value, "Needs setup");
    assert_eq!(
        find(&rows, "Source order for equal quality").value,
        "Pandora, YouTube Music"
    );
    assert_eq!(find(&rows, "Sonos").value, "2 rooms");
    let name = find(&rows, "Name");
    assert!(name.available && name.action == "rename" && name.value == "asama");
    assert_eq!(
        find(&rows, "Source order for equal quality").action,
        "source-order"
    );
    for label in ["Kept on this device", "Sleep timer fade"] {
        assert!(!find(&rows, label).available, "{label} has no backing");
    }
    let actions: Vec<_> = rows
        .iter()
        .map(|r| r.action.as_str())
        .filter(|a| !a.is_empty())
        .collect();
    assert_eq!(actions, ["pair", "source-order", "rename"]);
}

#[test]
fn a_core_with_no_plugins_and_refused_reads_degrades_row_by_row() {
    let facts = Facts {
        accounts: Ok(vec![account("a"), account("b")]),
        plugins: Ok(vec![]),
        priority: Err(Error::Rejected),
        speakers: vec![],
        cores: Default::default(),
    };
    let rows = rows(&facts, "");
    assert_eq!(find(&rows, "Account").value, "One of 2 accounts");
    assert_eq!(find(&rows, "Sources").value, "None installed");
    assert!(!find(&rows, "Source order for equal quality").available);
    assert!(rows.iter().all(|r| r.group != "Speakers"));
    assert_eq!(find(&rows, "Name").value, "This phone");
    let refused = Facts {
        accounts: Err(Error::Unreachable),
        plugins: Err(Error::Unreachable),
        priority: Err(Error::Unreachable),
        speakers: vec![],
        cores: Default::default(),
    };
    let rows = super::rows(&refused, "x");
    assert!(!find(&rows, "Account").available && !find(&rows, "Sources").available);
    let silent = Facts {
        speakers: vec![
            ("Sonos".into(), Err(Error::Unavailable)),
            ("Cut off".into(), Err(Error::Unreachable)),
        ],
        ..refused
    };
    let silent = super::rows(&silent, "x");
    let sonos = find(&silent, "Sonos");
    assert!(!sonos.available && sonos.value == "No speakers found");
    // No answer from the core says nothing about the speakers.
    assert_eq!(find(&silent, "Cut off").value, message(Error::Unreachable));
}

#[test]
fn the_pairing_note_carries_the_code() {
    let code: wire::PairingCode = serde_json::from_value(serde_json::json!({
        "code": "482913", "expiresAt": "2026-12-22T10:05:00Z"
    }))
    .unwrap();
    let note = pairing_note(&code);
    assert!(note.starts_with("Pairing code 482913."), "{note}");
    assert!(note.contains(" before "), "{note}");
}

/// The rule ui/settings.slint draws by: a row looks tappable exactly when this is true.
fn looks_interactive(row: &Setting) -> bool {
    row.available && !row.action.is_empty()
}

#[test]
fn a_row_looks_tappable_only_when_it_has_an_action_that_is_handled() {
    let full = Facts {
        accounts: Ok(vec![account("default")]),
        plugins: Ok(plugins()),
        priority: Ok(vec![]),
        speakers: vec![
            ("Sonos".into(), Ok(1)),
            ("Sonos 2".into(), Err(Error::Rejected)),
        ],
        cores: Default::default(),
    };
    let refused = Facts {
        accounts: Err(Error::Unreachable),
        plugins: Err(Error::Unreachable),
        priority: Err(Error::Unreachable),
        speakers: vec![],
        cores: Default::default(),
    };
    for facts in [full, refused] {
        for row in rows(&facts, "asama") {
            // An action on a dimmed row would be a tap that looks dead.
            assert_eq!(
                looks_interactive(&row),
                !row.action.is_empty(),
                "{}",
                row.label
            );
            assert!(
                row.action.is_empty() || ACTIONS.contains(&row.action.as_str()),
                "{} carries unhandled action {}",
                row.label,
                row.action
            );
        }
    }
}

#[test]
fn the_slint_row_draws_by_the_same_rule_and_settings_use_only_that_row() {
    let row = include_str!("../../../ui/settings.slint");
    assert!(
        row.contains("return s.available && s.action != \"\";"),
        "SettingLook.interactive changed; update looks_interactive with it"
    );
    for gate in [
        "enabled: root.live;",
        "if root.live && !root.editing: Icon { name: root.open ? \"down\" : \"right\"",
    ] {
        assert!(row.contains(gate), "SettingRow lost `{gate}`");
    }
    let page = include_str!("../../../ui/pages.slint");
    let list = page
        .split("for s[i] in Data.settings:")
        .nth(1)
        .expect("settings list");
    assert!(list.contains("SettingRow { setting: s; ordering <=> root.ordering; }"));
    assert!(
        !list.contains("TouchArea"),
        "a settings row drew its own tap target"
    );
}

#[test]
fn source_order_puts_saved_priority_first() {
    let plugins = plugins();
    let order = source_order(&["pandora".into(), "gone".into()], &plugins);
    assert_eq!(order, ["pandora", "ytmusic"]);
    assert_eq!(order_names(&order, &plugins), "Pandora, YouTube Music");
    assert_eq!(source_order(&[], &plugins), ["ytmusic", "pandora"]);
}

#[test]
fn a_move_swaps_neighbours_and_stops_at_the_ends() {
    let order = ["a", "b", "c"];
    assert_eq!(moved(&order, 2, true).unwrap(), ["a", "c", "b"]);
    assert_eq!(moved(&order, 0, false).unwrap(), ["b", "a", "c"]);
    assert_eq!(moved(&order, 0, true), None);
    assert_eq!(moved(&order, 2, false), None);
    assert_eq!(moved(&order, 3, true), None);
    assert_eq!(moved(&order, usize::MAX - 1, false), None);
    assert_eq!(moved::<&str>(&[], 0, false), None);
}

#[test]
fn moves_reach_every_order_of_four_sources() {
    let mut reached = std::collections::HashSet::from([vec!['a', 'b', 'c', 'd']]);
    let mut open: Vec<_> = reached.iter().cloned().collect();
    while let Some(order) = open.pop() {
        for from in 0..order.len() {
            for up in [true, false] {
                if let Some(next) = moved(&order, from, up) {
                    if reached.insert(next.clone()) {
                        open.push(next);
                    }
                }
            }
        }
    }
    assert_eq!(reached.len(), 24);
}

#[test]
fn every_known_core_is_a_read_only_row_and_the_one_in_use_says_so() {
    use crate::core::cores::{Current, Known};
    let core = |url: &str, label: &str| Known {
        url: url.into(),
        label: label.into(),
        node_id: None,
    };
    let facts = Facts {
        accounts: Ok(vec![account("default")]),
        plugins: Ok(vec![]),
        priority: Ok(vec![]),
        speakers: vec![],
        cores: Current {
            url: "http://127.0.0.1:4488".into(),
            known: vec![
                core("http://127.0.0.1:4488", "asama"),
                core("https://pyxis.hummingbird-lake.ts.net", "unzen"),
                core("https://third.example", ""),
            ],
        },
    };
    let rows = rows(&facts, "asama");
    let listed: Vec<(&str, &str)> = rows
        .iter()
        .filter(|r| r.group == "Cores")
        .map(|r| (r.label.as_str(), r.value.as_str()))
        .collect();
    assert_eq!(
        listed,
        [
            ("asama", "In use"),
            ("unzen", "pyxis.hummingbird-lake.ts.net"),
            ("third.example", "third.example"),
        ]
    );
    assert!(rows
        .iter()
        .filter(|r| r.group == "Cores")
        .all(|r| r.action.is_empty() && r.available));
}
