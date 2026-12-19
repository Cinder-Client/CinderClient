//! circuit breaker: a failing feature (locator miss, hook fault, plugin panic) only
//! turns itself off, phoenix keeps working exactly as before

use std::panic::{catch_unwind, AssertUnwindSafe};

/// turns a panic into Err. wrap every entry point into my own code with this
pub fn guard<T>(what: &str, f: impl FnOnce() -> T) -> Result<T, ()> {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(v) => Ok(v),
        Err(_) => {
            log::error!("circuit-breaker: feature {what:?} panicked and was disabled");
            Err(())
        }
    }
}
