//! What the indexer is asked to do.
//!
//! A work unit is one file and one change. It is deliberately not an event: a
//! watcher emits hundreds of events for one save (a write, a rename, an
//! attribute change, a directory notice), and none of them says what the graph
//! should now hold. The unit says only "look at this file", and the hash decides
//! whether that means anything - which is why [`WorkUnit::Touched`] is a hint
//! and not a fact.
//!
//! A [`WorkBatch`] is ordered by [`FileKey`] and carries one unit per file, so
//! two passes built from the same events produce the same rows in the same
//! order. The graph does not care about order; a test that compares two runs
//! does.

use core::fmt;
use std::collections::BTreeMap;

use crate::replen_graph::ProjectKey;

/// One file, identified the way the graph identifies it.
///
/// The path is project-relative and uses `/` separators, because that is what
/// the graph stores and what a symbol key embeds. The project is a
/// [`ProjectKey`] rather than a [`ProjectId`](crate::replen_workspace::ProjectId) so the
/// unit can be handed to the graph without a conversion in the middle of a
/// write.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct FileKey {
    project: ProjectKey,
    path: String,
}

impl FileKey {
    /// The file at `path` in `project`.
    #[must_use]
    pub fn new(project: ProjectKey, path: impl Into<String>) -> Self {
        Self {
            project,
            path: path.into(),
        }
    }

    /// The project.
    #[must_use]
    pub const fn project(&self) -> &ProjectKey {
        &self.project
    }

    /// The project-relative path, with `/` separators.
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }
}

impl fmt::Display for FileKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.project, self.path)
    }
}

/// What happened to a file, as far as the watcher or the walker could tell.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum Change {
    /// The file may have changed. Only its hash can say whether it did.
    Touched,
    /// The file is gone.
    Deleted,
}

/// One unit of work: a file, and what is believed to have happened to it.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum WorkUnit {
    /// Re-read the file and compare its hash.
    Touched(FileKey),
    /// Remove everything the file contributed.
    Deleted(FileKey),
}

impl WorkUnit {
    /// The file.
    #[must_use]
    pub const fn key(&self) -> &FileKey {
        match self {
            Self::Touched(key) | Self::Deleted(key) => key,
        }
    }

    /// What is believed to have happened.
    #[must_use]
    pub const fn change(&self) -> Change {
        match self {
            Self::Touched(_) => Change::Touched,
            Self::Deleted(_) => Change::Deleted,
        }
    }
}

/// A batch of work, ordered by file and carrying one unit per file.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct WorkBatch {
    units: Vec<WorkUnit>,
}

impl WorkBatch {
    /// An empty batch.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// A batch from units in any order.
    ///
    /// Sorted by [`FileKey`] and carrying one unit per file. Two units for one
    /// file would otherwise make the pass's result depend on the order the
    /// watcher happened to deliver them, so the merge is a rule rather than a
    /// sequence: **`Touched` wins over `Deleted`**. A touched file is re-read,
    /// and the pass discovers a file that is really gone as a deletion on its
    /// own, so re-reading is always the safe claim and deleting is the one that
    /// can be wrong.
    #[must_use]
    pub fn from_units(units: impl IntoIterator<Item = WorkUnit>) -> Self {
        let mut by_key: BTreeMap<FileKey, Change> = BTreeMap::new();
        for unit in units {
            let decided = by_key
                .entry(unit.key().clone())
                .or_insert_with(|| unit.change());
            if unit.change() == Change::Touched {
                *decided = Change::Touched;
            }
        }
        let units = by_key
            .into_iter()
            .map(|(key, change)| match change {
                Change::Touched => WorkUnit::Touched(key),
                Change::Deleted => WorkUnit::Deleted(key),
            })
            .collect();
        Self { units }
    }

    /// The units, in file order.
    #[must_use]
    pub fn units(&self) -> &[WorkUnit] {
        &self.units
    }

    /// How many units the batch holds.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.units.len()
    }

    /// Whether the batch holds nothing.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.units.is_empty()
    }

    /// Take the units, leaving the batch empty.
    #[must_use]
    pub fn into_units(self) -> Vec<WorkUnit> {
        self.units
    }

    /// Append every unit of `other`.
    pub fn extend(&mut self, other: Self) {
        let merged = Self::from_units(self.units.drain(..).chain(other.units));
        *self = merged;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(path: &str) -> Result<FileKey, Box<dyn std::error::Error>> {
        Ok(FileKey::new(ProjectKey::parse("core")?, path))
    }

    #[test]
    fn a_batch_holds_one_unit_per_file_in_file_order() -> Result<(), Box<dyn std::error::Error>> {
        let batch = WorkBatch::from_units([
            WorkUnit::Touched(key("src/b.rs")?),
            WorkUnit::Touched(key("src/a.rs")?),
            WorkUnit::Touched(key("src/b.rs")?),
        ]);
        assert_eq!(batch.len(), 2);
        assert_eq!(batch.units()[0].key().path(), "src/a.rs");
        assert_eq!(batch.units()[1].key().path(), "src/b.rs");
        Ok(())
    }

    #[test]
    fn the_latest_claim_for_a_file_wins() -> Result<(), Box<dyn std::error::Error>> {
        let batch = WorkBatch::from_units([
            WorkUnit::Deleted(key("src/a.rs")?),
            WorkUnit::Touched(key("src/a.rs")?),
        ]);
        assert_eq!(batch.len(), 1);
        assert_eq!(batch.units()[0].change(), Change::Touched);
        Ok(())
    }

    #[test]
    fn a_key_renders_as_the_graph_spells_it() -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(key("src/a.rs")?.to_string(), "core:src/a.rs");
        Ok(())
    }
}
