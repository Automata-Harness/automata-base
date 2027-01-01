//! The graph's vocabulary: identities, kinds, confidences, and the edge rule.
//!
//! # Identity
//!
//! A symbol has up to three names, and they answer different questions:
//!
//! - [`SymbolRef`] - `(project, key)`. The identity the graph stores edges
//!   against. It is project-local and stable across tiers, so a symbol that
//!   the approximate tier found and the precise tier later confirmed keeps its
//!   edges.
//! - `key` - the project-local key, normally `path#qualified_name`. It is the
//!   identity when the precise tier has not run, and it does not change when
//!   the precise tier does. The qualified name must be unique inside its file,
//!   so an overloaded name carries its parameter list (`load(int)`); see
//!   [`local_key`] for why the disambiguation lives in the producer.
//! - `scip_id` - the SCIP symbol string, present exactly when the precise tier
//!   saw the definition. It is the identity that survives a rename of the
//!   file, which is why the column exists beside `key` rather than replacing
//!   it.
//! - `human_key` - what a human calls the symbol (`Store::open`). It is what
//!   the full-text index holds, and nothing keys on it.
//!
//! # The edge rule
//!
//! **No edge is `exact` without a precise source, and the type system says so.**
//! [`Edge`] has private fields and one constructor, [`Edge::new`], which takes
//! an [`EdgeSource`]. The only `EdgeSource` that yields [`Confidence::Exact`]
//! is [`EdgeSource::Precise`], and the only way to build one is to hand over a
//! [`ScipOccurrence`] - evidence that a precise indexer saw this occurrence.
//! [`ApproximateConfidence`] has three variants and `exact` is not one of
//! them, so the wrong edge is not a value that can be written down.
//!
//! The database carries the same rule as a `CHECK`, because a migration, a
//! debug script or a future writer could reach the table without going through
//! this module. Three defences, one rule.

use core::fmt;

use serde::{Deserialize, Serialize};

use crate::replen_graph::error::GraphError;

/// The longest project key, matching the workspace registry.
pub const MAX_SLUG: usize = 64;

/// A closed vocabulary: the enum, its storage text, and the parser that reads
/// the text back.
///
/// Written once because six vocabularies share the shape, and because a
/// hand-written `parse` per vocabulary is six chances to forget a variant. The
/// `tag` is the stored text: a vocabulary that renames a variant without
/// renaming its tag silently rewrites the meaning of every row already on
/// disk, so the tag is spelled out rather than derived from the variant name.
macro_rules! vocabulary {
    (
        $(#[$meta:meta])*
        pub enum $name:ident {
            $(
                $(#[$variant_meta:meta])*
                $variant:ident => $tag:literal
            ),+ $(,)?
        }
    ) => {
        $(#[$meta])*
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
        pub enum $name {
            $(
                $(#[$variant_meta])*
                #[serde(rename = $tag)]
                $variant,
            )+
        }

        impl $name {
            /// Every value, in declaration order.
            pub const ALL: &'static [Self] = &[$(Self::$variant),+];

            /// The text stored in the database and sent on the wire.
            #[must_use]
            pub const fn tag(self) -> &'static str {
                match self {
                    $(Self::$variant => $tag),+
                }
            }

            /// Read a tag back.
            ///
            /// # Errors
            ///
            /// [`GraphError::Vocabulary`] when `text` is not one of the tags this
            /// type declares.
            pub fn parse(text: &str) -> Result<Self, GraphError> {
                match text {
                    $($tag => Ok(Self::$variant),)+
                    other => Err(GraphError::Vocabulary {
                        field: stringify!($name),
                        found: other.to_owned(),
                    }),
                }
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.tag())
            }
        }
    };
}

/// A project key: the slug the workspace registry declared (K3.1).
///
/// The graph does not derive a key from a path, and does not accept an
/// arbitrary string: a symbol identity has to survive the project directory
/// moving, so the identity is declared once in the project registry under the marker and copied
/// here.
///
/// The slug rule is restated in this crate rather than imported from
/// `replen-workspace`, because the crate census fixes `replen-graph`'s dependency
/// set and `replen-workspace` is not in it. The rule is four lines and the test
/// beside it asserts the same shape the registry refuses, so the two cannot
/// drift far.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ProjectKey(String);

impl ProjectKey {
    /// Accept a slug, refuse anything else.
    ///
    /// # Errors
    ///
    /// [`GraphError::InvalidSlug`] when `text` is empty, longer than
    /// [`MAX_SLUG`], does not start with a lowercase letter, or carries a
    /// character other than a lowercase letter, a digit, `-` or `_`.
    pub fn parse(text: &str) -> Result<Self, GraphError> {
        let mut characters = text.chars();
        let starts_well = characters
            .next()
            .is_some_and(|first| first.is_ascii_lowercase());
        let continues_well = characters
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_');
        if text.is_empty() || text.len() > MAX_SLUG || !starts_well || !continues_well {
            return Err(GraphError::InvalidSlug {
                found: text.to_owned(),
            });
        }
        Ok(Self(text.to_owned()))
    }

    /// The slug.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ProjectKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl TryFrom<String> for ProjectKey {
    type Error = GraphError;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        Self::parse(&text)
    }
}

impl From<ProjectKey> for String {
    fn from(key: ProjectKey) -> Self {
        key.0
    }
}

/// A half-open range in a file, zero-based, in the SCIP convention.
///
/// Zero-based because the precise tier is zero-based and converting at every
/// boundary is a place to be off by one. Anything user-facing adds one when it
/// prints.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
pub struct Range {
    /// The first line.
    pub start_line: u32,
    /// The first column.
    pub start_col: u32,
    /// The line the range ends on, exclusive of `end_col`.
    pub end_line: u32,
    /// The column the range ends at.
    pub end_col: u32,
}

impl Range {
    /// A range, refused if it ends before it starts.
    ///
    /// # Errors
    ///
    /// [`GraphError::InvalidRange`] when `(end_line, end_col)` is before
    /// `(start_line, start_col)`.
    pub fn new(
        start_line: u32,
        start_col: u32,
        end_line: u32,
        end_col: u32,
    ) -> Result<Self, GraphError> {
        if (end_line, end_col) < (start_line, start_col) {
            return Err(GraphError::InvalidRange {
                start_line,
                start_col,
                end_line,
                end_col,
            });
        }
        Ok(Self {
            start_line,
            start_col,
            end_line,
            end_col,
        })
    }

    /// A one-character range at `line:col`.
    #[must_use]
    pub const fn point(line: u32, col: u32) -> Self {
        Self {
            start_line: line,
            start_col: col,
            end_line: line,
            end_col: col + 1,
        }
    }
}

vocabulary! {
    /// What a symbol is, as far as the extractor could tell.
    pub enum SymbolKind {
        /// A file, package or namespace.
        Module => "module",
        /// A free function.
        Function => "function",
        /// A function bound to a type.
        Method => "method",
        /// A type alias or a named type.
        Type => "type",
        /// A trait, protocol or interface.
        Trait => "trait",
        /// A class.
        Class => "class",
        /// An enumeration.
        Enum => "enum",
        /// A constant or a static.
        Constant => "constant",
        /// A field or a property.
        Field => "field",
        /// A macro or a preprocessor definition.
        Macro => "macro",
        /// A local or a module-level variable.
        Variable => "variable",
        /// A test function or test case.
        ///
        /// A test is a symbol like any other, with a file, a name and the edges
        /// that say what it exercises. `replen-graph::tests` reads those edges to
        /// answer which tests can see a change; the runner is derived from the
        /// file's language rather than stored, so marking a function as a test
        /// is the whole of the producer's contract.
        Test => "test",
    }
}

vocabulary! {
    /// How widely a symbol can be named.
    ///
    /// `internal` is the middle rung: public inside the project or the module
    /// and not outside it - Rust's `pub(crate)`, Python's leading underscore, a
    /// TypeScript symbol that is not exported.
    pub enum Visibility {
        /// Nameable from outside the project.
        Public => "public",
        /// Nameable from inside the project or the module only.
        Internal => "internal",
        /// Nameable from the declaration's own scope only.
        Private => "private",
        /// The extractor could not tell.
        Unknown => "unknown",
    }
}

vocabulary! {
    /// What an edge asserts about the pair of symbols it joins.
    pub enum EdgeKind {
        /// The source calls the destination.
        Calls => "calls",
        /// The source mentions the destination without calling it.
        References => "references",
        /// The source imports the destination.
        Imports => "imports",
        /// The source implements the destination.
        Implements => "implements",
        /// The source extends the destination.
        Extends => "extends",
        /// The source overrides the destination.
        Overrides => "overrides",
        /// The source lexically contains the destination.
        Contains => "contains",
        /// The source reads the destination.
        Reads => "reads",
        /// The source writes the destination.
        Writes => "writes",
        /// The source exercises the destination in a test.
        Tests => "tests",
        /// The source reaches the destination through a macro expansion.
        Macro => "macro",
        /// The source reaches the destination through a re-export.
        Reexports => "reexports",
        /// A fixture constructs, patches or calls the destination for a test.
        Fixture => "fixture",
        /// The source binds the destination as a value it uses later.
        Binds => "binds",
    }
}

vocabulary! {
    /// How much an edge can be trusted.
    ///
    /// The rungs are ordered by what produced them, not by how useful they
    /// are: `exact` is a compiler's answer, `resolved` is a name resolution
    /// with one candidate, `heuristic` is a match that could be wrong, and
    /// `unresolved` is a reference whose target the graph does not hold.
    pub enum Confidence {
        /// A precise indexer saw this occurrence. Unreachable without one.
        Exact => "exact",
        /// Resolution found exactly one candidate in scope.
        Resolved => "resolved",
        /// A name matched and nothing confirmed it.
        Heuristic => "heuristic",
        /// A reference with no target in the graph.
        Unresolved => "unresolved",
    }
}

/// The confidence an approximate source may claim.
///
/// `exact` is deliberately absent: it is not a value this type can hold, so an
/// approximate producer cannot spell it. That is the type-level half of the
/// edge rule in this module's header.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
pub enum ApproximateConfidence {
    /// Resolution found exactly one candidate in scope.
    #[serde(rename = "resolved")]
    Resolved,
    /// A name matched and nothing confirmed it.
    #[serde(rename = "heuristic")]
    Heuristic,
    /// A reference with no target in the graph.
    #[serde(rename = "unresolved")]
    Unresolved,
}

impl ApproximateConfidence {
    /// The confidence this stands for.
    #[must_use]
    pub const fn confidence(self) -> Confidence {
        match self {
            Self::Resolved => Confidence::Resolved,
            Self::Heuristic => Confidence::Heuristic,
            Self::Unresolved => Confidence::Unresolved,
        }
    }
}

impl fmt::Display for ApproximateConfidence {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.confidence().tag())
    }
}

vocabulary! {
    /// Which tier produced a row, and therefore what it is worth.
    pub enum Provenance {
        /// A SCIP index: the compiler's own answer.
        Scip => "scip",
        /// A tree-sitter extraction: structural, not resolved.
        TreeSitter => "tree-sitter",
        /// Name resolution over the approximate tier.
        Resolver => "resolver",
        /// An import graph.
        Import => "import",
        /// A note's link into the code.
        Vault => "vault",
        /// A human asserted it.
        Manual => "manual",
    }
}

vocabulary! {
    /// What a site in a file does with the symbol it names.
    pub enum OccurrenceRole {
        /// The symbol is defined here.
        Definition => "definition",
        /// The symbol is mentioned here.
        Reference => "reference",
        /// The symbol's value is written here.
        Write => "write",
        /// The symbol's value is read here.
        Read => "read",
    }
}

vocabulary! {
    /// What a note link points at.
    pub enum NoteLinkKind {
        /// A symbol.
        Symbol => "symbol",
        /// Another note.
        Note => "note",
    }
}

vocabulary! {
    /// What a coverage claim names.
    pub enum ClaimKind {
        /// One symbol.
        Symbol => "symbol",
        /// One file.
        Path => "path",
        /// A set of files.
        Glob => "glob",
    }
}

vocabulary! {
    /// The compiled status of a coverage claim (ADR-0006).
    pub enum CoverageStatus {
        /// The claim's semantic hash still matches the lockfile.
        Fresh => "fresh",
        /// The code moved and the claim did not.
        Stale => "stale",
        /// The claim names something the graph no longer holds.
        Orphaned => "orphaned",
        /// The hash cannot be trusted, so the status is not guessed.
        Unknown => "unknown",
    }
}

vocabulary! {
    /// Which rung of the determinism boundary chose a label (SPEC section 4).
    ///
    /// Kept on the row because a label a model chose and a label a human chose
    /// must not be equally trusted, and the difference has to survive the
    /// write.
    pub enum LabelOrigin {
        /// A human chose it.
        Human => "human",
        /// A rule matched.
        Rule => "rule",
        /// A model proposed it and a validator accepted it.
        Model => "model",
    }
}

/// A symbol identity: the project it lives in, and its project-local key.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
pub struct SymbolRef {
    project: ProjectKey,
    key: String,
}

impl SymbolRef {
    /// A reference to the symbol `key` in `project`.
    ///
    /// # Errors
    ///
    /// [`GraphError::Empty`] when `key` is empty or whitespace.
    pub fn new(project: &ProjectKey, key: impl Into<String>) -> Result<Self, GraphError> {
        let key = key.into();
        if key.trim().is_empty() {
            return Err(GraphError::Empty {
                field: "symbol key",
            });
        }
        Ok(Self {
            project: project.clone(),
            key,
        })
    }

    /// The project.
    #[must_use]
    pub const fn project(&self) -> &ProjectKey {
        &self.project
    }

    /// The project-local key.
    #[must_use]
    pub fn key(&self) -> &str {
        &self.key
    }
}

impl fmt::Display for SymbolRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.project, self.key)
    }
}

/// The canonical project-local key: the path, a `#`, and the qualified name.
///
/// One function rather than a convention, because two producers that spell the
/// key differently produce two symbols for one definition, and the graph then
/// has an identity bug that no query can repair.
///
/// # The qualified name is the identity, so it must be unique inside the file
///
/// `symbols_project_key` is unique on `(project_id, key)`, so a qualified name
/// that the file gives to two definitions makes the second write collide with
/// the first and the upsert keep whichever came last. Overloading is the case
/// that produces this: an overloaded function's qualified name does not carry
/// its parameter list, so `int load(int)` and `std::string load(const
/// std::string&)` both spell `src/x.cc#load`.
///
/// The disambiguation therefore belongs to the producer, in the qualified name
/// itself, and not here: [`local_key`] cannot invent a disambiguator it was not
/// given, and a column for one would be a schema change. The approximate tier
/// appends the parameter list when a file gives a name more than one shape
/// (`load(int)`), which is where SCIP's descriptor puts the same information
/// (`load(int).`). A precise pass does not spell this key itself, because
/// `ScipSymbol::qualified` joins descriptor names and drops the disambiguator
/// by design: both overloads' precise key is the same `src/x.cc#load`, and the
/// importer lands on the right row by matching the definition's position to the
/// approximate symbol and copying that symbol's key. The reader-facing name
/// stays the readable one - the parameter list is spelled as the source spells
/// it, never as an arity - because `human_key` is what a human searches for.
#[must_use]
pub fn local_key(path: &str, qualified: &str) -> String {
    format!("{path}#{qualified}")
}

/// Evidence that a precise indexer saw an occurrence.
///
/// This is the token the edge rule is built on: it cannot be forged from a
/// name, and [`ScipOccurrence::new`] refuses the one SCIP symbol that does not
/// identify a node - a `local ` symbol, which names a definition inside one
/// file and is meaningless in another.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ScipOccurrence {
    symbol: String,
    document: String,
    range: Range,
}

impl ScipOccurrence {
    /// Evidence that `symbol` occurs in `document` at `range`.
    ///
    /// # Errors
    ///
    /// [`GraphError::Empty`] when `symbol` or `document` is empty or
    /// whitespace, and [`GraphError::LocalScipSymbol`] when `symbol` names a
    /// file-local definition.
    pub fn new(
        symbol: impl Into<String>,
        document: impl Into<String>,
        range: Range,
    ) -> Result<Self, GraphError> {
        let symbol = symbol.into();
        if symbol.trim().is_empty() {
            return Err(GraphError::Empty {
                field: "scip symbol",
            });
        }
        if symbol.starts_with("local ") {
            return Err(GraphError::LocalScipSymbol { symbol });
        }
        let document = document.into();
        if document.trim().is_empty() {
            return Err(GraphError::Empty {
                field: "scip document",
            });
        }
        Ok(Self {
            symbol,
            document,
            range,
        })
    }

    /// The SCIP symbol string.
    #[must_use]
    pub fn symbol(&self) -> &str {
        &self.symbol
    }

    /// The project-relative path of the document it occurs in.
    #[must_use]
    pub fn document(&self) -> &str {
        &self.document
    }

    /// Where in the document.
    #[must_use]
    pub const fn range(&self) -> Range {
        self.range
    }
}

/// A symbol as an extractor produces it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct SymbolDraft {
    pub(crate) project: ProjectKey,
    pub(crate) key: String,
    pub(crate) scip_id: Option<String>,
    pub(crate) human_key: String,
    pub(crate) kind: SymbolKind,
    pub(crate) signature: Option<String>,
    pub(crate) file: String,
    pub(crate) range: Range,
    pub(crate) container: Option<SymbolRef>,
    pub(crate) visibility: Visibility,
}

impl SymbolDraft {
    /// A definition at `file` and `range`.
    ///
    /// # Errors
    ///
    /// [`GraphError::Empty`] when the symbol key, the human key or the file
    /// path is empty or whitespace.
    pub fn new(
        project: &ProjectKey,
        key: impl Into<String>,
        human_key: impl Into<String>,
        kind: SymbolKind,
        file: impl Into<String>,
        range: Range,
    ) -> Result<Self, GraphError> {
        let key = key.into();
        let human_key = human_key.into();
        let file = file.into();
        for (field, value) in [
            ("symbol key", key.as_str()),
            ("human key", human_key.as_str()),
            ("file path", file.as_str()),
        ] {
            if value.trim().is_empty() {
                return Err(GraphError::Empty { field });
            }
        }
        Ok(Self {
            project: project.clone(),
            key,
            scip_id: None,
            human_key,
            kind,
            signature: None,
            file,
            range,
            container: None,
            visibility: Visibility::Unknown,
        })
    }

    /// Mark the definition as one the precise tier saw.
    ///
    /// Infallible on purpose: the occurrence already validated its symbol, so
    /// there is nothing left to refuse. It takes the occurrence rather than a
    /// string so that "the precise tier said so" is a fact about the call, not
    /// a claim in a comment.
    #[must_use]
    pub fn precise(mut self, occurrence: &ScipOccurrence) -> Self {
        self.scip_id = Some(occurrence.symbol().to_owned());
        self
    }

    /// The declaration text, as written.
    #[must_use]
    pub fn signed(mut self, signature: impl Into<String>) -> Self {
        self.signature = Some(signature.into());
        self
    }

    /// The symbol that lexically contains this one.
    #[must_use]
    pub fn in_container(mut self, container: SymbolRef) -> Self {
        self.container = Some(container);
        self
    }

    /// How widely the symbol can be named.
    #[must_use]
    pub const fn with_visibility(mut self, visibility: Visibility) -> Self {
        self.visibility = visibility;
        self
    }

    /// The identity of this symbol.
    ///
    /// # Errors
    ///
    /// [`GraphError::Empty`] when the draft's key is empty or whitespace;
    /// [`SymbolDraft::new`] already refuses that, so a draft built by the
    /// constructor always yields `Ok`.
    pub fn symbol_ref(&self) -> Result<SymbolRef, GraphError> {
        SymbolRef::new(&self.project, self.key.clone())
    }
}

/// What produced an edge, and therefore what it may claim.
///
/// The precise arm is the only one that yields [`Confidence::Exact`].
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum EdgeSource {
    /// A precise indexer saw this occurrence.
    Precise(ScipOccurrence),
    /// The approximate tier or the resolver produced this.
    Approximate {
        /// Which tier.
        provenance: Provenance,
        /// What it may claim.
        confidence: ApproximateConfidence,
    },
}

impl EdgeSource {
    /// A precise edge. The only road to `exact`.
    #[must_use]
    pub fn precise(occurrence: &ScipOccurrence) -> Self {
        Self::Precise(occurrence.clone())
    }

    /// A reference whose target resolution found exactly one candidate.
    #[must_use]
    pub const fn resolved(provenance: Provenance) -> Self {
        Self::Approximate {
            provenance,
            confidence: ApproximateConfidence::Resolved,
        }
    }

    /// A reference that matched by name and nothing confirmed it.
    #[must_use]
    pub const fn heuristic(provenance: Provenance) -> Self {
        Self::Approximate {
            provenance,
            confidence: ApproximateConfidence::Heuristic,
        }
    }

    /// A reference with no target in the graph.
    #[must_use]
    pub const fn unresolved(provenance: Provenance) -> Self {
        Self::Approximate {
            provenance,
            confidence: ApproximateConfidence::Unresolved,
        }
    }
}

/// Where an edge was observed: the file it was written in, and the line.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct Site {
    /// The project-relative path of the file.
    pub file: String,
    /// The zero-based line.
    pub line: u32,
}

/// An assertion about two symbols.
///
/// The fields are private and there is one constructor, so an `exact` edge
/// cannot be built from a struct literal with a hand-written confidence.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Edge {
    src: SymbolRef,
    dst: SymbolRef,
    kind: EdgeKind,
    source: EdgeSource,
    site: Option<Site>,
}

impl Edge {
    /// An edge from `src` to `dst`.
    #[must_use]
    pub const fn new(src: SymbolRef, dst: SymbolRef, kind: EdgeKind, source: EdgeSource) -> Self {
        Self {
            src,
            dst,
            kind,
            source,
            site: None,
        }
    }

    /// Record where the edge was observed.
    #[must_use]
    pub fn at(mut self, file: impl Into<String>, line: u32) -> Self {
        self.site = Some(Site {
            file: file.into(),
            line,
        });
        self
    }

    /// The source symbol.
    #[must_use]
    pub const fn src(&self) -> &SymbolRef {
        &self.src
    }

    /// The destination symbol.
    #[must_use]
    pub const fn dst(&self) -> &SymbolRef {
        &self.dst
    }

    /// What the edge asserts.
    #[must_use]
    pub const fn kind(&self) -> EdgeKind {
        self.kind
    }

    /// How much it can be trusted, derived from what produced it.
    #[must_use]
    pub const fn confidence(&self) -> Confidence {
        match &self.source {
            EdgeSource::Precise(_) => Confidence::Exact,
            EdgeSource::Approximate { confidence, .. } => confidence.confidence(),
        }
    }

    /// Which tier produced it.
    #[must_use]
    pub const fn provenance(&self) -> Provenance {
        match &self.source {
            EdgeSource::Precise(_) => Provenance::Scip,
            EdgeSource::Approximate { provenance, .. } => *provenance,
        }
    }

    /// Where it was observed, when the producer knew.
    #[must_use]
    pub const fn site(&self) -> Option<&Site> {
        self.site.as_ref()
    }
}

/// A mention of a symbol at a site, whether or not an edge was drawn from it.
///
/// Occurrences are what makes a reference list complete: an unresolved
/// reference has a site but no target, so it cannot be an edge and must not be
/// dropped.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct OccurrenceDraft {
    pub(crate) project: ProjectKey,
    pub(crate) file: String,
    pub(crate) symbol: SymbolRef,
    pub(crate) role: OccurrenceRole,
    pub(crate) range: Range,
    pub(crate) source: Provenance,
}

impl OccurrenceDraft {
    /// A mention of `symbol` in `file` at `range`.
    ///
    /// # Errors
    ///
    /// [`GraphError::Empty`] when `file` is empty or whitespace.
    pub fn new(
        project: &ProjectKey,
        file: impl Into<String>,
        symbol: SymbolRef,
        role: OccurrenceRole,
        range: Range,
        source: Provenance,
    ) -> Result<Self, GraphError> {
        let file = file.into();
        if file.trim().is_empty() {
            return Err(GraphError::Empty { field: "file path" });
        }
        Ok(Self {
            project: project.clone(),
            file,
            symbol,
            role,
            range,
            source,
        })
    }
}

/// A project as the registry declares it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ProjectSpec {
    pub(crate) key: ProjectKey,
    pub(crate) name: String,
    pub(crate) root: String,
}

impl ProjectSpec {
    /// A project with a key, a display name and a workspace-relative root.
    ///
    /// # Errors
    ///
    /// [`GraphError::Empty`] when the name or the root is empty or whitespace.
    pub fn new(
        key: ProjectKey,
        name: impl Into<String>,
        root: impl Into<String>,
    ) -> Result<Self, GraphError> {
        let name = name.into();
        let root = root.into();
        for (field, value) in [
            ("project name", name.as_str()),
            ("project root", root.as_str()),
        ] {
            if value.trim().is_empty() {
                return Err(GraphError::Empty { field });
            }
        }
        Ok(Self { key, name, root })
    }
}

/// A file as discovery found it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct FileSpec {
    pub(crate) project: ProjectKey,
    pub(crate) path: String,
    pub(crate) language: String,
    pub(crate) hash: String,
    pub(crate) size: i64,
}

impl FileSpec {
    /// A file, identified by its project-relative path.
    ///
    /// `hash` is the content hash the indexer computed; the graph stores it and
    /// never computes it, because hashing is discovery's job (K3.3).
    ///
    /// # Errors
    ///
    /// [`GraphError::Empty`] when the path, the language or the hash is empty
    /// or whitespace.
    pub fn new(
        project: &ProjectKey,
        path: impl Into<String>,
        language: impl Into<String>,
        hash: impl Into<String>,
    ) -> Result<Self, GraphError> {
        let path = path.into();
        let language = language.into();
        let hash = hash.into();
        for (field, value) in [
            ("file path", path.as_str()),
            ("file language", language.as_str()),
            ("file hash", hash.as_str()),
        ] {
            if value.trim().is_empty() {
                return Err(GraphError::Empty { field });
            }
        }
        Ok(Self {
            project: project.clone(),
            path,
            language,
            hash,
            size: 0,
        })
    }

    /// Record the file's size in bytes.
    ///
    /// # Errors
    ///
    /// [`GraphError::Number`] when `size` does not fit the signed 64-bit
    /// column.
    pub fn sized(mut self, size: u64) -> Result<Self, GraphError> {
        self.size = i64::try_from(size).map_err(|_| GraphError::Number { field: "size" })?;
        Ok(self)
    }
}

/// A note in the vault.
///
/// Notes are workspace-scoped rather than project-scoped: there is one vault
/// per workspace (SPEC section 3), and a note that describes two projects must
/// not be stored twice.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct NoteSpec {
    pub(crate) path: String,
    pub(crate) title: String,
    pub(crate) body: String,
    pub(crate) hash: String,
}

impl NoteSpec {
    /// A note at a vault-relative path.
    ///
    /// # Errors
    ///
    /// [`GraphError::Empty`] when the path, the title or the hash is empty or
    /// whitespace.
    pub fn new(
        path: impl Into<String>,
        title: impl Into<String>,
        body: impl Into<String>,
        hash: impl Into<String>,
    ) -> Result<Self, GraphError> {
        let path = path.into();
        let title = title.into();
        let hash = hash.into();
        for (field, value) in [
            ("note path", path.as_str()),
            ("note title", title.as_str()),
            ("note hash", hash.as_str()),
        ] {
            if value.trim().is_empty() {
                return Err(GraphError::Empty { field });
            }
        }
        Ok(Self {
            path,
            title,
            body: body.into(),
            hash,
        })
    }
}

/// A link from a note to something else.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct NoteLink {
    pub(crate) note: String,
    pub(crate) kind: NoteLinkKind,
    pub(crate) target: String,
    pub(crate) symbol: Option<SymbolRef>,
}

impl NoteLink {
    /// A link from `note` to `target`, resolved to a symbol when it has one.
    ///
    /// # Errors
    ///
    /// [`GraphError::Empty`] when the note path or the link target is empty or
    /// whitespace.
    pub fn new(
        note: impl Into<String>,
        kind: NoteLinkKind,
        target: impl Into<String>,
        symbol: Option<SymbolRef>,
    ) -> Result<Self, GraphError> {
        let note = note.into();
        let target = target.into();
        for (field, value) in [
            ("note path", note.as_str()),
            ("link target", target.as_str()),
        ] {
            if value.trim().is_empty() {
                return Err(GraphError::Empty { field });
            }
        }
        Ok(Self {
            note,
            kind,
            target,
            symbol,
        })
    }
}

/// A label in the registry.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct LabelSpec {
    pub(crate) name: String,
    pub(crate) description: Option<String>,
}

impl LabelSpec {
    /// A label with an optional description.
    ///
    /// # Errors
    ///
    /// [`GraphError::Empty`] when the name is empty or whitespace.
    pub fn new(name: impl Into<String>, description: Option<String>) -> Result<Self, GraphError> {
        let name = name.into();
        if name.trim().is_empty() {
            return Err(GraphError::Empty {
                field: "label name",
            });
        }
        Ok(Self { name, description })
    }

    /// The label's name, `key/value`.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// What the label means, when the registry said.
    #[must_use]
    pub fn description(&self) -> Option<&str> {
        self.description.as_deref()
    }
}

/// A node a label can be attached to.
///
/// The table stores `(node_kind, node_id)` because SQLite has no union type;
/// this enum is the union, and it is what the writer resolves an id from, so a
/// label cannot be attached to a node kind that does not exist.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum NodeRef {
    /// A symbol.
    Symbol(SymbolRef),
    /// A file.
    File {
        /// The project the file belongs to.
        project: ProjectKey,
        /// The project-relative path.
        path: String,
    },
    /// A note.
    Note {
        /// The vault-relative path.
        path: String,
    },
}

/// A label attached to a node.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct NodeLabelSpec {
    pub(crate) node: NodeRef,
    pub(crate) label: String,
    pub(crate) origin: LabelOrigin,
}

impl NodeLabelSpec {
    /// Attach `label` to `node`.
    pub fn new(node: NodeRef, label: impl Into<String>, origin: LabelOrigin) -> Self {
        Self {
            node,
            label: label.into(),
            origin,
        }
    }

    /// The node the label is attached to.
    #[must_use]
    pub const fn node(&self) -> &NodeRef {
        &self.node
    }

    /// The label's name, `key/value`.
    #[must_use]
    pub fn label(&self) -> &str {
        &self.label
    }

    /// Which rung of the determinism boundary chose it.
    #[must_use]
    pub const fn origin(&self) -> LabelOrigin {
        self.origin
    }
}

/// A note's claim that it describes a piece of the code.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ClaimSpec {
    pub(crate) note: String,
    pub(crate) kind: ClaimKind,
    pub(crate) target: String,
    pub(crate) symbol: Option<SymbolRef>,
    pub(crate) anchor: String,
}

impl ClaimSpec {
    /// A claim in `note`, identified by `anchor`.
    ///
    /// # Errors
    ///
    /// [`GraphError::Empty`] when the note path, the claim target or the
    /// anchor is empty or whitespace.
    pub fn new(
        note: impl Into<String>,
        kind: ClaimKind,
        target: impl Into<String>,
        anchor: impl Into<String>,
    ) -> Result<Self, GraphError> {
        let note = note.into();
        let target = target.into();
        let anchor = anchor.into();
        for (field, value) in [
            ("note path", note.as_str()),
            ("claim target", target.as_str()),
            ("claim anchor", anchor.as_str()),
        ] {
            if value.trim().is_empty() {
                return Err(GraphError::Empty { field });
            }
        }
        Ok(Self {
            note,
            kind,
            target,
            symbol: None,
            anchor,
        })
    }

    /// The symbol the claim resolved to, when it resolved.
    #[must_use]
    pub fn about(mut self, symbol: SymbolRef) -> Self {
        self.symbol = Some(symbol);
        self
    }
}

/// The compiled status of a claim, as the coverage compiler emits it.
///
/// A status is derived from the tree and the lockfile, so it carries no clock:
/// the graph stores no timestamp anywhere, which is what lets a rebuild and an
/// incremental build produce the same rows.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ClaimState {
    pub(crate) note: String,
    pub(crate) anchor: String,
    pub(crate) status: CoverageStatus,
    pub(crate) computed_hash: Option<String>,
    pub(crate) locked_hash: Option<String>,
}

impl ClaimState {
    /// The status of the claim at `note` and `anchor`.
    ///
    /// # Errors
    ///
    /// [`GraphError::Empty`] when the note path or the anchor is empty or
    /// whitespace.
    pub fn new(
        note: impl Into<String>,
        anchor: impl Into<String>,
        status: CoverageStatus,
    ) -> Result<Self, GraphError> {
        let note = note.into();
        let anchor = anchor.into();
        for (field, value) in [
            ("note path", note.as_str()),
            ("claim anchor", anchor.as_str()),
        ] {
            if value.trim().is_empty() {
                return Err(GraphError::Empty { field });
            }
        }
        Ok(Self {
            note,
            anchor,
            status,
            computed_hash: None,
            locked_hash: None,
        })
    }

    /// The hash the compiler computed over what the claim names.
    #[must_use]
    pub fn computed(mut self, hash: impl Into<String>) -> Self {
        self.computed_hash = Some(hash.into());
        self
    }

    /// The hash the git-tracked lockfile holds.
    #[must_use]
    pub fn locked(mut self, hash: impl Into<String>) -> Self {
        self.locked_hash = Some(hash.into());
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slug_is_lowercase_and_bounded() -> Result<(), GraphError> {
        assert_eq!(ProjectKey::parse("core")?.as_str(), "core");
        assert_eq!(
            ProjectKey::parse("replen-graph_2")?.as_str(),
            "replen-graph_2"
        );
        for refused in ["", "Core", "2core", "-core", "a b", "a/b", "caf\u{e9}"] {
            assert!(
                ProjectKey::parse(refused).is_err(),
                "`{refused}` should be refused"
            );
        }
        let long = "a".repeat(MAX_SLUG + 1);
        assert!(ProjectKey::parse(&long).is_err());
        assert!(ProjectKey::parse(&"a".repeat(MAX_SLUG)).is_ok());
        Ok(())
    }

    #[test]
    fn every_vocabulary_round_trips_through_its_tag() -> Result<(), GraphError> {
        macro_rules! round_trip {
            ($($name:ident),+) => {$(
                for value in $name::ALL {
                    assert_eq!($name::parse(value.tag())?, *value);
                }
                assert!($name::parse("nonsense").is_err());
            )+};
        }
        round_trip!(
            SymbolKind,
            Visibility,
            EdgeKind,
            Confidence,
            Provenance,
            OccurrenceRole,
            NoteLinkKind,
            ClaimKind,
            CoverageStatus,
            LabelOrigin
        );
        Ok(())
    }

    #[test]
    fn a_local_scip_symbol_is_not_evidence() {
        let range = Range::point(1, 0);
        let error = ScipOccurrence::new("local 12", "src/a.rs", range);
        assert!(
            matches!(error, Err(GraphError::LocalScipSymbol { .. })),
            "unexpected: {error:?}"
        );
        assert!(ScipOccurrence::new("scip-rust cargo . . f().", "src/a.rs", range).is_ok());
        assert!(ScipOccurrence::new("", "src/a.rs", range).is_err());
        assert!(ScipOccurrence::new("scip-rust x", "", range).is_err());
    }

    #[test]
    fn a_range_cannot_end_before_it_starts() {
        assert!(Range::new(3, 4, 3, 3).is_err());
        assert!(Range::new(3, 4, 3, 4).is_ok());
        assert!(Range::new(3, 4, 4, 0).is_ok());
    }

    #[test]
    fn a_precise_source_is_the_only_road_to_exact() -> Result<(), GraphError> {
        let project = ProjectKey::parse("core")?;
        let src = SymbolRef::new(&project, "a.rs#caller")?;
        let dst = SymbolRef::new(&project, "b.rs#callee")?;
        let occurrence =
            ScipOccurrence::new("scip-rust cargo . . b().", "b.rs", Range::point(1, 0))?;

        let exact = Edge::new(
            src.clone(),
            dst.clone(),
            EdgeKind::Calls,
            EdgeSource::precise(&occurrence),
        );
        assert_eq!(exact.confidence(), Confidence::Exact);
        assert_eq!(exact.provenance(), Provenance::Scip);

        // The approximate arms can spell three confidences, and `exact` is not
        // one of them: `ApproximateConfidence` has no such variant.
        for (source, expected) in [
            (
                EdgeSource::resolved(Provenance::Resolver),
                Confidence::Resolved,
            ),
            (
                EdgeSource::heuristic(Provenance::TreeSitter),
                Confidence::Heuristic,
            ),
            (
                EdgeSource::unresolved(Provenance::TreeSitter),
                Confidence::Unresolved,
            ),
        ] {
            let edge = Edge::new(src.clone(), dst.clone(), EdgeKind::Calls, source);
            assert_eq!(edge.confidence(), expected);
            assert_ne!(edge.confidence(), Confidence::Exact);
        }
        Ok(())
    }

    #[test]
    fn two_overloads_are_two_keys_and_one_readable_name() {
        // The key is the path and the qualified name, verbatim, so an overload
        // is two identities exactly when its qualified name differs - which is
        // why the disambiguator has to be in that name and not in this
        // function. The readable name is the same string with the parameter
        // list spelled as the source spells it, never as an arity.
        let integer = local_key("src/x.cc", "load(int)");
        let string = local_key("src/x.cc", "load(const std::string&)");
        assert_ne!(integer, string);
        assert_eq!(integer, "src/x.cc#load(int)");
        assert_eq!(string, "src/x.cc#load(const std::string&)");
        // And neither of them is the key the name alone would give, which is
        // the collapse this spelling exists to make impossible.
        let ambiguous = local_key("src/x.cc", "load");
        assert_ne!(integer, ambiguous);
        assert_ne!(string, ambiguous);
    }

    #[test]
    fn a_draft_carries_the_identity_the_edges_use() -> Result<(), GraphError> {
        let project = ProjectKey::parse("core")?;
        let draft = SymbolDraft::new(
            &project,
            local_key("src/a.rs", "open"),
            "open",
            SymbolKind::Function,
            "src/a.rs",
            Range::point(3, 4),
        )?;
        assert_eq!(draft.symbol_ref()?.key(), "src/a.rs#open");
        assert_eq!(draft.symbol_ref()?.project(), &project);
        assert!(
            SymbolDraft::new(
                &project,
                "",
                "open",
                SymbolKind::Function,
                "src/a.rs",
                Range::point(3, 4)
            )
            .is_err()
        );
        Ok(())
    }
}
