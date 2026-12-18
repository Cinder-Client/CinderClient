//! `cinder-locator` — build-durable structural locators for the stripped
//! Discord Phoenix binary.
//!
//! Byte-pattern (AOB) signatures break on every Phoenix build. Instead we
//! anchor on things the compiler preserves across builds — string literals,
//! panic-location paths, type names, call graphs — resolve code that
//! references them, and walk to the containing function via `.pdata` unwind
//! info. Every locator must resolve **exactly once**; ambiguity is a miss, and
//! we never guess.
//!
//! The crate is backing-agnostic (see [`pe::Backing`]): `cinder-analyze` feeds
//! it an on-disk file, `cinder-core` feeds it the live loaded image.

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
