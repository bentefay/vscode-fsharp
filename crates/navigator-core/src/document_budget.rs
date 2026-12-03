//! Cooperative budget shared by every parse/extraction/lookup in one document
//! operation. Thread-local scope follows the synchronous native request; nested
//! owner queries cannot reset it. Indexed parses enter their own bounded scope
//! when there is no narrower document operation already in progress.
use std::{
    cell::RefCell,
    time::{Duration, Instant},
};

struct Budget {
    started: Instant,
    remaining: usize,
    reason: Option<&'static str>,
    time_limit: Duration,
    time_reason: &'static str,
    work_reason: &'static str,
}
thread_local! { static CURRENT: RefCell<Option<Budget>> = const { RefCell::new(None) }; }
pub(crate) struct Scope(bool);
impl Scope {
    pub(crate) fn enter() -> Self {
        Self::with_limits(500_000, Duration::from_millis(150), true)
    }
    pub(crate) fn indexed(time_limit: Duration) -> Self {
        Self::with_limits(1_000_000, time_limit, false)
    }
    fn with_limits(units: usize, time_limit: Duration, document: bool) -> Self {
        Self(CURRENT.with(|c| {
            let mut c = c.borrow_mut();
            if c.is_some() {
                false
            } else {
                *c = Some(Budget {
                    started: Instant::now(),
                    remaining: units,
                    reason: None,
                    time_limit,
                    time_reason: if document {
                        "document-time-budget"
                    } else {
                        "syntax-time-budget"
                    },
                    work_reason: if document {
                        "document-work-budget"
                    } else {
                        "syntax-work-budget"
                    },
                });
                true
            }
        }))
    }
}
impl Drop for Scope {
    fn drop(&mut self) {
        if self.0 {
            CURRENT.with(|c| *c.borrow_mut() = None);
        }
    }
}
pub(crate) fn spend(units: usize) -> bool {
    CURRENT.with(|c| {
        let mut c = c.borrow_mut();
        let Some(b) = c.as_mut() else { return true };
        if b.reason.is_none() {
            b.reason = if b.started.elapsed() > b.time_limit {
                Some(b.time_reason)
            } else if units > b.remaining {
                Some(b.work_reason)
            } else {
                None
            };
            b.remaining = b.remaining.saturating_sub(units);
        }
        b.reason.is_none()
    })
}
pub(crate) fn stop(reason: &'static str) {
    CURRENT.with(|c| {
        if let Some(b) = c.borrow_mut().as_mut() {
            b.reason.get_or_insert(reason);
        }
    });
}
pub(crate) fn reason() -> Option<&'static str> {
    spend(0);
    CURRENT.with(|c| c.borrow().as_ref().and_then(|b| b.reason))
}
