//! What one file's extraction produced, and how it becomes graph rows.
//!
//! An [`Outline`] is the approximate tier's whole answer for one file: its
//! symbols with byte spans and graph ranges, the call sites and mentions it saw,
//! the imports it read, and how many syntax errors it walked past. Nothing in it
//! is resolved across files: a reference names what the file wrote, not what it
//! means elsewhere. What the file can answer about itself it does answer -
//! [`Outline::drafts`] draws an edge when a name matches one definition in the
//! same outline - and the rest is the resolver's work (K3.6), reported by the
//! reader as a blind spot rather than guessed at here.
//!
//! # The edge rule reaches here too
//!
//! Every edge this module emits is [`EdgeSource::heuristic`] with
//! [`Provenance::TreeSitter`], and there is no other constructor call in the
//! crate. The type system would refuse `exact` without a precise occurrence, so
//! this is a second lock on the same door rather than the only one - but a
//! reader of this file should be able to see that the tier cannot claim more
//! than it knows.
//!
//! # Which edges a file can draw on its own
//!
//! A reference names a string, and a string only becomes an identity when the
//! target is a definition in the same file: the qualified name is then spelled
//! by this outline and the key needs no resolver. So the attribution edges are
//! drawn exactly there - one name, one definition in the file - and nowhere
//! else. A name with no candidate or with two is not an edge: the first is a
//! symbol outside this file (resolver K3.6's work, and a named blind spot until
//! then) and the second is an ambiguity a guess would settle wrongly. That is
//! the honesty the `tests_of` answer depends on: a test the extractor cannot
//! attribute stays `unattributed` rather than acquiring an invented edge.

use std::collections::{BTreeMap, BTreeSet};

use core::fmt;

use automata_graph::{
    Edge, EdgeKind, EdgeSource, FileSpec, OccurrenceDraft, OccurrenceRole, ProjectKey, Provenance,
    Range, Snapshot, SymbolDraft, SymbolKind, SymbolRef, Visibility, local_key, tests::Runner,
};

use crate::error::ExtractError;
use crate::language::Language;
use crate::span::Span;

/// A symbol as the approximate tier found it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct SymbolOut {
    /// The name as written, reduced to its last segment.
    pub name: String,
    /// The name within the file: the containers' names, then this one.
    ///
    /// It carries the declaration's parameter list when the file gives the name
    /// more than one shape - `load(int)` beside `load(const std::string&)` - and
    /// not otherwise, because this string is the symbol's identity:
    /// [`local_key`] is the path and this name, and `symbols_project_key` is
    /// unique on it. A name the file declares once is already unique inside the
    /// file, so appending a parameter list to it would move a key nobody asked
    /// to move. See [`crate::extract`] for where the decision is made.
    pub qualified: String,
    /// What it is.
    pub kind: SymbolKind,
    /// How widely it can be named.
    pub visibility: Visibility,
    /// Where it is, in bytes.
    pub span: Span,
    /// Where it is, as the graph stores it.
    pub range: Range,
    /// The index in [`Outline::symbols`] of the symbol that lexically contains
    /// this one.
    pub container: Option<usize>,
    /// The declaration text, before the body.
    pub signature: Option<String>,
    /// The documentation attached to the declaration, when the language has it.
    pub doc: Option<String>,
    /// Whether this is a pytest fixture rather than a case.
    ///
    /// A fixture is not a test and not a plain function: it is the setup a test
    /// names in its signature, which is what the `fixture` edge is drawn to.
    pub fixture: bool,
    /// The names the declaration's parameter list binds.
    ///
    /// A pytest test reaches a fixture by naming it here, not by calling it, so
    /// this is the only site a fixture edge can be read from. Empty for every
    /// other language, and for a callable that takes nothing.
    pub params: Vec<String>,
}

/// A name the file mentions, and how.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ReferenceOut {
    /// The name as written, which may be a path: `Counter::new`, `a.b`.
    pub name: String,
    /// The last segment of [`ReferenceOut::name`].
    pub simple: String,
    /// Whether the mention is a call site.
    pub call: bool,
    /// Whether the mention is a macro invocation rather than a function call.
    ///
    /// The call capture sees both `open()` and `twice!(2)`; the difference is
    /// the edge kind the graph stores (`calls` against `macro`), so it is
    /// recorded rather than inferred later from a string that no longer has the
    /// `!` in it.
    pub macro_call: bool,
    /// Whether the name is bound as a value: `let greet_fn = greet;`.
    pub bind: bool,
    /// Where it is, in bytes.
    pub span: Span,
    /// Where it is, as the graph stores it.
    pub range: Range,
    /// The index in [`Outline::symbols`] of the innermost symbol containing the
    /// mention, when there is one.
    pub enclosing: Option<usize>,
}

/// A path the file imports.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ImportOut {
    /// The path as written, without its delimiters and without an alias.
    pub text: String,
    /// Where it is, in bytes.
    pub span: Span,
    /// Where it is, as the graph stores it.
    pub range: Range,
    /// The index in [`Outline::symbols`] of the innermost symbol containing the
    /// import, when there is one.
    ///
    /// A `use` inside a function is that function's import; a module-level one
    /// has no owning symbol, and a re-export it spells has nowhere to be drawn
    /// from without inventing a row.
    pub enclosing: Option<usize>,
}

/// One file, as the approximate tier saw it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Outline {
    /// Which grammar read the file.
    pub language: Language,
    /// The project-relative path the file was read as.
    pub path: String,
    /// Every definition, in document order.
    pub symbols: Vec<SymbolOut>,
    /// Every call site and mention, in document order.
    pub references: Vec<ReferenceOut>,
    /// Every import, in document order.
    pub imports: Vec<ImportOut>,
    /// How many syntax-error nodes the parse produced.
    ///
    /// Zero on a clean file. Non-zero does not mean the outline is empty: the
    /// symbols before the error are still there, which is the whole point of a
    /// partial outline.
    pub errors: usize,
}

impl Outline {
    /// How deeply a symbol is nested, counting its containers.
    #[must_use]
    pub fn depth(&self, index: usize) -> usize {
        let mut depth = 0;
        let mut cursor = self.symbols.get(index).and_then(|symbol| symbol.container);
        while let Some(parent) = cursor {
            depth += 1;
            cursor = self.symbols.get(parent).and_then(|symbol| symbol.container);
        }
        depth
    }

    /// The test runner this file's tests use, derived from its language.
    ///
    /// The graph has no runner column, and it should not gain one for a word
    /// that the file's language already says: `automata-graph::tests::Runner` derives
    /// the same value from the language the file was discovered under
    /// ([`Runner::of_language`]). This method is the producer half of that pair,
    /// so a test can assert the mapping without opening a graph, and the two
    /// cannot drift without one of them failing.
    #[must_use]
    pub fn runner(&self) -> Runner {
        Runner::of_language(self.language.name())
    }

    /// The outline as the committed golden files spell it.
    ///
    /// One line per row, indented by nesting, with the graph range and the byte
    /// span both written out: the range is what the graph stores and the span
    /// is what the extractor computed, so a golden pins the conversion between
    /// them rather than trusting it.
    #[must_use]
    pub fn render(&self) -> String {
        let mut lines: Vec<String> = Vec::new();
        lines.push(format!("language: {}", self.language.name()));
        lines.push(format!("path: {}", self.path));
        lines.push(format!("symbols: {}", self.symbols.len()));
        for index in 0..self.symbols.len() {
            let symbol = &self.symbols[index];
            lines.push(format!(
                "{}{} {} @{}:{}..{}:{} bytes={}..{} {} sig={} doc={}",
                "  ".repeat(self.depth(index)),
                symbol.kind.tag(),
                symbol.qualified,
                symbol.range.start_line,
                symbol.range.start_col,
                symbol.range.end_line,
                symbol.range.end_col,
                symbol.span.start(),
                symbol.span.end(),
                symbol.visibility.tag(),
                quoted(symbol.signature.as_deref()),
                quoted(symbol.doc.as_deref()),
            ));
        }
        lines.push(format!("references: {}", self.references.len()));
        for reference in &self.references {
            let owner = reference
                .enclosing
                .and_then(|index| self.symbols.get(index))
                .map_or("-", |symbol| symbol.qualified.as_str());
            lines.push(format!(
                "  {} {} @{}:{}..{}:{} bytes={}..{} in={}",
                reference_shape(reference),
                reference.name,
                reference.range.start_line,
                reference.range.start_col,
                reference.range.end_line,
                reference.range.end_col,
                reference.span.start(),
                reference.span.end(),
                owner,
            ));
        }
        lines.push(format!("imports: {}", self.imports.len()));
        for import in &self.imports {
            lines.push(format!(
                "  {} @{}:{}..{}:{} bytes={}..{}",
                import.text,
                import.range.start_line,
                import.range.start_col,
                import.range.end_line,
                import.range.end_col,
                import.span.start(),
                import.span.end(),
            ));
        }
        lines.push(format!("errors: {}", self.errors));
        let mut rendered = lines.join("\n");
        rendered.push('\n');
        rendered
    }

    /// The graph rows this outline produces.
    ///
    /// Definitions, one definition occurrence each, one containment edge per
    /// nested symbol, and the attribution edges this file can resolve on its
    /// own: a call, a macro invocation, a re-export, a pytest fixture and a
    /// binding, each drawn only to a definition in the same outline whose name
    /// matches exactly once, and only from a symbol a test or fixture can
    /// reach. A reference with no match or with more than one is
    /// left to the resolver and shows up in the reader's `unknown` list instead
    /// of becoming a guess. A test that reaches nothing is still a symbol of
    /// kind [`SymbolKind::Test`]; it has no outgoing attribution edge, which is
    /// precisely what makes the reader call it `unattributed`.
    ///
    /// # Errors
    ///
    /// Returns [`ExtractError::Graph`] with [`automata_graph::GraphError::Empty`] when the
    /// outline's path or a symbol's qualified name is blank. A key and a file
    /// row are paths and names, so an empty one is not a row the graph can
    /// store; the extractor never produces a blank symbol name, so an
    /// [`Outline`] read from a file always drafts.
    pub fn drafts(&self, project: &ProjectKey) -> Result<Drafts, ExtractError> {
        let mut drafts = Drafts::default();
        for symbol in &self.symbols {
            // The key and the human name are the same qualified name, and that
            // is what makes an overloaded name an identity a human can still
            // read: `src/overload.cpp#load(int value)` as the key and
            // `load(int value)` as the human name. The precise tier does not
            // spell this key itself - its own key for both overloads is the
            // qualified name without the parameter list, because
            // `ScipSymbol::qualified` drops the disambiguator - so it lands on
            // this row by matching the definition's position to this symbol and
            // copying this key. An overloaded name carries its parameter list
            // in that string (see [`SymbolOut::qualified`]) because the name
            // alone is not an identity; the readable form a human searches for
            // is the same qualified name, since `load(int)` is the name a human
            // writes when they mean one of the two.
            let key = local_key(&self.path, &symbol.qualified);
            let mut draft = SymbolDraft::new(
                project,
                key.clone(),
                symbol.qualified.clone(),
                symbol.kind,
                self.path.clone(),
                symbol.range,
            )?
            .with_visibility(symbol.visibility);
            if let Some(signature) = &symbol.signature {
                draft = draft.signed(signature.clone());
            }
            if let Some(container) = symbol.container.and_then(|at| self.symbols.get(at)) {
                let owner = SymbolRef::new(project, local_key(&self.path, &container.qualified))?;
                draft = draft.in_container(owner);
            }
            let identity = SymbolRef::new(project, key)?;
            drafts.occurrences.push(OccurrenceDraft::new(
                project,
                self.path.clone(),
                identity.clone(),
                OccurrenceRole::Definition,
                symbol.range,
                Provenance::TreeSitter,
            )?);
            if let Some(container) = symbol.container.and_then(|at| self.symbols.get(at)) {
                let owner = SymbolRef::new(project, local_key(&self.path, &container.qualified))?;
                drafts.edges.push(
                    Edge::new(
                        owner,
                        identity,
                        EdgeKind::Contains,
                        EdgeSource::heuristic(Provenance::TreeSitter),
                    )
                    .at(self.path.clone(), symbol.range.start_line),
                );
            }
            drafts.symbols.push(draft);
        }
        let (edges, unresolved) = self.own_edges(project)?;
        drafts.edges.extend(edges);
        drafts.unresolved = unresolved;
        Ok(drafts)
    }

    /// The edges this file draws between its own symbols.
    ///
    /// The rule is one name, one definition in this outline. That is the only
    /// case where the target's key is a fact rather than a guess: the qualified
    /// name is spelled here, and [`local_key`] needs nothing else. A name with
    /// two definitions is ambiguous - the resolver's job, not an edge - and a
    /// name with none belongs to another file, which a single file's outline
    /// cannot see. Both refusals are silent here and named by the reader: the
    /// ambiguous one is the dispatch-table blind spot, and the missing one is
    /// recorded in [`Drafts::unresolved`] so `tests_of` can answer `cross_file`
    /// instead of returning nothing.
    ///
    /// The shapes the test reader attributes are produced here: `calls` from a
    /// call site, `macro` from a macro invocation (the expansion is a blind
    /// spot, but the macro symbol is a fact), `reexports` from a Rust `use`
    /// whose target is in this file, `fixture` from a test's parameter
    /// naming a pytest fixture, and `binds` from a name bound as a value. A
    /// mention that is none of those is a `references` edge: it names the
    /// symbol without using it, which is exactly the dispatch-table blind spot
    /// the reader reports.
    ///
    /// # Only what a test can reach
    ///
    /// A source is written only if the file's own edges can reach it from a
    /// test or a fixture, and the seed is every test and every fixture. An edge
    /// from code no test can see changes no `tests_of` answer, and this tier is
    /// not claiming the whole call graph - that is the resolver's (K3.6), and a
    /// claim here would be one this tier cannot check. The restriction also
    /// keeps the rows a *different* reader sees unchanged: a file with no test
    /// in it produces the same draft it produced before the marking existed, so
    /// adding the producer does not silently re-rank every other consumer's
    /// answer.
    fn own_edges(
        &self,
        project: &ProjectKey,
    ) -> Result<(Vec<Edge>, Vec<UnresolvedOut>), ExtractError> {
        let by_name = self.symbols_by_name();
        let reachable = self.reachable_from_tests(&by_name);
        let mut edges: Vec<Edge> = Vec::new();
        let mut unresolved: Vec<UnresolvedOut> = Vec::new();
        let mut noted: BTreeSet<(String, String)> = BTreeSet::new();
        let mut drawn: BTreeSet<(usize, usize, EdgeKind)> = BTreeSet::new();
        for reference in &self.references {
            let Some(source_at) = reference.enclosing else {
                continue;
            };
            if !reachable.contains(&source_at) {
                continue;
            }
            let Some(source) = self.symbols.get(source_at) else {
                continue;
            };
            let target_at = match on_file(&by_name, &reference.simple, source_at) {
                OnFile::One(target) => target,
                OnFile::None => {
                    // Only a shape that asserts a use is recorded: a mention
                    // names a type or a variable and is not what `tests_of`
                    // follows, and a `use` path names a module rather than the
                    // item it brings in.
                    if reference.call || reference.macro_call || reference.bind {
                        self.note_unresolved(
                            project,
                            &mut unresolved,
                            &mut noted,
                            source,
                            &reference.simple,
                            reference.range.start_line,
                        )?;
                    }
                    continue;
                }
                // Ambiguous in this file: a settleable identity the resolver
                // owns, not a name the file cannot see.
                OnFile::Many | OnFile::Own => continue,
            };
            let Some(target) = self.symbols.get(target_at) else {
                continue;
            };
            let kind = if reference.macro_call {
                EdgeKind::Macro
            } else if reference.call {
                EdgeKind::Calls
            } else if reference.bind {
                EdgeKind::Binds
            } else {
                EdgeKind::References
            };
            if !drawn.insert((source_at, target_at, kind)) {
                continue;
            }
            edges.push(edge_between(
                &self.path,
                project,
                source,
                target,
                kind,
                reference.range.start_line,
            )?);
        }
        self.import_edges(project, &by_name, &reachable, &mut drawn, &mut edges)?;
        self.fixture_edges(
            project,
            &by_name,
            &mut drawn,
            &mut edges,
            &mut unresolved,
            &mut noted,
        )?;
        Ok((edges, unresolved))
    }

    /// Re-export edges from a Rust `use`.
    ///
    /// A re-export is a Rust `use`, because a Rust `use` names an *item*:
    /// `use crate::greet as reexported` is the name a symbol in this file
    /// answers to. Every other language's import names a module or a file
    /// (`from .store import open`, `import { open } from "./store"`), so a
    /// same-named symbol here is a different thing and the edge would be a
    /// false attribution.
    fn import_edges(
        &self,
        project: &ProjectKey,
        by_name: &BTreeMap<&str, Vec<usize>>,
        reachable: &BTreeSet<usize>,
        drawn: &mut BTreeSet<(usize, usize, EdgeKind)>,
        edges: &mut Vec<Edge>,
    ) -> Result<(), ExtractError> {
        if self.language != Language::Rust {
            return Ok(());
        }
        for import in &self.imports {
            let Some(source_at) = import.enclosing else {
                continue;
            };
            if !reachable.contains(&source_at) {
                continue;
            }
            let Some(source) = self.symbols.get(source_at) else {
                continue;
            };
            let name = import_name(&import.text);
            let Some(target_at) = Self::only_candidate(by_name, &name, source_at) else {
                continue;
            };
            let Some(target) = self.symbols.get(target_at) else {
                continue;
            };
            if !drawn.insert((source_at, target_at, EdgeKind::Reexports)) {
                continue;
            }
            edges.push(edge_between(
                &self.path,
                project,
                source,
                target,
                EdgeKind::Reexports,
                import.range.start_line,
            )?);
        }
        Ok(())
    }

    /// Fixture edges from a test's parameter.
    ///
    /// A pytest fixture is reached by naming it in a signature, so the site is
    /// the test's own line and the target must be a fixture in this file: a
    /// fixture in `conftest.py` is another file's symbol, and that gap is the
    /// reader's `fixture` blind spot rather than an invented edge.
    fn fixture_edges(
        &self,
        project: &ProjectKey,
        by_name: &BTreeMap<&str, Vec<usize>>,
        drawn: &mut BTreeSet<(usize, usize, EdgeKind)>,
        edges: &mut Vec<Edge>,
        unresolved: &mut Vec<UnresolvedOut>,
        noted: &mut BTreeSet<(String, String)>,
    ) -> Result<(), ExtractError> {
        for (source_at, symbol) in self.symbols.iter().enumerate() {
            // A parameter is an injection only where pytest injects: a test, or
            // another fixture that asks for it. Both are seeds, so a reached
            // source is always a seed and this filter is the same statement.
            if symbol.kind != SymbolKind::Test && !symbol.fixture {
                continue;
            }
            for parameter in &symbol.params {
                let candidates: Vec<usize> =
                    by_name.get(parameter.as_str()).map_or_default(|found| {
                        found
                            .iter()
                            .copied()
                            .filter(|at| self.symbols[*at].fixture)
                            .collect()
                    });
                if candidates.is_empty() {
                    // The `conftest.py` case: the test asks for a fixture this
                    // file does not define. It is recorded so the reader can
                    // name it instead of treating the test as fully attributed.
                    self.note_unresolved(
                        project,
                        unresolved,
                        noted,
                        symbol,
                        parameter,
                        symbol.range.start_line,
                    )?;
                    continue;
                }
                if candidates.len() != 1 {
                    continue;
                }
                let target_at = candidates[0];
                if !drawn.insert((source_at, target_at, EdgeKind::Fixture)) {
                    continue;
                }
                let Some(target) = self.symbols.get(target_at) else {
                    continue;
                };
                edges.push(edge_between(
                    &self.path,
                    project,
                    symbol,
                    target,
                    EdgeKind::Fixture,
                    symbol.range.start_line,
                )?);
            }
        }
        Ok(())
    }

    /// Record one name a reachable symbol wrote and this file does not define.
    ///
    /// One row per `(name, writer)`: a test that calls `external()` twice has
    /// one fact to report, not two, and the reader names it once per queried
    /// symbol. The line is the first site that wrote the name.
    fn note_unresolved(
        &self,
        project: &ProjectKey,
        unresolved: &mut Vec<UnresolvedOut>,
        noted: &mut BTreeSet<(String, String)>,
        source: &SymbolOut,
        name: &str,
        line: u32,
    ) -> Result<(), ExtractError> {
        if name.is_empty() {
            return Ok(());
        }
        let from = SymbolRef::new(project, local_key(&self.path, &source.qualified))?;
        if !noted.insert((name.to_owned(), from.key().to_owned())) {
            return Ok(());
        }
        unresolved.push(UnresolvedOut {
            name: name.to_owned(),
            from,
            line,
        });
        Ok(())
    }

    /// The symbols this file can reach from a test, through its own edges.
    ///
    /// A worklist, not a fixed-point scan: the seed is every test and every
    /// fixture, and each symbol added is asked for its own targets once. The
    /// closure is over the same resolution the edges use - one name, one
    /// definition in this file - so a name an edge would refuse adds nothing
    /// here either. Ambiguity therefore truncates the walk, which is the
    /// honest direction: the reader answers `unknown` for what it could not
    /// attribute rather than receiving a path built on a guess.
    fn reachable_from_tests(&self, by_name: &BTreeMap<&str, Vec<usize>>) -> BTreeSet<usize> {
        let mut reached: BTreeSet<usize> = self
            .symbols
            .iter()
            .enumerate()
            .filter(|(_, symbol)| symbol.kind == SymbolKind::Test || symbol.fixture)
            .map(|(index, _)| index)
            .collect();
        let mut queue: Vec<usize> = reached.iter().copied().collect();
        while let Some(source) = queue.pop() {
            let mut found: Vec<usize> = Vec::new();
            for reference in &self.references {
                if reference.enclosing != Some(source) {
                    continue;
                }
                if let Some(target) = Self::only_candidate(by_name, &reference.simple, source) {
                    found.push(target);
                }
            }
            if self.language == Language::Rust {
                for import in &self.imports {
                    if import.enclosing != Some(source) {
                        continue;
                    }
                    let name = import_name(&import.text);
                    if let Some(target) = Self::only_candidate(by_name, &name, source) {
                        found.push(target);
                    }
                }
            }
            if let Some(symbol) = self.symbols.get(source) {
                for parameter in &symbol.params {
                    let candidates: Vec<usize> =
                        by_name.get(parameter.as_str()).map_or_default(|at| {
                            at.iter()
                                .copied()
                                .filter(|index| self.symbols[*index].fixture)
                                .collect()
                        });
                    if candidates.len() == 1 {
                        found.push(candidates[0]);
                    }
                }
            }
            for target in found {
                if reached.insert(target) {
                    queue.push(target);
                }
            }
        }
        reached
    }

    /// Every symbol's name, and the symbols that spell it.
    fn symbols_by_name(&self) -> BTreeMap<&str, Vec<usize>> {
        let mut by_name: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
        for (index, symbol) in self.symbols.iter().enumerate() {
            by_name.entry(symbol.name.as_str()).or_default().push(index);
        }
        by_name
    }

    /// The one symbol named `name`, when there is exactly one and it is not the
    /// source itself.
    fn only_candidate(
        by_name: &BTreeMap<&str, Vec<usize>>,
        name: &str,
        source: usize,
    ) -> Option<usize> {
        match on_file(by_name, name, source) {
            OnFile::One(target) => Some(target),
            OnFile::None | OnFile::Many | OnFile::Own => None,
        }
    }
}

/// What this file says about a name, and why it cannot say more.
fn on_file(by_name: &BTreeMap<&str, Vec<usize>>, name: &str, source: usize) -> OnFile {
    if name.is_empty() {
        return OnFile::None;
    }
    let Some(found) = by_name.get(name) else {
        return OnFile::None;
    };
    let mut candidates = found.iter().copied().filter(|at| *at != source);
    let Some(target) = candidates.next() else {
        return OnFile::Own;
    };
    if candidates.next().is_some() {
        return OnFile::Many;
    }
    OnFile::One(target)
}

/// One approximate edge between two symbols of one outline.
fn edge_between(
    path: &str,
    project: &ProjectKey,
    source: &SymbolOut,
    target: &SymbolOut,
    kind: EdgeKind,
    line: u32,
) -> Result<Edge, ExtractError> {
    Ok(Edge::new(
        SymbolRef::new(project, local_key(path, &source.qualified))?,
        SymbolRef::new(project, local_key(path, &target.qualified))?,
        kind,
        EdgeSource::heuristic(Provenance::TreeSitter),
    )
    .at(path, line))
}

/// What one file can say about a name it was asked to resolve.
enum OnFile {
    /// Exactly one definition, and it is not the writer.
    One(usize),
    /// No definition by that name.
    None,
    /// More than one definition; only a resolver can settle it.
    Many,
    /// The only definition is the writer itself: a recursive reference.
    Own,
}

/// The symbol name an import path would name: its last segment, without an alias.
fn import_name(text: &str) -> String {
    let path = text.split(" as ").next().unwrap_or(text);
    crate::hints::clean_name(path)
}

/// The word a golden line spells a reference's shape with.
fn reference_shape(reference: &ReferenceOut) -> &'static str {
    if reference.macro_call {
        "macro"
    } else if reference.call {
        "call"
    } else if reference.bind {
        "bind"
    } else {
        "mention"
    }
}

impl fmt::Display for Outline {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.render())
    }
}

/// What one file's own edges say about a name it cannot resolve.
///
/// The reader turns a row into a named `cross_file` blind spot when the queried
/// symbol's name matches: the graph holds no edge because the definition is not
/// in this outline, and saying "the test names `external`, and this tier cannot
/// see where that is" is the honest answer. It is the one fact this tier can
/// report about the call it did not draw, and it is why a dropped cross-file
/// reference does not silently leave a test fully attributed.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct UnresolvedOut {
    /// The name as written, reduced to its last segment.
    pub name: String,
    /// The symbol in this file that wrote it.
    pub from: SymbolRef,
    /// The zero-based line the name was first written on.
    pub line: u32,
}

/// The graph rows one outline produces.
#[derive(Clone, Debug, Default)]
pub struct Drafts {
    /// The definitions.
    pub symbols: Vec<SymbolDraft>,
    /// One definition occurrence per symbol.
    pub occurrences: Vec<OccurrenceDraft>,
    /// The containment edges and the attribution this file can resolve itself.
    pub edges: Vec<Edge>,
    /// The names a reachable symbol wrote and this file does not define.
    ///
    /// A caller that writes the outline's rows is expected to record these too;
    /// the indexer does, under `meta`, so the graph reader can name the blind
    /// spot instead of answering with no row and no reason.
    pub unresolved: Vec<UnresolvedOut>,
}

impl Drafts {
    /// Append every row to a batch, with the file row it belongs to.
    ///
    /// Every draft was built by [`SymbolDraft::new`], which refuses an empty
    /// key; that is the only error [`Snapshot::symbol`] can return, so appending
    /// cannot fail and this returns no `Result`.
    pub fn append_to(&self, batch: &mut Snapshot, file: &FileSpec) {
        batch.file(file.clone());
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
}

/// A value as a golden line spells it: quoted, or `-` when absent.
fn quoted(value: Option<&str>) -> String {
    value.map_or_else(|| "-".to_owned(), |text| format!("{text:?}"))
}
