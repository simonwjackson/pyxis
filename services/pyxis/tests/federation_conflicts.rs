//! Real-process proof for stage 2 (U71): a client listen refused because a peer's payload
//! arrived first is kept, replicated as evidence, read and resolved through the public
//! RPC on either core, and counted once throughout.
mod federation_support;

use federation_support::*;
use serde_json::{json, Value};

async fn conflicts(core: &Core) -> Vec<Value> {
    core.library(ACCOUNT, "account.conflicts.list", json!({}))
        .await["outcome"]["value"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_client_listen_is_evidence_on_both_cores_and_resolves_through_rpc() {
    let (mut a, mut b) = (Core::new("a"), Core::new("b"));
    for core in [&mut a, &mut b] {
        core.start().await;
        core.claim().await;
    }
    pair(&a, ACCOUNT, &b, ACCOUNT).await;
    let id = ulid::Ulid::new().to_string();
    b.append(ACCOUNT, vec![listen_with_id(&id, "track-1", 1000)])
        .await;
    eventually("a holds b's payload", || async {
        a.journal(ACCOUNT).await.contains(&id)
    })
    .await;

    // The client, talking to a, still has its own payload for the id.
    let refused = a
        .append(ACCOUNT, vec![listen_with_id(&id, "track-1", 2000)])
        .await;
    assert_eq!(
        refused["outcome"]["value"]["code"], "listen.eventIdConflict",
        "{refused}"
    );

    for core in [&a, &b] {
        eventually("both payloads are listed through RPC", || async {
            let open = conflicts(core).await;
            open.len() == 1
                && open[0]["alternatives"]
                    .as_array()
                    .is_some_and(|alts| alts.len() == 2)
        })
        .await;
    }
    let open = conflicts(&b).await;
    let client = open[0]["alternatives"]
        .as_array()
        .unwrap()
        .iter()
        .find(|alt| alt["value"]["event"]["playedMs"] == 2000)
        .expect("the client's payload reached b")
        .clone();
    let resolved = b
        .library(
            ACCOUNT,
            "account.conflict.resolve",
            json!({ "domain": "listen", "key": id, "choice": client["id"] }),
        )
        .await;
    assert_eq!(resolved["outcome"]["status"], "resolved", "{resolved}");
    for core in [&a, &b] {
        eventually(
            "the choice holds everywhere and the count stays one",
            || async {
                let events = core.journal_events(ACCOUNT).await;
                events.len() == 1
                    && events[0]["event"]["playedMs"] == 2000
                    && conflicts(core).await.is_empty()
            },
        )
        .await;
    }
}
