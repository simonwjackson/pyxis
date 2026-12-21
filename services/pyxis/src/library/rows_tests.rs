use super::*;

fn ids(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

fn append(command: &str, position: u64, tracks: &[&str]) -> Append {
    Append {
        command_id: command.into(),
        position,
        track_ids: ids(tracks),
    }
}

#[test]
fn concurrent_appends_keep_repeats_and_one_order_on_every_core() {
    let mut base = PlaylistFact {
        title: "Road".into(),
        initial: ids(&["t1"]),
        appends: vec![],
    };
    base.append(append("c0", 1, &["t2"]));
    // Two cores append concurrently from the same two-track view; one repeats t1.
    let mut on_a = base.clone();
    on_a.append(append("cmd-a", 2, &["t1", "t1"]));
    let mut on_b = base.clone();
    on_b.append(append("cmd-b", 2, &["t3"]));
    // A later append on a that saw both.
    let one = merge("playlist/p", &[&bytes(&on_a), &bytes(&on_b)]).unwrap();
    let two = merge("playlist/p", &[&bytes(&on_b), &bytes(&on_a)]).unwrap();
    assert_eq!(one, two);
    assert!(one.conflict.is_none());
    let merged: PlaylistFact = serde_json::from_slice(&one.value).unwrap();
    assert_eq!(merged.order(), ids(&["t1", "t2", "t1", "t1", "t3"]));
    let mut later = merged.clone();
    later.append(append("cmd-c", merged.order().len() as u64, &["t2"]));
    assert_eq!(
        later.order().last().unwrap(),
        "t2",
        "a causal successor sorts after"
    );
    // Replaying an append that is already held changes nothing.
    let replayed = merge("playlist/p", &[&bytes(&later), &bytes(&on_a)]).unwrap();
    assert_eq!(
        serde_json::from_slice::<PlaylistFact>(&replayed.value).unwrap(),
        later
    );
}

#[test]
fn one_command_id_with_different_tracks_is_a_conflict() {
    let mut a = PlaylistFact {
        title: "x".into(),
        initial: vec![],
        appends: vec![],
    };
    let mut b = a.clone();
    a.append(append("same", 0, &["t1"]));
    b.append(append("same", 0, &["t2"]));
    let merged = merge("playlist/p", &[&bytes(&a), &bytes(&b)]).unwrap();
    assert!(merged.conflict.unwrap().contains("different tracks"));
}

#[test]
fn a_bookmark_added_concurrently_with_its_removal_stays() {
    let added = BookmarkFact {
        confirmed_by: None,
        present: true,
        created_at: Some("2026-12-20T02:00:00Z".into()),
    };
    let earlier = BookmarkFact {
        confirmed_by: None,
        present: true,
        created_at: Some("2026-12-20T01:00:00Z".into()),
    };
    let removed = BookmarkFact {
        confirmed_by: None,
        present: false,
        created_at: None,
    };
    let merged = merge(
        "bookmark/t",
        &[&bytes(&removed), &bytes(&added), &bytes(&earlier)],
    )
    .unwrap();
    assert_eq!(merged.value, bytes(&earlier));
    assert!(merged.conflict.is_none());
}

#[test]
fn registers_list_a_conflict_and_keep_a_live_value_over_a_removal() {
    let live = |priority: &[&str]| {
        bytes(&Register::Live(
            serde_json::to_value(SettingsFact {
                source_priority: ids(priority),
            })
            .unwrap(),
        ))
    };
    let (x, y) = (live(&["ytmusic", "pandora"]), live(&["pandora"]));
    let merged = merge(SETTINGS_KEY, &[&x, &y]).unwrap();
    assert_eq!(merged, merge(SETTINGS_KEY, &[&y, &x]).unwrap());
    assert!(merged.conflict.unwrap().contains("differ"));
    let shelf = bytes(&Register::Live(
        serde_json::to_value(ShelfFact {
            name: "Night".into(),
            tag_expression: serde_json::json!({ "_tag": "tag", "value": "night" }),
            sort: serde_json::json!("added"),
        })
        .unwrap(),
    ));
    let gone = bytes(&Register::Removed);
    let kept = merge("shelf/s", &[&gone, &shelf]).unwrap();
    assert_eq!(kept.value, shelf);
    assert!(kept.conflict.unwrap().contains("removed on one core"));
    assert!(check("shelf/s", &shelf).is_ok());
    assert!(check("shelf/s", &x).is_err(), "settings are not a shelf");
    assert!(check("settings/other", &x).is_err());
}
