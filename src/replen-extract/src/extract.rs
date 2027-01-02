//! The engine: parse a file, run its query, and shape the matches into an
//! outline.
//!
//! # One pass, then a sort
//!
//! The query says what a node is; it does not say where the node sits. So the
//! engine collects every definition and scope into one list, sorts it by byte
//! offset, and derives the nesting from the spans: a definition's container is
//! the innermost definition whose span encloses it. That is why the queries are
//! small and the same shape in all eight languages - the tree already holds the
//! nesting, and re-deriving it from spans means a language whose grammar nests
//! differently needs no new code.
//!
//! # A syntax error is not a failure
//!
//! tree-sitter parses anything. A file with an unclosed brace yields a tree with
//! `ERROR` nodes in it, and every definition before the error is still a
//! definition. So the outline is partial and [`Outline::errors`] is non-zero,
//! which is the answer a reader wants: here is what the file says, and here is
//! how much of it did not parse. The one case that is a refusal is no tree at
//! all, which only happens when a parse is cancelled and this crate never
//! cancels one.
//!
//! # One name, two definitions
//!
//! A symbol's identity is `local_key`, which is the path and the qualified
//! name, and `symbols_project_key` is unique on it. Overloading breaks that: an
//! overloaded function's qualified name does not carry its parameter list, so
//! `int load(int)` and `std::string load(const std::string&)` both spell
//! `src/x.cc#load`, the second write collides with the first, and the graph
//! answers with one row standing for two definitions.
//!
//! The disambiguation is therefore here, in the name, and not in the graph. The
//! graph has no column for it - that would be a schema change, and a schema
//! that could not repair a row already written. The precise tier does not spell
//! this key itself: `ScipSymbol::qualified` joins descriptor names and drops
//! the disambiguator by design, so its own key for both overloads is
//! `src/x.cc#load`, and `replen-scip` lands on the right row by matching the
//! definition's position to the approximate symbol and copying that symbol's
//! key. The name carries the parameter list when the file gives it more than
//! one shape, and not otherwise: a name declared once is already unique inside
//! its file, and a name declared twice with the same parameter list is one
//! definition spelled twice. Spelling the list as the source spells it is what
//! keeps the name readable: a parameter list, never an arity count.

use std::collections::{HashMap, HashSet};

use tree_sitter::{Node, Parser, QueryCapture, QueryCursor, StreamingIterator};

use crate::replen_graph::{SymbolKind, Visibility};

use crate::replen_extract::error::ExtractError;
use crate::replen_extract::hints;
use crate::replen_extract::language::Language;
use crate::replen_extract::outline::{ImportOut, Outline, ReferenceOut, SymbolOut};
use crate::replen_extract::query;
use crate::replen_extract::span::{LineIndex, Span};

/// Extract the outline of one file.
///
/// `path` is the project-relative path the file will be stored under; it is
/// carried into the outline rather than read from disk, because the extractor
/// never opens a file: the indexer hands it the bytes it already hashed.
///
/// # Errors
///
/// Returns [`ExtractError::Language`] when the grammar cannot be loaded into a
/// parser, [`ExtractError::Query`] when the language's query does not compile
/// against that grammar, [`ExtractError::NoTree`] when the parser returns no
/// tree at all, and [`ExtractError::Graph`] with [`crate::replen_graph::GraphError::Number`]
/// when a span's line or byte column does not fit the graph's `u32` range.
pub fn extract(language: Language, path: &str, source: &str) -> Result<Outline, ExtractError> {
    let ts_language = language.tree_sitter();
    let mut parser = Parser::new();
    parser
        .set_language(&ts_language)
        .map_err(|error| ExtractError::Language {
            language: language.name(),
            detail: error.to_string(),
        })?;
    let Some(tree) = parser.parse(source, None) else {
        return Err(ExtractError::NoTree {
            path: path.to_owned(),
        });
    };
    let root = tree.root_node();
    let query = query::get(language)?;
    let names = query.capture_names();
    let mut cursor = QueryCursor::new();
    let mut collector = Collector::new(language, path, source);
    {
        let mut matches = cursor.matches(query, root, source.as_bytes());
        while let Some(found) = matches.next() {
            collector.absorb(found, names);
        }
    }
    // Two shapes the query language cannot express are found by a second walk:
    // a binding whose value is a bare name, and a Node test block, whose name is
    // a string argument of the call that wraps the callback. Both are narrow
    // patterns over node kinds and both are filtered by the language, so the
    // walk does no work for the six languages that do not have them.
    collector.collect_binds(&root);
    collector.collect_macro_arguments(&root, MacroWalk::Root);
    collector.collect_node_tests(&root);
    collector.finish(&root)
}

/// Extract the outline of a file, choosing the language from its extension.
///
/// # Errors
///
/// Returns [`ExtractError::Unsupported`] when the path's extension names no
/// language this build extracts, and otherwise every error [`extract`] can
/// return: [`ExtractError::Language`], [`ExtractError::Query`],
/// [`ExtractError::NoTree`] and [`ExtractError::Graph`].
pub fn extract_path(path: &str, source: &str) -> Result<Outline, ExtractError> {
    let language = Language::from_path(path).ok_or_else(|| ExtractError::Unsupported {
        path: path.to_owned(),
    })?;
    extract(language, path, source)
}

/// One definition or scope, before nesting is known.
#[derive(Clone, Debug)]
struct Entry {
    name: String,
    span: Span,
    kind: SymbolKind,
    /// A scope qualifies the names inside it but is not a symbol of its own.
    is_scope: bool,
    qualifier: Option<String>,
    visibility: Visibility,
    signature: Option<String>,
    doc: Option<String>,
    /// The declaration's parameter list, when it has one.
    ///
    /// This is the disambiguator an overloaded name needs: two overloads have
    /// the same qualified name, and this is the only part of the declaration
    /// that tells them apart without opening the body.
    parameters: Option<String>,
    /// Whether the declaration is a pytest fixture rather than a case.
    fixture: bool,
    /// The names the parameter list binds, as a pytest test names its fixtures.
    params: Vec<String>,
}

/// A mention, before its enclosing symbol is known.
#[derive(Clone, Copy)]
enum ReferenceKind {
    Mention,
    Call,
    MacroCall,
}

#[derive(Clone, Copy)]
enum MacroWalk {
    Root,
    Inside,
}

#[derive(Clone, Debug)]
struct RawReference {
    name: String,
    simple: String,
    call: bool,
    macro_call: bool,
    bind: bool,
    span: Span,
}

/// A raw import, before its range is computed.
#[derive(Clone, Debug)]
struct RawImport {
    text: String,
    span: Span,
}

/// What one file's query produced.
struct Collector<'a> {
    language: Language,
    path: &'a str,
    source: &'a str,
    index: LineIndex,
    entries: Vec<Entry>,
    seen_entries: HashSet<(usize, usize, &'static str)>,
    name_spans: HashSet<(usize, usize)>,
    references: Vec<RawReference>,
    seen_references: HashSet<(usize, usize, bool)>,
    seen_binds: HashSet<(usize, usize)>,
    nodes_seen: HashSet<(usize, usize, &'static str)>,
    imports: Vec<RawImport>,
    seen_imports: HashSet<(usize, usize)>,
}

impl<'a> Collector<'a> {
    fn new(language: Language, path: &'a str, source: &'a str) -> Self {
        Self {
            language,
            path,
            source,
            index: LineIndex::new(source),
            entries: Vec::new(),
            seen_entries: HashSet::new(),
            name_spans: HashSet::new(),
            references: Vec::new(),
            seen_references: HashSet::new(),
            seen_binds: HashSet::new(),
            nodes_seen: HashSet::new(),
            imports: Vec::new(),
            seen_imports: HashSet::new(),
        }
    }

    /// Take one query match apart into a definition, a scope, a mention or an
    /// import.
    fn absorb(&mut self, found: &tree_sitter::QueryMatch<'_, '_>, names: &[&'static str]) {
        let mut definition: Option<(Span, SymbolKind, bool, &'static str)> = None;
        let mut definition_node: Option<Node<'_>> = None;
        let mut name_node: Option<Node<'_>> = None;
        let mut qualifier: Option<String> = None;

        for capture in found.captures {
            let Some(capture_name) = names.get(capture.index as usize) else {
                continue;
            };
            match *capture_name {
                "name" => name_node = Some(capture.node),
                "qualifier" => {
                    let written = hints::simple_name(hints::text(&capture.node, self.source));
                    if !written.is_empty() {
                        qualifier = Some(written);
                    }
                }
                "import" => self.add_import(capture),
                "reference.call" => self.add_reference(capture, ReferenceKind::Call),
                "reference.mention" => self.add_reference(capture, ReferenceKind::Mention),
                other => {
                    if let Some((kind, is_scope)) = definition_kind(other) {
                        definition = Some((hints::span_of(&capture.node), kind, is_scope, other));
                        definition_node = Some(capture.node);
                    }
                }
            }
        }

        let (Some((span, kind, is_scope, capture_name)), Some(node), Some(name_node)) =
            (definition, definition_node, name_node)
        else {
            return;
        };
        let name = hints::simple_name(hints::text(&name_node, self.source));
        if name.is_empty() {
            return;
        }
        let Some(kind) = hints::refine_kind(self.language, &node, &name_node, kind, self.source)
        else {
            return;
        };
        // The test conventions reclassify rather than add: a function with
        // `#[test]`, a pytest `test_*` function in a pytest module. A Node case
        // is a call block and never reaches this path, because the query does
        // not capture a callback as a definition.
        let kind = match hints::test_mark(self.language, self.path, &node, &name, kind, self.source)
        {
            hints::TestMark::Case => SymbolKind::Test,
            hints::TestMark::No => kind,
        };
        let fixture =
            self.language == Language::Python && hints::python_fixture(&node, self.source);
        let params = if self.language == Language::Python {
            hints::parameter_names(&node, &name_node, self.source)
        } else {
            Vec::new()
        };
        if !self
            .seen_entries
            .insert((span.start(), span.end(), capture_name))
        {
            return;
        }
        self.name_spans
            .insert((name_node.start_byte(), name_node.end_byte()));
        self.entries.push(Entry {
            visibility: hints::visibility(self.language, &node, &name, self.source),
            signature: hints::signature(&node, self.source),
            doc: hints::doc(self.language, &node, self.source),
            parameters: hints::parameters(&node, &name_node, self.source),
            fixture,
            params,
            name,
            span,
            kind,
            is_scope,
            qualifier,
        });
    }

    /// Record a call site or a mention.
    fn add_reference(&mut self, capture: &QueryCapture<'_>, kind: ReferenceKind) {
        let kind = match kind {
            ReferenceKind::Call
                if capture
                    .node
                    .parent()
                    .is_some_and(|parent| parent.kind() == "macro_invocation") =>
            {
                ReferenceKind::MacroCall
            }
            other => other,
        };
        self.record_reference(capture.node, kind);
    }

    /// Record one name the file mentions, if it is new.
    fn record_reference(&mut self, node: Node<'_>, kind: ReferenceKind) {
        let call = matches!(kind, ReferenceKind::Call | ReferenceKind::MacroCall);
        let macro_call = matches!(kind, ReferenceKind::MacroCall);
        let span = hints::span_of(&node);
        if !self
            .seen_references
            .insert((span.start(), span.end(), call))
        {
            return;
        }
        let written = hints::text(&node, self.source).trim();
        if written.is_empty() {
            return;
        }
        self.references.push(RawReference {
            name: written.to_owned(),
            simple: hints::simple_name(written),
            call,
            macro_call,
            bind: false,
            span,
        });
    }

    /// Record a name bound as a value: `let handler = open;`.
    ///
    /// This is the `binds` edge's site: the value is not called, it is held, and
    /// the graph has an edge kind for exactly that. Only a bare name qualifies;
    /// a call, a literal or an expression is not a binding of a symbol.
    fn add_bind(&mut self, node: &Node<'_>) {
        let span = hints::span_of(node);
        if !self.seen_binds.insert((span.start(), span.end())) {
            return;
        }
        let written = hints::text(node, self.source).trim();
        if written.is_empty() {
            return;
        }
        self.references.push(RawReference {
            name: written.to_owned(),
            simple: hints::simple_name(written),
            call: false,
            macro_call: false,
            bind: true,
            span,
        });
    }

    /// Find the bare-name bindings the query does not capture.
    ///
    /// The query records calls and mentions; a binding is neither, so it is
    /// found by node kind. Every language's `let`-shape declares the same pair -
    /// a name on the left, a value on the right - under a different kind, and a
    /// value that is an `identifier` is the one case that names a symbol.
    fn collect_binds(&mut self, node: &Node<'_>) {
        let value = match (self.language, node.kind()) {
            (Language::Rust, "let_declaration") | (Language::TypeScript, "variable_declarator") => {
                node.child_by_field_name("value")
            }
            // A Python attribute assignment (`self.step = step`) binds whatever
            // the right side is to a *field*, and the name on the right is a
            // parameter that happens to share the field's name. Only a plain
            // name on the left is a binding of the value.
            (Language::Python, "assignment")
                if node
                    .child_by_field_name("left")
                    .is_some_and(|left| left.kind() == "identifier") =>
            {
                node.child_by_field_name("right")
            }
            _ => None,
        };
        if let Some(value) = value
            && value.kind() == "identifier"
        {
            self.add_bind(&value);
        }
        let mut walk = node.walk();
        let children: Vec<Node<'_>> = node.children(&mut walk).collect();
        for child in children {
            self.collect_binds(&child);
        }
    }

    /// Read the calls written inside a Rust macro invocation's arguments.
    ///
    /// `assert_eq!(greet(), "hi")` is how a Rust test states its claim, and the
    /// grammar gives the argument list to `token_tree` without parsing an
    /// expression inside it: the `greet()` is three tokens, not a call node. A
    /// producer that stopped here would call almost every Rust test
    /// unattributed - the honest answer to "was the expansion indexed" is no,
    /// but the tokens say a call was written, and a name that matches one
    /// definition in the file is the same heuristic every call site here is.
    ///
    /// Only an invocation's arguments are read: a `macro_rules!` body is a
    /// template, not a call site, and its expansion is the reader's
    /// `generated_call` blind spot. The shapes are the token spellings of a
    /// call (`name (`) and of a macro call (`name ! (`).
    fn collect_macro_arguments(&mut self, node: &Node<'_>, scope: MacroWalk) {
        let inside = matches!(scope, MacroWalk::Inside)
            || (self.language == Language::Rust
                && node.kind() == "token_tree"
                && node
                    .parent()
                    .is_some_and(|parent| parent.kind() == "macro_invocation"));
        let scope = if inside {
            MacroWalk::Inside
        } else {
            MacroWalk::Root
        };
        if inside && node.kind() == "token_tree" {
            let mut walk = node.walk();
            let children: Vec<Node<'_>> = node.children(&mut walk).collect();
            for (at, child) in children.iter().enumerate() {
                if child.kind() != "identifier" {
                    continue;
                }
                let next = children.get(at + 1);
                let next_next = children.get(at + 2);
                let called = next.is_some_and(|next| opens_parenthesis(next, self.source));
                let invoked = next.is_some_and(|bang| bang.kind() == "!")
                    && next_next.is_some_and(|next| opens_parenthesis(next, self.source));
                if invoked {
                    self.record_reference(*child, ReferenceKind::MacroCall);
                } else if called {
                    self.record_reference(*child, ReferenceKind::Call);
                }
            }
        }
        let mut walk = node.walk();
        let children: Vec<Node<'_>> = node.children(&mut walk).collect();
        for child in children {
            self.collect_macro_arguments(&child, scope);
        }
    }

    /// Find the Node test blocks: `it("name", () => {})` and `describe(...)`.
    ///
    /// A Node case is not a declaration, it is a call whose second argument is
    /// the callback the runner invokes; the name is the string beside it. The
    /// query captures definitions, so this walk is where the shape is
    /// recognised, and it is restricted to files the Node runner collects
    /// (`*.test.*`, `*.spec.*` and anything under `test/` or `tests/`) so a
    /// module that defines its own `it` helper is not mistaken for a suite.
    fn collect_node_tests(&mut self, node: &Node<'_>) {
        if !matches!(self.language, Language::TypeScript) || !node_test_module(self.path) {
            return;
        }
        if node.kind() == "call_expression"
            && let Some(block) = node_test_block(node, self.source)
        {
            let capture = if block.suite {
                "test.scope"
            } else {
                "definition.test"
            };
            if self
                .nodes_seen
                .insert((block.span.start(), block.span.end(), capture))
            {
                self.entries.push(Entry {
                    visibility: Visibility::Internal,
                    signature: None,
                    doc: None,
                    parameters: None,
                    fixture: false,
                    params: Vec::new(),
                    name: block.name,
                    span: block.span,
                    kind: SymbolKind::Test,
                    is_scope: block.suite,
                    qualifier: None,
                });
            }
        }
        let mut walk = node.walk();
        let children: Vec<Node<'_>> = node.children(&mut walk).collect();
        for child in children {
            self.collect_node_tests(&child);
        }
    }

    /// Record an import, without the quotes or angle brackets around it.
    fn add_import(&mut self, capture: &QueryCapture<'_>) {
        let span = hints::span_of(&capture.node);
        if !self.seen_imports.insert((span.start(), span.end())) {
            return;
        }
        // An alias is the importing file's local name for the path, not part of
        // the path: `use crate::replen_extract::greet as reexported` imports `crate::replen_extract::greet`. The
        // re-export edge is drawn to the symbol the path names, and the alias is
        // a second name this tier cannot resolve without a resolver.
        let written = trim_delimiters(hints::text(&capture.node, self.source));
        let written = written.split(" as ").next().unwrap_or(written).trim();
        if written.is_empty() {
            return;
        }
        self.imports.push(RawImport {
            text: written.to_owned(),
            span,
        });
    }

    /// Nest, qualify, and build the outline.
    fn finish(self, root: &Node<'_>) -> Result<Outline, ExtractError> {
        let Self {
            language,
            path,
            index,
            mut entries,
            name_spans,
            references,
            imports,
            ..
        } = self;

        let (parents, keyed) = qualify_entries(&mut entries, language);
        let symbols = build_symbols(&entries, &parents, &keyed, &index)?;
        let out_references = build_references(references, &name_spans, &imports, &symbols, &index)?;
        let out_imports = build_imports(imports, &symbols, &index)?;

        Ok(Outline {
            language,
            path: path.to_owned(),
            symbols,
            references: out_references,
            imports: out_imports,
            errors: count_errors(root),
        })
    }
}

/// Sort the entries and spell the keys an overloaded name needs.
///
/// The key is the qualified name, and the parameter list is appended exactly
/// when the file spells the name more than once: a name declared once is already
/// unique inside its file, and appending a parameter list to it would move a key
/// nobody asked to move.
fn qualify_entries(entries: &mut [Entry], language: Language) -> (Vec<Option<usize>>, Vec<String>) {
    entries.sort_by(|left, right| {
        left.span
            .start()
            .cmp(&right.span.start())
            .then_with(|| right.span.end().cmp(&left.span.end()))
            .then_with(|| left.name.cmp(&right.name))
    });
    let parents = nest(entries);
    let separator = language.separator();
    let segments: Vec<String> = entries
        .iter()
        .map(|entry| segment(entry, separator))
        .collect();
    let plain = qualify_all(&parents, &segments, separator);
    let overloaded = overloaded_names(entries, &plain);
    let keyed_segments: Vec<String> = entries
        .iter()
        .enumerate()
        .map(|(at, entry)| {
            let segment = segments.get(at).cloned().unwrap_or_default();
            match entry.parameters.as_deref() {
                Some(parameters) if plain.get(at).is_some_and(|name| overloaded.contains(name)) => {
                    format!("{segment}({parameters})")
                }
                _ => segment,
            }
        })
        .collect();
    let keyed = qualify_all(&parents, &keyed_segments, separator);
    (parents, keyed)
}

/// The definitions, one row per identity.
fn build_symbols(
    entries: &[Entry],
    parents: &[Option<usize>],
    keyed: &[String],
    index: &LineIndex,
) -> Result<Vec<SymbolOut>, ExtractError> {
    let mut emitted: Vec<Option<usize>> = vec![None; entries.len()];
    let mut symbols: Vec<SymbolOut> = Vec::new();
    let mut by_name: HashMap<String, usize> = HashMap::new();
    for at in 0..entries.len() {
        if entries[at].is_scope {
            continue;
        }
        let entry = &entries[at];
        let qualified = keyed.get(at).cloned().unwrap_or_default();
        // Two declarations of one name in one file are one symbol when they
        // are one definition spelled twice - a C++ prototype and its
        // definition, which carry the same parameter list - and two symbols
        // when they are not. The parameter list is in the name for exactly
        // that reason, so this comparison is what tells the two cases
        // apart. The first in document order is the row, and the later one
        // points at it so its children still attach where a reader expects.
        if let Some(existing) = by_name.get(&qualified).copied() {
            emitted[at] = Some(existing);
            continue;
        }
        by_name.insert(qualified.clone(), symbols.len());
        emitted[at] = Some(symbols.len());
        symbols.push(SymbolOut {
            name: entry.name.clone(),
            qualified,
            kind: promote(entries, parents, at),
            visibility: entry.visibility,
            span: entry.span,
            range: index.range(entry.span)?,
            container: nearest_emitted(parents, &emitted, at),
            signature: entry.signature.clone(),
            doc: entry.doc.clone(),
            fixture: entry.fixture,
            params: entry.params.clone(),
        });
    }
    Ok(symbols)
}

/// The references, each with the symbol that lexically contains it.
fn build_references(
    mut references: Vec<RawReference>,
    name_spans: &HashSet<(usize, usize)>,
    imports: &[RawImport],
    symbols: &[SymbolOut],
    index: &LineIndex,
) -> Result<Vec<ReferenceOut>, ExtractError> {
    references.sort_by(|left, right| {
        left.span
            .start()
            .cmp(&right.span.start())
            .then_with(|| right.span.end().cmp(&left.span.end()))
    });
    let mut out_references: Vec<ReferenceOut> = Vec::new();
    let mut calls: Vec<Span> = Vec::new();
    let mut stack: Vec<usize> = Vec::new();
    let mut next = 0;
    for reference in references {
        if name_spans.contains(&(reference.span.start(), reference.span.end())) {
            continue;
        }
        // A `use` names its target, and the import itself is the better
        // row: it is a re-export when the target is in this file. Keeping
        // both would report the same site as a reference and as an import,
        // and the reference edge is exactly the dispatch-table blind spot
        // the reader would then name for a test that merely uses a name.
        if !reference.call
            && !reference.bind
            && imports
                .iter()
                .any(|import| import.span.contains(reference.span))
        {
            continue;
        }
        while let Some(top) = calls.last() {
            if top.end() <= reference.span.start() {
                calls.pop();
            } else {
                break;
            }
        }
        // A mention inside a call site (`new` in `Counter::new(...)`) is
        // the same occurrence seen twice; the call is the better row.
        if !reference.call
            && calls
                .last()
                .is_some_and(|call| call.contains(reference.span))
        {
            continue;
        }
        if reference.call {
            calls.push(reference.span);
        }
        while let Some(symbol) = symbols.get(next) {
            if symbol.span.start() > reference.span.start() {
                break;
            }
            close_finished(symbols, &mut stack, symbol.span.start());
            stack.push(next);
            next += 1;
        }
        close_finished(symbols, &mut stack, reference.span.start());
        out_references.push(ReferenceOut {
            name: reference.name,
            simple: reference.simple,
            call: reference.call,
            macro_call: reference.macro_call,
            bind: reference.bind,
            span: reference.span,
            range: index.range(reference.span)?,
            enclosing: stack.last().copied(),
        });
    }
    Ok(out_references)
}

/// The imports, each with the symbol that lexically contains it.
fn build_imports(
    mut imports: Vec<RawImport>,
    symbols: &[SymbolOut],
    index: &LineIndex,
) -> Result<Vec<ImportOut>, ExtractError> {
    imports.sort_by_key(|import| import.span.start());
    let mut out_imports: Vec<ImportOut> = Vec::new();
    for import in imports {
        out_imports.push(ImportOut {
            text: import.text,
            span: import.span,
            range: index.range(import.span)?,
            enclosing: enclosing_symbol(symbols, import.span),
        });
    }
    Ok(out_imports)
}

/// One Node test block: what it is, what it is called, and the callback's span.
struct TestBlock {
    /// A case or a suite.
    suite: bool,
    /// The string argument, unquoted.
    name: String,
    /// The callback, which is the symbol's span.
    span: Span,
}

/// Recognise `it("name", () => {})` and `describe("name", () => {})`.
///
/// Two named arguments, in the order the runners take them: a string and a
/// callback. Anything else is some other call with a string in it.
///
/// A `describe` is returned as a *scope*, not a case: the runner executes the
/// callback to register the cases inside it and executes none of it as a test,
/// so counting it in the suite would claim a row no runner produces. It still
/// qualifies the names inside it (`math.through a call`), which is why it is an
/// entry rather than a dropped match.
fn node_test_block(node: &Node<'_>, source: &str) -> Option<TestBlock> {
    let function = node.child_by_field_name("function")?;
    let suite = match hints::text(&function, source).trim() {
        "it" | "test" | "specify" => false,
        "describe" | "context" => true,
        _ => return None,
    };
    let arguments = node.child_by_field_name("arguments")?;
    let mut walk = arguments.walk();
    let named: Vec<Node<'_>> = arguments.named_children(&mut walk).collect();
    let name = named.iter().find(|child| child.kind() == "string")?;
    let callback = named.iter().find(|child| {
        matches!(
            child.kind(),
            "arrow_function" | "function_expression" | "function_declaration"
        )
    })?;
    let name = hints::clean_name(hints::text(name, source));
    if name.is_empty() {
        return None;
    }
    Some(TestBlock {
        suite,
        name,
        span: hints::span_of(callback),
    })
}

/// Whether a token-tree node opens with `(`.
///
/// In a macro invocation's argument list the parentheses are the delimiters of a
/// nested `token_tree`, not anonymous `(` tokens, so `greet()` reads as an
/// identifier followed by a tree that starts with one.
fn opens_parenthesis(node: &Node<'_>, source: &str) -> bool {
    node.kind() == "token_tree" && hints::text(node, source).trim_start().starts_with('(')
}

/// Whether the Node runner would collect this file.
///
/// `*.test.*` and `*.spec.*` are the runner's own patterns; a file under a
/// `test`, `tests` or `__tests__` directory is the older convention every Node
/// project still carries. Outside those, a call named `it` is somebody's helper,
/// not a test.
fn node_test_module(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    if name.contains(".test.") || name.contains(".spec.") {
        return true;
    }
    path.split('/')
        .any(|segment| matches!(segment, "test" | "tests" | "__tests__"))
}

/// The innermost symbol whose span encloses `span`.
///
/// The reference walk keeps its own stack because references are many; imports
/// are few, so this scans. Ties are broken by document order, which is stable,
/// and a scope is not a symbol so an import inside an `impl` belongs to the item
/// inside it rather than to the block.
fn enclosing_symbol(symbols: &[SymbolOut], span: Span) -> Option<usize> {
    let mut best: Option<usize> = None;
    for (index, symbol) in symbols.iter().enumerate() {
        if !symbol.span.contains(span) {
            continue;
        }
        match best {
            Some(current) if symbols[current].span.len() <= symbol.span.len() => {}
            _ => best = Some(index),
        }
    }
    best
}

/// Pop the stack until its top still encloses `offset`.
fn close_finished(symbols: &[SymbolOut], stack: &mut Vec<usize>, offset: usize) {
    while let Some(&top) = stack.last() {
        match symbols.get(top) {
            Some(symbol) if symbol.span.end() <= offset => {
                stack.pop();
            }
            Some(_) => break,
            None => {
                stack.pop();
            }
        }
    }
}

/// The parent of every entry: the innermost entry whose span encloses it.
fn nest(entries: &[Entry]) -> Vec<Option<usize>> {
    let mut parents: Vec<Option<usize>> = vec![None; entries.len()];
    let mut stack: Vec<usize> = Vec::new();
    for at in 0..entries.len() {
        while let Some(&top) = stack.last() {
            if entries[top].span.end() <= entries[at].span.start() {
                stack.pop();
            } else {
                break;
            }
        }
        parents[at] = stack.last().copied();
        stack.push(at);
    }
    parents
}

/// A function inside a type is a method.
fn promote(entries: &[Entry], parents: &[Option<usize>], at: usize) -> SymbolKind {
    let kind = entries[at].kind;
    if kind != SymbolKind::Function {
        return kind;
    }
    let Some(parent) = parents[at].and_then(|parent| entries.get(parent)) else {
        return kind;
    };
    if parent.is_scope
        || matches!(
            parent.kind,
            SymbolKind::Class | SymbolKind::Type | SymbolKind::Trait | SymbolKind::Enum
        )
    {
        SymbolKind::Method
    } else {
        kind
    }
}

/// An entry's own part of a qualified name: the qualifier, then the name.
///
/// A C++ out-of-line definition spells its class in the declarator
/// (`void Counter::bump()`), which is a name segment the nesting cannot give.
fn segment(entry: &Entry, separator: &str) -> String {
    entry.qualifier.as_ref().map_or_else(
        || entry.name.clone(),
        |qualifier| format!("{qualifier}{separator}{}", entry.name),
    )
}

/// The qualified name of every entry, from its own segment and its containers'.
///
/// One forward pass is enough because `entries` is sorted by start offset and a
/// container starts before what it contains, so a parent's name is already
/// known when its children are named. Taking the parent's *whole* name rather
/// than its last segment is what carries a container's disambiguator down to
/// the symbols inside it.
fn qualify_all(parents: &[Option<usize>], segments: &[String], separator: &str) -> Vec<String> {
    let mut names: Vec<String> = vec![String::new(); segments.len()];
    for at in 0..segments.len() {
        let segment = segments.get(at).cloned().unwrap_or_default();
        names[at] = match parents
            .get(at)
            .copied()
            .flatten()
            .and_then(|parent| names.get(parent))
        {
            Some(prefix) if !prefix.is_empty() => format!("{prefix}{separator}{segment}"),
            _ => segment,
        };
    }
    names
}

/// The names this file gives more than one shape.
///
/// A qualified name is unique inside its file unless the file spells it twice,
/// and a file that spells it twice does not always mean two definitions: a C++
/// prototype and its definition are one definition with two sites and the same
/// parameter list. So the test is on the *shape* - the set of parameter lists
/// the name is declared with - and not on the number of sites:
///
/// - `bump()` declared in the class and defined out of line is one shape, one
///   symbol, and the name keeps no parameter list in its key.
/// - `load(int)` and `load(const std::string&)` are two shapes, two symbols, and
///   both names carry their parameter list.
///
/// Deciding it here rather than always appending the list is what keeps every
/// other identity in the graph where it was: a key that changed for every
/// function on the day this landed would rename symbols nobody asked about, and
/// the golden corpus's expected ids are keys.
fn overloaded_names(entries: &[Entry], plain: &[String]) -> HashSet<String> {
    let mut shapes: HashMap<&str, HashSet<Option<&str>>> = HashMap::new();
    for (at, entry) in entries.iter().enumerate() {
        if entry.is_scope {
            continue;
        }
        let Some(name) = plain.get(at) else {
            continue;
        };
        shapes
            .entry(name.as_str())
            .or_default()
            .insert(entry.parameters.as_deref());
    }
    shapes
        .into_iter()
        .filter(|(_, shapes)| shapes.len() > 1)
        .map(|(name, _)| name.to_owned())
        .collect()
}

/// The nearest ancestor that is itself a symbol.
fn nearest_emitted(
    parents: &[Option<usize>],
    emitted: &[Option<usize>],
    at: usize,
) -> Option<usize> {
    let mut cursor = parents[at];
    while let Some(parent) = cursor {
        if let Some(slot) = emitted.get(parent).copied().flatten() {
            return Some(slot);
        }
        cursor = parents[parent];
    }
    None
}

/// How many syntax-error nodes the tree holds.
fn count_errors(node: &Node<'_>) -> usize {
    let mut count = usize::from(node.is_error() || node.is_missing());
    let mut walk = node.walk();
    for child in node.children(&mut walk) {
        count += count_errors(&child);
    }
    count
}

/// Which symbol kind a capture name stands for, and whether it is a scope.
fn definition_kind(capture: &str) -> Option<(SymbolKind, bool)> {
    Some(match capture {
        "definition.function" => (SymbolKind::Function, false),
        "definition.method" => (SymbolKind::Method, false),
        "definition.module" => (SymbolKind::Module, false),
        "definition.class" => (SymbolKind::Class, false),
        "definition.type" => (SymbolKind::Type, false),
        "definition.trait" => (SymbolKind::Trait, false),
        "definition.enum" => (SymbolKind::Enum, false),
        "definition.constant" => (SymbolKind::Constant, false),
        "definition.field" => (SymbolKind::Field, false),
        "definition.macro" => (SymbolKind::Macro, false),
        "definition.variable" => (SymbolKind::Variable, false),
        "scope" => (SymbolKind::Type, true),
        _ => return None,
    })
}

/// Strip one pair of quotes or angle brackets from an import path.
fn trim_delimiters(raw: &str) -> &str {
    let raw = raw.trim();
    for (open, close) in [("\"", "\""), ("'", "'"), ("<", ">")] {
        if let Some(rest) = raw.strip_prefix(open)
            && let Some(inner) = rest.strip_suffix(close)
        {
            return inner.trim();
        }
    }
    raw
}
