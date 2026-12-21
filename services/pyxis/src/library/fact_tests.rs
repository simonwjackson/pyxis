use super::*;

fn tags(list: &[&str]) -> Vec<String> {
    list.iter().map(|t| t.to_string()).collect()
}

fn fact(id: &str, track_ids: &[&str]) -> AlbumFact {
    AlbumFact {
        id: id.into(),
        title: "Geogaddi".into(),
        artist: "Boards of Canada".into(),
        year: Some(2002),
        added_at: format!("2026-12-20T00:00:0{}Z", id.len() % 10),
        artwork_url: None,
        source: Some(SourceFact {
            plugin_id: "ytmusic".into(),
            external_id: "OLAK5uy_geogaddi".into(),
        }),
        tracks: track_ids
            .iter()
            .enumerate()
            .map(|(index, id)| TrackFact {
                id: id.to_string(),
                title: format!("Track {index}"),
                artist: "Boards of Canada".into(),
                duration_ms: Some(1000),
                track_number: Some(index as u32 + 1),
                sources: vec![],
            })
            .collect(),
        tags: TagSet::default(),
        aliases: vec![],
        track_aliases: vec![],
    }
}

#[test]
fn concurrent_tag_edits_keep_both_adds_and_an_unseen_add_survives_a_removal() {
    let base = TagSet::default().edit(&tags(&["jazz", "night"]), "A");
    // A removes "night"; B, concurrently, adds "rain".
    let on_a = base.edit(&tags(&["jazz"]), "A");
    let on_b = base.edit(&tags(&["jazz", "night", "rain"]), "B");
    let merged = on_a.merge(&on_b);
    assert_eq!(merged.tags(), tags(&["jazz", "rain"]));
    assert_eq!(merged, on_b.merge(&on_a), "merge is order independent");
    // B re-adds "jazz" while A removes it: the unseen add wins.
    let a2 = merged.edit(&tags(&["rain"]), "A");
    let b2 = merged
        .edit(&tags(&["jazz", "rain"]), "B")
        .edit(&tags(&["rain"]), "B");
    let b3 = b2.edit(&tags(&["jazz", "rain"]), "B");
    assert_eq!(a2.merge(&b3).tags(), tags(&["jazz", "rain"]));
    assert_eq!(a2.merge(&b2).tags(), tags(&["rain"]));
}

#[test]
fn two_ids_for_one_upstream_album_merge_into_the_smaller_with_aliases() {
    let a = fact("01AAA", &["ta1", "ta2"]);
    let mut b = fact("01BBB", &["tb1", "tb2"]);
    b.tags = TagSet::default().edit(&tags(&["favourite"]), "B");
    assert_eq!(a.key(), b.key(), "one identity, one key");
    let one = merge(&[AlbumValue::Live(a.clone()), AlbumValue::Live(b.clone())]).unwrap();
    let two = merge(&[AlbumValue::Live(b), AlbumValue::Live(a)]).unwrap();
    assert_eq!(one, two);
    assert!(one.conflict.is_none(), "{:?}", one.conflict);
    let AlbumValue::Live(merged) = one.value else {
        panic!("live")
    };
    assert_eq!(merged.id, "01AAA");
    assert_eq!(merged.aliases, vec!["01BBB".to_string()]);
    assert_eq!(
        merged.track_aliases,
        vec![("tb1".into(), "ta1".into()), ("tb2".into(), "ta2".into())]
    );
    assert_eq!(merged.tags.tags(), tags(&["favourite"]));
}

#[test]
fn a_removal_concurrent_with_an_edit_keeps_the_album_and_reports_it() {
    let mut edited = fact("01AAA", &["t1"]);
    edited.tags = TagSet::default().edit(&tags(&["keep"]), "B");
    let removed = AlbumValue::Removed {
        ids: vec!["01AAA".into()],
    };
    let merged = merge(&[removed.clone(), AlbumValue::Live(edited.clone())]).unwrap();
    assert_eq!(merged.value, AlbumValue::Live(edited));
    assert!(merged.conflict.unwrap().contains("removed on one core"));
    let both_removed = merge(&[removed.clone(), removed.clone()]).unwrap();
    assert_eq!(both_removed.value, removed);
    assert!(both_removed.conflict.is_none());
}

#[test]
fn different_facts_for_one_album_are_a_conflict_shown_by_the_smallest_id() {
    let a = fact("01AAA", &["t1"]);
    let mut b = fact("01AAA", &["t1"]);
    b.artwork_url = Some("https://example.invalid/cover.jpg".into());
    let merged = merge(&[AlbumValue::Live(b.clone()), AlbumValue::Live(a.clone())]).unwrap();
    assert!(merged.conflict.unwrap().contains("disagree"));
    let again = merge(&[AlbumValue::Live(a), AlbumValue::Live(b)]).unwrap();
    assert_eq!(merged.value, again.value);
}

#[test]
fn values_are_checked_against_their_key_and_shape() {
    let a = fact("01AAA", &["t1"]);
    let key = a.key();
    assert!(check(&key, &AlbumValue::Live(a.clone())).is_ok());
    assert!(check("album/00", &AlbumValue::Live(a.clone())).is_err());
    let mut bad = a.clone();
    bad.tags.entries.push(("Not Normal".into(), "A".into(), 1));
    bad.tags.context.insert("A".into(), 1);
    assert!(check(&key, &AlbumValue::Live(bad)).is_err());
    let mut unseen = a;
    unseen.tags.entries.push(("jazz".into(), "A".into(), 3));
    assert!(check(&key, &AlbumValue::Live(unseen)).is_err());
    assert!(check(&key, &AlbumValue::Removed { ids: vec![] }).is_err());
}
