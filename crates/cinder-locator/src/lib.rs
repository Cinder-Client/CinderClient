//! locators for the stripped phoenix binary that survive new builds
//!
//! byte patterns break every build so i anchor on stuff the compiler keeps:
//! strings, panic paths, type names, call graphs, then walk to the function
//! through .pdata. every locator has to match exactly once, otherwise it's a miss
//!
//! works on a file on disk (cinder-analyze) or the live image (cinder-core)

pub mod locator;
pub mod pe;
pub mod scan;
pub mod unwind;

pub use locator::{Anchor, Locator, Resolved};
pub use pe::{Backing, Pe, Section};

#[derive(Debug, thiserror::Error)]
pub enum LocatorError {
    #[error("not a PE image (bad MZ/PE magic)")]
    NotPe,
    #[error("not a PE32+ (64-bit) image")]
    NotPe32Plus,
    #[error("unsupported machine 0x{0:04x} (expected x64 0x8664)")]
    UnsupportedMachine(u16),
    #[error("image truncated / read out of bounds")]
    Truncated,
    #[error("missing section {0:?}")]
    MissingSection(String),
    #[error("no exception directory (.pdata) in image")]
    NoExceptionTable,
    #[error("string {0:?} not found")]
    StringNotFound(String),
    #[error("string {0:?} found but never referenced from code")]
    NoXref(String),
    #[error("locator {name:?} is ambiguous: resolved to {count} functions (want exactly 1)")]
    Ambiguous { name: String, count: usize },
}
