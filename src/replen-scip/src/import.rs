//! Turning a SCIP index into graph rows, and keeping identity single.
//!
//! # The two jobs, and why they are one pass
//!
//! 1. **Map.** Every definition the index records becomes a `symbols` row, every
//!    site becomes an `occurrences` row, and every reference whose target the
//!    index also defines becomes an `edges` row. Every edge this module writes
//!    is `exact`, which is the only place in this system where that confidence
//!    is available.
//! 2. **Agree with the approximate tier.** A definition the extractor also saw
//!    must be *one row*, not two, because the graph's identity is
//!    `(project, key)` and the key is `path#qualified_name`. So the precise tier
//!    does not invent a key of its own: it takes the approximate tier's key
//!    whenever it can match a definition to one, and adds `scip_id` to that row.
//!
//! # How the match is made
//!
//! By position, because position is the one thing both tiers agree on: the
//! extractor reports a declaration's byte span from tree-sitter, and the index
//! reports a definition's range from the compiler. A definition occurrence is
//! matched to an approximate symbol when all three hold:
//!
//! - the symbol's byte span contains the occurrence's,
//! - the text under the occurrence's range is the symbol's own name, and
//! - of the symbols that pass, it is the innermost.
//!
//! The second condition is what keeps a struct's field from being attributed to
//! the struct: the field's name token is inside the struct's span, but it is not
//! the struct's name. The third is what picks a method over its enclosing `impl`
//! block. Neither can be satisfied by a coincidence of names alone, which is why
//! this is a match and not a guess.
//!
//! A symbol may be declared in one place and defined in another: a C++ method is
//! declared in its class and defined out of line, and the approximate tier saw
//! the declaration. So a definition is matched through *any* of its definition
//! sites, forward declarations included, which is what lets the two tiers agree
//! by position there instead of by two spellings that happen to coincide.
//!
//! When nothing matches - the extractor does not emit that kind of definition,
//! or the language has no extractor at all - the fallback key is
//! [`crate::replen_scip::ScipSymbol::qualified`] joined with the language's separator. That is
//! the same spelling the extractor uses for a symbol whose containers are all in
//! one file, so it agrees where it can, and where it does not it is at worst a
//! key of its own. It does *not* agree for a symbol inside a module or a
//! namespace, because the descriptor chain carries the path from the crate root
//! and the approximate tier only carries containers inside one file; such a
//! definition gets a key the approximate tier did not produce, and the graph
//! holds two rows for it until a declaration site is available to match on.
//!
//! # Which definition a reference is written inside
//!
//! A different question from which definition it names, and answered by the
//! other tier. The site's position is syntactic - which declaration's braces is
//! it between - and the approximate tier's spans are declarations, so the
//! innermost one that contains the site is its source. The index's own
//! `enclosing_range` wins when it sent one, because it names the enclosing
//! item's extent rather than a name token. When neither answers, the occurrence
//! is written and the edge is not, and the report counts it as unattributed.
//!
//! # What is deliberately not written
//!
//! - **Local symbols.** `local 12` names a definition inside one document, so it
//!   is not an identity: two files' `local 12` are different definitions. They
//!   are counted and dropped. `replen-graph` refuses one as evidence for the same
//!   reason.
//! - **External symbols.** A symbol the index references but does not define is
//!   defined in a package this index does not cover. It becomes an unresolved
//!   reference - counted, never a fake definition row.
//! - **Forward definitions.** A C++ declaration in a header and its definition
//!   in a source file are one symbol with two sites. The declaration is not the
//!   definition - recording it as one would give the identity two rows - so the
//!   declaration site is recorded as a *reference* to the symbol. It is a real
//!   site where the name appears, and the definition is the row.
//! - **A dirty document.** The index was built from a commit; a file with
//!   uncommitted changes is not that file any more, so its precise rows would
//!   describe bytes that are no longer on disk. It is skipped and reported, and
//!   the approximate tier's rows are what the graph keeps for it.
//!
//! # The write order does not matter, and that is now enforced
//!
//! `replen_graph`'s symbol upsert writes
//! `scip_id = COALESCE(excluded.scip_id, symbols.scip_id)`, so an approximate
//! write can no longer erase a precise identity, whichever order the two tiers
//! are written in. `replen-graph`'s `tests/write_order.rs` pins both orders, the
//! replacement case, and the `exact` edge that depends on it.
//!
//! This section used to say the opposite: that the upsert assigned the incoming
//! value and that [`ScipDrafts::append_to`] had to be called last. It was true,
//! and it was a requirement living in a doc comment on one caller rather than in
//! the crate that owned the behaviour - which is why it was a bug and not merely
//! a convention.

use std::collections::BTreeMap;

use crate::replen_graph::{
    Edge, EdgeKind, EdgeSource, OccurrenceDraft, OccurrenceRole, ProjectKey, Provenance, Range,
    ScipOccurrence, Snapshot, SymbolDraft, SymbolKind, SymbolRef, local_key,
};

use crate::replen_scip::error::ScipError;
use crate::replen_scip::index::{Document, Encoding, ScipIndex};
use crate::replen_scip::indexer::Freshness;
use crate::replen_scip::symbol::ScipSymbol;

/// The approximate tier's view of the documents an index covers.
///
/// Four fields per symbol and no `Outline`: the precise tier needs the name to
/// check, the qualified spelling to key on, the kind to keep when the indexer
/// sent none, and the byte span to match against. Taking an
/// `crate::replen_extract::Outline` would make the precise tier depend on the approximate
/// one at run time, which is backwards - the precise tier is the one that can
/// stand alone.
#[derive(Clone, Debug, Default)]
pub struct Approximate {
    documents: BTreeMap<String, Vec<ApproximateSymbol>>,
}

impl Approximate {
    /// No approximate symbols at all.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Record one symbol the approximate tier found in `path`.
    pub fn add(&mut self, path: &str, symbol: ApproximateSymbol) {
        self.documents
            .entry(path.to_owned())
            .or_default()
            .push(symbol);
    }

    /// The symbols the approximate tier found in `path`.
    #[must_use]
    pub fn get(&self, path: &str) -> &[ApproximateSymbol] {
        self.documents.get(path).map_or(&[], Vec::as_slice)
    }

    /// Whether the approximate tier contributed nothing.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.documents.is_empty()
    }

    /// How many documents the approximate tier contributed to.
    #[must_use]
    pub fn documents(&self) -> usize {
        self.documents.len()
    }
}

/// What the approximate tier found for one definition.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ApproximateSymbol {
    /// The name as the file wrote it: the last segment of `qualified`.
    pub name: String,
    /// The name within the file: containers' names, then this one.
    pub qualified: String,
    /// What the approximate tier decided it was.
    pub kind: SymbolKind,
    /// The first byte of the declaration.
    pub start: usize,
    /// One past the last byte of the declaration.
    pub end: usize,
}

impl ApproximateSymbol {
    /// A declaration spanning `start..end`.
    #[must_use]
    pub fn new(
        name: impl Into<String>,
        qualified: impl Into<String>,
        kind: SymbolKind,
        start: usize,
        end: usize,
    ) -> Self {
        Self {
            name: name.into(),
            qualified: qualified.into(),
            kind,
            start,
            end,
        }
    }

    /// Whether this declaration's span contains a byte span.
    const fn contains(&self, start: usize, end: usize) -> bool {
        self.start <= start && end <= self.end
    }

    /// How many bytes the declaration covers.
    const fn width(&self) -> usize {
        self.end.saturating_sub(self.start)
    }
}

/// What one import did, counted.
///
/// A report rather than a bare result because the caller has to *say* what
/// happened: a tree with a dirty file, an index whose external references
/// dominate, a definition the approximate tier never saw - each is a fact the
/// graph's answer depends on, and a silent import would hide it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImportReport {
    /// Documents whose rows were written.
    pub documents: usize,
    /// Definitions written as symbols.
    pub definitions: usize,
    /// Reference sites written as occurrences.
    pub references: usize,
    /// Edges written with `exact` confidence.
    pub exact_edges: usize,
    /// Definitions matched to an approximate symbol, and therefore keyed by it.
    pub matched: usize,
    /// Definitions the approximate tier never saw, keyed from the SCIP symbol.
    pub precise_only: usize,
    /// Definition sites naming a symbol another site already defined.
    ///
    /// The same definition recorded twice - an indexer that emits a site twice,
    /// or one that treats a declaration as a definition. One row is written and
    /// the repeats are counted here, because a repeat is not a second
    /// definition.
    pub duplicates: usize,
    /// References whose target is defined outside this index.
    pub external: usize,
    /// Sites naming a file-local symbol, which is not an identity.
    pub locals: usize,
    /// Sites naming no symbol at all.
    pub unnamed: usize,
    /// Reference sites written inside no definition the graph holds.
    ///
    /// The occurrence is still written - the name appears there - but there is
    /// nothing to draw an edge from, and an edge is not invented.
    pub unattributed: usize,
    /// Documents skipped because the tree has uncommitted changes to them.
    ///
    /// In document order. This is the "a dirty tree is reported, not hidden"
    /// half of the item: the precise tier wrote nothing for these, and the
    /// caller says so rather than presenting approximate rows as precise ones.
    pub dirty: Vec<String>,
}

impl ImportReport {
    /// Whether any document fell back to the approximate tier.
    #[must_use]
    pub const fn is_degraded(&self) -> bool {
        !self.dirty.is_empty()
    }

    /// How many rows the report accounts for.
    #[must_use]
    pub const fn rows(&self) -> usize {
        self.definitions + self.references + self.exact_edges
    }
}

/// The graph rows one index produces.
#[derive(Clone, Debug, Default)]
pub struct ScipDrafts {
    /// The definitions, one per SCIP symbol.
    pub symbols: Vec<SymbolDraft>,
    /// One site per definition, and one per reference the index resolved.
    pub occurrences: Vec<OccurrenceDraft>,
    /// The edges, all of them `exact`.
    pub edges: Vec<Edge>,
    /// What the import did.
    pub report: ImportReport,
}

impl ScipDrafts {
    /// Append every row to a batch.
    ///
    /// The batch must already hold the `files` rows for the documents this index
    /// covers, because a symbol names the file it is in.
    ///
    /// Every draft was built by [`SymbolDraft::new`], which refuses an empty
    /// key; that is the only error [`Snapshot::symbol`] can return, so appending
    /// cannot fail and this returns no `Result`.
    ///
    /// # Order
    ///
    /// Either order is correct. `replen_graph`'s upsert writes
    /// `scip_id = COALESCE(excluded.scip_id, symbols.scip_id)`, so the
    /// approximate tier written last leaves the precise identity in place rather
    /// than clearing it. This used to be an ordering requirement on the caller;
    /// it is now a property of the upsert, pinned by `replen-graph`'s
    /// `tests/write_order.rs`.
    pub fn append_to(&self, batch: &mut Snapshot) {
        for draft in &self.symbols {
            let _ = batch.symbol(draft.clone());
        }
        for occurrence in &self.occurrences {
            batch.occurrence(occurrence.clone());
        }
        for edge in &self.edges {
            batch.edge(edge.clone());
        }
    }

    /// Whether the import produced no row at all.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.symbols.is_empty() && self.occurrences.is_empty() && self.edges.is_empty()
    }
}

/// The precise tier's importer for one project.
#[derive(Debug)]
pub struct Importer<'a> {
    project: &'a ProjectKey,
    index: &'a ScipIndex,
    approximate: &'a Approximate,
    sources: &'a BTreeMap<String, String>,
    freshness: Option<&'a Freshness>,
}

impl<'a> Importer<'a> {
    /// An importer with no approximate tier, no sources and no freshness.
    ///
    /// A caller that supplies none of them gets the precise tier alone: every
    /// definition keyed from its SCIP symbol, and a [`ScipError::MissingSource`]
    /// the moment a position has to be placed. Both are useful in a test, and
    /// neither is what a real index pass should do.
    #[must_use]
    pub fn new(project: &'a ProjectKey, index: &'a ScipIndex) -> Self {
        Self {
            project,
            index,
            approximate: &EMPTY_APPROXIMATE,
            sources: &EMPTY_SOURCES,
            freshness: None,
        }
    }

    /// Use the approximate tier's view of the same documents.
    #[must_use]
    pub const fn with_approximate(mut self, approximate: &'a Approximate) -> Self {
        self.approximate = approximate;
        self
    }

    /// Use these document texts, keyed by project-relative path.
    #[must_use]
    pub const fn with_sources(mut self, sources: &'a BTreeMap<String, String>) -> Self {
        self.sources = sources;
        self
    }

    /// Distrust the documents whose bytes the tree has changed.
    #[must_use]
    pub const fn with_freshness(mut self, freshness: &'a Freshness) -> Self {
        self.freshness = Some(freshness);
        self
    }

    /// Build the rows.
    ///
    /// # Errors
    ///
    /// Returns [`ScipError::MissingSource`] when a document has no text to place
    /// its positions against, [`ScipError::Column`] when a position is not in its
    /// line, [`ScipError::Symbol`] when a symbol string does not parse, and
    /// [`ScipError::Collision`] when two definitions claim one project-local key.
    /// A collision is the approximate tier's overload collapse reaching this
    /// tier, and it is refused rather than resolved by picking a winner.
    pub fn drafts(&self) -> Result<ScipDrafts, ScipError> {
        let mut drafts = ScipDrafts::default();
        // The key each SCIP symbol was written under, so a reference can point at
        // a row this pass produced.
        let mut keyed: BTreeMap<String, String> = BTreeMap::new();
        // The SCIP symbol each project-local key was claimed by, so a collision
        // names both sides.
        let mut claimed: BTreeMap<String, String> = BTreeMap::new();
        let mut prepared: Vec<PreparedDocument> = Vec::new();

        for document in self.index.documents() {
            if self.is_dirty(&document.path) {
                drafts.report.dirty.push(document.path.clone());
                continue;
            }
            let converted = self.prepare(document, &mut drafts.report)?;
            drafts.report.documents += 1;
            // Definitions first: a reference may point at a symbol this pass has
            // not written yet, and the key has to exist before it does.
            for definition in &converted.definitions {
                if let Some(previous) = keyed.get(&definition.symbol_id) {
                    if previous != &definition.key {
                        return Err(ScipError::Collision {
                            document: document.path.clone(),
                            key: definition.key.clone(),
                            first: previous.clone(),
                            second: definition.symbol_id.clone(),
                        });
                    }
                    // One SCIP symbol, two sites: the same definition recorded
                    // twice. One row, and the repeat is counted.
                    drafts.report.duplicates += 1;
                    continue;
                }
                if let Some(first) = claimed.get(&definition.key) {
                    return Err(ScipError::Collision {
                        document: document.path.clone(),
                        key: definition.key.clone(),
                        first: first.clone(),
                        second: definition.symbol_id.clone(),
                    });
                }
                claimed.insert(definition.key.clone(), definition.symbol_id.clone());
                keyed.insert(definition.symbol_id.clone(), definition.key.clone());
                drafts.symbols.push(definition.draft.clone());
                drafts.occurrences.push(definition.occurrence.clone());
                drafts.report.definitions += 1;
            }
            prepared.push(converted);
        }

        for document in &prepared {
            for reference in &document.references {
                let Some(target_key) = keyed.get(&reference.symbol_id) else {
                    // Defined outside this index: an unresolved reference, not a
                    // fake definition.
                    drafts.report.external += 1;
                    continue;
                };
                let target = SymbolRef::new(self.project, target_key.clone())?;
                drafts.occurrences.push(OccurrenceDraft::new(
                    self.project,
                    document.path.clone(),
                    target.clone(),
                    reference.role,
                    reference.range,
                    Provenance::Scip,
                )?);
                drafts.report.references += 1;
                let Some(source_key) = &reference.source else {
                    // A reference outside every definition: the graph has nothing
                    // to draw an edge from, and the occurrence above is still the
                    // fact.
                    continue;
                };
                let source = SymbolRef::new(self.project, source_key.clone())?;
                drafts.edges.push(
                    Edge::new(
                        source,
                        target,
                        reference.kind,
                        EdgeSource::precise(&reference.evidence),
                    )
                    .at(document.path.clone(), reference.range.start_line),
                );
                drafts.report.exact_edges += 1;
            }
        }

        Ok(drafts)
    }

    /// Whether the tree has uncommitted changes to a document.
    fn is_dirty(&self, path: &str) -> bool {
        self.freshness.is_some_and(|fresh| fresh.is_dirty(path))
    }

    /// Convert one document into the rows it will produce, without writing them.
    ///
    /// A prepared document rather than a direct write because definitions have
    /// to be keyed before references can be pointed at them, and because a
    /// collision must fail the whole import rather than leave half of it in a
    /// batch.
    fn prepare(
        &self,
        document: &Document,
        report: &mut ImportReport,
    ) -> Result<PreparedDocument, ScipError> {
        let source = self
            .sources
            .get(&document.path)
            .ok_or_else(|| ScipError::MissingSource {
                document: document.path.clone(),
            })?;
        let lines = Lines::new(source);
        let declarations = declaration_sites(document, &lines)?;
        let (mut definitions, sites) =
            self.prepare_definitions(document, source, &lines, &declarations, report)?;
        self.attach_containers(&mut definitions, &sites)?;
        let references = Self::prepare_references(document, &lines, &sites, report)?;
        Ok(PreparedDocument {
            path: document.path.clone(),
            definitions,
            references,
        })
    }

    /// Convert one document's definitions into rows, collecting their sites.
    fn prepare_definitions(
        &self,
        document: &Document,
        source: &str,
        lines: &Lines<'_>,
        declarations: &BTreeMap<String, Vec<(usize, usize)>>,
        report: &mut ImportReport,
    ) -> Result<(Vec<PreparedDefinition>, Vec<Site>), ScipError> {
        let mut definitions: Vec<PreparedDefinition> = Vec::new();
        // Every definition site, in the same order, so a container and a
        // reference can both be found by containment.
        let mut sites: Vec<Site> = Vec::new();
        for occurrence in document.definitions() {
            if occurrence.symbol.is_empty() {
                report.unnamed += 1;
                continue;
            }
            let parsed = ScipSymbol::parse(&occurrence.symbol)?;
            if parsed.is_local() {
                report.locals += 1;
                continue;
            }
            let range = lines.range(&document.path, occurrence.range, document.encoding)?;
            let start = lines.offset(range.start_line, range.start_col);
            let end = lines.offset(range.end_line, range.end_col);
            let matched = declarations
                .get(&occurrence.symbol)
                .map_or(&[][..], Vec::as_slice)
                .iter()
                .find_map(|(start, end)| self.match_symbol(document, source, *start, *end));
            let key = if let Some(symbol) = matched {
                report.matched += 1;
                local_key(&document.path, &symbol.qualified)
            } else {
                report.precise_only += 1;
                local_key(
                    &document.path,
                    &parsed.qualified(separator(&document.language)),
                )
            };
            let info = self.index.symbol(&occurrence.symbol);
            // The name a human searches for. The approximate tier's qualified
            // spelling wins for the same reason its kind does: it is what the
            // full-text index already holds, and replacing `Store::open` with
            // `open` on every index pass would lose the qualified search the
            // schema's prefix index exists for.
            let human_key = matched
                .map(|symbol| symbol.qualified.clone())
                .or_else(|| {
                    info.map(|info| info.display_name.clone())
                        .filter(|name| !name.is_empty())
                })
                .unwrap_or_else(|| parsed.name());
            // The approximate tier read the syntax, so its kind is the one the
            // graph's vocabulary is defined in; the indexer's fine-grained kind
            // is used where the extractor saw nothing, and the descriptor's
            // shape is the last resort. Preferring the indexer's kind would make
            // a row's kind depend on which tier ran last, and a `class` that
            // becomes a `type` on every index pass is churn nobody can act on.
            let kind = matched
                .map(|symbol| symbol.kind)
                .or_else(|| info.and_then(|info| info.kind))
                .or_else(|| {
                    parsed
                        .descriptors()
                        .last()
                        .and_then(|last| last.suffix.symbol_kind())
                })
                .unwrap_or(SymbolKind::Variable);
            let evidence =
                ScipOccurrence::new(occurrence.symbol.clone(), document.path.clone(), range)?;
            let mut draft = SymbolDraft::new(
                self.project,
                key.clone(),
                human_key,
                kind,
                document.path.clone(),
                range,
            )?
            .precise(&evidence);
            if let Some(signature) = info.and_then(|info| info.signature.clone()) {
                draft = draft.signed(signature);
            }
            let identity = SymbolRef::new(self.project, key.clone())?;
            let site = OccurrenceDraft::new(
                self.project,
                document.path.clone(),
                identity,
                OccurrenceRole::Definition,
                range,
                Provenance::Scip,
            )?;
            sites.push(Site {
                // The declaration's extent when the approximate tier saw it, so
                // that a reference written inside the body is found. The
                // identifier alone would only contain other identifiers.
                start: matched.map_or(start, |symbol| symbol.start),
                end: matched.map_or(end, |symbol| symbol.end),
                key: key.clone(),
            });
            definitions.push(PreparedDefinition {
                symbol_id: occurrence.symbol.clone(),
                key,
                draft,
                occurrence: site,
            });
        }
        Ok((definitions, sites))
    }

    /// Point each definition at the container it sits inside.
    fn attach_containers(
        &self,
        definitions: &mut [PreparedDefinition],
        sites: &[Site],
    ) -> Result<(), ScipError> {
        // Containers are resolved after every definition is known, because an
        // index may record a method before the type that contains it.
        for (definition, site) in definitions.iter_mut().zip(sites) {
            let Some(enclosing) = container_of(sites, site.start, site.end) else {
                continue;
            };
            if enclosing != definition.key {
                definition.draft = definition
                    .draft
                    .clone()
                    .in_container(SymbolRef::new(self.project, enclosing)?);
            }
        }
        Ok(())
    }

    /// Convert one document's references into rows.
    fn prepare_references(
        document: &Document,
        lines: &Lines<'_>,
        sites: &[Site],
        report: &mut ImportReport,
    ) -> Result<Vec<PreparedReference>, ScipError> {
        let mut references = Vec::new();
        for occurrence in document.references() {
            if occurrence.symbol.is_empty() {
                report.unnamed += 1;
                continue;
            }
            let parsed = ScipSymbol::parse(&occurrence.symbol)?;
            if parsed.is_local() {
                report.locals += 1;
                continue;
            }
            let range = lines.range(&document.path, occurrence.range, document.encoding)?;
            let start = lines.offset(range.start_line, range.start_col);
            let end = lines.offset(range.end_line, range.end_col);
            // The indexer's own idea of which definition encloses the site,
            // when it sent one. It is the only answer available for a site whose
            // text is not inside any declaration the approximate tier saw.
            let enclosing = match occurrence.enclosing {
                Some(enclosing) => {
                    let enclosing = lines.range(&document.path, enclosing, document.encoding)?;
                    Some((
                        lines.offset(enclosing.start_line, enclosing.start_col),
                        lines.offset(enclosing.end_line, enclosing.end_col),
                    ))
                }
                None => None,
            };
            let source = source_of(sites, (start, end), enclosing);
            if source.is_none() {
                // A reference outside every definition the graph holds: the
                // occurrence is still written, and the edge is not invented.
                report.unattributed += 1;
            }
            let evidence =
                ScipOccurrence::new(occurrence.symbol.clone(), document.path.clone(), range)?;
            references.push(PreparedReference {
                symbol_id: occurrence.symbol.clone(),
                range,
                role: occurrence.roles.occurrence_role(),
                kind: edge_kind(edge_hint(occurrence.roles)),
                source,
                evidence,
            });
        }
        Ok(references)
    }

    /// The approximate symbol a definition corresponds to, when one does.
    fn match_symbol(
        &self,
        document: &Document,
        source: &str,
        start: usize,
        end: usize,
    ) -> Option<&ApproximateSymbol> {
        let text = source.get(start..end)?;
        self.approximate
            .get(&document.path)
            .iter()
            .filter(|symbol| symbol.contains(start, end) && symbol.name == text)
            .min_by_key(|symbol| symbol.width())
    }
}

/// Every site that declares a symbol, forward or not, keyed by symbol.
///
/// A C++ method is declared in its class and defined out of line, and the
/// declaration is the site the approximate tier saw - so a definition that
/// matches no approximate symbol on its own position can still be identified
/// through its declaration. That is the difference between agreeing by a match
/// and agreeing because two spellings coincided.
fn declaration_sites(
    document: &Document,
    lines: &Lines<'_>,
) -> Result<BTreeMap<String, Vec<(usize, usize)>>, ScipError> {
    let mut declarations: BTreeMap<String, Vec<(usize, usize)>> = BTreeMap::new();
    for occurrence in document
        .occurrences
        .iter()
        .filter(|occurrence| occurrence.roles.definition() && !occurrence.symbol.is_empty())
    {
        let range = lines.range(&document.path, occurrence.range, document.encoding)?;
        declarations
            .entry(occurrence.symbol.clone())
            .or_default()
            .push((
                lines.offset(range.start_line, range.start_col),
                lines.offset(range.end_line, range.end_col),
            ));
    }
    Ok(declarations)
}

/// An empty approximate tier, for an importer that was given none.
static EMPTY_APPROXIMATE: Approximate = Approximate {
    documents: BTreeMap::new(),
};

/// No document text, for an importer that was given none.
static EMPTY_SOURCES: BTreeMap<String, String> = BTreeMap::new();

/// A definition site, by byte span and key.
#[derive(Clone, Debug)]
struct Site {
    start: usize,
    end: usize,
    key: String,
}

/// The innermost definition whose declaration strictly contains a byte span.
///
/// Strictly, because a definition is not its own container: a definition asking
/// for its container must not get itself. The span is the declaration's extent
/// where the approximate tier knows it, so a method inside an `impl` block is
/// contained by the block's symbol and a field by its struct.
fn container_of(sites: &[Site], start: usize, end: usize) -> Option<String> {
    sites
        .iter()
        .filter(|site| site.start <= start && end <= site.end)
        .filter(|site| site.start != start || site.end != end)
        .min_by_key(|site| site.end.saturating_sub(site.start))
        .map(|site| site.key.clone())
}

/// The definition a reference is written inside, if the graph holds one.
///
/// The enclosing range the indexer sent wins when there is one: it names the
/// enclosing item's own extent, so equality is a match and not a mistake. The
/// fallback is containment of the site's own range, where equality is excluded
/// because a site at a definition's exact position names that definition rather
/// than being written inside it.
fn source_of(
    sites: &[Site],
    own: (usize, usize),
    enclosing: Option<(usize, usize)>,
) -> Option<String> {
    let (start, end) = enclosing.unwrap_or(own);
    sites
        .iter()
        .filter(|site| site.start <= start && end <= site.end)
        .filter(|site| enclosing.is_some() || site.start != own.0 || site.end != own.1)
        .min_by_key(|site| site.end.saturating_sub(site.start))
        .map(|site| site.key.clone())
}

/// The separator the approximate tier joins a nested name with.
///
/// Restated rather than imported: the precise tier must not depend on the
/// approximate one at run time. `tests/identity.rs` holds the two tables to each
/// other, so a language added to one and not the other fails a test rather than
/// producing two keys for one definition.
#[must_use]
pub fn separator(language: &str) -> &'static str {
    match language {
        "rust" | "cpp" | "c" => "::",
        _ => ".",
    }
}

/// What an edge asserts, from what the site does with the symbol.
///
/// SCIP records reads, writes and imports; it does not record calls. A call is a
/// read of a callable, and claiming `calls` for it would be the precise tier
/// asserting something the index never said.
#[derive(Clone, Copy)]
enum EdgeHint {
    Import,
    Write,
    Read,
    Reference,
}

const fn edge_hint(roles: crate::replen_scip::index::Roles) -> EdgeHint {
    if roles.import() {
        EdgeHint::Import
    } else if roles.writes() {
        EdgeHint::Write
    } else if roles.reads() {
        EdgeHint::Read
    } else {
        EdgeHint::Reference
    }
}

const fn edge_kind(hint: EdgeHint) -> EdgeKind {
    match hint {
        EdgeHint::Import => EdgeKind::Imports,
        EdgeHint::Write => EdgeKind::Writes,
        EdgeHint::Read => EdgeKind::Reads,
        EdgeHint::Reference => EdgeKind::References,
    }
}

/// One document, converted and keyed but not yet written.
struct PreparedDocument {
    path: String,
    definitions: Vec<PreparedDefinition>,
    references: Vec<PreparedReference>,
}

/// One definition, converted and keyed.
struct PreparedDefinition {
    symbol_id: String,
    key: String,
    draft: SymbolDraft,
    occurrence: OccurrenceDraft,
}

/// One reference, converted and keyed.
struct PreparedReference {
    symbol_id: String,
    range: Range,
    role: OccurrenceRole,
    kind: EdgeKind,
    source: Option<String>,
    evidence: ScipOccurrence,
}

/// The line table of one document, and the conversions from a position to a
/// byte offset.
///
/// A local copy of what `crate::replen_extract::span` does, for the same reason: a column
/// is a count of units and the graph stores bytes, so somebody has to hold the
/// lines. This one is five methods and no dependency.
struct Lines<'a> {
    source: &'a str,
    starts: Vec<usize>,
}

impl<'a> Lines<'a> {
    /// Index the lines of a document.
    fn new(source: &'a str) -> Self {
        let mut starts = vec![0];
        for (offset, byte) in source.bytes().enumerate() {
            if byte == b'\n' {
                starts.push(offset + 1);
            }
        }
        Self { source, starts }
    }

    /// The text of a line, without its line ending.
    fn line(&self, number: u32) -> Option<&'a str> {
        let index = usize::try_from(number).ok()?;
        let start = *self.starts.get(index)?;
        let end = self
            .starts
            .get(index + 1)
            .copied()
            .unwrap_or(self.source.len());
        let line = self.source.get(start..end)?;
        let line = line.strip_suffix('\n').unwrap_or(line);
        Some(line.strip_suffix('\r').unwrap_or(line))
    }

    /// How many lines the document has.
    const fn len(&self) -> usize {
        self.starts.len()
    }

    /// A range in the document's own units, as the graph stores it.
    fn range(&self, document: &str, range: Range, encoding: Encoding) -> Result<Range, ScipError> {
        let start_col = self.column(document, range.start_line, range.start_col, encoding)?;
        let end_col = self.column(document, range.end_line, range.end_col, encoding)?;
        Range::new(range.start_line, start_col, range.end_line, end_col).map_err(|error| {
            ScipError::Range {
                document: document.to_owned(),
                detail: format!("{error}"),
            }
        })
    }

    /// A column in the document's own units, as a byte column.
    fn column(
        &self,
        document: &str,
        line: u32,
        column: u32,
        encoding: Encoding,
    ) -> Result<u32, ScipError> {
        let Some(text) = self.line(line) else {
            return Err(ScipError::Column {
                document: document.to_owned(),
                line,
                column,
                detail: format!("the document has {} lines", self.len()),
            });
        };
        encoding
            .column_to_byte(text, column)
            .ok_or_else(|| ScipError::Column {
                document: document.to_owned(),
                line,
                column,
                detail: format!(
                    "a {} column of {column} is not a position in a line of {} bytes",
                    encoding.name(),
                    text.len()
                ),
            })
    }

    /// The byte offset of a position already converted to bytes.
    fn offset(&self, line: u32, byte_column: u32) -> usize {
        let index = usize::try_from(line).unwrap_or(usize::MAX);
        self.starts
            .get(index)
            .copied()
            .unwrap_or(self.source.len())
            .saturating_add(usize::try_from(byte_column).unwrap_or(0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_is_read_without_its_ending() {
        let lines = Lines::new("ab\ncd\r\n");
        assert_eq!(lines.line(0), Some("ab"));
        assert_eq!(lines.line(1), Some("cd"));
        assert_eq!(lines.line(2), Some(""));
        assert_eq!(lines.line(3), None);
        assert_eq!(lines.offset(1, 2), 5);
    }

    #[test]
    fn a_position_past_the_last_line_is_refused() {
        let lines = Lines::new("ab\n");
        let error = lines.column("a.rs", 9, 0, Encoding::Utf8);
        assert!(
            matches!(&error, Err(ScipError::Column { line: 9, .. })),
            "unexpected: {error:?}"
        );
    }

    #[test]
    fn the_innermost_enclosing_site_wins() {
        let sites = vec![
            Site {
                start: 0,
                end: 40,
                key: String::from("a.rs#A"),
            },
            Site {
                start: 5,
                end: 30,
                key: String::from("a.rs#A::b"),
            },
        ];
        assert_eq!(
            container_of(&sites, 10, 12),
            Some(String::from("a.rs#A::b"))
        );
        assert_eq!(container_of(&sites, 35, 37), Some(String::from("a.rs#A")));
        // A site is not its own container.
        assert_eq!(container_of(&sites, 5, 30), Some(String::from("a.rs#A")));
        assert_eq!(container_of(&sites, 100, 101), None);
    }

    #[test]
    fn a_reference_is_attributed_by_containment_or_by_the_indexers_hint() {
        let sites = vec![
            Site {
                start: 0,
                end: 40,
                key: String::from("a.rs#A"),
            },
            Site {
                start: 5,
                end: 30,
                key: String::from("a.rs#A::b"),
            },
        ];
        assert_eq!(
            source_of(&sites, (10, 12), None),
            Some(String::from("a.rs#A::b"))
        );
        // The hint names the enclosing item's extent, so equality is a match.
        assert_eq!(
            source_of(&sites, (10, 12), Some((0, 40))),
            Some(String::from("a.rs#A"))
        );
        // A site at a definition's exact position names that definition rather
        // than being written inside it.
        assert_eq!(
            source_of(&sites, (5, 30), None),
            Some(String::from("a.rs#A"))
        );
        assert_eq!(source_of(&sites, (100, 101), None), None);
    }

    #[test]
    fn an_edge_kind_is_what_the_site_did() {
        assert_eq!(edge_kind(EdgeHint::Import), EdgeKind::Imports);
        assert_eq!(edge_kind(EdgeHint::Write), EdgeKind::Writes);
        assert_eq!(edge_kind(EdgeHint::Read), EdgeKind::Reads);
        assert_eq!(edge_kind(EdgeHint::Reference), EdgeKind::References);
    }

    #[test]
    fn a_separator_follows_the_language() {
        assert_eq!(separator("rust"), "::");
        assert_eq!(separator("cpp"), "::");
        assert_eq!(separator("python"), ".");
        assert_eq!(separator("typescript"), ".");
    }
}
