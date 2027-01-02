//! Coverage claims: three ways to say "this prose describes that code".
//!
//! A note declares what it covers in one of three places, and all three parse
//! into one [`Claim`] with one [`Selector`]:
//!
//! 1. **Note level**, in the frontmatter under an `ai:` key:
//!
//!    ```text
//!    ai:
//!      visibility: internal
//!      category: kernel
//!      covers:
//!        - symbol: kernel::Kernel::spawn
//!        - path: crates/replen-kernel/src/**
//!    ```
//!
//! 2. **Section level**, as a collapsed callout:
//!
//!    ```text
//!    > [!ai-coverage]- Covers
//!    > `kernel::Kernel::spawn`, `kernel::Kernel::wait`
//!    ```
//!
//!    A callout of the same kind is read whatever its fold marker (`-`, `+` or
//!    none), because folding is presentation; the writer always emits the
//!    collapsed `-` form.
//!
//! 3. **Snippet level**, as an invisible marker that applies to the next
//!    fenced code block and to no other:
//!
//!    ```text
//!    <!-- ai:source symbol=kernel::Kernel::spawn -->
//!    ```
//!
//! The HTML comment form `<!-- ai:coverage ... -->` is also accepted for a
//! section. [`normalize_section_comments`] rewrites it to the canonical
//! callout, and [`render_callout`] is the writer that emits that callout.
//!
//! # One grammar, three delimiters
//!
//! The three forms differ in how a selector is *delimited*, never in which
//! selectors are legal. Every selector is parsed by [`Selector::parse`] or
//! [`Selector::parse_kinded`], so `bogus: x` is the same
//! [`SelectorDefect::UnknownKind`] in frontmatter, in a callout and in a
//! comment. A form that accepted a selector the others refused would make the
//! grammar a matter of which file a reader happened to open, and the coverage
//! model would then have three inputs that can drift apart.
//!
//! The delimiters are:
//!
//! | Form | Spelling | Kind required? |
//! |---|---|---|
//! | frontmatter `covers:` item | `- kind: value`, the value a YAML scalar | yes |
//! | callout body | a code span holding `value` or `kind: value` | no; a bare token is a symbol |
//! | HTML comment | `kind=value`, comma separated | yes |
//!
//! A kind is the first `:`-delimited word when that word starts with a letter
//! and continues with letters, digits, `-` or `_`, and the next character is
//! not another `:`. That is what keeps `kernel::Kernel::spawn` a symbol and
//! makes `bogus: x` a refused kind.
//!
//! A symbol whose own target begins with a kind word and a colon is legal, and
//! the reader would take the bare spelling for that kind: `path:foo` is a
//! symbol target, but a callout body holding `path:foo` parses as
//! `Path("foo")`, and `a:b` is refused as `UnknownKind("a")`. The writer
//! therefore spells such a symbol explicitly, `symbol: path:foo`, which is the
//! one spelling that forces the symbol arm. [`Selector::render`] owns that
//! decision, so a note the tool writes parses back to the claim it wrote.
//!
//! The frontmatter form reads its value the way the vault's frontmatter reader
//! reads any scalar: a ` # comment` outside quotes is stripped and a quoted
//! value loses its quotes. A selector is not read raw, so `- path: crates/** #
//! why` names `crates/**`, `- symbol: "a::b"` names `a::b`, and a YAML comment
//! never becomes part of a target.
//!
//! The callout form's code span grows to hold what it carries. [`render_callout`]
//! delimits a selector with one more backtick than that selector's longest run
//! of backticks, and pads the content with one space on each side when it
//! begins or ends with a backtick, which is `CommonMark`'s rule for a code span
//! that contains one. A `query` may therefore carry a backtick and still
//! round-trip through the writer. A writer whose output its own reader refuses
//! is a note that parsed before normalization and stopped parsing after it, and
//! the whole point of a canonical form is that it reads back.
//!
//! # A path that names nothing is still a claim
//!
//! `path: crates/nowhere/src/**` parses. Whether anything answers it is a
//! question about the repository, not about this note, and parsing is pure: it
//! opens no file and reads no directory. A path claim that resolves to nothing
//! is reported by the resolver ([`crate::replen_vault::SymbolMap`] already names a claim
//! that does not resolve `DanglingClaim`), not refused here. What this module
//! does refuse is a path that cannot be a repository path at all: absolute,
//! backslashed, empty, or carrying a `.` or `..` component.
//!
//! A `file` selector is one file, so a glob in it is refused with
//! [`SelectorDefect::NotAFile`]: the author wanted `path:`, and accepting the
//! glob here would silently widen the claim.
//!
//! # No line ranges
//!
//! A claim carries no line range and no column. A range written into prose is
//! falsified by the first edit above it, and the edit that falsifies it is the
//! one the claim was meant to survive. The line a claim records is the line the
//! *claim* is written on, re-derived from the note every time it is parsed, and
//! a selector kind named `line` is refused like any other unknown kind.
//!
//! # The frontmatter is the vault's
//!
//! The `ai:` block is not read by a second frontmatter parser. [`Document`]
//! reads the note, [`Frontmatter`] keeps the raw continuation lines with their
//! line numbers, and this module reads those lines as the small nested mapping
//! the format defines. The value shapes [`Value`] does not model - a nested
//! map, a block list - are exactly the ones it keeps verbatim for this caller.
//!
//! The frontmatter has a second reader of claims: [`crate::replen_vault::Claim`] reads
//! the top-level `claims:` list as the vault's own vocabulary of note targets,
//! while this module's [`Claim`] is the coverage vocabulary written under
//! `ai:`. The two vocabularies are not reconciled here; V4.7 reconciles them.
//!
//! # Boundaries, stated because they are not enforced by accident
//!
//! - A marker is read from a top-level prose paragraph only. A marker inside a
//!   fenced code block is code, and a marker inside a callout body belongs to
//!   that callout's prose.
//! - A marker is a line, and it is alone on that line. Prose before it is
//!   refused like prose after it ([`ClaimErrorKind::NotAlone`]): a marker with
//!   a word in front is a claim the author meant and the reader would drop in
//!   silence, and silence is the one failure this format does not allow.
//!   Leading indentation and trailing whitespace are layout, not prose: the
//!   marker is matched on the trimmed line, so an invisible space after `-->`
//!   cannot turn a marker into prose. A mention inside a code span is prose
//!   about the syntax, because the span is what says so.
//! - A comment payload is single-line and comma separated, so a `query` value
//!   cannot contain a comma there; the callout form can carry one. The callout
//!   form refuses a trailing comma for the same reason the comment form does:
//!   a separator with nothing after it promised a selector.
//!
//! # The fixtures are `.txt`
//!
//! The fixtures under `fixtures/vault/claims/` end in `.md.txt` because every
//! `.md` file under `fixtures/vault` is a note to [`crate::replen_vault::Vault`], and
//! `replen-vault`'s tests pin that vault's note set. A claim fixture is a note
//! *source* for this parser, not a vault note, and the bytes are Markdown
//! either way.
//!
//! # Example
//!
//! ```
//! use replen_base::replen_coverage::claims::AiDeclarations;
//! use replen_base::replen_vault::NotePath;
//!
//! let note = NotePath::parse("public/spawn.md")?;
//! let source = "# Spawn\n\n> [!ai-coverage]- Covers\n> `kernel::Kernel::spawn`\n";
//! let declarations = AiDeclarations::parse(&note, source)?;
//! let claims = declarations.claims();
//! assert_eq!(claims.len(), 1);
//! assert_eq!(claims[0].selector().target(), "kernel::Kernel::spawn");
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

use std::fmt;

use crate::replen_vault::parse::{Block, Callout, Document, Frontmatter, Line, line as lines};
use crate::replen_vault::{NoteDefect, NotePath, Value};

/// The callout kind that carries a section claim.
pub const CALLOUT_KIND: &str = "ai-coverage";

/// The frontmatter key that holds the note-level declarations.
pub const AI_KEY: &str = "ai";

/// The HTML comment role that declares a section claim.
pub const SECTION_ROLE: &str = "coverage";

/// The HTML comment role that declares a snippet claim.
pub const SNIPPET_ROLE: &str = "source";

/// What a claim names, as the note wrote it.
///
/// The kind is the selector's `kind: value` word, and the target is the value
/// without it. A target is never interpreted here: resolving a glob or a symbol
/// against the tree is the resolver's work.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Selector {
    /// A symbol by human key or SCIP identity.
    Symbol(String),
    /// One file, optionally narrowed by an AST selector.
    File {
        /// The repository-relative file.
        path: String,
        /// The AST selector, when the claim narrows to a node in the file.
        ast: Option<String>,
    },
    /// A repository-relative path glob.
    Path(String),
    /// A free query, resolved by retrieval rather than by the symbol map.
    Query(String),
}

impl Selector {
    /// The kind word, as the canonical spelling uses it.
    #[must_use]
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::Symbol(_) => "symbol",
            Self::File { .. } => "file",
            Self::Path(_) => "path",
            Self::Query(_) => "query",
        }
    }

    /// What the claim names: the symbol, the file, the glob, or the query.
    #[must_use]
    pub fn target(&self) -> &str {
        match self {
            Self::Symbol(target) | Self::Path(target) | Self::Query(target) => target,
            Self::File { path, .. } => path,
        }
    }

    /// The AST selector of a file claim, when it has one.
    #[must_use]
    pub fn ast(&self) -> Option<&str> {
        match self {
            Self::File { ast, .. } => ast.as_deref(),
            Self::Symbol(_) | Self::Path(_) | Self::Query(_) => None,
        }
    }

    /// The selector's canonical spelling, without the delimiters a form adds.
    ///
    /// A symbol keeps the bare spelling when [`Selector::parse`] reads it back
    /// as a symbol, which is the section form's common case. A target that
    /// begins with a kind word and a colon (`path:foo`, `a:b`) would be read as
    /// that kind or refused as one, so it is spelled `symbol: path:foo`: the
    /// explicit kind is what forces the symbol arm. The other kinds always keep
    /// their kind word.
    #[must_use]
    pub fn render(&self) -> String {
        match self {
            Self::Symbol(target) if split_kind(target).is_some() => {
                format!("symbol: {target}")
            }
            Self::Symbol(target) => target.clone(),
            Self::File { path, ast: None } => format!("file: {path}"),
            Self::File {
                path,
                ast: Some(ast),
            } => format!("file: {path}::{ast}"),
            Self::Path(target) => format!("path: {target}"),
            Self::Query(target) => format!("query: {target}"),
        }
    }

    /// Parse a selector where a bare token means a symbol.
    ///
    /// This is the callout body's grammar. The kind may still be written
    /// explicitly (`path: crates/**`), and a token whose first word looks like
    /// a kind but is not one is refused rather than taken as a symbol. A symbol
    /// whose target looks kinded is written `symbol: <target>`, which the
    /// writer does ([`Selector::render`]) so the bare spelling cannot be read
    /// as a different claim.
    ///
    /// # Errors
    ///
    /// Returns the [`SelectorDefect`] the shared grammar produced.
    pub fn parse(text: &str) -> Result<Self, SelectorDefect> {
        let text = text.trim();
        match split_kind(text) {
            Some((kind, value)) => Self::of_kind(kind, value),
            None => symbol(text),
        }
    }

    /// Parse a selector that must name its kind.
    ///
    /// This is the frontmatter item's grammar and the comment's grammar. The
    /// kind is required, so a bare token is [`SelectorDefect::MissingKind`]
    /// rather than a silent symbol: in these two forms the shape is a mapping,
    /// and a mapping without a key is not a mapping. A caller passes the
    /// *value* after its form's delimiters are removed: the frontmatter item
    /// hands over a YAML scalar, so its quotes and its trailing comment are
    /// gone before the grammar sees the text.
    ///
    /// # Errors
    ///
    /// Returns the [`SelectorDefect`] the shared grammar produced.
    pub fn parse_kinded(text: &str) -> Result<Self, SelectorDefect> {
        let text = text.trim();
        match split_kind(text) {
            Some((kind, value)) => Self::of_kind(kind, value),
            None => Err(SelectorDefect::MissingKind),
        }
    }

    /// Dispatch a parsed kind and its value to that selector's grammar.
    fn of_kind(kind: &str, value: &str) -> Result<Self, SelectorDefect> {
        let value = value.trim();
        match kind {
            "symbol" => symbol(value),
            "file" => file(value),
            "path" => path(value),
            "query" => {
                if value.is_empty() {
                    Err(SelectorDefect::MissingValue(String::from("query")))
                } else {
                    Ok(Self::Query(value.to_owned()))
                }
            }
            other => Err(SelectorDefect::UnknownKind(other.to_owned())),
        }
    }
}

/// Why a selector is not one.
///
/// Every variant is shared by all three forms, which is the point: the form
/// decides the delimiters, never the grammar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelectorDefect {
    /// The kind word is not one the format defines.
    UnknownKind(String),
    /// The text does not name a kind, and the form requires one.
    MissingKind,
    /// The kind is there and its value is not.
    MissingValue(String),
    /// The value is not a repository-relative path glob.
    NotAPath,
    /// The value is not a repository-relative file path, or its AST part is
    /// empty.
    NotAFile,
    /// The value is not a symbol: it is empty, has whitespace, a backtick, a
    /// comma, or a `:` at an edge.
    NotASymbol,
}

impl fmt::Display for SelectorDefect {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownKind(kind) => write!(
                formatter,
                "unknown selector kind `{kind}`; expected `symbol`, `file`, `path` or `query`"
            ),
            Self::MissingKind => formatter.write_str("expected `kind: value`"),
            Self::MissingValue(kind) => write!(formatter, "expected a value after `{kind}:`"),
            Self::NotAPath => formatter.write_str(
                "expected a repository-relative path glob with no `.` or `..` component",
            ),
            Self::NotAFile => formatter.write_str(
                "expected a repository-relative file path without a glob, \
                 optionally followed by `::<ast>`",
            ),
            Self::NotASymbol => {
                formatter.write_str("expected a symbol with no whitespace, comma or backtick")
            }
        }
    }
}

impl std::error::Error for SelectorDefect {}

/// One claim a note makes about code.
///
/// A claim records where it was written and what it names, and the three forms
/// produce the same shape. [`Origin`] is provenance for the writer and for a
/// diagnostic; a consumer grouping claims by selector does not need it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Claim {
    note: NotePath,
    line: usize,
    selector: Selector,
    origin: Origin,
}

impl Claim {
    /// The note that declares the claim.
    #[must_use]
    pub const fn note(&self) -> &NotePath {
        &self.note
    }

    /// The line the claim is written on, 1-based, counted from the note's first
    /// line.
    #[must_use]
    pub const fn line(&self) -> usize {
        self.line
    }

    /// What the claim names.
    #[must_use]
    pub const fn selector(&self) -> &Selector {
        &self.selector
    }

    /// Where the note declared it.
    #[must_use]
    pub const fn origin(&self) -> Origin {
        self.origin
    }
}

/// Where a claim was declared.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Origin {
    /// The note's `ai:` frontmatter.
    Frontmatter,
    /// A section callout.
    Callout,
    /// A section HTML comment, as written before normalization.
    Comment,
    /// An `ai:source` marker, bound to the fence that opens on `fence`.
    Snippet {
        /// The 1-based line of the fence's opening marker.
        fence: usize,
    },
}

/// Why a note's claims could not be read.
///
/// The shape follows the vault's refusals: the note, the line, and what was
/// expected there. A claim that is attached to a selector names it too, because
/// "invalid selector" sends the reader to re-read the note.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimError {
    note: NotePath,
    line: usize,
    selector: Option<String>,
    kind: ClaimErrorKind,
}

impl ClaimError {
    /// Build an error about one place in a note.
    fn at(note: &NotePath, line: usize, selector: Option<String>, kind: ClaimErrorKind) -> Self {
        Self {
            note: note.clone(),
            line,
            selector,
            kind,
        }
    }

    /// The vault's own refusal, carried so a note that does not parse as a note
    /// fails this read with the defect that produced it.
    fn of_note(note: &NotePath, defect: &NoteDefect) -> Self {
        Self::at(
            note,
            defect.line(),
            None,
            ClaimErrorKind::Note(defect.clone()),
        )
    }

    /// The note the claim is in.
    #[must_use]
    pub const fn note(&self) -> &NotePath {
        &self.note
    }

    /// The line the error is on, 1-based.
    #[must_use]
    pub const fn line(&self) -> usize {
        self.line
    }

    /// The selector text that was refused, when the error is about one.
    #[must_use]
    pub fn selector(&self) -> Option<&str> {
        self.selector.as_deref()
    }

    /// What is wrong.
    #[must_use]
    pub const fn kind(&self) -> &ClaimErrorKind {
        &self.kind
    }
}

impl fmt::Display for ClaimError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let ClaimErrorKind::Note(defect) = &self.kind {
            return write!(formatter, "{}: {defect}", self.note);
        }
        write!(formatter, "{}:{}: {}", self.note, self.line, self.kind)?;
        if let Some(selector) = &self.selector {
            write!(formatter, " in `{selector}`")?;
        }
        Ok(())
    }
}

impl std::error::Error for ClaimError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match &self.kind {
            ClaimErrorKind::Note(defect) => Some(defect),
            _ => None,
        }
    }
}

/// What a claim error is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClaimErrorKind {
    /// The shared selector grammar refused the text.
    Selector(SelectorDefect),
    /// A callout body line is not a backticked selector.
    NotBackticked,
    /// An item is not a `kind: value` pair (`kind=value` in a comment).
    NotAPair,
    /// An `ai:` marker is not one closed comment alone on its line.
    NotAlone,
    /// The `ai:` value is not a mapping, or `covers:` is not a block list.
    NotAMapping,
    /// A form that requires a selector has none.
    MissingSelector,
    /// The `ai:` block has a key this format does not define.
    UnknownAiKey(String),
    /// The `ai:` block declares a key twice.
    DuplicateKey(String),
    /// A `- ` item appears before any `covers:` key.
    StrayItem,
    /// An `ai:source` marker has no fence after it to bind to.
    NoFence,
    /// The marker role is not one the format defines.
    UnknownRole(String),
    /// The note itself does not parse; the vault's defect is the cause.
    Note(NoteDefect),
}

impl fmt::Display for ClaimErrorKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Selector(defect) => write!(formatter, "{defect}"),
            Self::NotBackticked => {
                formatter.write_str("expected a backticked selector in the callout body")
            }
            Self::NotAPair => {
                formatter.write_str("expected `kind: value` (or `kind=value` in a comment)")
            }
            Self::NotAlone => formatter
                .write_str("expected one closed `<!-- ai:... -->` marker alone on the line"),
            Self::NotAMapping => formatter
                .write_str("expected a mapping under `ai:` and a `- ` block list under `covers:`"),
            Self::MissingSelector => formatter.write_str("expected at least one selector"),
            Self::UnknownAiKey(key) => write!(
                formatter,
                "unknown key `{key}`; expected `visibility`, `category` or `covers`"
            ),
            Self::DuplicateKey(key) => write!(formatter, "`{key}` is declared twice"),
            Self::StrayItem => formatter.write_str("expected a `covers:` key before a `- ` item"),
            Self::NoFence => {
                formatter.write_str("expected a fenced code block after an `ai:source` marker")
            }
            Self::UnknownRole(role) => write!(
                formatter,
                "unknown marker role `{role}`; expected `coverage` or `source`"
            ),
            Self::Note(_) => formatter.write_str("the note does not parse"),
        }
    }
}

/// What a note declares under `ai:`, and the claims it makes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AiDeclarations {
    visibility: Option<String>,
    category: Option<String>,
    claims: Vec<Claim>,
}

/// One `- selector` item, when the block's current key owns it.
fn selector_claim(
    note: &NotePath,
    number: usize,
    text: &str,
    item: &str,
    item_owner: Option<(bool, usize)>,
    indent: usize,
) -> Result<Claim, ClaimError> {
    let owns_covers = matches!(item_owner, Some((true, base)) if indent >= base);
    if !owns_covers {
        return Err(ClaimError::at(
            note,
            number,
            Some(text.to_owned()),
            ClaimErrorKind::StrayItem,
        ));
    }
    let selector = selector_item(item).map_err(|defect| {
        ClaimError::at(
            note,
            number,
            Some(item.trim().to_owned()),
            ClaimErrorKind::Selector(defect),
        )
    })?;
    Ok(Claim {
        note: note.clone(),
        line: number,
        selector,
        origin: Origin::Frontmatter,
    })
}

impl AiDeclarations {
    /// Read every claim a note makes, in document order.
    ///
    /// Frontmatter claims come first, because the frontmatter does, then the
    /// body's claims in the order the note writes them. Nothing is sorted: a
    /// consumer that wants a canonical order sorts by [`Claim`]'s `Ord`, and a
    /// reader that wants the note's order gets it.
    ///
    /// # Errors
    ///
    /// Returns the first [`ClaimError`] in document order. One defect fails the
    /// read rather than being skipped, because a skipped claim is a note that
    /// says something the coverage model never hears.
    pub fn parse(note: &NotePath, source: &str) -> Result<Self, ClaimError> {
        let document =
            Document::parse(source).map_err(|defect| ClaimError::of_note(note, &defect))?;

        let mut declarations = Self::default();
        if let Some(frontmatter) = document.frontmatter() {
            declarations.read_ai_block(note, frontmatter)?;
        }

        let mut fences: Vec<usize> = Vec::new();
        fence_lines(document.blocks(), &mut fences);

        for block in document.blocks() {
            match block {
                Block::Callout(callout) => {
                    if callout.kind == CALLOUT_KIND {
                        declarations.claims.extend(section_claims(note, callout)?);
                    }
                }
                Block::Paragraph(paragraph) => {
                    for (offset, line) in paragraph.lines.iter().enumerate() {
                        let number = paragraph.line + offset;
                        let payload = match marker_payload(line.text()) {
                            Ok(Some(payload)) => payload,
                            Ok(None) => continue,
                            Err(()) => {
                                return Err(ClaimError::at(
                                    note,
                                    number,
                                    Some(line.text().trim().to_owned()),
                                    ClaimErrorKind::NotAlone,
                                ));
                            }
                        };
                        declarations.read_marker(note, number, payload, &fences)?;
                    }
                }
                Block::Blank(_) | Block::Heading(_) | Block::Fence(_) | Block::Rule(_) => {}
            }
        }

        Ok(declarations)
    }

    /// The `visibility` the `ai:` block declares, as written.
    ///
    /// Carried, not interpreted: the layout rule still reads the note's
    /// top-level `visibility`, and this value is for the coverage model to
    /// compare against it.
    #[must_use]
    pub fn visibility(&self) -> Option<&str> {
        self.visibility.as_deref()
    }

    /// The `category` the `ai:` block declares, as written.
    #[must_use]
    pub fn category(&self) -> Option<&str> {
        self.category.as_deref()
    }

    /// The claims, in document order.
    #[must_use]
    pub fn claims(&self) -> &[Claim] {
        &self.claims
    }

    /// Read the `ai:` block, if the note has one.
    fn read_ai_block(
        &mut self,
        note: &NotePath,
        frontmatter: &Frontmatter,
    ) -> Result<(), ClaimError> {
        let Some(entry) = frontmatter.get(AI_KEY) else {
            return Ok(());
        };
        let continuation = entry.continuation();
        if continuation.is_empty() {
            // `ai:` with nothing after it is an empty mapping: it declares no
            // claim and no fact. Any other shape on the key's own line is not
            // the mapping this format defines.
            if entry.value() == &Value::Empty {
                return Ok(());
            }
            return Err(ClaimError::at(
                note,
                entry.line(),
                Some(String::from(AI_KEY)),
                ClaimErrorKind::NotAMapping,
            ));
        }
        if entry.value() != &Value::Other {
            return Err(ClaimError::at(
                note,
                entry.line(),
                Some(String::from(AI_KEY)),
                ClaimErrorKind::NotAMapping,
            ));
        }

        let mut block_indent: Option<usize> = None;
        let mut covers_line: Option<usize> = None;
        // The key the next `- ` item belongs to, and that key's indentation. A
        // block sequence may sit at its key's own indentation in YAML, and an
        // item after any other key is a list under a scalar: not this format.
        let mut item_owner: Option<(bool, usize)> = None;
        let mut seen: Vec<String> = Vec::new();
        let mut claims: Vec<Claim> = Vec::new();

        for (offset, line) in continuation.iter().enumerate() {
            let number = entry.line() + 1 + offset;
            let raw = line.text();
            let Some(indent) = indent_of(raw) else {
                return Err(ClaimError::at(
                    note,
                    number,
                    Some(raw.trim().to_owned()),
                    ClaimErrorKind::NotAMapping,
                ));
            };
            let text = raw.trim();
            if text.is_empty() {
                continue;
            }

            if let Some(item) = text.strip_prefix("- ") {
                claims.push(selector_claim(
                    note, number, text, item, item_owner, indent,
                )?);
                continue;
            }

            let Some((key, value)) = text.split_once(':') else {
                return Err(ClaimError::at(
                    note,
                    number,
                    Some(text.to_owned()),
                    ClaimErrorKind::NotAPair,
                ));
            };
            let key = key.trim();
            if seen.iter().any(|declared| declared == key) {
                return Err(ClaimError::at(
                    note,
                    number,
                    Some(text.to_owned()),
                    ClaimErrorKind::DuplicateKey(key.to_owned()),
                ));
            }
            seen.push(key.to_owned());
            match block_indent {
                None => block_indent = Some(indent),
                Some(base) if base != indent => {
                    return Err(ClaimError::at(
                        note,
                        number,
                        Some(text.to_owned()),
                        ClaimErrorKind::NotAMapping,
                    ));
                }
                Some(_) => {}
            }
            item_owner = Some((key == "covers", indent));

            if let Some(line) = self.apply_key(note, number, text, key, value)? {
                covers_line = Some(line);
            }
        }

        if let Some(number) = covers_line
            && claims.is_empty()
        {
            return Err(ClaimError::at(
                note,
                number,
                Some(String::from("covers")),
                ClaimErrorKind::MissingSelector,
            ));
        }
        self.claims.extend(claims);
        Ok(())
    }

    /// Apply one `key: value` line of the `ai:` block.
    ///
    /// Returns the line number when the key is `covers`, which the caller
    /// checks for a missing selector after the loop.
    fn apply_key(
        &mut self,
        note: &NotePath,
        number: usize,
        text: &str,
        key: &str,
        value: &str,
    ) -> Result<Option<usize>, ClaimError> {
        match key {
            "visibility" | "category" => {
                let value = scalar(value);
                if value.is_empty() {
                    return Err(ClaimError::at(
                        note,
                        number,
                        Some(text.to_owned()),
                        ClaimErrorKind::Selector(SelectorDefect::MissingValue(key.to_owned())),
                    ));
                }
                if key == "visibility" {
                    self.visibility = Some(value);
                } else {
                    self.category = Some(value);
                }
            }
            "covers" => {
                if !value.trim().is_empty() {
                    return Err(ClaimError::at(
                        note,
                        number,
                        Some(text.to_owned()),
                        ClaimErrorKind::NotAMapping,
                    ));
                }
                return Ok(Some(number));
            }
            other => {
                return Err(ClaimError::at(
                    note,
                    number,
                    Some(text.to_owned()),
                    ClaimErrorKind::UnknownAiKey(other.to_owned()),
                ));
            }
        }
        Ok(None)
    }

    /// Read one `<!-- ai:... -->` marker.
    fn read_marker(
        &mut self,
        note: &NotePath,
        number: usize,
        payload: &str,
        fences: &[usize],
    ) -> Result<(), ClaimError> {
        let Some((role, rest)) = payload.split_once(char::is_whitespace) else {
            return Err(ClaimError::at(
                note,
                number,
                Some(payload.to_owned()),
                ClaimErrorKind::MissingSelector,
            ));
        };
        let rest = rest.trim();
        if rest.is_empty() {
            return Err(ClaimError::at(
                note,
                number,
                Some(payload.to_owned()),
                ClaimErrorKind::MissingSelector,
            ));
        }
        match role {
            SECTION_ROLE => {
                for selector in comment_selectors(note, number, rest)? {
                    self.claims.push(Claim {
                        note: note.clone(),
                        line: number,
                        selector,
                        origin: Origin::Comment,
                    });
                }
            }
            SNIPPET_ROLE => {
                let fence = fences.iter().copied().find(|fence| *fence > number);
                let Some(fence) = fence else {
                    return Err(ClaimError::at(
                        note,
                        number,
                        Some(rest.to_owned()),
                        ClaimErrorKind::NoFence,
                    ));
                };
                for selector in comment_selectors(note, number, rest)? {
                    self.claims.push(Claim {
                        note: note.clone(),
                        line: number,
                        selector,
                        origin: Origin::Snippet { fence },
                    });
                }
            }
            other => {
                return Err(ClaimError::at(
                    note,
                    number,
                    Some(other.to_owned()),
                    ClaimErrorKind::UnknownRole(other.to_owned()),
                ));
            }
        }
        Ok(())
    }
}

/// The canonical callout for a set of selectors.
///
/// One marker line and one selector line, the selector line a comma-separated
/// list of code spans. Each span is delimited by a run of backticks one longer
/// than the longest run in the selector's spelling, so writing a target that
/// carries a backtick cannot produce text this module's reader refuses.
/// `None` when there are no selectors, because a claim with nothing in it is
/// not a section claim; the parser refuses such a callout for the same reason.
#[must_use]
pub fn render_callout(selectors: &[Selector]) -> Option<String> {
    render_callout_with(selectors, "\n")
}

/// [`render_callout`] with a chosen line terminator.
fn render_callout_with(selectors: &[Selector], ending: &str) -> Option<String> {
    if selectors.is_empty() {
        return None;
    }
    let mut out = String::new();
    out.push_str("> [!");
    out.push_str(CALLOUT_KIND);
    out.push_str("]- Covers");
    out.push_str(ending);
    out.push('>');
    for (index, selector) in selectors.iter().enumerate() {
        if index == 0 {
            out.push(' ');
        } else {
            out.push_str(", ");
        }
        out.push_str(&code_span(&selector.render()));
    }
    out.push_str(ending);
    Some(out)
}

/// One selector's canonical spelling as a code span that reads back as itself.
///
/// `CommonMark` closes a code span with a run of backticks of the *same* length
/// as the opener, so the delimiter is one longer than the longest run in the
/// spelling and a backtick inside the value cannot close it early. A spelling
/// that begins or ends with a backtick is padded with one space on each side,
/// because otherwise that backtick would join the delimiter run and the span
/// would never close; the code span rule strips the two pads back off.
fn code_span(spelling: &str) -> String {
    let delimiter = "`".repeat(longest_backtick_run(spelling) + 1);
    if spelling.starts_with('`') || spelling.ends_with('`') {
        format!("{delimiter} {spelling} {delimiter}")
    } else {
        format!("{delimiter}{spelling}{delimiter}")
    }
}

/// The length of the longest unbroken run of backticks in `text`.
fn longest_backtick_run(text: &str) -> usize {
    let mut longest = 0;
    let mut current = 0;
    for character in text.chars() {
        if character == '`' {
            current += 1;
            longest = longest.max(current);
        } else {
            current = 0;
        }
    }
    longest
}

/// Rewrite every section comment in a note as the canonical callout.
///
/// This is the writer's normalization rule made a function: the comment form is
/// accepted on input, the callout is what the tool writes. Every line that is
/// not a section comment is returned byte for byte, including a snippet marker,
/// which is invisible by design and stays a comment. The note's own line
/// terminators are kept, so a CRLF note does not become a whole-file diff. A
/// section comment on the final line without a terminator gains the note's
/// dominant one, because a two-line callout needs a line break.
///
/// The `ai:` block is validated before anything is rewritten, so a note whose
/// frontmatter this module's reader refuses is not handed back in a different
/// shape. A section callout is neither rewritten nor judged here: this
/// function's business is the comment form.
///
/// # Errors
///
/// Returns the first [`ClaimError`] among the frontmatter block and the marker
/// lines, in document order: a note that does not parse, a defective `ai:`
/// block, or a marker or payload that is malformed.
pub fn normalize_section_comments(note: &NotePath, source: &str) -> Result<String, ClaimError> {
    let document = Document::parse(source).map_err(|defect| ClaimError::of_note(note, &defect))?;
    if let Some(frontmatter) = document.frontmatter() {
        AiDeclarations::default().read_ai_block(note, frontmatter)?;
    }

    let mut replacements: Vec<(usize, String)> = Vec::new();
    for block in document.blocks() {
        let Block::Paragraph(paragraph) = block else {
            continue;
        };
        for (offset, line) in paragraph.lines.iter().enumerate() {
            let number = paragraph.line + offset;
            let payload = match marker_payload(line.text()) {
                Ok(Some(payload)) => payload,
                Ok(None) => continue,
                Err(()) => {
                    return Err(ClaimError::at(
                        note,
                        number,
                        Some(line.text().trim().to_owned()),
                        ClaimErrorKind::NotAlone,
                    ));
                }
            };
            let Some((role, rest)) = payload.split_once(char::is_whitespace) else {
                return Err(ClaimError::at(
                    note,
                    number,
                    Some(payload.to_owned()),
                    ClaimErrorKind::MissingSelector,
                ));
            };
            let rest = rest.trim();
            if rest.is_empty() {
                return Err(ClaimError::at(
                    note,
                    number,
                    Some(payload.to_owned()),
                    ClaimErrorKind::MissingSelector,
                ));
            }
            match role {
                SECTION_ROLE => {
                    let selectors = comment_selectors(note, number, rest)?;
                    let ending = if line.ending().is_empty() {
                        document.ending()
                    } else {
                        line.ending()
                    };
                    let Some(callout) = render_callout_with(&selectors, ending) else {
                        return Err(ClaimError::at(
                            note,
                            number,
                            Some(rest.to_owned()),
                            ClaimErrorKind::MissingSelector,
                        ));
                    };
                    replacements.push((number, callout));
                }
                SNIPPET_ROLE => {}
                other => {
                    return Err(ClaimError::at(
                        note,
                        number,
                        Some(other.to_owned()),
                        ClaimErrorKind::UnknownRole(other.to_owned()),
                    ));
                }
            }
        }
    }

    if replacements.is_empty() {
        return Ok(source.to_owned());
    }

    let source_lines = lines::split(source);
    let mut out: Vec<Line> = Vec::with_capacity(source_lines.len() + replacements.len());
    let mut pending = replacements.iter().peekable();
    for (index, line) in source_lines.iter().enumerate() {
        let number = index + 1;
        if pending.peek().is_some_and(|(at, _)| *at == number) {
            if let Some((_, text)) = pending.next() {
                out.extend(lines::split(text));
            }
            continue;
        }
        out.push(line.clone());
    }
    Ok(lines::join(&out))
}

/// The selectors of a callout whose kind is [`CALLOUT_KIND`].
fn section_claims(note: &NotePath, callout: &Callout) -> Result<Vec<Claim>, ClaimError> {
    let mut claims = Vec::new();
    for (offset, line) in callout.body.iter().enumerate() {
        let number = callout.line + 1 + offset;
        let text = quote_of(line.text()).trim();
        if text.is_empty() {
            continue;
        }
        let Some(tokens) = backticked(text) else {
            return Err(ClaimError::at(
                note,
                number,
                Some(text.to_owned()),
                ClaimErrorKind::NotBackticked,
            ));
        };
        for token in tokens {
            let selector = Selector::parse(token).map_err(|defect| {
                ClaimError::at(
                    note,
                    number,
                    Some(token.to_owned()),
                    ClaimErrorKind::Selector(defect),
                )
            })?;
            claims.push(Claim {
                note: note.clone(),
                line: number,
                selector,
                origin: Origin::Callout,
            });
        }
    }
    if claims.is_empty() {
        return Err(ClaimError::at(
            note,
            callout.line,
            None,
            ClaimErrorKind::MissingSelector,
        ));
    }
    Ok(claims)
}

/// The selectors of a comment payload: comma-separated `kind=value` pairs.
fn comment_selectors(
    note: &NotePath,
    number: usize,
    payload: &str,
) -> Result<Vec<Selector>, ClaimError> {
    let mut selectors = Vec::new();
    for item in payload.split(',') {
        let item = item.trim();
        if item.is_empty() {
            return Err(ClaimError::at(
                note,
                number,
                Some(payload.to_owned()),
                ClaimErrorKind::NotAPair,
            ));
        }
        let Some((key, value)) = item.split_once('=') else {
            return Err(ClaimError::at(
                note,
                number,
                Some(item.to_owned()),
                ClaimErrorKind::NotAPair,
            ));
        };
        let spelled = format!("{}: {}", key.trim(), value.trim());
        let selector = Selector::parse_kinded(&spelled).map_err(|defect| {
            ClaimError::at(
                note,
                number,
                Some(item.to_owned()),
                ClaimErrorKind::Selector(defect),
            )
        })?;
        selectors.push(selector);
    }
    Ok(selectors)
}

/// The payload of a line that is exactly one `<!-- ai:... -->` marker.
///
/// `Ok(None)` is a line that is not a marker at all, including prose that
/// names the syntax inside a code span. `Err(())` is a line that carries an
/// `<!-- ai:` opener anywhere else: a marker with prose before it, a marker
/// with prose after it, or a marker that is not one closed comment. All three
/// are refusals rather than prose, because a typo there would otherwise drop a
/// claim without a word.
///
/// The line is trimmed before the closing `-->` is matched, so trailing
/// whitespace after the comment is layout rather than prose. Refusing it would
/// report an invisible space as a marker that is not alone.
fn marker_payload(text: &str) -> Result<Option<&str>, ()> {
    let trimmed = text.trim();
    if let Some(rest) = trimmed.strip_prefix("<!--") {
        let inner = rest.trim_start();
        if inner.to_ascii_lowercase().starts_with("ai:") {
            // Machine syntax from here on: either the one closed marker alone
            // on the line, or a refusal.
            let Some(payload) = inner.strip_prefix("ai:") else {
                return Err(());
            };
            let Some(payload) = payload.strip_suffix("-->") else {
                return Err(());
            };
            return Ok(Some(payload.trim()));
        }
    }
    if inline_marker(trimmed) {
        return Err(());
    }
    Ok(None)
}

/// Whether `text` carries an `<!-- ai:` opener outside a code span.
///
/// A code span is skipped whole, so a prose mention of the syntax stays prose.
/// A backtick with no closing run is ordinary prose and does not hide what
/// follows it.
fn inline_marker(text: &str) -> bool {
    let mut index = 0;
    while index < text.len() {
        let rest = &text[index..];
        let Some(character) = rest.chars().next() else {
            break;
        };
        if character == '`' {
            let run = rest.chars().take_while(|value| *value == '`').count();
            index += run;
            if let Some(close) = closing_run(&text[index..], run) {
                index += close + run;
            }
            continue;
        }
        if rest.starts_with("<!--") {
            let after = text[index + 4..].trim_start();
            if after.to_ascii_lowercase().starts_with("ai:") {
                return true;
            }
            index += 4;
            continue;
        }
        index += character.len_utf8();
    }
    false
}

/// Every fence opening line in `blocks`, including one nested in a callout.
///
/// A snippet marker above a quoted fence binds to it: a fence is a fence
/// whatever its quote depth, and collecting only top-level blocks made the
/// reader answer `NoFence` for a fence it had parsed.
fn fence_lines(blocks: &[Block], into: &mut Vec<usize>) {
    for block in blocks {
        match block {
            Block::Fence(fence) => into.push(fence.line),
            Block::Callout(callout) => fence_lines(&callout.children, into),
            Block::Blank(_) | Block::Heading(_) | Block::Paragraph(_) | Block::Rule(_) => {}
        }
    }
}

/// The text of a callout body line with one quote level removed.
fn quote_of(text: &str) -> &str {
    let trimmed = text.trim_start();
    let Some(rest) = trimmed.strip_prefix('>') else {
        return trimmed;
    };
    rest.strip_prefix(' ').unwrap_or(rest)
}

/// A callout body line's code spans, split on the commas between them.
///
/// A span is opened and closed by backtick runs of the same length, and the
/// length is whatever the writer chose, which is at least one more than any run
/// inside the span. That is what lets a selector carry a backtick. The content
/// follows `CommonMark`'s code span rule: one leading and one trailing space are
/// stripped when both are present and the content is not all spaces, which is
/// how the writer pads a span whose spelling begins or ends with a backtick.
///
/// `None` when any part of the line is not a code span separated from the next
/// by a comma, so a sentence that happens to contain `code spans` is refused
/// rather than partly read. A trailing comma is refused too: the separator
/// promised a selector after it.
fn backticked(text: &str) -> Option<Vec<&str>> {
    let mut tokens = Vec::new();
    let mut rest = text;
    loop {
        rest = rest.trim_start();
        if rest.is_empty() {
            break;
        }
        let open = rest
            .chars()
            .take_while(|character| *character == '`')
            .count();
        if open == 0 {
            return None;
        }
        let inner = &rest[open..];
        let close = closing_run(inner, open)?;
        tokens.push(code_span_content(&inner[..close]));
        rest = inner[close + open..].trim_start();
        if let Some(after) = rest.strip_prefix(',') {
            rest = after;
            if rest.trim_start().is_empty() {
                return None;
            }
        } else if !rest.is_empty() {
            return None;
        }
    }
    Some(tokens)
}

/// The byte index of the first run of exactly `length` backticks in `text`.
///
/// A run longer than `length` does not close a span of that length: a code span
/// closes only on a run of its own size.
const fn closing_run(text: &str, length: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] != b'`' {
            index += 1;
            continue;
        }
        let start = index;
        while index < bytes.len() && bytes[index] == b'`' {
            index += 1;
        }
        if index - start == length {
            return Some(start);
        }
    }
    None
}

/// A code span's content, with `CommonMark`'s one-space pad removed.
///
/// The rule is the inline spec's: when the content begins and ends with a space
/// and is not all spaces, one space is removed from each end. The writer adds
/// exactly that pad to a spelling that begins or ends with a backtick.
fn code_span_content(content: &str) -> &str {
    if content.len() < 2 || !content.starts_with(' ') || !content.ends_with(' ') {
        return content;
    }
    let inner = &content[1..content.len() - 1];
    if inner.chars().all(|character| character == ' ') {
        content
    } else {
        inner
    }
}

/// Whether `path` is repository-relative, optionally allowing glob characters.
fn relative(path: &str, vocabulary: PathVocabulary) -> bool {
    if path.is_empty()
        || path.starts_with('/')
        || path.contains('\\')
        || (matches!(vocabulary, PathVocabulary::File) && path.contains(['*', '?', '[']))
    {
        return false;
    }
    path.split('/')
        .all(|part| !part.is_empty() && part != "." && part != "..")
}

#[derive(Clone, Copy)]
enum PathVocabulary {
    File,
    Glob,
}

/// The symbol selector's grammar.
///
/// A target that begins with a kind word and a colon (`path:foo`) is a legal
/// symbol; it is the writer's job to spell it explicitly, and
/// [`Selector::render`] does.
fn symbol(value: &str) -> Result<Selector, SelectorDefect> {
    if value.is_empty() {
        return Err(SelectorDefect::MissingValue(String::from("symbol")));
    }
    let refused = value
        .chars()
        .any(|character| character.is_whitespace() || character == '`' || character == ',')
        || value.starts_with(':')
        || value.ends_with(':');
    if refused {
        return Err(SelectorDefect::NotASymbol);
    }
    Ok(Selector::Symbol(value.to_owned()))
}

/// The file selector's grammar: one path, optionally `::<ast>`.
fn file(value: &str) -> Result<Selector, SelectorDefect> {
    if value.is_empty() {
        return Err(SelectorDefect::MissingValue(String::from("file")));
    }
    let (path, ast) = match value.split_once("::") {
        Some((path, ast)) => (path.trim(), Some(ast.trim())),
        None => (value, None),
    };
    if path.is_empty() || ast == Some("") || !relative(path, PathVocabulary::File) {
        return Err(SelectorDefect::NotAFile);
    }
    Ok(Selector::File {
        path: path.to_owned(),
        ast: ast.map(str::to_owned),
    })
}

/// The path selector's grammar.
fn path(value: &str) -> Result<Selector, SelectorDefect> {
    if value.is_empty() {
        return Err(SelectorDefect::MissingValue(String::from("path")));
    }
    if !relative(value, PathVocabulary::Glob) {
        return Err(SelectorDefect::NotAPath);
    }
    Ok(Selector::Path(value.to_owned()))
}

/// Split `kind: value` when the first word is a kind spelling.
///
/// The next character after the first `:` must not itself be `:`, which is what
/// keeps `kernel::Kernel::spawn` out of the kind arm, and the word must be
/// letters, digits, `-` and `_` with a letter first.
fn split_kind(text: &str) -> Option<(&str, &str)> {
    let (kind, rest) = text.split_once(':')?;
    if rest.starts_with(':') || kind.is_empty() {
        return None;
    }
    let mut characters = kind.chars();
    let first = characters.next()?;
    if !first.is_ascii_alphabetic()
        || !characters.all(|character| {
            character.is_ascii_alphanumeric() || character == '-' || character == '_'
        })
    {
        return None;
    }
    Some((kind, rest))
}

/// The number of leading spaces, or `None` when a tab is used for indentation.
fn indent_of(text: &str) -> Option<usize> {
    let spaces = text.len() - text.trim_start_matches(' ').len();
    if text[spaces..].starts_with('\t') {
        return None;
    }
    Some(spaces)
}

/// A frontmatter continuation value as a reader would say it: unquoted, with a
/// trailing ` # comment` removed.
///
/// The vault's frontmatter reader does this for a top-level value; this module
/// reads the nested lines raw, so it repeats the two steps for the two
/// non-claim keys it carries. It is not a second YAML reader: the block was
/// found and line-numbered by [`Document`].
fn scalar(text: &str) -> String {
    let trimmed = strip_comment(text).trim();
    for quote in ['"', '\''] {
        if let Some(inner) = trimmed
            .strip_prefix(quote)
            .and_then(|rest| rest.strip_suffix(quote))
        {
            return inner.to_owned();
        }
    }
    trimmed.to_owned()
}

/// Remove a trailing ` # comment` that is not inside quotes.
fn strip_comment(text: &str) -> &str {
    let bytes = text.as_bytes();
    let mut quote: Option<u8> = None;
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        match quote {
            Some(open) if byte == open => quote = None,
            Some(_) => {}
            None => match byte {
                b'"' | b'\'' => quote = Some(byte),
                b'#' if index > 0 && bytes[index - 1] == b' ' => return &text[..index],
                _ => {}
            },
        }
        index += 1;
    }
    text
}

/// A `covers:` item's selector: `kind: value`, the value read as a scalar.
///
/// The item is not handed to the grammar raw. The frontmatter is YAML, so a
/// ` # comment` after the value is a comment and a quoted value's quotes are
/// quotes; reading the line whole would put the comment into the target, keep
/// the quotes in it, and refuse a symbol claim that carries either. The value
/// goes through [`scalar`], the same two steps the other keys' values do.
fn selector_item(text: &str) -> Result<Selector, SelectorDefect> {
    let text = text.trim();
    let Some((kind, value)) = split_kind(text) else {
        return Err(SelectorDefect::MissingKind);
    };
    Selector::of_kind(kind, &scalar(value))
}

/// The tests for this module.
///
/// The module is named `claims_tests`, not `tests`, so the item's evidence
/// command `cargo test -p replen-coverage --locked -- claims_` selects it through
/// its path: the filter means "the claims tests" even after the crate grows
/// another module with tests. Test functions are named by their subject; a
/// `claims_` prefix on every one of them would repeat the module name and make
/// the filter match every test in the crate.
#[cfg(test)]
mod claims_tests {
    use std::path::Path;

    use super::*;

    type Test = std::result::Result<(), Box<dyn std::error::Error>>;

    /// A committed fixture, and the note path it would have if it were a vault
    /// note.
    ///
    /// The fixtures end in `.md.txt`; the logical path ends in `.md`, because
    /// the path in an error is the note the reader would open.
    fn fixture(name: &str) -> std::result::Result<(NotePath, String), Box<dyn std::error::Error>> {
        let root = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-coverage"))
            .join("../../fixtures/vault/claims");
        let source = std::fs::read_to_string(root.join(name))?;
        let logical = format!(
            "internal/claims/{}",
            name.strip_suffix(".txt").unwrap_or(name)
        );
        Ok((NotePath::parse(&logical)?, source))
    }

    /// A fixture that parses, with its declarations.
    fn parsed(
        name: &str,
    ) -> std::result::Result<(NotePath, String, AiDeclarations), Box<dyn std::error::Error>> {
        let (note, source) = fixture(name)?;
        let declarations = AiDeclarations::parse(&note, &source)?;
        Ok((note, source, declarations))
    }

    /// A fixture that must not parse, and the refusal it produces.
    fn refused(name: &str) -> std::result::Result<ClaimError, Box<dyn std::error::Error>> {
        let (note, source) = fixture(name)?;
        match AiDeclarations::parse(&note, &source) {
            Ok(_) => Err(format!("{name} parsed; expected a refusal").into()),
            Err(error) => Ok(error),
        }
    }

    /// An inline note that must not parse.
    fn refused_text(source: &str) -> std::result::Result<ClaimError, Box<dyn std::error::Error>> {
        let note = NotePath::parse("public/errors.md")?;
        match AiDeclarations::parse(&note, source) {
            Ok(_) => Err(String::from("the note parsed; expected a refusal").into()),
            Err(error) => Ok(error),
        }
    }

    fn selectors(claims: &[Claim]) -> Vec<Selector> {
        claims
            .iter()
            .map(|claim| claim.selector().clone())
            .collect()
    }

    #[test]
    fn note_level_frontmatter_is_read() -> Test {
        let (note, _, declarations) = parsed("frontmatter.md.txt")?;
        assert_eq!(declarations.visibility(), Some("internal"));
        assert_eq!(declarations.category(), Some("kernel"));
        assert_eq!(
            selectors(declarations.claims()),
            vec![
                Selector::Symbol(String::from("kernel::Kernel::spawn")),
                Selector::File {
                    path: String::from("crates/replen-kernel/src/lib.rs"),
                    ast: None,
                },
                Selector::File {
                    path: String::from("crates/replen-kernel/src/lib.rs"),
                    ast: Some(String::from("fn spawn")),
                },
                Selector::Path(String::from("crates/replen-kernel/src/**")),
                Selector::Query(String::from("how does the kernel spawn a cell")),
            ]
        );
        let lines: Vec<usize> = declarations.claims().iter().map(Claim::line).collect();
        assert_eq!(lines, vec![7, 8, 9, 10, 11]);
        for claim in declarations.claims() {
            assert_eq!(claim.origin(), Origin::Frontmatter);
            assert_eq!(claim.note(), &note);
        }
        Ok(())
    }

    #[test]
    fn section_callout_is_read() -> Test {
        let (_, _, declarations) = parsed("section-callout.md.txt")?;
        assert_eq!(
            selectors(declarations.claims()),
            vec![
                Selector::Symbol(String::from("kernel::Kernel::spawn")),
                Selector::Path(String::from("crates/replen-kernel/src/**")),
            ]
        );
        let lines: Vec<usize> = declarations.claims().iter().map(Claim::line).collect();
        assert_eq!(lines, vec![4, 7]);
        for claim in declarations.claims() {
            assert_eq!(claim.origin(), Origin::Callout);
        }
        // A callout of another kind is prose, and its code spans are not claims.
        assert!(
            declarations
                .claims()
                .iter()
                .all(|claim| claim.selector().target() != "kernel::Kernel::wait")
        );
        Ok(())
    }

    #[test]
    fn section_comment_is_read_and_normalized() -> Test {
        let (note, source, declarations) = parsed("section-comment.md.txt")?;
        assert_eq!(declarations.claims().len(), 2);
        assert_eq!(declarations.claims()[0].line(), 3);
        for claim in declarations.claims() {
            assert_eq!(claim.origin(), Origin::Comment);
        }
        let declared = selectors(declarations.claims());

        let normalized = normalize_section_comments(&note, &source)?;
        let expected = "# Sections by comment\n\n\
                        > [!ai-coverage]- Covers\n\
                        > `kernel::Kernel::spawn`, `kernel::Kernel::wait`\n";
        assert_eq!(normalized, expected);
        assert!(!normalized.contains("ai:coverage"), "{normalized}");

        let after = AiDeclarations::parse(&note, &normalized)?;
        assert_eq!(selectors(after.claims()), declared);
        assert_eq!(after.claims()[0].origin(), Origin::Callout);
        assert_eq!(normalize_section_comments(&note, &normalized)?, normalized);
        Ok(())
    }

    #[test]
    fn snippet_binds_to_the_next_fence_only() -> Test {
        let (_, _, declarations) = parsed("snippet-fence.md.txt")?;
        assert_eq!(
            selectors(declarations.claims()),
            vec![
                Selector::Symbol(String::from("kernel::Kernel::spawn")),
                Selector::Symbol(String::from("kernel::Kernel::wait")),
            ]
        );
        let origins: Vec<Origin> = declarations
            .claims()
            .iter()
            .map(super::Claim::origin)
            .collect();
        assert_eq!(
            origins,
            vec![Origin::Snippet { fence: 5 }, Origin::Snippet { fence: 11 },]
        );
        // The first marker binds to the first fence and not to the second.
        assert_eq!(declarations.claims().len(), 2);
        Ok(())
    }

    #[test]
    fn a_marker_inside_a_fence_is_code_not_a_claim() -> Test {
        let note = NotePath::parse("public/code.md")?;
        let source =
            "# Code\n\n```markdown\n<!-- ai:source symbol=kernel::Kernel::spawn -->\n```\n";
        let declarations = AiDeclarations::parse(&note, source)?;
        assert_eq!(declarations.claims().len(), 0);
        Ok(())
    }

    #[test]
    fn a_marker_must_be_alone_on_its_line() -> Test {
        let error = refused("defects/not-alone.md.txt")?;
        assert_eq!(error.line(), 3);
        assert_eq!(
            error.selector(),
            Some("<!-- ai:source symbol=kernel::Kernel::spawn --> trailing prose")
        );
        assert_eq!(error.kind(), &ClaimErrorKind::NotAlone);

        // Case is not folded into a match: a marker is machine syntax.
        let error = refused_text("# C\n\n<!-- AI:source symbol=kernel::Kernel::spawn -->\n")?;
        assert_eq!(error.line(), 3);
        assert_eq!(error.kind(), &ClaimErrorKind::NotAlone);

        // A comment split across lines is not a marker this module reads.
        let error = refused_text("# C\n\n<!-- ai:source symbol=kernel::Kernel::spawn\n-->\n")?;
        assert_eq!(error.line(), 3);
        assert_eq!(error.kind(), &ClaimErrorKind::NotAlone);
        Ok(())
    }

    #[test]
    fn trailing_whitespace_after_a_marker_is_layout() -> Test {
        let note = NotePath::parse("public/trailing.md")?;
        // An invisible space after the closing `-->` used to be refused as
        // NotAlone with a message that never named the space.
        let source = "# C\n\n<!-- ai:source symbol=kernel::Kernel::spawn -->   \n\n\
                      ```rust\nfn spawn() {}\n```\n";
        let declarations = AiDeclarations::parse(&note, source)?;
        assert_eq!(
            selectors(declarations.claims()),
            vec![Selector::Symbol(String::from("kernel::Kernel::spawn"))]
        );
        assert_eq!(
            declarations.claims()[0].origin(),
            Origin::Snippet { fence: 5 }
        );

        // The section form's rewrite sees the same trim, so a trailing space
        // does not turn a section comment into prose.
        let source = "# C\n\n<!-- ai:coverage symbol=a --> \n";
        let normalized = normalize_section_comments(&note, source)?;
        assert_eq!(normalized, "# C\n\n> [!ai-coverage]- Covers\n> `a`\n");
        Ok(())
    }

    #[test]
    fn a_prose_mention_of_a_marker_is_not_a_claim() -> Test {
        let note = NotePath::parse("public/format.md")?;
        let source = "# Format\n\n\
                      Write `<!-- ai:source symbol=kernel::Kernel::spawn -->` above a fence.\n\n\
                      ```rust\nfn spawn() {}\n```\n";
        let declarations = AiDeclarations::parse(&note, source)?;
        assert!(
            declarations.claims().is_empty(),
            "a prose mention became a claim: {:?}",
            selectors(declarations.claims())
        );
        Ok(())
    }

    #[test]
    fn an_unknown_selector_kind_is_an_error_in_every_form() -> Test {
        let error = refused("defects/unknown-kind.md.txt")?;
        assert_eq!(error.line(), 4);
        assert_eq!(
            error.kind(),
            &ClaimErrorKind::Selector(SelectorDefect::UnknownKind(String::from("bogus")))
        );

        let error = refused_text("# C\n\n> [!ai-coverage]- Covers\n> `bogus: x`\n")?;
        assert_eq!(error.line(), 4);
        assert_eq!(
            error.kind(),
            &ClaimErrorKind::Selector(SelectorDefect::UnknownKind(String::from("bogus")))
        );

        let error = refused_text("# C\n\n<!-- ai:coverage bogus=x -->\n")?;
        assert_eq!(error.line(), 3);
        assert_eq!(
            error.kind(),
            &ClaimErrorKind::Selector(SelectorDefect::UnknownKind(String::from("bogus")))
        );
        Ok(())
    }

    #[test]
    fn a_malformed_claim_names_the_note_line_and_selector() -> Test {
        let error = refused("defects/unknown-kind.md.txt")?;
        assert_eq!(
            format!("{error}"),
            "internal/claims/defects/unknown-kind.md:4: \
             unknown selector kind `bogus`; expected `symbol`, `file`, `path` or `query` \
             in `bogus: kernel::Kernel::spawn`"
        );

        let error = refused("defects/empty-covers.md.txt")?;
        assert_eq!(
            error.note().as_str(),
            "internal/claims/defects/empty-covers.md"
        );
        assert_eq!(error.line(), 3);
        assert_eq!(error.selector(), Some("covers"));
        assert_eq!(error.kind(), &ClaimErrorKind::MissingSelector);

        let error = refused("defects/prose-in-callout.md.txt")?;
        assert_eq!(error.line(), 4);
        assert_eq!(error.selector(), Some("This section covers the kernel."));
        assert_eq!(error.kind(), &ClaimErrorKind::NotBackticked);

        let error = refused("defects/no-fence.md.txt")?;
        assert_eq!(error.line(), 3);
        assert_eq!(error.selector(), Some("symbol=kernel::Kernel::spawn"));
        assert_eq!(error.kind(), &ClaimErrorKind::NoFence);

        let error = refused("defects/glob-in-file.md.txt")?;
        assert_eq!(error.line(), 4);
        assert_eq!(
            error.selector(),
            Some("file: crates/replen-kernel/src/*.rs")
        );
        assert_eq!(
            error.kind(),
            &ClaimErrorKind::Selector(SelectorDefect::NotAFile)
        );

        let error = refused("defects/absolute-path.md.txt")?;
        assert_eq!(error.line(), 4);
        assert_eq!(error.selector(), Some("path: /crates/replen-kernel/src/**"));
        assert_eq!(
            error.kind(),
            &ClaimErrorKind::Selector(SelectorDefect::NotAPath)
        );

        let error = refused("defects/unknown-ai-key.md.txt")?;
        assert_eq!(error.line(), 3);
        assert_eq!(error.selector(), Some("visibilty: internal"));
        assert_eq!(
            error.kind(),
            &ClaimErrorKind::UnknownAiKey(String::from("visibilty"))
        );

        let error = refused("defects/comment-not-a-pair.md.txt")?;
        assert_eq!(error.line(), 3);
        assert_eq!(error.selector(), Some("symbol: kernel::Kernel::spawn"));
        assert_eq!(error.kind(), &ClaimErrorKind::NotAPair);
        Ok(())
    }

    #[test]
    fn a_path_claim_that_names_nothing_is_still_a_claim() -> Test {
        let note = NotePath::parse("public/missing.md")?;
        let source = "---\nai:\n  covers:\n    - path: crates/nowhere/src/**\n---\n";
        let declarations = AiDeclarations::parse(&note, source)?;
        assert_eq!(
            selectors(declarations.claims()),
            vec![Selector::Path(String::from("crates/nowhere/src/**"))]
        );

        // What is refused is a path that cannot be a repository path at all.
        for bad in ["/crates/**", "../src/**", "crates//src/**", "crates\\src"] {
            let source = format!("---\nai:\n  covers:\n    - path: {bad}\n---\n");
            let error = refused_text(&source)?;
            assert_eq!(
                error.kind(),
                &ClaimErrorKind::Selector(SelectorDefect::NotAPath),
                "{bad}"
            );
        }
        Ok(())
    }

    #[test]
    fn no_selector_carries_a_line_range() -> Test {
        let note = NotePath::parse("public/range.md")?;
        let fronts = "---\nai:\n  covers:\n    - line: 40-60\n---\n";
        let error = AiDeclarations::parse(&note, fronts).err();
        assert_eq!(
            error.as_ref().map(ClaimError::kind),
            Some(&ClaimErrorKind::Selector(SelectorDefect::UnknownKind(
                String::from("line")
            )))
        );

        let source = "# R\n\n> [!ai-coverage]- Covers\n> `line: 40-60`\n";
        let error = AiDeclarations::parse(&note, source).err();
        assert_eq!(
            error.as_ref().map(ClaimError::kind),
            Some(&ClaimErrorKind::Selector(SelectorDefect::UnknownKind(
                String::from("line")
            )))
        );

        let source = "# R\n\n<!-- ai:coverage line=40-60 -->\n";
        let error = AiDeclarations::parse(&note, source).err();
        assert_eq!(
            error.as_ref().map(ClaimError::kind),
            Some(&ClaimErrorKind::Selector(SelectorDefect::UnknownKind(
                String::from("line")
            )))
        );
        Ok(())
    }

    #[test]
    fn the_writer_emits_the_canonical_callout() -> Test {
        let written = vec![
            Selector::Symbol(String::from("kernel::Kernel::spawn")),
            Selector::File {
                path: String::from("crates/replen-kernel/src/lib.rs"),
                ast: None,
            },
            Selector::File {
                path: String::from("crates/replen-kernel/src/lib.rs"),
                ast: Some(String::from("fn spawn")),
            },
            Selector::Path(String::from("crates/replen-kernel/src/**")),
            Selector::Query(String::from("how does spawn work")),
        ];
        let rendered = render_callout(&written).ok_or("no callout for five selectors")?;
        assert_eq!(
            rendered,
            "> [!ai-coverage]- Covers\n\
             > `kernel::Kernel::spawn`, `file: crates/replen-kernel/src/lib.rs`, \
             `file: crates/replen-kernel/src/lib.rs::fn spawn`, \
             `path: crates/replen-kernel/src/**`, `query: how does spawn work`\n"
        );
        assert_eq!(render_callout(&[]), None);

        let note = NotePath::parse("public/written.md")?;
        let read_back = AiDeclarations::parse(&note, &rendered)?;
        assert_eq!(selectors(read_back.claims()), written);
        Ok(())
    }

    #[test]
    fn a_query_keeps_its_spaces_and_commas() -> Test {
        let note = NotePath::parse("public/query.md")?;
        let query = Selector::Query(String::from("which cells spawn, and when"));
        let rendered = render_callout(std::slice::from_ref(&query)).ok_or("no callout")?;
        let declarations = AiDeclarations::parse(&note, &rendered)?;
        assert_eq!(selectors(declarations.claims()), vec![query]);

        // The comment form is comma separated, so it cannot carry this query;
        // it must refuse the second half rather than split it into a claim.
        let source = "# Q\n\n<!-- ai:coverage query=which cells spawn, and when -->\n";
        let error = refused_text(source)?;
        assert_eq!(error.kind(), &ClaimErrorKind::NotAPair);
        Ok(())
    }

    #[test]
    fn a_broken_frontmatter_is_the_vaults_defect() -> Test {
        let note = NotePath::parse("public/duplicate.md")?;
        let source = "---\ntitle: A\ntitle: B\n---\n";
        let error = AiDeclarations::parse(&note, source)
            .err()
            .ok_or("the duplicate key parsed")?;
        assert_eq!(error.line(), 3);
        assert_eq!(error.selector(), None);
        assert_eq!(
            error.kind(),
            &ClaimErrorKind::Note(NoteDefect::DuplicateKey {
                line: 3,
                key: String::from("title"),
                first: 2,
            })
        );
        assert_eq!(
            format!("{error}"),
            "public/duplicate.md: line 3: \
             expected a key not already declared on line 2, found `title` again"
        );
        Ok(())
    }

    #[test]
    fn all_three_forms_parse_to_one_model() -> Test {
        let (note, source, declarations) = parsed("all-forms.md.txt")?;
        let spawn = Selector::Symbol(String::from("kernel::Kernel::spawn"));

        let found: Vec<&Claim> = declarations
            .claims()
            .iter()
            .filter(|claim| claim.selector() == &spawn)
            .collect();
        assert_eq!(found.len(), 3, "one selector in three forms");
        let origins: Vec<Origin> = found.iter().map(|claim| claim.origin()).collect();
        assert_eq!(
            origins,
            vec![
                Origin::Frontmatter,
                Origin::Callout,
                Origin::Snippet { fence: 18 },
            ]
        );
        let lines: Vec<usize> = found.iter().map(|claim| claim.line()).collect();
        assert_eq!(lines, vec![7, 14, 16]);

        // The section form's selector set is exactly what the writer emits.
        let section: Vec<Selector> = declarations
            .claims()
            .iter()
            .filter(|claim| claim.origin() == Origin::Callout)
            .map(|claim| claim.selector().clone())
            .collect();
        assert_eq!(
            section,
            vec![
                spawn.clone(),
                Selector::Symbol(String::from("kernel::Kernel::wait")),
            ]
        );
        let rendered = render_callout(&section).ok_or("no callout")?;
        assert_eq!(
            rendered,
            "> [!ai-coverage]- Covers\n\
             > `kernel::Kernel::spawn`, `kernel::Kernel::wait`\n"
        );

        // Every form lands on the same claim type; only origin and line differ.
        for claim in declarations.claims() {
            assert_eq!(claim.note(), &note);
            assert!(claim.line() > 0);
        }

        // The note holds no section comment, so the writer leaves it alone.
        assert_eq!(normalize_section_comments(&note, &source)?, source);
        Ok(())
    }

    #[test]
    fn an_empty_covers_is_an_error() -> Test {
        let error = refused("defects/empty-covers.md.txt")?;
        assert_eq!(error.line(), 3);
        assert_eq!(error.kind(), &ClaimErrorKind::MissingSelector);

        let error = refused_text("---\nai:\n  covers: []\n---\n")?;
        assert_eq!(error.line(), 3);
        assert_eq!(error.kind(), &ClaimErrorKind::NotAMapping);
        Ok(())
    }

    #[test]
    fn a_duplicate_ai_key_is_an_error() -> Test {
        let source = "---\nai:\n  covers:\n    - symbol: a\n  covers:\n    - symbol: b\n---\n";
        let error = refused_text(source)?;
        assert_eq!(error.line(), 5);
        assert_eq!(
            error.kind(),
            &ClaimErrorKind::DuplicateKey(String::from("covers"))
        );
        Ok(())
    }

    #[test]
    fn a_stray_item_before_covers_is_an_error() -> Test {
        let source = "---\nai:\n  visibility: internal\n  - symbol: a\n---\n";
        let error = refused_text(source)?;
        assert_eq!(error.line(), 4);
        assert_eq!(error.kind(), &ClaimErrorKind::StrayItem);
        Ok(())
    }

    #[test]
    fn a_covers_list_may_sit_at_its_keys_indent() -> Test {
        // A YAML block sequence may be indented level with its key, and a
        // reader who writes it that way has written a legal covers list.
        let note = NotePath::parse("public/flush.md")?;
        let source =
            "---\nai:\n  covers:\n  - symbol: kernel::Kernel::spawn\n  - path: crates/**\n---\n";
        let declarations = AiDeclarations::parse(&note, source)?;
        assert_eq!(
            selectors(declarations.claims()),
            vec![
                Selector::Symbol(String::from("kernel::Kernel::spawn")),
                Selector::Path(String::from("crates/**")),
            ]
        );
        Ok(())
    }

    #[test]
    fn an_item_after_a_non_covers_key_is_a_stray_item() -> Test {
        // In YAML the item belongs to the nearest key above it, and a list
        // under a scalar key is not this format.
        let source =
            "---\nai:\n  covers:\n    - symbol: a\n  visibility: internal\n    - symbol: b\n---\n";
        let error = refused_text(source)?;
        assert_eq!(error.line(), 6);
        assert_eq!(error.kind(), &ClaimErrorKind::StrayItem);
        Ok(())
    }

    #[test]
    fn a_frontmatter_item_without_a_kind_is_an_error() -> Test {
        let source = "---\nai:\n  covers:\n    - kernel::Kernel::spawn\n---\n";
        let error = refused_text(source)?;
        assert_eq!(error.line(), 4);
        assert_eq!(
            error.kind(),
            &ClaimErrorKind::Selector(SelectorDefect::MissingKind)
        );
        Ok(())
    }

    #[test]
    fn a_selector_without_its_value_is_an_error() -> Test {
        for kind in ["symbol", "file", "path", "query"] {
            let source = format!("---\nai:\n  covers:\n    - {kind}:\n---\n");
            let error = refused_text(&source)?;
            assert_eq!(
                error.kind(),
                &ClaimErrorKind::Selector(SelectorDefect::MissingValue(String::from(kind))),
                "{kind}"
            );
        }

        let source = "---\nai:\n  visibility:\n  covers:\n    - symbol: a\n---\n";
        let error = refused_text(source)?;
        assert_eq!(
            error.kind(),
            &ClaimErrorKind::Selector(SelectorDefect::MissingValue(String::from("visibility")))
        );
        Ok(())
    }

    #[test]
    fn a_symbol_that_is_not_one_is_an_error() -> Test {
        for value in ["two words", "a,b", "`a`", "::spawn", "spawn:"] {
            let source = format!("---\nai:\n  covers:\n    - symbol: {value}\n---\n");
            let error = refused_text(&source)?;
            assert_eq!(
                error.kind(),
                &ClaimErrorKind::Selector(SelectorDefect::NotASymbol),
                "{value}"
            );
        }
        Ok(())
    }

    #[test]
    fn a_comment_item_without_a_pair_is_an_error() -> Test {
        // A trailing comma leaves an empty item, which is not a pair.
        let error = refused_text("# C\n\n<!-- ai:coverage symbol=a, -->\n")?;
        assert_eq!(error.line(), 3);
        assert_eq!(error.kind(), &ClaimErrorKind::NotAPair);
        Ok(())
    }

    #[test]
    fn normalizing_keeps_the_notes_line_endings() -> Test {
        let note = NotePath::parse("public/crlf.md")?;
        let source = "# C\r\n\r\n<!-- ai:coverage symbol=kernel::Kernel::spawn -->\r\n";
        let normalized = normalize_section_comments(&note, source)?;
        assert_eq!(
            normalized,
            "# C\r\n\r\n> [!ai-coverage]- Covers\r\n> `kernel::Kernel::spawn`\r\n"
        );
        assert!(
            !normalized.replace("\r\n", "").contains('\n'),
            "a LF appeared in a CRLF note"
        );

        // A comment on the last line without a terminator gains the note's
        // dominant one: a two-line callout needs a line break.
        let source = "# C\n\n<!-- ai:coverage symbol=a -->";
        let normalized = normalize_section_comments(&note, source)?;
        assert_eq!(normalized, "# C\n\n> [!ai-coverage]- Covers\n> `a`\n");
        Ok(())
    }

    #[test]
    fn normalizing_rewrites_every_section_comment() -> Test {
        let note = NotePath::parse("public/two.md")?;
        let source = "# C\n\n<!-- ai:coverage symbol=a -->\n\nprose\n\n\
                      <!-- ai:coverage symbol=b -->\n";
        let normalized = normalize_section_comments(&note, source)?;
        assert_eq!(
            normalized,
            "# C\n\n> [!ai-coverage]- Covers\n> `a`\n\nprose\n\n\
             > [!ai-coverage]- Covers\n> `b`\n"
        );
        assert!(!normalized.contains("ai:coverage"), "{normalized}");
        Ok(())
    }

    #[test]
    fn an_empty_section_callout_is_an_error() -> Test {
        let error = refused_text("# C\n\n> [!ai-coverage]- Covers\n")?;
        assert_eq!(error.line(), 3);
        assert_eq!(error.selector(), None);
        assert_eq!(error.kind(), &ClaimErrorKind::MissingSelector);
        Ok(())
    }

    #[test]
    fn an_ai_value_that_is_not_a_mapping_is_an_error() -> Test {
        let error = refused_text("---\nai: internal\n---\n")?;
        assert_eq!(error.line(), 2);
        assert_eq!(error.kind(), &ClaimErrorKind::NotAMapping);
        Ok(())
    }

    #[test]
    fn a_file_selector_with_an_empty_ast_is_an_error() -> Test {
        let source = "---\nai:\n  covers:\n    - file: crates/replen-kernel/src/lib.rs::\n---\n";
        let error = refused_text(source)?;
        assert_eq!(error.line(), 4);
        assert_eq!(
            error.kind(),
            &ClaimErrorKind::Selector(SelectorDefect::NotAFile)
        );
        Ok(())
    }

    #[test]
    fn a_marker_inside_a_callout_is_not_a_claim() -> Test {
        let note = NotePath::parse("public/nested.md")?;
        let source = "# C\n\n> [!note] Note\n\
                      > <!-- ai:source symbol=kernel::Kernel::spawn -->\n\n\
                      ```rust\nfn spawn() {}\n```\n";
        let declarations = AiDeclarations::parse(&note, source)?;
        assert!(
            declarations.claims().is_empty(),
            "a nested marker became a claim: {:?}",
            selectors(declarations.claims())
        );
        Ok(())
    }

    #[test]
    fn an_empty_ai_block_declares_nothing() -> Test {
        let note = NotePath::parse("public/empty.md")?;
        let source = "---\ntitle: A\nai:\n---\n";
        let declarations = AiDeclarations::parse(&note, source)?;
        assert_eq!(declarations.claims().len(), 0);
        assert_eq!(declarations.visibility(), None);
        assert_eq!(declarations.category(), None);
        Ok(())
    }

    #[test]
    fn an_unknown_marker_role_is_an_error() -> Test {
        let error = refused_text("# C\n\n<!-- ai:sources symbol=kernel::Kernel::spawn -->\n")?;
        assert_eq!(error.line(), 3);
        assert_eq!(
            error.kind(),
            &ClaimErrorKind::UnknownRole(String::from("sources"))
        );
        Ok(())
    }

    #[test]
    fn a_quoted_visibility_is_unquoted() -> Test {
        let note = NotePath::parse("public/quoted.md")?;
        let source = "---\nai:\n  visibility: \"internal\"  # why\n  category: kernel\n  covers:\n    - symbol: a\n---\n";
        let declarations = AiDeclarations::parse(&note, source)?;
        assert_eq!(declarations.visibility(), Some("internal"));
        assert_eq!(declarations.category(), Some("kernel"));
        Ok(())
    }

    #[test]
    fn a_frontmatter_selector_is_read_as_a_yaml_scalar() -> Test {
        // The four lines that used to disagree with `visibility` in the same
        // block, plus a quoted value whose `#` is inside its quotes.
        let note = NotePath::parse("public/scalars.md")?;
        let source = "---\nai:\n  covers:\n    - path: crates/** # why\n    \
                      - symbol: \"a::b\"\n    - query: how # why\n    \
                      - symbol: a # why\n    - query: \"how # where\"\n---\n";
        let declarations = AiDeclarations::parse(&note, source)?;
        assert_eq!(
            selectors(declarations.claims()),
            vec![
                Selector::Path(String::from("crates/**")),
                Selector::Symbol(String::from("a::b")),
                Selector::Query(String::from("how")),
                Selector::Symbol(String::from("a")),
                Selector::Query(String::from("how # where")),
            ]
        );
        Ok(())
    }

    #[test]
    fn a_frontmatter_selector_cannot_hide_a_malformed_value() -> Test {
        // Stripping the comment leaves nothing, and a missing value is still
        // the refusal the grammar names.
        let error = refused_text("---\nai:\n  covers:\n    - path: # why\n---\n")?;
        assert_eq!(error.line(), 4);
        assert_eq!(
            error.kind(),
            &ClaimErrorKind::Selector(SelectorDefect::MissingValue(String::from("path")))
        );
        Ok(())
    }

    #[test]
    fn normalizing_a_comment_with_a_backtick_reparses_the_same_selector() -> Test {
        let note = NotePath::parse("public/ticks.md")?;
        let cases = [
            (
                String::from("query=what does `foo` mean"),
                Selector::Query(String::from("what does `foo` mean")),
            ),
            (
                String::from("path=crates/a`b/**"),
                Selector::Path(String::from("crates/a`b/**")),
            ),
            (
                String::from("file=crates/a`b.rs"),
                Selector::File {
                    path: String::from("crates/a`b.rs"),
                    ast: None,
                },
            ),
            (
                String::from("file=crates/a.rs::fn `x`"),
                Selector::File {
                    path: String::from("crates/a.rs"),
                    ast: Some(String::from("fn `x`")),
                },
            ),
        ];
        for (pair, expected) in cases {
            let source = format!("# C\n\n<!-- ai:coverage {pair} -->\n");
            let before = AiDeclarations::parse(&note, &source)?;
            assert_eq!(selectors(before.claims()), vec![expected.clone()], "{pair}");

            let normalized = normalize_section_comments(&note, &source)?;
            let after = AiDeclarations::parse(&note, &normalized)?;
            assert_eq!(
                selectors(after.claims()),
                vec![expected],
                "input `{pair}` wrote {normalized:?}"
            );
            assert_eq!(after.claims()[0].origin(), Origin::Callout);
            assert_eq!(normalize_section_comments(&note, &normalized)?, normalized);
        }

        // The reviewer's example, byte for byte: the query keeps both
        // backticks and the callout is the canonical one.
        let source = "# Q\n\n<!-- ai:coverage query=what does `foo` mean -->\n";
        assert_eq!(
            normalize_section_comments(&note, source)?,
            "# Q\n\n> [!ai-coverage]- Covers\n> ``query: what does `foo` mean``\n"
        );
        Ok(())
    }

    /// Write one spelled selector as the canonical callout, read it back, and
    /// assert the claim and the callout are unchanged. Returns one, so a test
    /// can count what it checked.
    fn round_trip(
        note: &NotePath,
        spelled: &str,
    ) -> std::result::Result<usize, Box<dyn std::error::Error>> {
        let selector = Selector::parse_kinded(spelled)
            .map_err(|defect| format!("`{spelled}` did not parse: {defect}"))?;
        let callout =
            render_callout(std::slice::from_ref(&selector)).ok_or("no callout for one selector")?;
        let reparsed = AiDeclarations::parse(note, &format!("# T\n\n{callout}"))?;
        let read_back = reparsed.claims()[0].selector().clone();
        println!(
            "round trip: `{spelled}` -> {callout:?} -> `{}` equal {}",
            read_back.render(),
            read_back == selector
        );
        assert_eq!(
            selectors(reparsed.claims()),
            vec![selector],
            "input `{spelled}` wrote {callout:?}"
        );
        assert_eq!(reparsed.claims()[0].origin(), Origin::Callout);
        assert_eq!(
            render_callout(&selectors(reparsed.claims())).ok_or("no callout")?,
            callout,
            "the canonical form is not stable for `{spelled}`"
        );
        Ok(1)
    }

    #[test]
    fn the_writer_round_trips_every_backticked_value() -> Test {
        let note = NotePath::parse("public/ticks.md")?;
        // One backtick, two in a run, one at the start, one at the end, both,
        // and a run of four. A symbol refuses a backtick, so the symbol arm is
        // covered by its own kinded spellings below; a symbol whose bare target
        // begins with a kind word and a colon is the case that used to be
        // silently re-kinded, so it is checked here too.
        let values = ["a`b", "a``b", "`ab", "ab`", "`ab`", "````"];
        let mut checked = 0;
        for value in values {
            for spelled in [
                format!("query: {value}"),
                format!("path: {value}"),
                format!("file: {value}"),
                format!("file: crates/a.rs::{value}"),
            ] {
                checked += round_trip(&note, &spelled)?;
            }
        }
        for spelled in [
            "symbol: path:foo",
            "symbol: query:what",
            "symbol: a:b",
            "symbol: symbol:x",
        ] {
            checked += round_trip(&note, spelled)?;
        }
        // The comment form spells the pair with `=`, so the same symbol reaches
        // the writer through normalization; it must read back too.
        for pair in ["symbol=a:b", "symbol=path:foo"] {
            let source = format!("# C\n\n<!-- ai:coverage {pair} -->\n");
            let parsed = AiDeclarations::parse(&note, &source)?;
            let callout =
                render_callout(&selectors(parsed.claims())).ok_or("no callout for one selector")?;
            let reparsed = AiDeclarations::parse(&note, &format!("# T\n\n{callout}"))?;
            assert_eq!(
                selectors(reparsed.claims()),
                selectors(parsed.claims()),
                "input `{pair}` wrote {callout:?}"
            );
            checked += 1;
        }
        assert_eq!(checked, 30);
        Ok(())
    }

    #[test]
    fn a_symbol_round_trips_through_all_three_forms() -> Test {
        let note = NotePath::parse("public/symbols.md")?;
        let cases = [
            (
                "---\nai:\n  covers:\n    - symbol: path:foo\n---\n",
                Selector::Symbol(String::from("path:foo")),
            ),
            (
                "---\nai:\n  covers:\n    - symbol: query:what\n---\n",
                Selector::Symbol(String::from("query:what")),
            ),
            (
                "---\nai:\n  covers:\n    - symbol: a:b\n---\n",
                Selector::Symbol(String::from("a:b")),
            ),
            (
                "# C\n\n<!-- ai:coverage symbol=a:b -->\n",
                Selector::Symbol(String::from("a:b")),
            ),
        ];
        for (source, expected) in cases {
            let parsed = AiDeclarations::parse(&note, source)?;
            assert_eq!(
                selectors(parsed.claims()),
                vec![expected.clone()],
                "input {source:?}"
            );
            let callout =
                render_callout(&selectors(parsed.claims())).ok_or("no callout for one selector")?;
            let reparsed = AiDeclarations::parse(&note, &format!("# T\n\n{callout}"))?;
            assert_eq!(
                selectors(reparsed.claims()),
                vec![expected.clone()],
                "input {source:?} wrote {callout:?}"
            );
            println!(
                "symbol round trip: {source:?} -> {callout:?} -> `{}` equal {}",
                reparsed.claims()[0].selector().render(),
                reparsed.claims()[0].selector() == &expected
            );
            if source.contains("<!--") {
                // The comment form is normalized with the same writer, so the
                // note that parsed before the rewrite still parses after it.
                let normalized = normalize_section_comments(&note, source)?;
                let after = AiDeclarations::parse(&note, &normalized)?;
                assert_eq!(
                    selectors(after.claims()),
                    vec![expected],
                    "normalized {normalized:?}"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn normalizing_refuses_a_defective_ai_block() -> Test {
        // The writer does not hand back a note its own reader refuses, in a
        // different shape.
        let note = NotePath::parse("public/defective.md")?;
        let source = "---\nai:\n  visibilty: internal\n---\n\n\
                      <!-- ai:coverage symbol=a -->\n";
        let error = normalize_section_comments(&note, source)
            .err()
            .ok_or("a defective ai block was normalized")?;
        assert_eq!(error.line(), 3);
        assert_eq!(
            error.kind(),
            &ClaimErrorKind::UnknownAiKey(String::from("visibilty"))
        );
        Ok(())
    }

    #[test]
    fn a_marker_with_prose_before_it_is_refused() -> Test {
        let error =
            refused_text("# C\n\nprefix <!-- ai:source symbol=kernel::Kernel::spawn -->\n")?;
        assert_eq!(error.line(), 3);
        assert_eq!(error.kind(), &ClaimErrorKind::NotAlone);

        // A plain HTML comment is prose, and prose that names the syntax
        // inside a code span stays prose.
        let note = NotePath::parse("public/format.md")?;
        let source = "# C\n\n<!-- a note, not a marker -->\n\n\
                      Write `prefix <!-- ai:source symbol=a -->` in prose.\n";
        let declarations = AiDeclarations::parse(&note, source)?;
        assert!(
            declarations.claims().is_empty(),
            "prose became a claim: {:?}",
            selectors(declarations.claims())
        );
        Ok(())
    }

    #[test]
    fn a_snippet_marker_binds_to_a_fence_inside_a_callout() -> Test {
        let note = NotePath::parse("public/nested-fence.md")?;
        let source = "# C\n\n<!-- ai:source symbol=kernel::Kernel::spawn -->\n\n\
                      > [!note] Note\n> ```rust\n> fn spawn() {}\n> ```\n";
        let declarations = AiDeclarations::parse(&note, source)?;
        assert_eq!(
            selectors(declarations.claims()),
            vec![Selector::Symbol(String::from("kernel::Kernel::spawn"))]
        );
        assert_eq!(
            declarations.claims()[0].origin(),
            Origin::Snippet { fence: 6 }
        );
        Ok(())
    }

    #[test]
    fn a_callout_trailing_comma_is_refused() -> Test {
        let error = refused_text("# C\n\n> [!ai-coverage]- Covers\n> `a`,\n")?;
        assert_eq!(error.line(), 4);
        assert_eq!(error.selector(), Some("`a`,"));
        assert_eq!(error.kind(), &ClaimErrorKind::NotBackticked);
        Ok(())
    }
}
