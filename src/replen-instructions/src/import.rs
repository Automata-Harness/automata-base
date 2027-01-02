//! The imported instruction set: what the index holds, and what it drops.
//!
//! # Indexing is a replace, not an append
//!
//! [`Imported::index`] is keyed by the document's path, so reading a file a
//! second time replaces its sections rather than adding a second copy of them.
//! That is the whole of "editing an imported file reindexes it": the caller
//! reads the bytes, and the index answers with the document it now holds.
//! [`Imported::remove`] is the other half - a deleted file removes its nodes -
//! and it reports whether it removed anything, so a watcher can tell a deletion
//! it caused from one it invented.
//!
//! # The order is total
//!
//! [`Imported::sections`] is in precedence order (highest first), then by path,
//! then in document order. Three keys, no ties, so two indexes built from the
//! same documents render the same prompt on every run.

use std::collections::BTreeMap;

use crate::replen_instructions::instruction::{Document, InstructionId, Origin, Scope, Section};

/// Every imported instruction document, keyed by its path.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Imported {
    documents: BTreeMap<String, Document>,
}

impl Imported {
    /// An index holding nothing.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Parse `text` at `path` and hold it, replacing whatever was there.
    ///
    /// The returned document is the one now in the index, so a caller that
    /// wants the hash it just produced does not have to look it up.
    pub fn index(
        &mut self,
        path: impl Into<String>,
        text: &str,
        origin: Origin,
        scope: Scope,
    ) -> &Document {
        use std::collections::btree_map::Entry;

        let path = path.into();
        let document = Document::parse(&path, text, origin, scope);
        match self.documents.entry(path) {
            Entry::Occupied(mut slot) => {
                *slot.get_mut() = document;
                slot.into_mut()
            }
            Entry::Vacant(slot) => slot.insert(document),
        }
    }

    /// Drop the document at `path`, and its sections with it.
    ///
    /// Returns whether there was one, which is what makes "a deleted file
    /// removes its nodes" observable rather than a silent no-op.
    pub fn remove(&mut self, path: &str) -> bool {
        self.documents.remove(path).is_some()
    }

    /// One document, by path.
    #[must_use]
    pub fn document(&self, path: &str) -> Option<&Document> {
        self.documents.get(path)
    }

    /// Every document, in path order.
    pub fn documents(&self) -> impl Iterator<Item = &Document> {
        self.documents.values()
    }

    /// Every section, highest precedence first, then by path, then in document
    /// order.
    #[must_use]
    pub fn sections(&self) -> Vec<&Section> {
        let mut sections: Vec<(u8, &str, usize, &Section)> = Vec::new();
        for document in self.documents.values() {
            for (position, section) in document.sections().iter().enumerate() {
                sections.push((
                    section.priority().rank(),
                    document.path(),
                    position,
                    section,
                ));
            }
        }
        sections.sort_by_key(|(rank, path, position, _)| (*rank, *path, *position));
        sections
            .into_iter()
            .map(|(_, _, _, section)| section)
            .collect()
    }

    /// One section, by identity.
    #[must_use]
    pub fn section(&self, id: &InstructionId) -> Option<&Section> {
        self.documents
            .values()
            .flat_map(Document::sections)
            .find(|section| section.id() == id)
    }

    /// Every supersession declaration, as `(target, by)`, in path order.
    #[must_use]
    pub fn supersessions(&self) -> Vec<(&InstructionId, &str)> {
        let mut declared = Vec::new();
        for document in self.documents.values() {
            for target in document.supersedes() {
                declared.push((target, document.path()));
            }
        }
        declared
    }

    /// How many documents the index holds.
    #[must_use]
    pub fn len(&self) -> usize {
        self.documents.len()
    }

    /// Whether the index holds no document.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.documents.is_empty()
    }
}
