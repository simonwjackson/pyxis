//! Optional listeners: sockets the core can serve without (D149).
//!
//! The main API listener is the core's reason to exist, so `api::serve` still fails when
//! it cannot bind. Every other listener (the LAN stream, the federation endpoint, the
//! federation control socket) binds through [`bind_with_retry`]. A failed bind logs one
//! warning, records the reason in the listener's [`ListenerStatus`] and retries with
//! backoff, so the listener comes up when its address appears (an interface DHCP has not
//! configured yet) or its port frees up. The core serves the whole time.
//!
//! A guard test (`tests::only_this_module_and_the_api_bind`) fails when code outside this
//! module binds a listener of its own.

use std::fmt::Display;
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio_util::sync::CancellationToken;

/// What an optional listener is doing now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ListenerState {
    /// No bind was tried yet.
    Unattempted,
    /// The last bind failed; the listener tries again after a backoff.
    Unbound { reason: String },
    /// Bound and serving.
    Bound { address: String },
}

/// The shared state of one optional listener. Clones see the same state.
#[derive(Clone, Debug)]
pub struct ListenerStatus {
    name: &'static str,
    state: Arc<Mutex<ListenerState>>,
}

impl ListenerStatus {
    pub fn new(name: &'static str) -> Self {
        ListenerStatus {
            name,
            state: Arc::new(Mutex::new(ListenerState::Unattempted)),
        }
    }

    pub fn name(&self) -> &'static str {
        self.name
    }

    pub fn state(&self) -> ListenerState {
        self.state.lock().expect("listener status poisoned").clone()
    }

    /// Why the listener is down, for a client: `None` unless a bind failed and the
    /// listener has not bound since.
    pub fn unavailable_reason(&self) -> Option<String> {
        match self.state() {
            ListenerState::Unbound { reason } => {
                Some(format!("{} cannot bind: {reason}; retrying", self.name))
            }
            ListenerState::Unattempted | ListenerState::Bound { .. } => None,
        }
    }

    pub fn to_json(&self) -> serde_json::Value {
        match self.state() {
            ListenerState::Unattempted => serde_json::json!({ "state": "unattempted" }),
            ListenerState::Unbound { reason } => {
                serde_json::json!({ "state": "unbound", "reason": reason })
            }
            ListenerState::Bound { address } => {
                serde_json::json!({ "state": "bound", "address": address })
            }
        }
    }

    fn set(&self, state: ListenerState) {
        *self.state.lock().expect("listener status poisoned") = state;
    }

    /// Record that a bound listener stopped serving, so the next bind starts again.
    pub fn lost(&self, reason: impl Display) {
        let reason = reason.to_string();
        tracing::warn!(listener = self.name, %reason, "optional listener stopped; rebinding");
        self.set(ListenerState::Unbound { reason });
    }
}

/// How long to wait between bind attempts: `first`, doubling up to `max`.
#[derive(Clone, Copy, Debug)]
pub struct Backoff {
    pub first: Duration,
    pub max: Duration,
}

impl Backoff {
    /// About one attempt every 30 s once the first few fail: an address from DHCP or a
    /// port held by an old process is back within one period.
    pub const DEFAULT: Backoff = Backoff {
        first: Duration::from_secs(1),
        max: Duration::from_secs(30),
    };
}

/// Bind with `attempt` until it succeeds or `stop` is cancelled (then `None`).
///
/// The first failure, and each failure with a new reason, logs one warning; repeats log at
/// debug, so an address that stays away does not flood the journal. `address` names the
/// bound socket for the status and the log.
pub async fn bind_with_retry<T, E, F, Fut>(
    status: &ListenerStatus,
    backoff: Backoff,
    stop: &CancellationToken,
    mut attempt: F,
    address: impl Fn(&T) -> String,
) -> Option<T>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<T, E>>,
    E: Display,
{
    let mut delay = backoff.first;
    let mut warned: Option<String> = None;
    loop {
        let result = tokio::select! {
            () = stop.cancelled() => return None,
            result = attempt() => result,
        };
        match result {
            Ok(bound) => {
                let address = address(&bound);
                if warned.is_some() {
                    tracing::warn!(listener = status.name, %address, "optional listener bound after retrying");
                } else {
                    tracing::info!(listener = status.name, %address, "optional listener bound");
                }
                status.set(ListenerState::Bound { address });
                return Some(bound);
            }
            Err(error) => {
                let reason = error.to_string();
                if warned.as_deref() == Some(reason.as_str()) {
                    tracing::debug!(listener = status.name, %reason, "optional listener still cannot bind");
                } else {
                    tracing::warn!(
                        listener = status.name,
                        %reason,
                        "optional listener cannot bind; the core serves without it and retries with backoff"
                    );
                    warned = Some(reason.clone());
                }
                status.set(ListenerState::Unbound { reason });
            }
        }
        tokio::select! {
            () = stop.cancelled() => return None,
            () = tokio::time::sleep(delay) => {}
        }
        delay = (delay * 2).min(backoff.max);
    }
}

#[cfg(test)]
#[path = "optional_listener_tests.rs"]
mod tests;
