//! Real-process proof that a slow export never stops a core from answering dials (D93).
//! Found by the migration trial: on a copy of the real library the first export (370
//! albums, each projected in its own store commit) took far longer than a dial's 5 s, and
//! the network loop awaited it before it accepted the next connection, so a peer could not
//! finish pairing.
mod federation_support;

use federation_support::*;

#[tokio::test(flavor = "multi_thread")]
async fn a_core_busy_exporting_still_accepts_a_joiner() {
    // Every export on a takes 30 s, six dial timeouts. The invite binds a's account, so
    // a starts exporting, slowly, before b dials it.
    let mut a = Core::with_env("a", &[("PYXIS_FEDERATION_EXPORT_DELAY_MS", "30000")]);
    let mut b = Core::new("b");
    for core in [&mut a, &mut b] {
        core.start().await;
        core.claim().await;
    }
    let started = std::time::Instant::now();
    pair(&a, ACCOUNT, &b, ACCOUNT).await;
    assert!(
        started.elapsed() < std::time::Duration::from_secs(25),
        "pairing waited for an export: {:?}",
        started.elapsed()
    );
}
