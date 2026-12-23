//! The core crate: a store and a cache.
//!
//! The re-exports below are how the rest of the workspace names these types,
//! so a reader searching for `Store` from an import site expects the
//! definition in `store.rs`, not a second symbol here.

pub mod cache;
pub mod store;

pub use cache::Cache;
pub use store::{Store, open_store};
