//! Circuit breaker.
//!
//! Any feature can fail — a locator can miss, a hook can fault, a plugin can
//! panic. The rule is that a failure disables **only that feature** and leaves
//! Phoenix's original behaviour completely intact. We never take the host down
//! with us.

use std::panic::{catch_unwind, AssertUnwindSafe};

/// Run `f` and turn a panic into an `Err` so a single feature's failure can be
/// contained. Use this at every boundary where Rust code we control is entered.
pub fn guard<T>(what: &str, f: impl FnOnce() -> T) -> Result<T, ()> {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(v) => Ok(v),
        Err(_) => {
            log::error!("circuit-breaker: feature {what:?} panicked and was disabled");
            Err(())
        }
    }
}
