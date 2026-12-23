use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use super::*;

const FAST: Backoff = Backoff {
    first: Duration::from_millis(5),
    max: Duration::from_millis(20),
};

#[tokio::test]
async fn a_failed_bind_is_reported_then_retried_until_it_binds() {
    let status = ListenerStatus::new("test listener");
    let attempts = AtomicUsize::new(0);
    let stop = CancellationToken::new();
    let seen = status.clone();
    let bound = bind_with_retry(
        &status,
        FAST,
        &stop,
        || {
            let attempt = attempts.fetch_add(1, Ordering::SeqCst);
            let seen = seen.clone();
            async move {
                if attempt < 3 {
                    Err("192.0.2.1:9000: Cannot assign requested address")
                } else {
                    // The status still names the last failure until a bind succeeds.
                    assert_eq!(
                        seen.unavailable_reason().as_deref(),
                        Some("test listener cannot bind: 192.0.2.1:9000: Cannot assign requested address; retrying")
                    );
                    Ok(7_u16)
                }
            }
        },
        |port| format!("127.0.0.1:{port}"),
    )
    .await;
    assert_eq!(bound, Some(7));
    assert_eq!(attempts.load(Ordering::SeqCst), 4);
    assert_eq!(
        status.state(),
        ListenerState::Bound {
            address: "127.0.0.1:7".into()
        }
    );
    assert_eq!(status.unavailable_reason(), None);
}

#[tokio::test]
async fn stop_ends_the_retries() {
    let status = ListenerStatus::new("test listener");
    let stop = CancellationToken::new();
    let stopper = stop.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(30)).await;
        stopper.cancel();
    });
    let bound: Option<()> = bind_with_retry(
        &status,
        FAST,
        &stop,
        || async { Err::<(), _>("never") },
        |_| String::new(),
    )
    .await;
    assert_eq!(bound, None);
    assert!(matches!(status.state(), ListenerState::Unbound { .. }));
}

#[test]
fn an_untried_listener_reports_no_reason() {
    let status = ListenerStatus::new("test listener");
    assert_eq!(status.state(), ListenerState::Unattempted);
    assert_eq!(status.unavailable_reason(), None);
    assert_eq!(status.to_json()["state"], "unattempted");
}

/// Every socket the core listens on is either the main API listener (`api::serve`, the
/// core's reason to exist, fatal on purpose) or binds through `bind_with_retry`. A new
/// listener that binds on its own would turn one failed bind into a fatal or permanent
/// outage again (D149).
#[test]
fn only_this_module_and_the_api_bind() {
    const PATTERNS: [&str; 5] = [
        "TcpListener::bind",
        "UnixListener::bind",
        "UdpSocket::bind",
        "Endpoint::builder",
        "std::net::TcpListener",
    ];
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut binders = Vec::new();
    let mut pending = vec![root.clone()];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(&dir).expect("read src") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                pending.push(path);
                continue;
            }
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default();
            if !name.ends_with(".rs") || name.ends_with("_tests.rs") || name == "tests.rs" {
                continue;
            }
            let text = std::fs::read_to_string(&path).expect("read source");
            let binds = PATTERNS
                .iter()
                .map(|p| text.matches(p).count())
                .sum::<usize>();
            if binds > 0 {
                let relative = path.strip_prefix(&root).unwrap().display().to_string();
                binders.push((relative, binds, text.contains("bind_with_retry")));
            }
        }
    }
    binders.sort();
    for (file, binds, retried) in &binders {
        if file == "api.rs" {
            assert_eq!(*binds, 1, "api.rs binds only the main API listener");
        } else {
            assert!(
                retried,
                "{file} binds a listener without optional_listener::bind_with_retry"
            );
        }
    }
    let files: Vec<&str> = binders.iter().map(|(f, ..)| f.as_str()).collect();
    assert_eq!(
        files,
        [
            "api.rs",
            "federation/control.rs",
            "federation/network.rs",
            "lan_stream.rs"
        ],
        "a new listener: bind it through optional_listener::bind_with_retry and list it here"
    );
}
