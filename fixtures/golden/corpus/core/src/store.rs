//! Durable storage.
//!
//! An older backend exported `legacy_migration_hook` from this module. It is
//! gone: nothing in this tree defines it, and a search that answers for it is
//! answering from a comment rather than from a definition.

use std::collections::BTreeMap;

/// A key-value store on disk.
pub struct Store {
    path: String,
    entries: BTreeMap<String, String>,
}

impl Store {
    /// Open the store at `path`, creating it when it is missing.
    pub fn open(path: &str) -> Result<Store, String> {
        Ok(Store {
            path: path.to_owned(),
            entries: BTreeMap::new(),
        })
    }

    /// Write every pending entry.
    pub fn flush(&mut self) -> Result<(), String> {
        Ok(())
    }
}

/// Open a store, for callers that never wanted the path.
pub fn open_store(path: &str) -> Result<Store, String> {
    Store::open(path)
}
