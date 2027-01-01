//! A definition as resolution sees it, and the table that answers lookups.
//!
//! A [`Definition`] is four facts a resolver needs and no fifth: which project
//! it is in, the project-local key that identifies it, the name a reference
//! would write, and where it is. It deliberately is not
//! [`crate::replen_graph::SymbolDraft`]: that type's fields are private to the graph crate,
//! so a resolver could hold one and still be unable to read its file or its
//! range. Taking the plain shape keeps the dependency one-way and lets a test
//! build a workspace of two lines.
//!
//! # The name, and the simple name
//!
//! A definition's [`Definition::name`] is the qualified spelling a human reads
//! (`Store::open`, `a.b`), and [`Definition::simple`] is its last segment - what
//! a reference in another file would actually write. Both are stored rather
//! than recomputed per lookup, and the simple name is derived by
//! [`simple_name`] so that one function decides what a separator is.

use std::collections::BTreeMap;

use crate::replen_graph::{ProjectKey, Range, ScipOccurrence, SymbolKind, SymbolRef};

use crate::replen_resolve::error::ResolveError;

/// The last segment of a name: what a reference would write.
///
/// Splits on `::`, `.` and `#`, which covers the three spellings this workspace
/// produces: a qualified name from the extractor (`Store::open`), a dotted one
/// from Python or TypeScript (`a.b`), and a project-local key
/// (`src/a.rs#open`). Nothing else is a separator, so a name with an odd
/// character in it keeps that character rather than being cut in half.
#[must_use]
pub fn simple_name(text: &str) -> &str {
    let text = text.trim();
    let mut start = 0;
    for (at, character) in text.char_indices() {
        if matches!(character, ':' | '.' | '#') {
            start = at + 1;
        }
    }
    text.get(start..).unwrap_or("")
}

/// One definition, as the graph holds it.
///
/// The identity is `(project, key)`, the same pair the graph's
/// `symbols_project_key` index is unique on. The precise tier's identity,
/// [`Definition::scip_id`], is carried when a SCIP index saw the definition; it
/// is what makes [`merge`](crate::replen_resolve::merge::merge) able to tell a precise row
/// from an approximate one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Definition {
    identity: SymbolRef,
    name: String,
    simple: String,
    kind: SymbolKind,
    file: String,
    range: Range,
    scip_id: Option<String>,
}

impl Definition {
    /// A definition at `file` and `range`.
    ///
    /// # Errors
    ///
    /// Returns [`ResolveError::Empty`] when the key, the name, the name's last
    /// segment or the file is empty. The last segment is checked separately
    /// because `Store::` is a name whose simple form is empty, and a definition
    /// no reference can spell is not a definition a resolver can use.
    pub fn new(
        project: &ProjectKey,
        key: impl Into<String>,
        name: impl Into<String>,
        kind: SymbolKind,
        file: impl Into<String>,
        range: Range,
    ) -> Result<Self, ResolveError> {
        let key = key.into();
        let name = name.into();
        let file = file.into();
        for (field, value) in [
            ("symbol key", key.as_str()),
            ("symbol name", name.as_str()),
            ("file path", file.as_str()),
        ] {
            if value.trim().is_empty() {
                return Err(ResolveError::Empty { field });
            }
        }
        let simple = simple_name(&name).to_owned();
        if simple.is_empty() {
            return Err(ResolveError::Empty {
                field: "symbol name's last segment",
            });
        }
        let identity = SymbolRef::new(project, key).map_err(|_| ResolveError::Empty {
            field: "symbol key",
        })?;
        Ok(Self {
            identity,
            name,
            simple,
            kind,
            file,
            range,
            scip_id: None,
        })
    }

    /// Mark the definition as one the precise tier saw.
    ///
    /// Takes the occurrence rather than a string for the same reason
    /// [`crate::replen_graph::SymbolDraft::precise`] does: "the precise tier said so" is a
    /// fact about the call, not a claim in a comment. Infallible, because the
    /// occurrence already validated its symbol.
    #[must_use]
    pub fn precise(mut self, occurrence: &ScipOccurrence) -> Self {
        self.scip_id = Some(occurrence.symbol().to_owned());
        self
    }

    /// The identity: the project and the project-local key.
    #[must_use]
    pub const fn symbol_ref(&self) -> &SymbolRef {
        &self.identity
    }

    /// The project.
    #[must_use]
    pub const fn project(&self) -> &ProjectKey {
        self.identity.project()
    }

    /// The project-local key.
    #[must_use]
    pub fn key(&self) -> &str {
        self.identity.key()
    }

    /// The qualified name, as a human reads it.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The last segment of the name, which is what a reference writes.
    #[must_use]
    pub fn simple(&self) -> &str {
        &self.simple
    }

    /// What it is.
    #[must_use]
    pub const fn kind(&self) -> SymbolKind {
        self.kind
    }

    /// The project-relative path of the file it is declared in.
    #[must_use]
    pub fn file(&self) -> &str {
        &self.file
    }

    /// Where in the file.
    #[must_use]
    pub const fn range(&self) -> Range {
        self.range
    }

    /// The SCIP symbol, when the precise tier saw this definition.
    #[must_use]
    pub fn scip_id(&self) -> Option<&str> {
        self.scip_id.as_deref()
    }

    /// Whether the precise tier saw this definition.
    #[must_use]
    pub const fn is_precise(&self) -> bool {
        self.scip_id.is_some()
    }

    /// Whether this definition's range contains another definition's range.
    ///
    /// The approximate tier's range is a declaration's extent and the precise
    /// tier's is the name token inside it, so containment is the only
    /// comparison the two can make. It is used by
    /// [`merge`](crate::replen_resolve::merge::merge) and nowhere else.
    #[must_use]
    pub fn contains(&self, other: &Self) -> bool {
        self.project() == other.project()
            && self.file == other.file
            && self.starts_at_or_before(other)
            && self.ends_at_or_after(other)
    }

    /// Whether this definition starts at or before `other`.
    fn starts_at_or_before(&self, other: &Self) -> bool {
        (self.range.start_line, self.range.start_col)
            <= (other.range.start_line, other.range.start_col)
    }

    /// Whether this definition ends at or after `other`.
    fn ends_at_or_after(&self, other: &Self) -> bool {
        (other.range.end_line, other.range.end_col) <= (self.range.end_line, self.range.end_col)
    }
}

/// Every definition the workspace holds, indexed for lookup.
///
/// Two maps and one sorted `Vec`. The `Vec` is the canonical order - project,
/// then key - so two tables built from the same definitions in a different
/// order are the same table, which is what makes resolution deterministic
/// without a sort at every call site. The maps are nested by project rather
/// than keyed on a `(project, name)` pair so that a lookup borrows its
/// arguments: a resolution pass asks one question per reference, and cloning a
/// project key and a name to ask it would allocate twice per reference for
/// nothing.
#[derive(Clone, Debug, Default)]
pub struct Table {
    definitions: Vec<Definition>,
    by_key: BTreeMap<ProjectKey, BTreeMap<String, usize>>,
    by_name: BTreeMap<ProjectKey, BTreeMap<String, Vec<usize>>>,
}

impl Table {
    /// Index these definitions.
    ///
    /// A definition repeated at the same `(project, key)` is one definition:
    /// the graph's identity is that pair, so two rows for it cannot both be
    /// written. The precise one wins, because it is the row that carries
    /// `scip_id` and the graph's upsert would keep it anyway.
    #[must_use]
    pub fn new(definitions: impl IntoIterator<Item = Definition>) -> Self {
        let mut sorted: Vec<Definition> = definitions.into_iter().collect();
        sorted.sort_by(|left, right| {
            left.project()
                .cmp(right.project())
                .then_with(|| left.key().cmp(right.key()))
        });
        let mut kept: Vec<Definition> = Vec::with_capacity(sorted.len());
        for definition in sorted {
            match kept.last_mut() {
                Some(last)
                    if last.project() == definition.project() && last.key() == definition.key() =>
                {
                    if definition.is_precise() && !last.is_precise() {
                        *last = definition;
                    }
                }
                _ => kept.push(definition),
            }
        }

        let mut by_key: BTreeMap<ProjectKey, BTreeMap<String, usize>> = BTreeMap::new();
        let mut by_name: BTreeMap<ProjectKey, BTreeMap<String, Vec<usize>>> = BTreeMap::new();
        for (at, definition) in kept.iter().enumerate() {
            by_key
                .entry(definition.project().clone())
                .or_default()
                .insert(definition.key().to_owned(), at);
            by_name
                .entry(definition.project().clone())
                .or_default()
                .entry(definition.simple().to_owned())
                .or_default()
                .push(at);
        }
        Self {
            definitions: kept,
            by_key,
            by_name,
        }
    }

    /// The definition with this identity.
    #[must_use]
    pub fn get(&self, project: &ProjectKey, key: &str) -> Option<&Definition> {
        self.by_key
            .get(project)
            .and_then(|keys| keys.get(key))
            .and_then(|at| self.definitions.get(*at))
    }

    /// Every definition in `project` whose simple name is `simple`.
    ///
    /// In table order, which is `(project, key)` order: two callers that ask
    /// the same question get the same list in the same order.
    #[must_use]
    pub fn named(&self, project: &ProjectKey, simple: &str) -> Vec<&Definition> {
        self.by_name
            .get(project)
            .and_then(|names| names.get(simple))
            .map_or_else(Vec::new, |found| {
                found
                    .iter()
                    .filter_map(|at| self.definitions.get(*at))
                    .collect()
            })
    }

    /// Every definition, in the table's canonical order.
    #[must_use]
    pub fn definitions(&self) -> &[Definition] {
        &self.definitions
    }

    /// How many definitions the table holds.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.definitions.len()
    }

    /// Whether the table holds nothing.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.definitions.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_reduced_to_its_last_segment() {
        assert_eq!(simple_name("Store::open"), "open");
        assert_eq!(simple_name("a.b.c"), "c");
        assert_eq!(simple_name("src/a.rs#open"), "open");
        assert_eq!(simple_name("  open  "), "open");
        assert_eq!(simple_name("Store::"), "");
        assert_eq!(simple_name(""), "");
    }

    #[test]
    fn a_definition_that_names_nothing_is_refused() -> Result<(), Box<dyn std::error::Error>> {
        let project = ProjectKey::parse("core")?;
        assert_eq!(
            Definition::new(
                &project,
                "",
                "open",
                SymbolKind::Function,
                "a.rs",
                Range::point(0, 0)
            ),
            Err(ResolveError::Empty {
                field: "symbol key"
            })
        );
        assert_eq!(
            Definition::new(
                &project,
                "a.rs#open",
                "Store::",
                SymbolKind::Function,
                "a.rs",
                Range::point(0, 0)
            ),
            Err(ResolveError::Empty {
                field: "symbol name's last segment"
            })
        );
        assert!(
            Definition::new(
                &project,
                "a.rs#open",
                "open",
                SymbolKind::Function,
                " ",
                Range::point(0, 0)
            )
            .is_err()
        );
        Ok(())
    }

    #[test]
    fn a_table_is_one_row_per_identity_and_the_precise_one_wins()
    -> Result<(), Box<dyn std::error::Error>> {
        let project = ProjectKey::parse("core")?;
        let occurrence =
            ScipOccurrence::new("scip-rust cargo . . open().", "a.rs", Range::point(0, 3))?;
        let approximate = Definition::new(
            &project,
            "a.rs#open",
            "open",
            SymbolKind::Function,
            "a.rs",
            Range::point(0, 0),
        )?;
        let precise = approximate.clone().precise(&occurrence);
        // The same identity twice, approximate first and then precise: the
        // table must still hold one row, and it must be the precise one. The
        // order is not a requirement on the caller - `replen-graph` keeps the
        // precise identity whichever tier writes last - so this is the one
        // order that would have gone wrong if that were not true.
        let table = Table::new([approximate, precise]);
        assert_eq!(table.len(), 1);
        let held = table.get(&project, "a.rs#open");
        assert!(
            held.is_some_and(Definition::is_precise),
            "the precise row lost"
        );
        Ok(())
    }

    #[test]
    fn a_table_is_the_same_whatever_order_it_was_built_in() -> Result<(), Box<dyn std::error::Error>>
    {
        let project = ProjectKey::parse("core")?;
        let first = Definition::new(
            &project,
            "a.rs#open",
            "open",
            SymbolKind::Function,
            "a.rs",
            Range::point(0, 0),
        )?;
        let second = Definition::new(
            &project,
            "b.rs#close",
            "close",
            SymbolKind::Function,
            "b.rs",
            Range::point(0, 0),
        )?;
        let forwards = Table::new([first.clone(), second.clone()]);
        let backwards = Table::new([second, first]);
        assert_eq!(forwards.definitions(), backwards.definitions());
        Ok(())
    }
}
