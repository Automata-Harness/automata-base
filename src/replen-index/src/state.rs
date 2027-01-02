//! What the indexer remembers about what it wrote.
//!
//! The graph holds the rows; this holds the *reason* for the next write. Three
//! questions the graph cannot answer, and each one is why a field exists:
//!
//! - **Did this file change?** The last content hash, so an unchanged file costs
//!   one read and no parse. This is the whole of "incremental".
//! - **Which symbols did this file contribute?** A re-parse that produces fewer
//!   symbols than last time is a file whose definitions were removed, and the
//!   graph has no query that lists a file's symbols. The indexer must know.
//! - **Which files depend on this one?** The imports each file declared, so a
//!   change can mark its dependants stale without re-parsing them.
//!
//! Plus the parser version, which is the fourth question: whether the rows the
//! hash protects are still the rows this build would produce.
//!
//! Everything here is derived and disposable (ADR-0006): a lost state costs a
//! full pass, which re-reads the tree and re-parses what the graph does not
//! already hold. It is deliberately not persisted in this item - the daemon that
//! owns the process lifetime is where that belongs - and nothing reads it except
//! the indexer that wrote it.

use std::collections::{BTreeMap, BTreeSet};

use crate::replen_graph::ProjectKey;

use crate::replen_index::work::FileKey;

/// What one file contributed, the last time it was indexed.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct FileState {
    /// The content hash the rows were produced from.
    pub hash: String,
    /// The language discovery attributed the file to.
    pub language: String,
    /// The size in bytes.
    pub size: u64,
    /// The project-local keys of the symbols the file contributed.
    pub symbols: BTreeSet<String>,
    /// The project-relative paths the file imports.
    pub imports: BTreeSet<String>,
}

impl FileState {
    /// The state of a file whose rows were produced from `hash`.
    #[must_use]
    pub fn new(hash: impl Into<String>, language: impl Into<String>, size: u64) -> Self {
        Self {
            hash: hash.into(),
            language: language.into(),
            size,
            symbols: BTreeSet::new(),
            imports: BTreeSet::new(),
        }
    }

    /// Record a symbol key the file contributed.
    #[must_use]
    pub fn with_symbol(mut self, key: impl Into<String>) -> Self {
        self.symbols.insert(key.into());
        self
    }

    /// Record an import the file declared.
    #[must_use]
    pub fn with_import(mut self, path: impl Into<String>) -> Self {
        self.imports.insert(path.into());
        self
    }
}

/// The indexer's memory of a workspace.
#[derive(Clone, Debug, Default)]
pub struct IndexState {
    parser_version: Option<String>,
    files: BTreeMap<FileKey, FileState>,
    owners: BTreeMap<(ProjectKey, String), FileKey>,
    stale: BTreeSet<FileKey>,
}

impl IndexState {
    /// An empty state.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The extractor version the recorded rows were produced with, when a pass
    /// has run.
    #[must_use]
    pub fn parser_version(&self) -> Option<&str> {
        self.parser_version.as_deref()
    }

    /// Record the extractor version after a pass that re-parsed everything.
    pub fn set_parser_version(&mut self, version: impl Into<String>) {
        self.parser_version = Some(version.into());
    }

    /// Every indexed file, in file order.
    pub fn files(&self) -> impl Iterator<Item = (&FileKey, &FileState)> {
        self.files.iter()
    }

    /// What the indexer remembers about one file.
    #[must_use]
    pub fn get(&self, key: &FileKey) -> Option<&FileState> {
        self.files.get(key)
    }

    /// How many files the state holds.
    #[must_use]
    pub fn len(&self) -> usize {
        self.files.len()
    }

    /// Whether the state holds no file.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// The files marked stale, in file order.
    pub fn stale(&self) -> impl Iterator<Item = &FileKey> {
        self.stale.iter()
    }

    /// Whether a file is marked stale.
    #[must_use]
    pub fn is_stale(&self, key: &FileKey) -> bool {
        self.stale.contains(key)
    }

    /// How many files are marked stale.
    #[must_use]
    pub fn stale_len(&self) -> usize {
        self.stale.len()
    }

    /// Mark a file stale.
    ///
    /// Stale means "its rows may be out of date because something it depends on
    /// changed". It is not a claim that the rows are wrong: only a re-parse can
    /// say that, and re-parsing every dependant on every edit is the cost this
    /// design exists to avoid. A consumer that reads a stale file knows to
    /// distrust its edges, which is the honest alternative to keeping them
    /// silently fresh.
    pub fn mark_stale(&mut self, key: FileKey) {
        self.stale.insert(key);
    }

    /// Record a file's rows, replacing anything previously recorded for it.
    ///
    /// The symbol index is maintained here rather than derived on demand because
    /// it is read once per reference during a pass, and rebuilding it per pass
    /// would make a one-file change cost a walk of every symbol in the workspace.
    pub fn record(&mut self, key: FileKey, state: FileState) {
        if let Some(previous) = self.files.get(&key) {
            for symbol in &previous.symbols {
                self.owners.remove(&(key.project().clone(), symbol.clone()));
            }
        }
        for symbol in &state.symbols {
            self.owners
                .insert((key.project().clone(), symbol.clone()), key.clone());
        }
        // A file that was just parsed is not stale: its rows are the rows its
        // current bytes produce.
        self.stale.remove(&key);
        self.files.insert(key, state);
    }

    /// Forget a file, returning what was recorded for it.
    pub fn remove(&mut self, key: &FileKey) -> Option<FileState> {
        let state = self.files.remove(key)?;
        for symbol in &state.symbols {
            self.owners.remove(&(key.project().clone(), symbol.clone()));
        }
        self.stale.remove(key);
        Some(state)
    }

    /// The file that contributed the symbol `key`, when one did.
    #[must_use]
    pub fn owner_of(&self, project: &ProjectKey, key: &str) -> Option<&FileKey> {
        self.owners.get(&(project.clone(), key.to_owned()))
    }

    /// Whether any indexed file contributed this symbol key.
    #[must_use]
    pub fn knows_symbol(&self, project: &ProjectKey, key: &str) -> bool {
        self.owners.contains_key(&(project.clone(), key.to_owned()))
    }

    /// Every symbol key the state knows, for a pass that must resolve
    /// references against it.
    pub fn symbols(&self) -> impl Iterator<Item = ((ProjectKey, String), &FileKey)> {
        self.owners
            .iter()
            .map(|(symbol, file)| (symbol.clone(), file))
    }

    /// The files that import `key`.
    ///
    /// A linear scan of the state, deliberately: the alternative is a reverse
    /// index maintained on every record and removal, and a reverse index that
    /// drifts marks the wrong files stale - a defect that is invisible until
    /// someone trusts a stale edge. A pass touches one or two files, so the scan
    /// is over a map the pass is already holding.
    #[must_use]
    pub fn dependants_of(&self, key: &FileKey) -> Vec<FileKey> {
        self.files
            .iter()
            .filter(|(other, state)| {
                *other != key
                    && other.project() == key.project()
                    && state.imports.contains(key.path())
            })
            .map(|(other, _)| other.clone())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(path: &str) -> Result<FileKey, Box<dyn std::error::Error>> {
        Ok(FileKey::new(ProjectKey::parse("core")?, path))
    }

    #[test]
    fn recording_a_file_indexes_its_symbols() -> Result<(), Box<dyn std::error::Error>> {
        let mut state = IndexState::new();
        let a = key("src/a.rs")?;
        state.record(
            a.clone(),
            FileState::new("h1", "rust", 10).with_symbol("src/a.rs#a"),
        );
        assert!(state.knows_symbol(a.project(), "src/a.rs#a"));
        assert_eq!(state.owner_of(a.project(), "src/a.rs#a"), Some(&a));
        assert_eq!(state.len(), 1);
        Ok(())
    }

    #[test]
    fn re_recording_drops_the_symbols_the_file_no_longer_has()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut state = IndexState::new();
        let a = key("src/a.rs")?;
        state.record(
            a.clone(),
            FileState::new("h1", "rust", 10).with_symbol("src/a.rs#old"),
        );
        state.record(
            a.clone(),
            FileState::new("h2", "rust", 12).with_symbol("src/a.rs#new"),
        );
        assert!(!state.knows_symbol(a.project(), "src/a.rs#old"));
        assert!(state.knows_symbol(a.project(), "src/a.rs#new"));
        Ok(())
    }

    #[test]
    fn removing_a_file_forgets_everything_about_it() -> Result<(), Box<dyn std::error::Error>> {
        let mut state = IndexState::new();
        let a = key("src/a.rs")?;
        state.record(
            a.clone(),
            FileState::new("h1", "rust", 10).with_symbol("src/a.rs#a"),
        );
        state.mark_stale(a.clone());
        assert!(state.remove(&a).is_some());
        assert!(!state.knows_symbol(a.project(), "src/a.rs#a"));
        assert!(!state.is_stale(&a));
        assert!(state.is_empty());
        Ok(())
    }

    #[test]
    fn a_dependant_is_a_file_that_imports_the_changed_one() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut state = IndexState::new();
        let a = key("src/a.rs")?;
        let b = key("src/b.rs")?;
        let c = key("src/c.rs")?;
        state.record(a.clone(), FileState::new("h1", "rust", 1));
        state.record(
            b.clone(),
            FileState::new("h2", "rust", 1).with_import("src/a.rs"),
        );
        state.record(
            c,
            FileState::new("h3", "rust", 1).with_import("src/elsewhere.rs"),
        );
        assert_eq!(state.dependants_of(&a), vec![b]);
        Ok(())
    }

    #[test]
    fn recording_a_file_clears_its_stale_mark() -> Result<(), Box<dyn std::error::Error>> {
        let mut state = IndexState::new();
        let a = key("src/a.rs")?;
        state.mark_stale(a.clone());
        assert!(state.is_stale(&a));
        state.record(a.clone(), FileState::new("h1", "rust", 1));
        assert!(!state.is_stale(&a));
        Ok(())
    }
}
