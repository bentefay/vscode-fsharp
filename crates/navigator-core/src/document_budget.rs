//! Cooperative budget shared by every parse/extraction/lookup in one document
//! operation. Thread-local scope follows the synchronous native request; nested
//! owner queries cannot reset it. Indexed parsing outside this scope is unchanged.
use std::{
    cell::RefCell,
    time::{Duration, Instant},
};

struct Budget {
    started: Instant,
    remaining: usize,
    reason: Option<&'static str>,
}
thread_local! { static CURRENT: RefCell<Option<Budget>> = const { RefCell::new(None) }; }
pub(crate) struct Scope(bool);
impl Scope {
    pub(crate) fn enter() -> Self {
        Self(CURRENT.with(|c| {
            let mut c = c.borrow_mut();
            if c.is_some() {
                false
            } else {
                *c = Some(Budget {
                    started: Instant::now(),
                    remaining: 500_000,
                    reason: None,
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
            b.reason = if b.started.elapsed() > Duration::from_millis(150) {
                Some("document-time-budget")
            } else if units > b.remaining {
                Some("document-work-budget")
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
