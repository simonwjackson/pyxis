//! Whether the caller of the RPC running on this thread still waits for its answer.
//!
//! `/rpc` dispatches on a blocking thread. When the HTTP client goes away (a player that
//! typed another letter drops its older search), axum drops the request future, and the
//! `Caller` guard it holds marks the request abandoned. Work that fans out to plugins
//! checks the mark and stops asking: a plugin process takes one call at a time, so calls
//! for nobody would hold up the next search.
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

thread_local! {
    static CURRENT: RefCell<Option<Arc<AtomicBool>>> = const { RefCell::new(None) };
}

/// Held by the async request handler; dropping it before the answer marks the request
/// abandoned. Dropping it after the answer changes nothing anyone reads.
pub(crate) struct Caller(Arc<AtomicBool>);

impl Caller {
    pub(crate) fn new() -> Self {
        Self(Arc::new(AtomicBool::new(false)))
    }

    pub(crate) fn mark(&self) -> Arc<AtomicBool> {
        self.0.clone()
    }
}

impl Drop for Caller {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// Run `f` with `mark` as this thread's abandonment mark.
pub(crate) fn within<R>(mark: Arc<AtomicBool>, f: impl FnOnce() -> R) -> R {
    let previous = CURRENT.with(|current| current.replace(Some(mark)));
    let result = f();
    CURRENT.with(|current| *current.borrow_mut() = previous);
    result
}

/// This thread's mark, or one that is never set when the RPC has no HTTP caller.
pub(crate) fn current() -> Arc<AtomicBool> {
    CURRENT
        .with(|current| current.borrow().clone())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dropped_caller_marks_only_its_own_request() {
        let caller = Caller::new();
        let seen = within(caller.mark(), current);
        assert!(!seen.load(Ordering::SeqCst));
        drop(caller);
        assert!(seen.load(Ordering::SeqCst));
        assert!(
            !current().load(Ordering::SeqCst),
            "outside a request nothing is marked"
        );
    }
}
