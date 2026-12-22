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
    assert!(name.available && name.action.is_empty() && name.value == "asama");
    for label in ["Kept on this device", "Sleep timer fade"] {
        assert!(!find(&rows, label).available, "{label} has no backing");
    }
    let only_pair: Vec<_> = rows.iter().filter(|r| !r.action.is_empty()).collect();
    assert_eq!(only_pair.len(), 1);
}

#[test]
fn a_core_with_no_plugins_and_refused_reads_degrades_row_by_row() {
    let facts = Facts {
        accounts: Ok(vec![account("a"), account("b")]),
        plugins: Ok(vec![]),
        priority: Err(Error::Rejected),
        speakers: vec![],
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
    };
    let rows = super::rows(&refused, "x");
    assert!(!find(&rows, "Account").available && !find(&rows, "Sources").available);
    let silent = Facts {
        speakers: vec![("Sonos".into(), Err(Error::Unreachable))],
        ..refused
    };
    let sonos = super::rows(&silent, "x");
    let sonos = find(&sonos, "Sonos");
    assert!(!sonos.available && sonos.value == "No speakers found");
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
