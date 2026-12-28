//! An in-memory cache in front of the store.

/// A cache of rendered entries.
pub struct Cache {
    capacity: usize,
}

impl Cache {
    /// Open an empty cache with `capacity` slots.
    pub fn open(capacity: usize) -> Cache {
        Cache { capacity }
    }

    /// Drop every entry.
    pub fn evict(&mut self) {
        self.capacity = 0;
    }
}
