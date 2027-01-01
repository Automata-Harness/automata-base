//! Binding usage: the C++<->script bridge, queried from either end.
//!
//! A project that exposes C++ to Luau or to Python has a second name for every
//! bound function: `ggeometry.create` on the script side, `_geometry_create` on
//! the C++ side. Which name reaches which is one relation, so it is one edge
//! type here and two queries over it - [`Bindings::bindings_of`] for a C++
//! symbol, [`Bindings::symbol_of`] for a binding. Two independent lookups would
//! be two relations that could disagree; a forward answer and a reverse answer
//! over the same edge cannot.
//!
//! # The cut is named
//!
//! The relation is a scan of the sources the caller names, and nothing else.
//! [`Bindings::sources`] is the list that was read, so a caller can see the cut
//! rather than infer it. A binding whose target the scan cannot resolve is a
//! [`BlindSpot`] - it names the registration site and the target text it could
//! not place - and never becomes an edge. That is the whole reason the edge set
//! is worth trusting: an unresolved pair is reported as a hole, not invented as
//! a link.
//!
//! # The two registration shapes, and the ones this does not read
//!
//! A registration is read where a name and its C++ target sit in one
//! expression:
//!
//! - pybind11: `def("name", &target)` or `.def("name", &target)`, the module
//!   and class member forms alike.
//! - a `luaL_Reg` table row `{"name", target}` inside an array that a
//!   `luaL_register(L, "module", array)` call names; the binding is then
//!   `module.name`.
//!
//! Either half of a registration can be written in a form this scan cannot
//! read: a name computed at run time (`std::string("name")`, a macro
//! parameter), a target behind a cast or a template instantiation. That half is
//! kept verbatim and the pair is reported as a [`BlindSpot`], because the pair
//! was declared and dropping it would answer "nothing reaches this symbol"
//! about a registration the caller can read in the source.
//!
//! A name the scan could not read is therefore a blind spot and never a
//! binding name: the reverse query for it is a refusal, because the relation
//! does not hold that name, and [`Bindings::registrations`] is where its site
//! and its text are visible. A pair with both halves readable is an edge only
//! when the definition of the target is inside the cut.
//!
//! What is not read at all is a row in a `luaL_Reg` table that no
//! `luaL_register` call names: there the module half of `module.name` is
//! unknown too, so the row is outside the cut rather than a hole in it. This is
//! a scan, not a compiler: it does not follow `#include`, it does not expand
//! macros, and a definition it cannot see makes its binding a blind spot. Every
//! one of those failures leans the same way, which is the only way a heuristic
//! is allowed to lean.
//!
//! # Four answers, not two
//!
//! A query is not "found" or "not found". Each direction distinguishes the
//! state a name is in, because a caller that cannot tell "no bindings reach
//! this symbol" from "this symbol does not exist" will treat a hole as a
//! result:
//!
//! - forward: [`SymbolState::Reached`], [`SymbolState::NoBindings`] or
//!   [`SymbolState::BlindSpot`];
//! - reverse: [`BindingState::Bound`], [`BindingState::Unbound`] or
//!   [`BindingState::BlindSpot`].
//!
//! A name in none of those states is refused by name with
//! [`LspError::UnknownSymbol`]. An empty list is a claim that the relation holds
//! nothing for the name; a refusal is the truth when the relation does not hold
//! the name at all, and the two are different answers.
//!
//! `Unbound` is not a hole, and it is not a resting place for a hole either. It
//! is the answer for a registration that names no C++ symbol at all - a lambda,
//! a null entry - and saying it about a registration that named one in a form
//! this scan cannot read would be the same lie as inventing an edge: the pair
//! was declared and the scan could not place it. That second case is a
//! [`BlindSpot`] carrying the text the registration wrote, so a caller is told
//! where the hole is instead of being told nothing reaches the symbol.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::replen_lsp::error::LspError;
use crate::replen_lsp::normalize::path_text;

/// Where a registration or a definition sits: a workspace-relative path and a
/// 1-based line.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Site {
    /// The source file, relative to the workspace root.
    pub path: PathBuf,
    /// The 1-based line.
    pub line: u64,
}

impl Site {
    /// The site as `path:line`, the form a provenance string takes.
    #[must_use]
    pub fn text(&self) -> String {
        format!("{}:{}", self.path.display(), self.line)
    }

    /// The site as one JSON string.
    #[must_use]
    pub fn to_json(&self) -> Value {
        json!(self.text())
    }
}

/// What a registration's first argument names.
///
/// Two outcomes, because the ways of not holding a readable name are not the
/// same answer: a name computed at run time or spelled by a macro is text that
/// names a binding in a form this scan cannot read, and the registration is
/// kept as a [`BlindSpot`] rather than dropped, because dropping it would
/// answer "no binding reaches this symbol" about a declared pair.
///
/// A row that writes no name at all - the `{nullptr, nullptr}` terminator of a
/// `luaL_Reg` table - is not one of these: it is not a registration, so the
/// scan keeps no site for it and [`Bindings::registrations`] does not list it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Name {
    /// One plain string literal, as the script side spells the binding.
    Literal(String),
    /// Text that names a binding in a form the scan cannot read - a
    /// `std::string(...)` call, a macro parameter - kept verbatim, because the
    /// text is all that is known.
    Unreadable(String),
}

impl Name {
    /// The text the registration wrote for the name.
    #[must_use]
    pub fn text(&self) -> &str {
        match self {
            Self::Literal(name) | Self::Unreadable(name) => name,
        }
    }
}

/// What a registration's second argument names.
///
/// Three outcomes, not two, because the two ways of not being an edge are
/// different answers: text that names a C++ symbol in a form this scan cannot
/// read is a hole in the scan and becomes a [`BlindSpot`], while an argument
/// that names no C++ symbol at all is a real state and is reported as unbound.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// One qualified C++ name, as this scan reads one.
    Named(String),
    /// Text that names a C++ symbol in a form the scan cannot read - a cast, a
    /// template instantiation, a macro - kept verbatim, because the text is
    /// all that is known.
    Unreadable(String),
    /// No C++ symbol is named: a lambda, a null entry, or no argument at all.
    Nothing,
}

/// One registration site: a binding name and the C++ target it was written
/// with, if it named one at all.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Registration {
    /// The binding's script-side name, and whether the scan can read it.
    pub name: Name,
    /// The C++ target as written, and whether the scan can read it.
    pub target: Target,
    /// Where the registration is written.
    pub site: Site,
}

/// One C++ symbol the scanned sources define.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Definition {
    /// The symbol's qualified name as the definition spells it.
    pub symbol: String,
    /// Where the definition is written.
    pub site: Site,
}

/// One resolved pair: the binding, the C++ symbol, and both sites.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edge {
    /// The binding's script-side name.
    pub binding: String,
    /// The C++ symbol the binding reaches.
    pub symbol: String,
    /// The registration site.
    pub registration: Site,
    /// The definition site.
    pub definition: Site,
}

impl Edge {
    /// The edge as one JSON object, with both provenances.
    #[must_use]
    pub fn to_json(&self) -> Value {
        json!({
            "binding": self.binding,
            "symbol": self.symbol,
            "registration": self.registration.to_json(),
            "definition": self.definition.to_json(),
        })
    }
}

/// A registration whose target names no definition in the scanned sources.
///
/// The target text is kept because it is the only thing known: the pair was
/// declared, and what it points at is outside the cut.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlindSpot {
    /// The binding's script-side name, or, when the scan could not read the
    /// name, the text the registration wrote in its place.
    pub binding: String,
    /// The target text the registration named.
    pub target: String,
    /// The registration site.
    pub site: Site,
}

impl BlindSpot {
    /// The blind spot as one JSON object.
    #[must_use]
    pub fn to_json(&self) -> Value {
        json!({
            "binding": self.binding,
            "target": self.target,
            "registration": self.site.to_json(),
        })
    }
}

/// What a forward query found for a C++ symbol.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SymbolState {
    /// At least one binding reaches the symbol.
    Reached,
    /// The symbol is defined in the scanned sources and no binding reaches it.
    NoBindings,
    /// The symbol is not defined in the scanned sources, but a registration
    /// names it: a declared pair the scan could not resolve.
    BlindSpot,
}

impl SymbolState {
    /// The word a caller branches on.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Reached => "reached",
            Self::NoBindings => "no-bindings",
            Self::BlindSpot => "blind-spot",
        }
    }
}

impl std::fmt::Display for SymbolState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// What a reverse query found for a binding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BindingState {
    /// The registration names a C++ symbol and the scan found its definition.
    Bound,
    /// The registration names no C++ symbol: a real state, not a failure.
    Unbound,
    /// The registration names a target the scan could not place.
    BlindSpot,
}

impl BindingState {
    /// The word a caller branches on.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Bound => "bound",
            Self::Unbound => "unbound",
            Self::BlindSpot => "blind-spot",
        }
    }
}

impl std::fmt::Display for BindingState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The answer to "which bindings reach this C++ symbol".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BindingsOf {
    /// The symbol that was asked about.
    pub symbol: String,
    /// Which of the three states the symbol is in.
    pub state: SymbolState,
    /// The resolved edges, every one carrying both sites.
    pub edges: Vec<Edge>,
    /// The registrations that name this symbol but could not be resolved.
    pub blind_spots: Vec<BlindSpot>,
}

impl BindingsOf {
    /// The answer as one JSON object.
    #[must_use]
    pub fn to_json(&self) -> Value {
        json!({
            "symbol": self.symbol,
            "state": self.state.as_str(),
            "edges": self.edges.iter().map(Edge::to_json).collect::<Vec<Value>>(),
            "blind_spots": self.blind_spots.iter().map(BlindSpot::to_json).collect::<Vec<Value>>(),
        })
    }
}

/// The answer to "which C++ symbol does this binding wrap".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SymbolOf {
    /// The binding that was asked about.
    pub binding: String,
    /// Which of the three states the binding is in.
    pub state: BindingState,
    /// The C++ symbol, present only when the state is [`BindingState::Bound`].
    pub symbol: Option<String>,
    /// The target text the registration named, when it named one.
    pub target: Option<String>,
    /// The registration site.
    pub registration: Site,
    /// The definition site, present only when the state is
    /// [`BindingState::Bound`].
    pub definition: Option<Site>,
}

impl SymbolOf {
    /// The answer as one JSON object.
    #[must_use]
    pub fn to_json(&self) -> Value {
        json!({
            "binding": self.binding,
            "state": self.state.as_str(),
            "symbol": self.symbol,
            "target": self.target,
            "registration": self.registration.to_json(),
            "definition": self.definition.as_ref().map(Site::to_json),
        })
    }
}

/// One workspace's binding relation, built by scanning named sources.
pub struct Bindings {
    sources: Vec<PathBuf>,
    definitions: Vec<Definition>,
    registrations: Vec<Registration>,
    edges: Vec<Edge>,
    blind_spots: Vec<BlindSpot>,
}

impl std::fmt::Debug for Bindings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Bindings")
            .field("sources", &self.sources)
            .field("registrations", &self.registrations.len())
            .field("definitions", &self.definitions.len())
            .field("edges", &self.edges.len())
            .field("blind_spots", &self.blind_spots.len())
            .finish()
    }
}

impl Bindings {
    /// Scan `sources` under `root` and build the relation.
    ///
    /// The sources are the cut: a file not named here contributes nothing, and
    /// a definition it holds is therefore a blind spot for the bindings that
    /// point at it. The list is kept and reported by [`Bindings::sources`].
    ///
    /// # Errors
    ///
    /// [`LspError::Path`] when a source is outside the workspace, is not a
    /// file, cannot be resolved or cannot be read.
    pub fn scan(root: &Path, sources: &[PathBuf]) -> Result<Self, LspError> {
        let root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        let mut scanned = Vec::with_capacity(sources.len());
        let mut relative = Vec::with_capacity(sources.len());
        for source in sources {
            let path = resolve(&root, source)?;
            let text = std::fs::read_to_string(&path).map_err(|error| LspError::Path {
                path: path.clone(),
                message: error.to_string(),
            })?;
            relative.push(PathBuf::from(path_text(&root, &path)));
            scanned.push(Source::new(&relative[relative.len() - 1], &text));
        }
        let mut definitions = Vec::new();
        let mut registrations = Vec::new();
        for source in &scanned {
            definitions.extend(source.definitions());
            registrations.extend(source.registrations());
        }
        definitions.sort_by(|left, right| left.site.cmp(&right.site));
        registrations.sort_by(|left, right| left.site.cmp(&right.site));
        let (edges, blind_spots) = resolve_edges(&registrations, &definitions);
        Ok(Self {
            sources: relative,
            definitions,
            registrations,
            edges,
            blind_spots,
        })
    }

    /// The sources this relation was read from, in the order they were named.
    #[must_use]
    pub fn sources(&self) -> &[PathBuf] {
        &self.sources
    }

    /// Every registration the scan read, resolved or not.
    #[must_use]
    pub fn registrations(&self) -> &[Registration] {
        &self.registrations
    }

    /// The resolved edges, sorted by registration site.
    #[must_use]
    pub fn edges(&self) -> &[Edge] {
        &self.edges
    }

    /// The declared pairs the scan could not resolve.
    #[must_use]
    pub fn blind_spots(&self) -> &[BlindSpot] {
        &self.blind_spots
    }

    /// The bindings that reach a C++ symbol.
    ///
    /// # Errors
    ///
    /// [`LspError::UnknownSymbol`] when the symbol is neither defined in the
    /// scanned sources nor named by a registration. The refusal names the
    /// symbol; it is not an empty success, because an empty success is the
    /// claim that the relation holds nothing for a name it never saw.
    pub fn bindings_of(&self, symbol: &str) -> Result<BindingsOf, LspError> {
        let edges: Vec<Edge> = self
            .edges
            .iter()
            .filter(|edge| edge.symbol == symbol)
            .cloned()
            .collect();
        let blind_spots: Vec<BlindSpot> = self
            .blind_spots
            .iter()
            .filter(|spot| mentions(&spot.target, symbol))
            .cloned()
            .collect();
        let state = if !edges.is_empty() {
            SymbolState::Reached
        } else if !blind_spots.is_empty() {
            SymbolState::BlindSpot
        } else if self.definitions.iter().any(|item| item.symbol == symbol) {
            SymbolState::NoBindings
        } else {
            return Err(LspError::UnknownSymbol {
                name: symbol.to_owned(),
                role: "C++ symbol",
            });
        };
        Ok(BindingsOf {
            symbol: symbol.to_owned(),
            state,
            edges,
            blind_spots,
        })
    }

    /// The C++ symbol a binding wraps.
    ///
    /// A name registered more than once answers its first site in path order;
    /// [`Bindings::registrations`] is where the rest are visible.
    ///
    /// # Errors
    ///
    /// [`LspError::UnknownSymbol`] when no registration in the scanned sources
    /// declares the binding. A registration whose name the scan could not read
    /// declares no binding name to find, so it is a [`BlindSpot`] in the forward
    /// direction and a refusal here; [`Bindings::registrations`] holds its site
    /// and the text it wrote.
    pub fn symbol_of(&self, binding: &str) -> Result<SymbolOf, LspError> {
        let registration = self
            .registrations
            .iter()
            .find(|item| matches!(&item.name, Name::Literal(name) if name == binding))
            .ok_or_else(|| LspError::UnknownSymbol {
                name: binding.to_owned(),
                role: "binding",
            })?;
        let (state, target, symbol, definition) = match &registration.target {
            Target::Nothing => (BindingState::Unbound, None, None, None),
            Target::Unreadable(raw) => (BindingState::BlindSpot, Some(raw.clone()), None, None),
            Target::Named(name) => {
                let definition = self.definitions.iter().find(|item| item.symbol == *name);
                let state = if definition.is_some() {
                    BindingState::Bound
                } else {
                    BindingState::BlindSpot
                };
                (
                    state,
                    Some(name.clone()),
                    definition.map(|item| item.symbol.clone()),
                    definition.map(|item| item.site.clone()),
                )
            }
        };
        Ok(SymbolOf {
            binding: binding.to_owned(),
            state,
            symbol,
            target,
            registration: registration.site.clone(),
            definition,
        })
    }

    /// The whole relation as one JSON object: the cut, the edges, the blind
    /// spots and the registrations that named no C++ symbol.
    #[must_use]
    pub fn to_json(&self) -> Value {
        let unbound: Vec<Value> = self
            .registrations
            .iter()
            .filter(|item| matches!(item.target, Target::Nothing))
            .map(|item| {
                json!({
                    "binding": item.name.text(),
                    "registration": item.site.to_json(),
                })
            })
            .collect();
        json!({
            "sources": self.sources.iter().map(|path| json!(path.display().to_string())).collect::<Vec<Value>>(),
            "edges": self.edges.iter().map(Edge::to_json).collect::<Vec<Value>>(),
            "blind_spots": self.blind_spots.iter().map(BlindSpot::to_json).collect::<Vec<Value>>(),
            "unbound": unbound,
        })
    }
}

/// Pair every registration that named a target with the definition of it.
///
/// An edge claims both ends, so only a registration whose name *and* target the
/// scan can read can be one. A registration that named no C++ symbol at all is
/// unbound and produces neither an edge nor a hole; every other pair is a blind
/// spot carrying the text the registration wrote, because the pair was declared
/// and the scan could not place it.
fn resolve_edges(
    registrations: &[Registration],
    definitions: &[Definition],
) -> (Vec<Edge>, Vec<BlindSpot>) {
    let mut edges = Vec::new();
    let mut blind_spots = Vec::new();
    for registration in registrations {
        let target_text = match &registration.target {
            Target::Nothing => continue,
            Target::Named(name) => name,
            Target::Unreadable(raw) => raw,
        };
        let placed = match (&registration.name, &registration.target) {
            (Name::Literal(binding), Target::Named(name)) => definitions
                .iter()
                .find(|definition| definition.symbol == *name)
                .map(|definition| (binding, name, definition)),
            _ => None,
        };
        match placed {
            Some((binding, name, definition)) => edges.push(Edge {
                binding: binding.clone(),
                symbol: name.clone(),
                registration: registration.site.clone(),
                definition: definition.site.clone(),
            }),
            None => blind_spots.push(BlindSpot {
                binding: registration.name.text().to_owned(),
                target: target_text.clone(),
                site: registration.site.clone(),
            }),
        }
    }
    (edges, blind_spots)
}

/// The source file as an absolute path inside the workspace.
fn resolve(root: &Path, source: &Path) -> Result<PathBuf, LspError> {
    let path = if source.is_absolute() {
        source.to_path_buf()
    } else {
        root.join(source)
    };
    let path = std::fs::canonicalize(&path).map_err(|error| LspError::Path {
        path: path.clone(),
        message: error.to_string(),
    })?;
    if !path.starts_with(root) {
        return Err(LspError::Path {
            path,
            message: format!("it is outside the workspace {}", root.display()),
        });
    }
    if !path.is_file() {
        return Err(LspError::Path {
            path,
            message: "it is not a file".to_owned(),
        });
    }
    Ok(path)
}

/// One source file, with its comments blanked and its offsets kept.
struct Source {
    path: PathBuf,
    chars: Vec<char>,
}

impl Source {
    /// Read one file's text into a comment-blanked character buffer.
    ///
    /// A comment is blanked rather than removed so every offset, and therefore
    /// every line number, still names the line a reader sees.
    fn new(path: &Path, text: &str) -> Self {
        Self {
            path: path.to_path_buf(),
            chars: blank_comments(text),
        }
    }

    /// The 1-based line of a character index.
    fn line_of(&self, index: usize) -> u64 {
        line_number(self.chars[..index].iter().filter(|c| **c == '\n').count())
    }

    /// A site at one character index.
    fn site(&self, index: usize) -> Site {
        Site {
            path: self.path.clone(),
            line: self.line_of(index),
        }
    }

    /// The text between two character indices.
    fn slice(&self, start: usize, end: usize) -> String {
        self.chars[start..end].iter().collect()
    }

    /// Every definition this source holds.
    fn definitions(&self) -> Vec<Definition> {
        let mut definitions = Vec::new();
        let mut start = 0;
        while start < self.chars.len() {
            let end = self.chars[start..]
                .iter()
                .position(|c| *c == '\n')
                .map_or(self.chars.len(), |offset| start + offset);
            let line: String = self.chars[start..end].iter().collect();
            let next = self.chars.get(end + 1..).map(|rest| {
                let close = rest.iter().position(|c| *c == '\n').unwrap_or(rest.len());
                rest[..close].iter().collect::<String>()
            });
            if let Some(symbol) = definition_on(&line, next.as_deref()) {
                definitions.push(Definition {
                    symbol,
                    site: self.site(start),
                });
            }
            start = end + 1;
        }
        definitions
    }

    /// Every registration this source declares, in the two shapes the module
    /// documents.
    fn registrations(&self) -> Vec<Registration> {
        let mut registrations = self.pybind_registrations();
        registrations.extend(self.lua_registrations());
        registrations
    }

    /// `def("name", &target)` and `.def("name", &target)`.
    fn pybind_registrations(&self) -> Vec<Registration> {
        let mut found = Vec::new();
        let mut from = 0;
        while let Some(index) = find(&self.chars, from, "def(") {
            let open = index + 3;
            let preceded = self.chars[..index].iter().next_back().copied();
            if preceded.is_some_and(|character| character.is_alphanumeric() || character == '_') {
                from = index + 4;
                continue;
            }
            if let Some(arguments) = self.arguments(open)
                && let Some((start, end)) = arguments.first()
                && let Some(name) = binding_name(&self.slice(*start, *end))
            {
                let target = arguments.get(1).map_or(Target::Nothing, |(start, end)| {
                    binding_target(&self.slice(*start, *end))
                });
                found.push(Registration {
                    name,
                    target,
                    site: self.site(index),
                });
            }
            from = open;
        }
        found
    }

    /// A `luaL_Reg` row in a table a `luaL_register` call names.
    fn lua_registrations(&self) -> Vec<Registration> {
        let mut found = Vec::new();
        for (array, open) in self.lua_arrays() {
            let Some(module) = self.lua_module(&array) else {
                continue;
            };
            let Some(close) = matching(&self.chars, open) else {
                continue;
            };
            for (start, end) in self.ranges(open + 1, close) {
                let leading = self.chars[start..end]
                    .iter()
                    .take_while(|character| character.is_whitespace())
                    .count();
                let row = start + leading;
                if self.chars.get(row) != Some(&'{') {
                    continue;
                }
                let Some(row_close) = matching(&self.chars, row) else {
                    continue;
                };
                let arguments = self.ranges(row + 1, row_close);
                let Some((first, last)) = arguments.first() else {
                    continue;
                };
                let Some(name) = binding_name(&self.slice(*first, *last)) else {
                    continue;
                };
                let name = match name {
                    Name::Literal(name) => Name::Literal(format!("{module}.{name}")),
                    unreadable @ Name::Unreadable(_) => unreadable,
                };
                let target = arguments.get(1).map_or(Target::Nothing, |(first, last)| {
                    binding_target(&self.slice(*first, *last))
                });
                found.push(Registration {
                    name,
                    target,
                    site: self.site(row),
                });
            }
        }
        found
    }

    /// Every `luaL_Reg` array in this source, as `(identifier, brace index)`.
    ///
    /// The array has to be spelled `luaL_Reg name[] = {`, so a parameter of
    /// type `const luaL_Reg*` and a mention in a comment (blanked already) are
    /// not arrays. A `luaL_Reg` that is not an array definition is skipped and
    /// the scan moves past it, rather than guessing where its rows end.
    fn lua_arrays(&self) -> Vec<(String, usize)> {
        let mut arrays = Vec::new();
        let mut from = 0;
        while let Some(index) = find(&self.chars, from, "luaL_Reg") {
            from = index + "luaL_Reg".len();
            let Some(bracket) = find(&self.chars, from, "[") else {
                continue;
            };
            let identifier = self.slice(from, bracket).trim().to_owned();
            if !is_qualified_name(&identifier) {
                continue;
            }
            let Some(close) = matching(&self.chars, bracket) else {
                continue;
            };
            let Some(open) = self.after_assignment(close + 1) else {
                continue;
            };
            arrays.push((identifier, open));
        }
        arrays
    }

    /// The index of the `{` that follows `= ` at or after `from`, if the only
    /// thing between them is whitespace and the one `=`.
    fn after_assignment(&self, from: usize) -> Option<usize> {
        let mut cursor = self.skip_whitespace(from);
        if self.chars.get(cursor) != Some(&'=') {
            return None;
        }
        cursor = self.skip_whitespace(cursor + 1);
        (self.chars.get(cursor) == Some(&'{')).then_some(cursor)
    }

    /// The index of the first non-whitespace character at or after `from`.
    fn skip_whitespace(&self, from: usize) -> usize {
        let mut cursor = from;
        while self
            .chars
            .get(cursor)
            .is_some_and(|character| character.is_whitespace())
        {
            cursor += 1;
        }
        cursor
    }

    /// The module name a `luaL_register` call gives an array.
    fn lua_module(&self, array: &str) -> Option<String> {
        let mut from = 0;
        while let Some(index) = find(&self.chars, from, "luaL_register(") {
            let open = index + "luaL_register".len();
            from = open;
            let Some(arguments) = self.arguments(open) else {
                continue;
            };
            let module = arguments
                .get(1)
                .and_then(|(start, end)| unquote(&self.slice(*start, *end)));
            let named = arguments
                .get(2)
                .map(|(start, end)| self.slice(*start, *end).trim().to_owned());
            if named.as_deref() == Some(array) {
                return module;
            }
        }
        None
    }

    /// The character ranges of one call's top-level arguments.
    fn arguments(&self, open: usize) -> Option<Vec<(usize, usize)>> {
        let close = matching(&self.chars, open)?;
        Some(self.ranges(open + 1, close))
    }

    /// Split one character range at its top-level commas.
    fn ranges(&self, start: usize, end: usize) -> Vec<(usize, usize)> {
        split_ranges(&self.chars, start, end)
    }
}

/// Blank every comment while keeping every newline, so offsets and line
/// numbers survive.
fn blank_comments(text: &str) -> Vec<char> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::with_capacity(chars.len());
    let mut index = 0;
    while index < chars.len() {
        let character = chars[index];
        if character == '/' && chars.get(index + 1) == Some(&'/') {
            while index < chars.len() && chars[index] != '\n' {
                out.push(' ');
                index += 1;
            }
            continue;
        }
        if character == '/' && chars.get(index + 1) == Some(&'*') {
            out.push(' ');
            out.push(' ');
            index += 2;
            while index < chars.len() {
                if chars[index] == '*' && chars.get(index + 1) == Some(&'/') {
                    out.push(' ');
                    out.push(' ');
                    index += 2;
                    break;
                }
                out.push(if chars[index] == '\n' { '\n' } else { ' ' });
                index += 1;
            }
            continue;
        }
        if character == '"' || character == '\'' {
            let quote = character;
            out.push(character);
            index += 1;
            while index < chars.len() {
                let inner = chars[index];
                out.push(inner);
                index += 1;
                if inner == '\\' {
                    if let Some(escaped) = chars.get(index) {
                        out.push(*escaped);
                        index += 1;
                    }
                    continue;
                }
                if inner == quote || inner == '\n' {
                    break;
                }
            }
            continue;
        }
        out.push(character);
        index += 1;
    }
    out
}

/// Find `needle` at or after `from`.
fn find(chars: &[char], from: usize, needle: &str) -> Option<usize> {
    let pattern: Vec<char> = needle.chars().collect();
    if pattern.is_empty() || chars.len() < pattern.len() {
        return None;
    }
    (from..=chars.len() - pattern.len())
        .find(|start| chars[*start..*start + pattern.len()] == pattern[..])
}

/// The index of the bracket that closes the one at `open`, string-aware.
fn matching(chars: &[char], open: usize) -> Option<usize> {
    let opener = *chars.get(open)?;
    let closer = match opener {
        '(' => ')',
        '[' => ']',
        '{' => '}',
        _ => return None,
    };
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    let mut index = open;
    while index < chars.len() {
        let character = chars[index];
        if let Some(open_quote) = quote {
            if character == '\\' {
                index += 2;
                continue;
            }
            if character == open_quote {
                quote = None;
            }
            index += 1;
            continue;
        }
        match character {
            '"' | '\'' => quote = Some(character),
            character if character == opener => depth += 1,
            character if character == closer => {
                depth -= 1;
                if depth == 0 {
                    return Some(index);
                }
            }
            _ => {}
        }
        index += 1;
    }
    None
}

/// Split a character range at its top-level commas, skipping strings and
/// nested brackets.
fn split_ranges(chars: &[char], start: usize, end: usize) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut argument = start;
    let mut index = start;
    while index < end {
        let character = chars[index];
        if let Some(open_quote) = quote {
            if character == '\\' {
                index += 2;
                continue;
            }
            if character == open_quote {
                quote = None;
            }
            index += 1;
            continue;
        }
        match character {
            '"' | '\'' => quote = Some(character),
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            ',' if depth == 0 => {
                ranges.push((argument, index));
                argument = index + 1;
            }
            _ => {}
        }
        index += 1;
    }
    if argument < end {
        ranges.push((argument, end));
    }
    ranges
}

/// The name a string literal holds, or `None` when it is not a plain literal.
fn unquote(text: &str) -> Option<String> {
    let trimmed = text.trim();
    let inner = trimmed.strip_prefix('"')?.strip_suffix('"')?;
    if inner.contains('"') || inner.contains('\\') {
        return None;
    }
    if inner.is_empty() {
        return None;
    }
    Some(inner.to_owned())
}

/// The binding name a registration's first argument names, or `None` when the
/// argument writes no name at all - a `luaL_Reg` table's `{nullptr, nullptr}`
/// terminator, or no first argument.
///
/// The unreadable outcome is the point: a name computed at run time or spelled
/// by a macro is kept as text and becomes a [`BlindSpot`], not a dropped
/// registration. Dropping it would answer "no binding reaches this symbol"
/// about a pair the source declares.
fn binding_name(argument: &str) -> Option<Name> {
    let text = argument.trim();
    if text.is_empty() || matches!(text, "nullptr" | "NULL" | "0") {
        return None;
    }
    Some(unquote(text).map_or_else(|| Name::Unreadable(text.to_owned()), Name::Literal))
}

/// The C++ target a registration argument names.
///
/// The third outcome is the point. An argument that names a C++ symbol in a
/// form this scan cannot read is [`Target::Unreadable`], not
/// [`Target::Nothing`]: the pair was declared, and saying the registration
/// named nothing would turn a hole in the scan into a result.
fn binding_target(argument: &str) -> Target {
    let text = argument.trim();
    let bare = text.strip_prefix('&').unwrap_or(text).trim();
    if bare.is_empty() || bare.starts_with('[') || matches!(bare, "nullptr" | "NULL" | "0") {
        return Target::Nothing;
    }
    if is_qualified_name(bare) {
        Target::Named(bare.to_owned())
    } else {
        Target::Unreadable(text.to_owned())
    }
}

/// Whether `text` names `symbol` as one whole qualified-name token.
///
/// A blind spot is attributed to the name a registration wrote, so the match is
/// on the token and not on a prefix: `Counter::increment` is mentioned by
/// `&Counter::increment` and by `py::overload_cast<>(&Counter::increment)`, and
/// is not mentioned by `Counter::increment_impl`. A `::` that opens a name is a
/// qualifier, not part of a longer name, so `::Counter::increment` mentions it
/// too.
fn mentions(text: &str, symbol: &str) -> bool {
    let haystack: Vec<char> = text.chars().collect();
    let needle: Vec<char> = symbol.chars().collect();
    if needle.is_empty() || haystack.len() < needle.len() {
        return false;
    }
    (0..=haystack.len() - needle.len()).any(|start| {
        haystack[start..start + needle.len()] == needle[..]
            && starts_a_name(&haystack, start)
            && ends_a_name(&haystack, start + needle.len())
    })
}

/// Whether a name may begin at `index`: the colons before it are a qualifier,
/// not the tail of a longer name.
fn starts_a_name(chars: &[char], index: usize) -> bool {
    let mut cursor = index;
    while cursor > 0 && chars[cursor - 1] == ':' {
        cursor -= 1;
    }
    cursor == 0 || !is_name_character(chars[cursor - 1])
}

/// Whether a name may end before `index`.
fn ends_a_name(chars: &[char], index: usize) -> bool {
    chars
        .get(index)
        .is_none_or(|character| !is_name_character(*character))
}

/// Whether a character can be part of a qualified name.
fn is_name_character(character: char) -> bool {
    character.is_alphanumeric() || character == '_' || character == ':'
}

/// Whether `text` is one qualified C++ identifier and nothing else.
fn is_qualified_name(text: &str) -> bool {
    if text.is_empty() {
        return false;
    }
    for part in text.split("::") {
        let mut characters = part.chars();
        let Some(first) = characters.next() else {
            return false;
        };
        if !(first.is_alphabetic() || first == '_' || first == '~') {
            return false;
        }
        if !characters.all(|character| character.is_alphanumeric() || character == '_') {
            return false;
        }
    }
    true
}

/// The name a definition-shaped line declares, if it is one.
///
/// A definition is `[qualifiers] [type] name(args) { ... }`, with the body's
/// brace on this line or the next. A call statement has no return type, a
/// declaration ends at `;`, and a macro or a preprocessor line is not a
/// definition: each of those is rejected rather than guessed at.
fn definition_on(line: &str, next: Option<&str>) -> Option<String> {
    let text = line.trim();
    if text.is_empty() || text.starts_with('#') {
        return None;
    }
    let chars: Vec<char> = text.chars().collect();
    let open = chars.iter().position(|character| *character == '(')?;
    let signature: String = chars[..open].iter().collect();
    let signature = signature.trim();
    if signature.is_empty() {
        return None;
    }
    let word = signature.split_whitespace().next_back()?;
    let name = word
        .trim_start_matches(['*', '&'])
        .trim_end_matches(['*', '&']);
    if !is_qualified_name(name) || is_keyword(name) {
        return None;
    }
    if !name.contains("::") && signature.split_whitespace().count() < 2 {
        return None;
    }
    let close = matching(&chars, open)?;
    let remainder: String = chars[close + 1..].iter().collect();
    let remainder = remainder.trim();
    let body = if remainder.contains('{') {
        true
    } else if remainder.split_whitespace().all(|word| {
        matches!(
            word,
            "const" | "override" | "final" | "noexcept" | "mutable"
        )
    }) {
        next.is_some_and(|line| line.trim_start().starts_with('{'))
    } else {
        false
    };
    body.then(|| name.to_owned())
}

/// A word that starts a statement and can never be a definition's name.
fn is_keyword(word: &str) -> bool {
    matches!(
        word,
        "if" | "for"
            | "while"
            | "switch"
            | "return"
            | "catch"
            | "sizeof"
            | "new"
            | "delete"
            | "static"
            | "const"
            | "void"
            | "int"
            | "bool"
            | "char"
            | "float"
            | "double"
            | "long"
            | "short"
            | "unsigned"
            | "signed"
            | "auto"
            | "struct"
            | "class"
            | "enum"
            | "namespace"
            | "using"
            | "typedef"
            | "template"
            | "inline"
            | "virtual"
            | "explicit"
            | "extern"
            | "operator"
    )
}

/// A line count as a 1-based line number.
fn line_number(count: usize) -> u64 {
    u64::try_from(count + 1).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn binding_states_have_one_spelling_each() {
        assert_eq!(SymbolState::Reached.as_str(), "reached");
        assert_eq!(SymbolState::NoBindings.as_str(), "no-bindings");
        assert_eq!(SymbolState::BlindSpot.as_str(), "blind-spot");
        assert_eq!(BindingState::Bound.as_str(), "bound");
        assert_eq!(BindingState::Unbound.as_str(), "unbound");
        assert_eq!(BindingState::BlindSpot.as_str(), "blind-spot");
    }

    #[test]
    fn binding_comment_blanking_keeps_every_line() {
        let text = "int a; // trailing\n/* two\n   lines */\nint b;\n";
        let blanked: String = blank_comments(text).iter().collect();
        assert_eq!(blanked.lines().count(), text.lines().count());
        assert!(blanked.contains("int a;"));
        assert!(!blanked.contains("trailing"));
        assert!(blanked.contains("int b;"));
    }

    #[test]
    fn binding_definition_scan_rejects_calls_and_declarations() {
        assert_eq!(
            definition_on("static int _geometry_create(lua_State* L) {", None).as_deref(),
            Some("_geometry_create")
        );
        assert_eq!(
            definition_on("int Counter::increment() {", None).as_deref(),
            Some("Counter::increment")
        );
        assert_eq!(definition_on("foo(bar);", None), None);
        assert_eq!(definition_on("int f(int a);", None), None);
        assert_eq!(definition_on("m.def(\"x\", &y);", None), None);
        assert_eq!(definition_on("return 0;", None), None);
        assert_eq!(definition_on("#include <lua.hpp>", None), None);
    }

    #[test]
    fn binding_a_lua_reg_mention_that_is_not_an_array_is_skipped() {
        // `funcs` is declared and a `luaL_register` call names it, but it is
        // never initialised, and the next brace in the file opens an unrelated
        // table whose first row is shaped exactly like a `luaL_Reg` row. A scan
        // that takes the next `{` reads `verbose` as a row of `x`; only an
        // array spelled `luaL_Reg name[] = {` is a registration table. The
        // parameter of the table's type is the second mention, and it is not an
        // array either.
        let source = Source::new(
            Path::new("x.cpp"),
            "struct option {\n\
             \x20   const char* name;\n\
             \x20   int value;\n\
             };\n\
             \n\
             static const luaL_Reg funcs[4];\n\
             \n\
             static const option options[] = {\n\
             \x20   {\"verbose\", 1},\n\
             \x20   {nullptr, 0},\n\
             };\n\
             \n\
             int luaopen_x(lua_State* L) {\n\
             \x20   const luaL_Reg* lib = nullptr;\n\
             \x20   luaL_register(L, \"x\", funcs);\n\
             \x20   return lib == nullptr ? 0 : 1;\n\
             }\n",
        );
        let registrations = source.registrations();
        assert!(
            registrations.is_empty(),
            "a `luaL_Reg` that is not an array invents no row: {registrations:?}"
        );
    }

    #[test]
    fn binding_a_body_on_the_next_line_is_a_definition() -> TestResult {
        assert_eq!(
            definition_on("int Counter::increment()", Some("{"))
                .ok_or("the brace on the next line is a body")?,
            "Counter::increment"
        );
        Ok(())
    }
}
