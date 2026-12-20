use super::*;
use crate::listen::events::PageQuery;
use crate::listen::TrackListenInput;

const ID: &str = "01KCZ8Q4N9W6X2V5R7T3Y1M0PA";

fn event(played: u32) -> JournalEvent {
    JournalEvent::TrackPlayed(TrackListenInput {
        id: ID.into(),
        track_id: "track-1".into(),
        album_id: None,
        device_id: "phone".into(),
        source_plugin_id: None,
        listened_at: "2026-12-20T10:00:00Z".into(),
        played_ms: Some(played),
        completed: true,
        context: "album".into(),
        context_id: None,
    })
}

fn journal(log: &ListenLog, account: &AccountId) -> Vec<JournalEvent> {
    log.history_page(
        account,
        PageQuery {
            limit: 10,
            ..Default::default()
        },
    )
    .unwrap()
    .0
}

#[test]
fn a_refused_client_payload_is_kept_and_a_resolve_never_changes_the_count() {
    let dir = tempfile::tempdir().unwrap();
    let log = ListenLog::open(Store::open(dir.path()).unwrap());
    let account = AccountId::new("default");
    log.append_from_client(&account, vec![event(1000)], "device")
        .unwrap();

    // The same id with other content is refused as before, but kept.
    let refused = log.append_from_client(&account, vec![event(2000)], "device");
    assert!(matches!(refused, Err(ListenError::EventIdConflict(ref id)) if id == ID));
    // A bisecting client sends it again: still one piece of evidence.
    let _ = log.append_from_client(&account, vec![event(2000)], "device");
    let open = log.open_conflicts(&account).unwrap();
    assert_eq!(open.len(), 1);
    assert_eq!(
        open[0].alternatives,
        vec![bytes(&event(1000)), bytes(&event(2000))]
    );
    assert_eq!(log.evidence(&account).unwrap().len(), 1);

    log.choose(&account, ID, &event(2000), "device").unwrap();
    assert_eq!(
        journal(&log, &account),
        vec![event(2000)],
        "one row, the chosen payload"
    );
    assert!(log.open_conflicts(&account).unwrap().is_empty());
    assert_eq!(
        log.evidence(&account).unwrap().len(),
        1,
        "the evidence stays, settled"
    );
    // Choosing the committed payload again removes the substitution; still one row.
    log.choose(&account, ID, &event(1000), "device").unwrap();
    assert_eq!(journal(&log, &account), vec![event(1000)]);
    // An identical replay is a duplicate, never evidence.
    let replay = log
        .append_from_client(&account, vec![event(1000)], "device")
        .unwrap();
    assert_eq!(replay.duplicates, 1);
    assert_eq!(log.evidence(&account).unwrap().len(), 1);
}
