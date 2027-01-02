//! Semantic hashes: what a claim says about code, in a form a diff can compare.
//!
//! # Why a hash at all
//!
//! ADR-0006 makes coverage a deterministic compiler: a note claims a code
//! region, the compiler hashes what the claim names, and the hash is compared
//! against the git-tracked lockfile. The hash is therefore the whole feature.
//! Too coarse and every edit marks every note stale, so the reader stops
//! believing it; too fine and a reformat marks a note stale, which is the same
//! failure one step later.
//!
//! # The canonical form
//!
//! A hash here is never taken over raw source. Source is first reduced to a
//! **canonical token stream**, and the stream is what is hashed:
//!
//! - comments are dropped, in the style the language defines (`//` and `/* */`
//!   for Rust and the C-like languages, `#` for Python);
//! - whitespace between tokens is dropped, so reformatting changes nothing;
//! - Python's block structure is kept as one `Indent` and one `Dedent` marker
//!   per level, so moving a statement out of a block is a change while
//!   re-indenting the whole block is not;
//! - string literals are kept verbatim: a changed message is a changed body;
//! - each token is length-prefixed before hashing, so `ab` followed by `c` can
//!   never hash like `a` followed by `bc`.
//!
//! This is a lexer, not a grammar. The item says "normalized AST", and that is
//! what this stands in for where this crate has no parser: `replen-extract` owns
//! the tree-sitter grammars, and `replen-coverage`'s census row declares no
//! grammar dependency, so a parser here would be a second, worse
//! implementation of something the tree already has. What the token stream
//! preserves is the property the compiler actually needs - *a cosmetic edit
//! does not change the hash, a semantic edit does* - and the places where it
//! cannot be trusted are [`HashDefect`], which the resolver turns into
//! `unknown` rather than into a guess.
//!
//! # Identity-preserving renames
//!
//! A parameter or a local binding may be renamed without changing what the
//! function does, so a note about the function must not go stale. The token
//! pass therefore **alpha-normalizes bindings**: a name introduced by `let`,
//! by a parameter list, by a closure's `|..|`, by `for .. in`, by `def`,
//! `lambda` or `as` is replaced by a positional placeholder, and every later
//! occurrence of that name in the same symbol is replaced by the same
//! placeholder. Renaming the binding changes no token.
//!
//! The normalization is a table of binding forms, not a scope analysis, and the
//! table is the one this item's fixtures pin:
//!
//! | language | bound names |
//! |---|---|
//! | Rust | `let`, `for`, `fn` parameters and generics, closure `\|..\|` |
//! | Python | `def` and `lambda` parameters, `for` targets, `as` names, a bare name or tuple at the start of an assignment |
//! | C-like, Luau, GLSL, JSON | none: comments and layout are dropped, a rename is a change |
//!
//! The limits are stated where they are, and they point one way on purpose: an
//! unrecognized binding is *not renamed*, so a rename can leave the hash
//! unchanged (a miss, which a reviewer sees as a note that stayed fresh when
//! the code renames a `match` binding) and never report a change that did not
//! happen. A compiler that cries wolf is worse than one that misses once,
//! because the miss is visible in review and the false alarm teaches the
//! reader to ignore the status. The uninstrumented forms are a `match` arm's
//! bindings, a parenthesized Python tuple target, and a Python `import` without
//! `as`; a rename there changes the hash, and the note has to be reviewed.
//!
//! A C-like function's parameter names are part of its declaration text, which
//! is the display a note copies, so this crate does not alpha-normalize them: a
//! parameter rename is a signature change there. Rust and Python normalize
//! them because the fixture set proves the rule for those grammars; inventing
//! a half-right C++ declarator parser would trade a known miss for an unknown
//! false alarm.
//!
//! # The four hashes
//!
//! | hash | over |
//! |---|---|
//! | [`Fingerprint::signature`] | the declaration before the body, plus the attached doc; visibility is included when the language spells it (`pub`, `export`, a Python `_` prefix) |
//! | [`Fingerprint::body`] | the body, canonical and alpha-normalized |
//! | [`Fingerprint::deps`] | the signature hashes of the symbols it directly references |
//! | [`Fingerprint::api`] | the declaration and doc again, only on the public-API manifest |
//!
//! `api` is `None` on a symbol the caller did not put on the public-API
//! manifest. The manifest is the authority (V4.8: "public API is a manifest,
//! not `pub`"), so this module never infers publicness from `pub` alone. When
//! present, its digest is domain-separated from `signature` so a lockfile diff
//! shows which projection changed.
//!
//! # A snippet is not a symbol
//!
//! [`Fingerprint::snippet`] is `Some` only for a claim made by a fence: the
//! canonical form of the fence's own text. The resolver compares it against
//! the source with [`canonical`] and [`contains`], which is what lets a fence
//! show an excerpt of a definition instead of the whole thing.
//!
//! # What is `unknown`
//!
//! A file that carries a generated-code marker, a symbol declared inside a
//! `macro_rules!` block, a source whose comments or strings do not close, and
//! a range that does not fit the file are all [`HashDefect`]. The resolver
//! reports them as `unknown`. None of them is ever hashed "as well as it can",
//! because a hash over text the compiler does not understand is a status the
//! reader cannot trust.
//!
//! # Example
//!
//! ```
//! use replen_base::replen_coverage::hash::{Language, canonical, Rename};
//!
//! let one = canonical(Language::Rust, "fn f() { let x = 1; x }", Rename::Bindings)?;
//! let two = canonical(
//!     Language::Rust,
//!     "fn f() {\n    // a comment\n    let total = 1;\n    total\n}",
//!     Rename::Bindings,
//! )?;
//! assert_eq!(one, two);
//! # Ok::<(), replen_base::replen_coverage::hash::HashDefect>(())
//! ```

use std::collections::{BTreeMap, HashMap};
use std::fmt;

use crate::replen_graph::{Range, SymbolRef};

/// A semantic hash, as sixty-four lowercase hex characters.
///
/// The digest is `blake3`, the tree's content hash. The lockfile stores these
/// as durable identity: a collision is a claim silently reported fresh, or a
/// claim id silently dropped, and that is the one failure the compiler cannot
/// detect after the fact. A 64-bit change-detection digest is enough for a log
/// line and not for this.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Hash(String);

impl Hash {
    /// The digest of `text`.
    #[must_use]
    pub fn of(text: &str) -> Self {
        Self(blake3::hash(text.as_bytes()).to_hex().to_string())
    }

    /// A digest read back from the lockfile.
    ///
    /// # Errors
    ///
    /// Returns [`HashDefect::NotAHash`] unless `text` is exactly sixty-four
    /// lowercase hex characters, which is what [`Hash::of`] writes. A
    /// hand-edited lockfile with a short or uppercase hash is refused rather
    /// than silently compared as text.
    pub fn parse(text: &str) -> Result<Self, HashDefect> {
        let valid = text.len() == 64
            && text
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
        if !valid {
            return Err(HashDefect::NotAHash(text.to_owned()));
        }
        Ok(Self(text.to_owned()))
    }

    /// The hash as written.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Hash {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl fmt::Debug for Hash {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "Hash({})", self.0)
    }
}

/// Why a source could not be hashed, or a hash could not be read.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum HashDefect {
    /// The file's extension names no language this crate scans.
    UnsupportedLanguage(String),
    /// The file says it was generated, so its text is not the definition.
    Generated,
    /// The definition lives inside a `macro_rules!` block.
    Macro,
    /// A comment, a string or a block delimiter did not close, or a Python
    /// dedent matched no open level.
    Unparsed(String),
    /// The symbol's range does not fit the file, or a column is not a character
    /// boundary.
    Unlocated,
    /// The declaration has no tokens at all.
    Empty,
    /// The text is not a hash this crate wrote.
    NotAHash(String),
}

impl fmt::Display for HashDefect {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedLanguage(path) => {
                write!(formatter, "no semantic scanner for `{path}`")
            }
            Self::Generated => formatter.write_str("the file is generated"),
            Self::Macro => formatter.write_str("the definition is inside a macro"),
            Self::Unparsed(what) => write!(formatter, "the source does not scan: {what}"),
            Self::Unlocated => formatter.write_str("the symbol's range does not fit the file"),
            Self::Empty => formatter.write_str("the declaration has no tokens"),
            Self::NotAHash(text) => write!(formatter, "`{text}` is not a semantic hash"),
        }
    }
}

impl std::error::Error for HashDefect {}

/// A language whose comments and bindings this module knows.
///
/// Bash and an unknown extension are refused
/// ([`HashDefect::UnsupportedLanguage`]) rather than scanned as C: a heredoc
/// and a `#` that is not a comment are exactly the cases a wrong scanner
/// gets wrong, and a wrong scanner produces a confident wrong status.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum Language {
    /// Rust.
    Rust,
    /// Python 3.
    Python,
    /// C and C++.
    Cpp,
    /// TypeScript and JavaScript.
    TypeScript,
    /// Luau.
    Luau,
    /// GLSL.
    Glsl,
    /// JSON: no comments, no bindings.
    Json,
}

impl Language {
    /// The language a repository-relative path names, by extension.
    #[must_use]
    pub fn of_path(path: &str) -> Option<Self> {
        let extension = path.rsplit_once('.')?.1;
        match extension {
            "rs" => Some(Self::Rust),
            "py" | "pyi" => Some(Self::Python),
            "c" | "h" | "cc" | "cpp" | "cxx" | "hpp" | "hh" | "hxx" => Some(Self::Cpp),
            "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" => Some(Self::TypeScript),
            "luau" | "lua" => Some(Self::Luau),
            "glsl" | "vert" | "frag" => Some(Self::Glsl),
            "json" => Some(Self::Json),
            _ => None,
        }
    }

    /// The word a fence's info string uses, when it names this language.
    #[must_use]
    pub fn of_fence(info: &str) -> Option<Self> {
        match info.trim().to_ascii_lowercase().as_str() {
            "rust" | "rs" => Some(Self::Rust),
            "python" | "py" => Some(Self::Python),
            "c" | "cpp" | "c++" | "cc" => Some(Self::Cpp),
            "ts" | "typescript" | "js" | "javascript" => Some(Self::TypeScript),
            "luau" | "lua" => Some(Self::Luau),
            "glsl" => Some(Self::Glsl),
            "json" => Some(Self::Json),
            _ => None,
        }
    }

    /// The word this language is written as in a diagnostic.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::Python => "python",
            Self::Cpp => "cpp",
            Self::TypeScript => "typescript",
            Self::Luau => "luau",
            Self::Glsl => "glsl",
            Self::Json => "json",
        }
    }

    /// Whether the language's blocks are indentation rather than braces.
    fn indented(self) -> bool {
        self == Self::Python
    }

    /// Whether `//` and `/* */` are comments.
    const fn slash_comments(self) -> bool {
        !matches!(self, Self::Python | Self::Json)
    }
}

/// Whether canonicalization renames bound names.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Rename {
    /// Keep every identifier as written. A snippet is compared this way: the
    /// fence's text is what the reader copies, so a rename is visible.
    None,
    /// Replace bound names with positional placeholders, so a parameter or a
    /// local may be renamed without changing the body's hash.
    Bindings,
}

/// The four hashes of one symbol, plus a snippet digest when the claim is a
/// fence.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Fingerprint {
    signature: Hash,
    body: Hash,
    deps: Hash,
    api: Option<Hash>,
    snippet: Option<Hash>,
}

impl Fingerprint {
    /// The declaration's hash: name, parameters, return type, generics,
    /// visibility and doc.
    #[must_use]
    pub const fn signature(&self) -> &Hash {
        &self.signature
    }

    /// The body's hash.
    #[must_use]
    pub const fn body(&self) -> &Hash {
        &self.body
    }

    /// The hash of the signatures this symbol directly references.
    #[must_use]
    pub const fn deps(&self) -> &Hash {
        &self.deps
    }

    /// The public-API hash, on the manifest's symbols only.
    #[must_use]
    pub const fn api(&self) -> Option<&Hash> {
        self.api.as_ref()
    }

    /// The fence's own hash, on a snippet claim only.
    #[must_use]
    pub const fn snippet(&self) -> Option<&Hash> {
        self.snippet.as_ref()
    }

    /// The same fingerprint, carrying the fence digest of a snippet claim.
    #[must_use]
    pub fn with_snippet(mut self, snippet: Hash) -> Self {
        self.snippet = Some(snippet);
        self
    }

    /// A fingerprint read back from the lockfile.
    #[must_use]
    pub const fn from_parts(
        signature: Hash,
        body: Hash,
        deps: Hash,
        api: Option<Hash>,
        snippet: Option<Hash>,
    ) -> Self {
        Self {
            signature,
            body,
            deps,
            api,
            snippet,
        }
    }
}

/// Every node a claim resolves to, with the claim's own hash.
///
/// The per-node fingerprints are kept rather than only the aggregate because
/// a stale file claim has to be able to say *which* symbol's signature moved,
/// and an aggregate can only say that something did.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ClaimFingerprint {
    hash: Hash,
    nodes: BTreeMap<SymbolRef, Fingerprint>,
}

impl ClaimFingerprint {
    /// The aggregate over `nodes`, in symbol-identity order.
    ///
    /// The order is the map's, not the caller's, which is what makes the hash
    /// stable across a re-sorted catalog or a directory walk that visited the
    /// files in another order.
    #[must_use]
    pub fn of(nodes: BTreeMap<SymbolRef, Fingerprint>) -> Self {
        let mut text = String::from("claim\n");
        for (symbol, fingerprint) in &nodes {
            push_field(&mut text, "symbol");
            push_field(&mut text, &symbol.to_string());
            push_field(&mut text, fingerprint.signature.as_str());
            push_field(&mut text, fingerprint.body.as_str());
            push_field(&mut text, fingerprint.deps.as_str());
            push_field(
                &mut text,
                fingerprint.api.as_ref().map_or("-", Hash::as_str),
            );
            push_field(
                &mut text,
                fingerprint.snippet.as_ref().map_or("-", Hash::as_str),
            );
        }
        Self {
            hash: Hash::of(&text),
            nodes,
        }
    }

    /// The claim's aggregate hash.
    #[must_use]
    pub const fn hash(&self) -> &Hash {
        &self.hash
    }

    /// The nodes, in symbol-identity order.
    #[must_use]
    pub const fn nodes(&self) -> &BTreeMap<SymbolRef, Fingerprint> {
        &self.nodes
    }

    /// The one symbol a symbol or snippet claim resolves to.
    #[must_use]
    pub fn single(&self) -> Option<(&SymbolRef, &Fingerprint)> {
        if self.nodes.len() == 1 {
            self.nodes.iter().next()
        } else {
            None
        }
    }

    /// A fingerprint read back from the lockfile.
    ///
    /// The aggregate is carried as read rather than recomputed: a lockfile that
    /// disagrees with its own nodes is a hand-edited file, and recomputing
    /// would silently repair the edit instead of showing it. [`Lockfile`] does
    /// not check the agreement; a compile compares the current nodes against
    /// the read ones, and an edited aggregate only affects the row's `hash`,
    /// which is not a status input.
    ///
    /// [`Lockfile`]: crate::replen_coverage::lock::Lockfile
    #[must_use]
    pub const fn from_parts(hash: Hash, nodes: BTreeMap<SymbolRef, Fingerprint>) -> Self {
        Self { hash, nodes }
    }
}

/// One file, read once: its language, its generated marker and its macro
/// spans.
///
/// The resolver builds one per file and asks it for each symbol's fingerprint,
/// so the file is tokenized once for the macro census and once per symbol for
/// the symbol itself.
#[derive(Clone, Debug)]
pub struct SourceFile {
    path: String,
    language: Language,
    generated: bool,
    /// Byte ranges of `macro_rules!` bodies. `None` when the file did not
    /// scan, which makes every symbol in it `unknown` rather than guessed.
    macros: Option<Vec<(usize, usize)>>,
    text: String,
}

/// Whether a symbol is part of the public API manifest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ApiVisibility {
    /// The symbol is public API.
    Public,
    /// The symbol is internal.
    Private,
}

impl SourceFile {
    /// Read `text` as the file at `path`.
    ///
    /// # Errors
    ///
    /// Returns [`HashDefect::UnsupportedLanguage`] when the extension names no
    /// scanner.
    pub fn parse(path: &str, text: &str) -> Result<Self, HashDefect> {
        let language = Language::of_path(path)
            .ok_or_else(|| HashDefect::UnsupportedLanguage(path.to_owned()))?;
        let generated = generated_marker(text);
        let macros = if language == Language::Rust {
            macro_spans(text).ok()
        } else {
            Some(Vec::new())
        };
        Ok(Self {
            path: path.to_owned(),
            language,
            generated,
            macros,
            text: text.to_owned(),
        })
    }

    /// The path this file was read as.
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    /// The language the path named.
    #[must_use]
    pub const fn language(&self) -> Language {
        self.language
    }

    /// The file's text.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Whether a generated-code marker was found near the top of the file.
    #[must_use]
    pub const fn generated(&self) -> bool {
        self.generated
    }

    /// The byte offset and length of `range`, refused when it does not fit.
    ///
    /// [`Range`] is zero-based and its columns are byte offsets into a line,
    /// which is the convention both `tree-sitter` and SCIP use. A column that
    /// is not a character boundary, or a line the file does not have, is
    /// [`HashDefect::Unlocated`]: the alternative is hashing a slice of some
    /// other symbol.
    ///
    /// # Errors
    ///
    /// As described above.
    pub fn slice(&self, range: Range) -> Result<&str, HashDefect> {
        let index = LineIndex::new(&self.text);
        index.slice(range)
    }

    /// The fingerprint of the symbol at `range`.
    ///
    /// `deps` is the hash of the signatures of the symbols this one directly
    /// references, and `public` says whether the symbol is on the public-API
    /// manifest.
    ///
    /// # Errors
    ///
    /// Returns [`HashDefect`] when the file is generated, the symbol is inside
    /// a macro, the range does not fit, or the source does not scan.
    pub fn fingerprint(
        &self,
        range: Range,
        deps: &Hash,
        visibility: ApiVisibility,
    ) -> Result<Fingerprint, HashDefect> {
        let public = matches!(visibility, ApiVisibility::Public);
        let parts = self.parts(range)?;
        let signature = hash_signature(&parts.declared, &parts.doc);
        let api = public.then(|| {
            let mut text = String::from("api\u{0}");
            text.push_str(&parts.declared);
            text.push_str("\u{0}doc\u{0}");
            text.push_str(&parts.doc);
            Hash::of(&text)
        });
        Ok(Fingerprint {
            signature,
            body: parts.body,
            deps: deps.clone(),
            api,
            snippet: None,
        })
    }

    /// The declaration's hash alone.
    ///
    /// A dependency contributes its signature hash, so computing that hash must
    /// not require the dependency's own deps hash: that would recurse through
    /// the whole call graph for a value that does not depend on it.
    ///
    /// # Errors
    ///
    /// As [`SourceFile::fingerprint`].
    pub fn signature(&self, range: Range) -> Result<Hash, HashDefect> {
        let parts = self.parts(range)?;
        Ok(hash_signature(&parts.declared, &parts.doc))
    }

    /// The canonical form of the symbol's source, without alpha-renaming.
    ///
    /// This is the form a snippet is compared against: the fence's text is what
    /// a reader copies, so a renamed local is a visible change to the note even
    /// when it is not a semantic change to the body.
    ///
    /// # Errors
    ///
    /// As [`SourceFile::fingerprint`].
    pub fn canonical_slice(&self, range: Range) -> Result<Vec<String>, HashDefect> {
        let source = self.sliced(range)?;
        canonical(self.language, source, Rename::None)
    }

    /// The file-level checks and the symbol's declaration, doc and body.
    fn parts(&self, range: Range) -> Result<Parts, HashDefect> {
        if self.generated {
            return Err(HashDefect::Generated);
        }
        let offset = LineIndex::new(&self.text).offset(range)?;
        if let Some(spans) = &self.macros
            && spans
                .iter()
                .any(|(start, end)| offset >= *start && offset < *end)
        {
            return Err(HashDefect::Macro);
        }
        if self.macros.is_none() && self.language == Language::Rust {
            return Err(HashDefect::Unparsed(String::from(
                "the file's macro spans could not be read",
            )));
        }
        let source = self.sliced(range)?;
        let tokens = scan(self.language, source, Rename::Bindings)?;
        let split = body_split(self.language, &tokens);
        let declaration = &tokens[..split];
        if declaration.is_empty() {
            return Err(HashDefect::Empty);
        }
        let body = &tokens[split..];
        Ok(Parts {
            declared: encode(declaration),
            doc: doc_of(self.language, &self.text, range, body),
            body: Hash::of(&encode(body)),
        })
    }

    /// The symbol's source slice, with the file-level checks applied.
    fn sliced(&self, range: Range) -> Result<&str, HashDefect> {
        if self.generated {
            return Err(HashDefect::Generated);
        }
        self.slice(range)
    }
}

/// The declaration, its doc, and the body's hash.
struct Parts {
    declared: String,
    doc: String,
    body: Hash,
}

/// The signature hash of an encoded declaration and its doc.
fn hash_signature(declared: &str, doc: &str) -> Hash {
    let mut text = String::with_capacity(declared.len() + doc.len() + 8);
    text.push_str(declared);
    text.push_str("\u{0}doc\u{0}");
    text.push_str(doc);
    Hash::of(&text)
}

/// The deps hash of a symbol, from the symbols it directly references.
///
/// A referenced symbol contributes its **signature hash**, because that is the
/// part a caller's note is about: a body edit inside a callee does not make a
/// note about the caller stale, and a signature edit does. A reference the
/// catalog does not hold contributes its name, so a rename of an unresolved
/// target is still visible.
#[must_use]
pub fn deps_hash<I>(dependencies: I) -> Hash
where
    I: IntoIterator<Item = (String, Option<Hash>)>,
{
    let mut entries: Vec<(String, Option<Hash>)> = dependencies.into_iter().collect();
    entries.sort();
    let mut text = String::from("deps\n");
    for (name, signature) in &entries {
        push_field(&mut text, name);
        push_field(&mut text, signature.as_ref().map_or("?", Hash::as_str));
    }
    Hash::of(&text)
}

/// The canonical token stream of `text`, as encodable strings.
///
/// This is the seam a snippet comparison uses: two texts with the same stream
/// have the same tokens in the same order, with comments and layout gone.
/// [`Rename::None`] is the snippet's form; [`Rename::Bindings`] is the body
/// hash's.
///
/// # Errors
///
/// Returns [`HashDefect`] when the text does not scan.
pub fn canonical(
    language: Language,
    text: &str,
    rename: Rename,
) -> Result<Vec<String>, HashDefect> {
    Ok(scan(language, text, rename)?
        .into_iter()
        .map(|token| token.encode())
        .collect())
}

/// The digest of a canonical token run.
///
/// The tokens are length-prefixed, so a fence's `ab` + `c` cannot hash like its
/// `a` + `bc`. A snippet claim's [`Fingerprint::snippet`] is this digest.
#[must_use]
pub fn canonical_hash(tokens: &[String]) -> Hash {
    let mut text = String::from("canonical\n");
    for token in tokens {
        push_field(&mut text, token);
    }
    Hash::of(&text)
}

/// Whether `needle` occurs as a contiguous run inside `haystack`.
///
/// A snippet claim shows an excerpt, not necessarily the whole definition, so
/// equality is the wrong relation. An empty needle is never contained: a fence
/// with no code says nothing and must not be reported as matching.
#[must_use]
pub fn contains(haystack: &[String], needle: &[String]) -> bool {
    if needle.is_empty() || needle.len() > haystack.len() {
        return false;
    }
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

/// One canonical token.
#[derive(Clone, PartialEq, Eq, Debug)]
struct Token {
    kind: Kind,
    text: String,
    at: usize,
}

impl Token {
    fn encode(&self) -> String {
        let mut out = String::new();
        out.push(self.kind.tag());
        out.push_str(&self.text.len().to_string());
        out.push(':');
        out.push_str(&self.text);
        out
    }
}

/// What a token is, so a placeholder can never be spelled like source text.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Word,
    Number,
    Literal,
    Punct,
    Lifetime,
    /// A Python logical line ended here.
    Newline,
    /// A Python block opened.
    Indent,
    /// A Python block closed.
    Dedent,
}

impl Kind {
    const fn tag(self) -> char {
        match self {
            Self::Word => 'w',
            Self::Number => 'n',
            Self::Literal => 'l',
            Self::Punct => 'p',
            Self::Lifetime => 'i',
            Self::Newline => 'N',
            Self::Indent => 'I',
            Self::Dedent => 'D',
        }
    }
}

/// Append one field to a hash input, with a length prefix.
fn push_field(into: &mut String, field: &str) {
    into.push_str(&field.len().to_string());
    into.push(':');
    into.push_str(field);
    into.push('\n');
}

/// The hash input for a token run.
fn encode(tokens: &[Token]) -> String {
    let mut text = String::with_capacity(tokens.len() * 8);
    for token in tokens {
        push_field(&mut text, &token.encode());
    }
    text
}

/// Where the declaration ends and the body begins.
///
/// For a brace language the body opens at the first `{` outside parentheses
/// and brackets, and a declaration with no body ends at the first `;` outside
/// them. For Python the declaration is the header through its `:`, and the
/// body is the block the following `Indent` opens.
fn body_split(language: Language, tokens: &[Token]) -> usize {
    if language.indented() {
        let mut depth = 0i32;
        for (index, token) in tokens.iter().enumerate() {
            match token.text.as_str() {
                "(" | "[" | "{" => depth += 1,
                ")" | "]" | "}" => depth -= 1,
                ":" if depth == 0 => return index + 1,
                _ => {}
            }
        }
        return tokens.len();
    }
    let mut depth = 0i32;
    for (index, token) in tokens.iter().enumerate() {
        match token.text.as_str() {
            "(" | "[" => depth += 1,
            ")" | "]" => depth -= 1,
            "{" if depth == 0 => return index,
            ";" if depth == 0 => return index + 1,
            _ => {}
        }
    }
    tokens.len()
}

/// Whether the first five lines carry a generated-code marker.
///
/// The markers are the three that code generators actually emit, matched
/// case-insensitively: `@generated`, `code generated` with `do not edit`, and
/// `generated by` with `do not edit`. A marker anywhere deeper in the file is
/// not a file-level statement about the file.
fn generated_marker(text: &str) -> bool {
    for line in text.lines().take(5) {
        let folded = line.to_ascii_lowercase();
        if folded.contains("@generated") {
            return true;
        }
        if (folded.contains("code generated") || folded.contains("generated by"))
            && folded.contains("do not edit")
        {
            return true;
        }
    }
    false
}

/// The byte ranges of every `macro_rules!` body.
fn macro_spans(text: &str) -> Result<Vec<(usize, usize)>, HashDefect> {
    let tokens = scan(Language::Rust, text, Rename::None)?;
    let mut spans = Vec::new();
    let mut index = 0;
    while index + 1 < tokens.len() {
        if tokens[index].kind == Kind::Word
            && tokens[index].text == "macro_rules"
            && tokens[index + 1].text == "!"
            && let Some(open) = tokens[index + 2..].iter().position(|t| t.text == "{")
        {
            let start = index + 2 + open;
            let mut depth = 0i32;
            for (offset, token) in tokens[start..].iter().enumerate() {
                match token.text.as_str() {
                    "{" => depth += 1,
                    "}" => {
                        depth -= 1;
                        if depth == 0 {
                            let end = start + offset;
                            spans.push((tokens[start].at, tokens[end].at + 1));
                            index = end;
                            break;
                        }
                    }
                    _ => {}
                }
            }
        }
        index += 1;
    }
    Ok(spans)
}

/// The doc block attached to the symbol at `range`.
///
/// Rust and the C-like languages attach `///` or `/** ... */` lines above the
/// declaration, and attributes may sit between the doc and the declaration.
/// Python attaches a string literal as the first statement of the body. The
/// doc is normalized for whitespace but not for wording: a doc edit is a
/// change to what the note describes, and the signature hash carries it.
fn doc_of(language: Language, file: &str, range: Range, body: &[Token]) -> String {
    if language == Language::Python {
        return python_doc(body);
    }
    if language == Language::Json {
        return String::new();
    }
    let lines: Vec<&str> = file.lines().collect();
    let mut index = range.start_line as usize;
    // The declaration's own line is not above itself.
    if index == 0 || index > lines.len() {
        return String::new();
    }
    index -= 1;
    // Attributes between the doc and the item are not doc, and a blank line
    // detaches a doc block.
    while index < lines.len() {
        let trimmed = lines[index].trim();
        if trimmed.starts_with("#[") || trimmed.starts_with("#![") {
            if index == 0 {
                return String::new();
            }
            index -= 1;
            continue;
        }
        break;
    }
    let mut collected: Vec<&str> = Vec::new();
    loop {
        let trimmed = lines[index].trim();
        if let Some(rest) = trimmed.strip_prefix("///") {
            collected.push(rest);
        } else if trimmed.ends_with("*/") {
            // A block doc. Its closing line is nearest the item; walk up to
            // the `/**` that opens it. `//!` is an inner module doc and is
            // deliberately not collected: it documents the module, not the
            // item below it.
            let mut block: Vec<&str> = Vec::new();
            let closing = trimmed.trim_end_matches("*/").trim();
            if let Some(rest) = closing.strip_prefix("/**") {
                block.push(rest.trim_start_matches('*').trim());
            } else {
                block.push(closing.trim_start_matches('*').trim());
                while index > 0 {
                    index -= 1;
                    let line = lines[index].trim();
                    if let Some(rest) = line.strip_prefix("/**") {
                        block.push(rest.trim_start_matches('*').trim());
                        break;
                    }
                    block.push(line.trim_start_matches('*').trim());
                }
            }
            collected.extend(block);
            break;
        } else {
            break;
        }
        if index == 0 {
            break;
        }
        index -= 1;
    }
    collected.reverse();
    normalize_doc(&collected)
}

/// A Python docstring: the body's first token, when it is a string literal.
fn python_doc(body: &[Token]) -> String {
    let Some(first) = body
        .iter()
        .find(|token| !matches!(token.kind, Kind::Newline | Kind::Indent))
    else {
        return String::new();
    };
    if first.kind != Kind::Literal {
        return String::new();
    }
    let text = first.text.as_str();
    let stripped = text
        .trim_start_matches(['r', 'b', 'u', 'f', 'R', 'B', 'U', 'F'])
        .trim();
    let quote = if stripped.starts_with("\"\"\"") || stripped.starts_with("'''") {
        3
    } else if stripped.starts_with('"') || stripped.starts_with('\'') {
        1
    } else {
        return String::new();
    };
    if stripped.len() < quote * 2 {
        return String::new();
    }
    let inner = &stripped[quote..stripped.len() - quote];
    normalize_doc(&inner.lines().collect::<Vec<_>>())
}

/// Join doc lines with their markers gone, trailing space trimmed.
fn normalize_doc(lines: &[&str]) -> String {
    let mut out = String::new();
    for line in lines {
        let trimmed = line.trim_end();
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(trimmed.trim_start());
    }
    out.trim().to_owned()
}

/// A zero-based line and byte-column index over a file.
struct LineIndex<'a> {
    text: &'a str,
    starts: Vec<usize>,
}

impl<'a> LineIndex<'a> {
    fn new(text: &'a str) -> Self {
        let mut starts = vec![0];
        for (offset, byte) in text.bytes().enumerate() {
            if byte == b'\n' {
                starts.push(offset + 1);
            }
        }
        Self { text, starts }
    }

    /// The byte offset of `(line, column)`, refused when it does not fit.
    fn at(&self, line: u32, column: u32) -> Result<usize, HashDefect> {
        let line = usize::try_from(line).map_err(|_| HashDefect::Unlocated)?;
        let column = usize::try_from(column).map_err(|_| HashDefect::Unlocated)?;
        let start = *self.starts.get(line).ok_or(HashDefect::Unlocated)?;
        let end = self
            .starts
            .get(line + 1)
            .copied()
            .unwrap_or(self.text.len());
        let offset = start.checked_add(column).ok_or(HashDefect::Unlocated)?;
        if offset > end || offset > self.text.len() {
            return Err(HashDefect::Unlocated);
        }
        if !self.text.is_char_boundary(offset) {
            return Err(HashDefect::Unlocated);
        }
        Ok(offset)
    }

    /// The byte offset of the range's first character.
    fn offset(&self, range: Range) -> Result<usize, HashDefect> {
        self.at(range.start_line, range.start_col)
    }

    /// The slice the range selects.
    fn slice(&self, range: Range) -> Result<&'a str, HashDefect> {
        let start = self.at(range.start_line, range.start_col)?;
        let end = self.at(range.end_line, range.end_col)?;
        if end < start {
            return Err(HashDefect::Unlocated);
        }
        Ok(&self.text[start..end])
    }
}

/// Tokenize `text` in `language`, optionally alpha-normalizing bindings.
fn scan(language: Language, text: &str, rename: Rename) -> Result<Vec<Token>, HashDefect> {
    let mut tokens = if language.indented() {
        scan_indented(text)?
    } else {
        scan_braced(language, text)?
    };
    if rename == Rename::Bindings {
        rename_bindings(language, &mut tokens);
    }
    Ok(tokens)
}

/// The end of the line that starts at `from`.
const fn end_of_line(bytes: &[u8], from: usize) -> usize {
    let mut index = from;
    while index < bytes.len() && bytes[index] != b'\n' {
        index += 1;
    }
    index
}

/// The byte length of a Rust block comment, honouring nesting.
const fn nested_block_end(rest: &str) -> Option<usize> {
    let bytes = rest.as_bytes();
    let mut depth = 0usize;
    let mut index = 0usize;
    while index + 1 < bytes.len() {
        if bytes[index] == b'/' && bytes[index + 1] == b'*' {
            depth += 1;
            index += 2;
            continue;
        }
        if bytes[index] == b'*' && bytes[index + 1] == b'/' {
            depth -= 1;
            index += 2;
            if depth == 0 {
                return Some(index);
            }
            continue;
        }
        index += 1;
    }
    None
}

/// The byte length of a C block comment, which does not nest.
fn simple_block_end(rest: &str) -> Option<usize> {
    rest.find("*/").map(|at| at + 2)
}

/// Whether `character` may start an identifier.
fn ident_start(character: char) -> bool {
    character.is_alphabetic() || character == '_'
}

/// Whether `character` may continue an identifier.
fn ident_continue(character: char) -> bool {
    character.is_alphanumeric() || character == '_'
}

/// The byte length of the identifier at the start of `rest`.
fn ident_len(rest: &str) -> usize {
    let mut len = 0;
    for character in rest.chars() {
        if len == 0 {
            if !ident_start(character) {
                break;
            }
        } else if !ident_continue(character) {
            break;
        }
        len += character.len_utf8();
    }
    len
}

/// The byte length of the number at the start of `rest`.
const fn number_len(rest: &str) -> usize {
    let bytes = rest.as_bytes();
    let mut len = 0;
    while len < bytes.len() {
        let byte = bytes[len];
        if byte.is_ascii_alphanumeric() || byte == b'_' {
            len += 1;
            continue;
        }
        if byte == b'.' && len + 1 < bytes.len() && bytes[len + 1].is_ascii_digit() {
            len += 1;
            continue;
        }
        break;
    }
    len
}

/// The multi-character operators a token is allowed to spell as one.
///
/// `<` and `>` are deliberately single-character: `Vec<Vec<u8>>` and
/// `Vec<Vec<u8> >` are the same type written with different spacing, and a
/// `>>` token would make the two hash differently. A two-character operator
/// that would swallow a bracket is not in this list for the same reason.
const OPERATORS: &[&str] = &[
    "::", "->", "=>", "==", "!=", "<=", ">=", "&&", "||", "+=", "-=", "*=", "/=", "%=", "&=", "|=",
    "^=", "..=", "..", "?.", "??", "**", "//",
];

/// The punctuation token at `rest`, longest first.
fn punct_at(rest: &str) -> (usize, String) {
    for operator in OPERATORS {
        if rest.starts_with(operator) {
            return (operator.len(), (*operator).to_owned());
        }
    }
    let character = rest.chars().next().unwrap_or(' ');
    (character.len_utf8(), character.to_string())
}

/// The byte length of a string or character literal at the start of `rest`,
/// when there is one.
///
/// `Ok(None)` is "this is not a literal"; the error is a literal that opened
/// and never closed, which is a source no scanner should hash through.
fn literal_len(language: Language, rest: &str) -> Result<Option<usize>, HashDefect> {
    match language {
        Language::Rust => rust_literal_len(rest),
        Language::Python => python_literal_len(rest),
        Language::Cpp | Language::Luau => c_literal_len(rest),
        Language::TypeScript => js_literal_len(rest),
        Language::Glsl => quoted_len(rest, &['"', '\'']),
        Language::Json => quoted_len(rest, &['"']),
    }
}

/// Scan a quoted literal with the given quote characters and escapes.
fn quoted_len(rest: &str, quotes: &[char]) -> Result<Option<usize>, HashDefect> {
    let Some(quote) = rest.chars().next() else {
        return Ok(None);
    };
    if !quotes.contains(&quote) {
        return Ok(None);
    }
    let mut index = quote.len_utf8();
    let bytes = rest.as_bytes();
    while index < bytes.len() {
        let byte = bytes[index];
        if byte == b'\\' {
            index += 2;
            continue;
        }
        if byte == quote as u8 {
            return Ok(Some(index + 1));
        }
        index += 1;
    }
    Err(HashDefect::Unparsed(format!(
        "an unterminated `{quote}` literal"
    )))
}

/// A Rust literal: a raw string, a normal string, a byte string or a char.
fn rust_literal_len(rest: &str) -> Result<Option<usize>, HashDefect> {
    for prefix in ["br", "cr", "r", "b", "c"] {
        if let Some(after) = rest.strip_prefix(prefix) {
            let hashes = after.len() - after.trim_start_matches('#').len();
            let remaining = &after[hashes..];
            if let Some(body) = remaining.strip_prefix('"') {
                let closing = format!("\"{}", "#".repeat(hashes));
                let Some(end) = body.find(&closing) else {
                    return Err(HashDefect::Unparsed(String::from(
                        "an unterminated raw string",
                    )));
                };
                return Ok(Some(prefix.len() + hashes + 1 + end + closing.len()));
            }
        }
    }
    if rest.starts_with('\'') {
        // A char literal, or a lifetime. A lifetime is a label, not a value;
        // it is emitted by the caller as its own token so an identifier inside
        // it is never mistaken for a binding.
        let mut index = 1;
        let bytes = rest.as_bytes();
        if bytes.get(index) == Some(&b'\\') {
            index += 2;
            while index < bytes.len() && bytes[index] != b'\'' {
                index += 1;
            }
            if index < bytes.len() {
                return Ok(Some(index + 1));
            }
            return Err(HashDefect::Unparsed(String::from(
                "an unterminated char literal",
            )));
        }
        let Some(after_quote) = rest.strip_prefix('\'') else {
            return Err(HashDefect::Unparsed(String::from(
                "an unterminated char literal",
            )));
        };
        let Some(first) = after_quote.chars().next() else {
            return Err(HashDefect::Unparsed(String::from(
                "an unterminated char literal",
            )));
        };
        let after = 1 + first.len_utf8();
        if rest[after..].starts_with('\'') {
            return Ok(Some(after + 1));
        }
        return Ok(None);
    }
    if rest.starts_with('"') {
        return quoted_len(rest, &['"']);
    }
    if let Some(after) = rest.strip_prefix("b\"") {
        let inner = quoted_len(&format!("\"{after}"), &['"'])?;
        return Ok(inner.map(|len| len + 1));
    }
    Ok(None)
}

/// A Python literal, including the three-quote forms and their prefixes.
fn python_literal_len(rest: &str) -> Result<Option<usize>, HashDefect> {
    let mut prefix = 0;
    for character in rest.chars() {
        if matches!(character, 'r' | 'R' | 'b' | 'B' | 'f' | 'F' | 'u' | 'U') {
            prefix += character.len_utf8();
        } else {
            break;
        }
    }
    let after_prefix = &rest[prefix..];
    let quote = after_prefix.chars().next();
    let Some(quote) = quote else {
        return Ok(None);
    };
    if !matches!(quote, '"' | '\'') {
        return Ok(None);
    }
    let triple = after_prefix.starts_with(&quote.to_string().repeat(3));
    let delimiter = if triple { 3 } else { 1 };
    let open = prefix + delimiter;
    let mut index = open;
    let bytes = rest.as_bytes();
    while index < bytes.len() {
        let byte = bytes[index];
        if byte == b'\\' {
            index += 2;
            continue;
        }
        if triple {
            if rest[index..].starts_with(&quote.to_string().repeat(3)) {
                return Ok(Some(index + 3));
            }
        } else if byte == quote as u8 {
            return Ok(Some(index + 1));
        }
        index += 1;
    }
    Err(HashDefect::Unparsed(String::from(
        "an unterminated Python string",
    )))
}

/// A C or C++ literal, including a raw string and the `L`/`u8` prefixes.
fn c_literal_len(rest: &str) -> Result<Option<usize>, HashDefect> {
    if let Some(after) = rest.strip_prefix("R\"") {
        let Some(paren) = after.find('(') else {
            return Err(HashDefect::Unparsed(String::from(
                "an unterminated raw string",
            )));
        };
        let delimiter = &after[..paren];
        let closing = format!("){delimiter}\"");
        let body = &after[paren + 1..];
        let Some(end) = body.find(&closing) else {
            return Err(HashDefect::Unparsed(String::from(
                "an unterminated raw string",
            )));
        };
        return Ok(Some(2 + paren + 1 + end + closing.len()));
    }
    for prefix in ["u8", "L", "u", "U"] {
        if let Some(after) = rest.strip_prefix(prefix)
            && (after.starts_with('"') || after.starts_with('\''))
        {
            let inner = quoted_len(after, &['"', '\''])?;
            return Ok(inner.map(|len| len + prefix.len()));
        }
    }
    quoted_len(rest, &['"', '\''])
}

/// A JavaScript or TypeScript literal, including a template string.
fn js_literal_len(rest: &str) -> Result<Option<usize>, HashDefect> {
    if rest.starts_with('`') {
        let mut index = 1;
        let bytes = rest.as_bytes();
        while index < bytes.len() {
            match bytes[index] {
                b'\\' => index += 2,
                b'`' => return Ok(Some(index + 1)),
                _ => index += 1,
            }
        }
        return Err(HashDefect::Unparsed(String::from(
            "an unterminated template string",
        )));
    }
    quoted_len(rest, &['"', '\''])
}

/// Tokenize a brace-delimited language.
fn scan_braced(language: Language, text: &str) -> Result<Vec<Token>, HashDefect> {
    let bytes = text.as_bytes();
    let mut tokens: Vec<Token> = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        let rest = &text[index..];
        let Some(character) = rest.chars().next() else {
            break;
        };
        if character.is_whitespace() {
            index += character.len_utf8();
            continue;
        }
        if language.slash_comments() && rest.starts_with("//") {
            index = end_of_line(bytes, index);
            continue;
        }
        if language.slash_comments() && rest.starts_with("/*") {
            let length = if language == Language::Rust {
                nested_block_end(rest)
            } else {
                simple_block_end(rest)
            };
            let length = length.ok_or_else(|| {
                HashDefect::Unparsed(String::from("an unterminated block comment"))
            })?;
            index += length;
            continue;
        }
        if let Some(length) = literal_len(language, rest)? {
            tokens.push(Token {
                kind: Kind::Literal,
                text: rest[..length].to_owned(),
                at: index,
            });
            index += length;
            continue;
        }
        if language == Language::Rust && rest.starts_with('\'') {
            // Not a char literal, so a lifetime or a loop label: one token, so
            // the name inside is never alpha-renamed as a binding.
            let name = ident_len(&rest[1..]);
            if name > 0 {
                let length = 1 + name;
                tokens.push(Token {
                    kind: Kind::Lifetime,
                    text: rest[..length].to_owned(),
                    at: index,
                });
                index += length;
                continue;
            }
        }
        if language == Language::Rust
            && rest.starts_with("r#")
            && rest[2..].chars().next().is_some_and(ident_start)
        {
            let name = ident_len(&rest[2..]);
            let length = 2 + name;
            tokens.push(Token {
                kind: Kind::Word,
                text: rest[..length].to_owned(),
                at: index,
            });
            index += length;
            continue;
        }
        if ident_start(character) {
            let length = ident_len(rest);
            tokens.push(Token {
                kind: Kind::Word,
                text: rest[..length].to_owned(),
                at: index,
            });
            index += length;
            continue;
        }
        if character.is_ascii_digit() {
            let length = number_len(rest);
            tokens.push(Token {
                kind: Kind::Number,
                text: rest[..length].to_owned(),
                at: index,
            });
            index += length;
            continue;
        }
        let (length, text) = punct_at(rest);
        tokens.push(Token {
            kind: Kind::Punct,
            text,
            at: index,
        });
        index += length;
    }
    Ok(tokens)
}

/// Where scanning resumes after a logical line's indentation.
enum LineStart {
    /// The line carries code; scanning resumes at this byte.
    Code(usize),
    /// The line is blank or comment-only; the caller stays at line start.
    Skip(usize),
}

/// Handle the indentation at the start of a logical line.
///
/// A blank line and a comment-only line are layout: they open no block and
/// close none, so they are skipped with the line-start flag still set. A line
/// carrying code gets its Indent or Dedent tokens, and a dedent that matches
/// no open block is a defect.
fn indentation(
    bytes: &[u8],
    index: usize,
    tokens: &mut Vec<Token>,
    levels: &mut Vec<usize>,
) -> Result<LineStart, HashDefect> {
    let mut cursor = index;
    let mut width = 0usize;
    while cursor < bytes.len() && matches!(bytes[cursor], b' ' | b'\t') {
        width = if bytes[cursor] == b'\t' {
            (width / 8 + 1) * 8
        } else {
            width + 1
        };
        cursor += 1;
    }
    if cursor >= bytes.len() || bytes[cursor] == b'\n' || bytes[cursor] == b'#' {
        let mut resume = end_of_line(bytes, cursor);
        if resume < bytes.len() {
            resume += 1;
        }
        return Ok(LineStart::Skip(resume));
    }
    if levels.is_empty() {
        levels.push(width);
    } else {
        let current = *levels.last().unwrap_or(&0);
        if width > current {
            levels.push(width);
            tokens.push(Token {
                kind: Kind::Indent,
                text: String::new(),
                at: index,
            });
        } else if width < current {
            while levels.last().is_some_and(|level| *level > width) {
                levels.pop();
                tokens.push(Token {
                    kind: Kind::Dedent,
                    text: String::new(),
                    at: index,
                });
            }
            if levels.last().is_none_or(|level| *level != width) {
                return Err(HashDefect::Unparsed(String::from(
                    "a dedent matched no open block",
                )));
            }
        }
    }
    Ok(LineStart::Code(cursor))
}

/// Tokenize Python, keeping block structure as indent markers.
fn scan_indented(text: &str) -> Result<Vec<Token>, HashDefect> {
    let bytes = text.as_bytes();
    let mut tokens: Vec<Token> = Vec::new();
    let mut levels: Vec<usize> = Vec::new();
    let mut depth = 0i32;
    let mut index = 0;
    let mut at_line_start = true;
    let mut line_has_token = false;
    while index < bytes.len() {
        if at_line_start && depth == 0 {
            match indentation(bytes, index, &mut tokens, &mut levels)? {
                LineStart::Code(resume) => {
                    at_line_start = false;
                    index = resume;
                }
                LineStart::Skip(resume) => index = resume,
            }
            continue;
        }
        let rest = &text[index..];
        let Some(character) = rest.chars().next() else {
            break;
        };
        if character == '\n' {
            if depth == 0 && line_has_token {
                tokens.push(Token {
                    kind: Kind::Newline,
                    text: String::new(),
                    at: index,
                });
                line_has_token = false;
                at_line_start = true;
            }
            index += 1;
            continue;
        }
        if character.is_whitespace() {
            index += character.len_utf8();
            continue;
        }
        if character == '#' {
            index = end_of_line(bytes, index);
            continue;
        }
        if character == '\\' && bytes.get(index + 1) == Some(&b'\n') {
            index += 2;
            continue;
        }
        if let Some(length) = literal_len(Language::Python, rest)? {
            tokens.push(Token {
                kind: Kind::Literal,
                text: rest[..length].to_owned(),
                at: index,
            });
            index += length;
            line_has_token = true;
            continue;
        }
        if ident_start(character) {
            let length = ident_len(rest);
            tokens.push(Token {
                kind: Kind::Word,
                text: rest[..length].to_owned(),
                at: index,
            });
            index += length;
            line_has_token = true;
            continue;
        }
        if character.is_ascii_digit() {
            let length = number_len(rest);
            tokens.push(Token {
                kind: Kind::Number,
                text: rest[..length].to_owned(),
                at: index,
            });
            index += length;
            line_has_token = true;
            continue;
        }
        let (length, text) = punct_at(rest);
        match text.as_str() {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" => depth -= 1,
            _ => {}
        }
        tokens.push(Token {
            kind: Kind::Punct,
            text,
            at: index,
        });
        index += length;
        line_has_token = true;
    }
    let line = if line_has_token {
        LineTokens::NonEmpty
    } else {
        LineTokens::Empty
    };
    finish_line(&mut tokens, line, text.len());
    Ok(tokens)
}

#[derive(Clone, Copy)]
enum LineTokens {
    Empty,
    NonEmpty,
}

/// Close a final logical line that has no trailing newline.
fn finish_line(tokens: &mut Vec<Token>, line: LineTokens, at: usize) {
    if matches!(line, LineTokens::NonEmpty) {
        tokens.push(Token {
            kind: Kind::Newline,
            text: String::new(),
            at,
        });
    }
}

/// The names a language may not use as a binding.
///
/// A keyword is never registered, so a keyword can never be rewritten into a
/// placeholder by a binding of the same spelling.
fn is_keyword(language: Language, name: &str) -> bool {
    const COMMON: &[&str] = &[
        "as", "break", "const", "continue", "crate", "dyn", "else", "enum", "extern", "false",
        "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub",
        "ref", "return", "self", "Self", "static", "struct", "super", "trait", "true", "type",
        "use", "where", "while",
    ];
    const PYTHON: &[&str] = &[
        "and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del",
        "elif", "else", "except", "finally", "for", "from", "global", "if", "import", "in", "is",
        "lambda", "nonlocal", "not", "or", "pass", "raise", "return", "try", "while", "with",
        "yield", "None", "True", "False",
    ];
    if COMMON.contains(&name) {
        return true;
    }
    language == Language::Python && PYTHON.contains(&name)
}

/// The placeholders assigned to bound names, in bind order.
#[derive(Default)]
struct Renamer {
    map: HashMap<String, String>,
    next: usize,
}

impl Renamer {
    /// Rewrite the binding at `at` to the next placeholder and remember its
    /// name, so a later occurrence resolves to the same text. Rebinding a name
    /// shadows it, exactly as the language does.
    fn bind_at(&mut self, language: Language, tokens: &mut [Token], at: usize) {
        let Some(token) = tokens.get_mut(at) else {
            return;
        };
        if !matches!(token.kind, Kind::Word | Kind::Lifetime)
            || token.text.starts_with('$')
            || is_keyword(language, &token.text)
        {
            return;
        }
        let placeholder = format!("${}", self.next);
        self.next += 1;
        self.map.insert(token.text.clone(), placeholder.clone());
        token.text = placeholder;
    }
}

/// Whether the occurrence at `index` is a name the language says is not a
/// reference to a binding.
fn excluded(language: Language, tokens: &[Token], index: usize) -> bool {
    let previous = index.checked_sub(1).and_then(|at| tokens.get(at));
    let next = tokens.get(index + 1);
    if previous.is_some_and(|token| token.text == "." || token.text == "::") {
        return true;
    }
    match language {
        Language::Rust | Language::Cpp | Language::TypeScript | Language::Luau | Language::Glsl => {
            // `Foo { field: value }`: a field name, not the binding. The
            // shorthand `Foo { field }` is a reference and is rewritten.
            next.is_some_and(|token| token.text == ":")
                && previous.is_some_and(|token| token.text == "{" || token.text == ",")
        }
        Language::Python => {
            // `call(name=value)`: a keyword argument name, not the binding.
            // A binding site was already rewritten and never reaches here.
            next.is_some_and(|token| token.text == "=")
                && previous.is_some_and(|token| token.text == "(" || token.text == ",")
        }
        Language::Json => true,
    }
}

/// Replace bound names with placeholders.
fn rename_bindings(language: Language, tokens: &mut [Token]) {
    let mut renamer = Renamer::default();
    let mut index = 0;
    let mut line_start = language == Language::Python;
    while index < tokens.len() {
        match tokens[index].kind {
            Kind::Newline => {
                line_start = true;
                index += 1;
                continue;
            }
            Kind::Indent | Kind::Dedent => {
                index += 1;
                continue;
            }
            _ => {}
        }
        let site = tokens[index].text.clone();
        match (language, site.as_str()) {
            (Language::Rust, "let" | "for") => {
                rust_pattern(&mut renamer, language, tokens, index + 1);
            }
            (Language::Rust, "fn") => {
                rust_generics(&mut renamer, language, tokens, index);
                rust_parameters(&mut renamer, language, tokens, index);
            }
            (Language::Rust, "|") if closure_opens(tokens, index) => {
                rust_closure(&mut renamer, language, tokens, index);
            }
            (Language::Python, "def") => python_definition(&mut renamer, language, tokens, index),
            (Language::Python, "lambda") => {
                python_lambda(&mut renamer, language, tokens, index);
            }
            (Language::Python, "for") => python_for(&mut renamer, language, tokens, index),
            (Language::Python, "as")
                if tokens
                    .get(index + 1)
                    .is_some_and(|token| token.kind == Kind::Word) =>
            {
                renamer.bind_at(language, tokens, index + 1);
            }
            _ => {}
        }
        if line_start && language == Language::Python {
            python_assignment(&mut renamer, language, tokens, index);
        }
        if matches!(tokens[index].kind, Kind::Word | Kind::Lifetime)
            && !tokens[index].text.starts_with('$')
        {
            let replacement = renamer.map.get(&tokens[index].text).cloned();
            if let Some(placeholder) = replacement
                && !excluded(language, tokens, index)
            {
                tokens[index].text = placeholder;
            }
        }
        line_start = false;
        index += 1;
    }
}

/// The token text at `index`, or the empty string.
fn text_at(tokens: &[Token], index: usize) -> &str {
    tokens.get(index).map_or("", |token| token.text.as_str())
}

/// Whether the `|` at `index` opens a closure parameter list.
fn closure_opens(tokens: &[Token], index: usize) -> bool {
    index == 0
        || matches!(
            text_at(tokens, index - 1),
            "=" | "(" | "," | "{" | ";" | "return" | "move" | "=>" | "|"
        )
}

/// Register a Rust pattern's bindings, up to its `=` or `;` at depth zero.
fn rust_pattern(renamer: &mut Renamer, language: Language, tokens: &mut [Token], from: usize) {
    let mut depth = 0i32;
    let mut at = from;
    let mut typed = false;
    while at < tokens.len() {
        let text = text_at(tokens, at).to_owned();
        match text.as_str() {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" => {
                depth -= 1;
                if depth < 0 {
                    return;
                }
            }
            "=" | ";" | "in" if depth == 0 => return,
            ":" if depth == 0 => typed = true,
            _ => {}
        }
        if tokens[at].kind == Kind::Word
            && !typed
            && !is_keyword(language, &text)
            && text.chars().next().is_some_and(char::is_lowercase)
        {
            let next = text_at(tokens, at + 1);
            if next != ":" && next != "::" {
                let mut previous_at = at;
                let mut previous = "let";
                while previous_at > from {
                    previous_at -= 1;
                    let candidate = text_at(tokens, previous_at);
                    if matches!(candidate, "mut" | "ref" | "&") {
                        continue;
                    }
                    previous = candidate;
                    break;
                }
                if matches!(previous, "(" | "[" | "{" | "," | ":" | "|" | "let") {
                    renamer.bind_at(language, tokens, at);
                }
            }
        }
        at += 1;
    }
}

/// Register the generic parameters a Rust `fn` declares.
fn rust_generics(renamer: &mut Renamer, language: Language, tokens: &mut [Token], index: usize) {
    let mut at = index + 1;
    while at < tokens.len() && !matches!(text_at(tokens, at), "<" | "(") {
        at += 1;
    }
    if text_at(tokens, at) != "<" {
        return;
    }
    let mut depth = 0i32;
    let mut expect = true;
    while at < tokens.len() {
        let text = text_at(tokens, at).to_owned();
        match text.as_str() {
            "<" => {
                depth += 1;
                if depth == 1 {
                    expect = true;
                }
            }
            ">" => {
                depth -= 1;
                if depth == 0 {
                    return;
                }
            }
            "," if depth == 1 => expect = true,
            "const" if depth == 1 => {}
            _ => {
                if expect && depth == 1 && matches!(tokens[at].kind, Kind::Word | Kind::Lifetime) {
                    renamer.bind_at(language, tokens, at);
                    expect = false;
                }
            }
        }
        at += 1;
    }
}

/// Register the parameters of the Rust function whose `fn` is at `index`.
fn rust_parameters(renamer: &mut Renamer, language: Language, tokens: &mut [Token], index: usize) {
    let mut at = index + 1;
    while at < tokens.len() && text_at(tokens, at) != "(" {
        if text_at(tokens, at) == "{" {
            return;
        }
        at += 1;
    }
    if text_at(tokens, at) != "(" {
        return;
    }
    let mut depth = 0i32;
    let mut expect = true;
    let mut in_type = false;
    while at < tokens.len() {
        let text = text_at(tokens, at).to_owned();
        match text.as_str() {
            "(" => {
                depth += 1;
                if depth == 1 {
                    expect = true;
                    in_type = false;
                }
            }
            ")" => {
                depth -= 1;
                if depth == 0 {
                    return;
                }
            }
            "," if depth == 1 => {
                expect = true;
                in_type = false;
            }
            "&" | "mut" if depth == 1 && !in_type => {}
            ":" if depth == 1 => in_type = true,
            _ => {
                if expect
                    && !in_type
                    && depth == 1
                    && tokens[at].kind == Kind::Word
                    && !is_keyword(language, &text)
                {
                    renamer.bind_at(language, tokens, at);
                    expect = false;
                }
            }
        }
        at += 1;
    }
}

/// Register the parameters of the closure whose `|` is at `index`.
fn rust_closure(renamer: &mut Renamer, language: Language, tokens: &mut [Token], index: usize) {
    let mut at = index + 1;
    let mut expect = true;
    while at < tokens.len() {
        let text = text_at(tokens, at).to_owned();
        match text.as_str() {
            "|" => return,
            "," => expect = true,
            "&" | "mut" if expect => {}
            ":" => {
                // A parameter's type annotation: skip to the separator.
                while at < tokens.len() && !matches!(text_at(tokens, at), "," | "|") {
                    at += 1;
                }
                if text_at(tokens, at) == "," {
                    expect = true;
                }
            }
            _ => {
                if expect && tokens[at].kind == Kind::Word && !is_keyword(language, &text) {
                    renamer.bind_at(language, tokens, at);
                    expect = false;
                }
            }
        }
        at += 1;
    }
}

/// Register `def` parameters from the `(` that follows the name.
fn python_definition(
    renamer: &mut Renamer,
    language: Language,
    tokens: &mut [Token],
    index: usize,
) {
    let mut at = index + 2;
    while at < tokens.len() && text_at(tokens, at) != "(" {
        if text_at(tokens, at) == ":" {
            return;
        }
        at += 1;
    }
    if text_at(tokens, at) != "(" {
        return;
    }
    let mut depth = 0i32;
    let mut expect = true;
    let mut in_type = false;
    while at < tokens.len() {
        let text = text_at(tokens, at).to_owned();
        match text.as_str() {
            "(" => {
                depth += 1;
                if depth == 1 {
                    expect = true;
                    in_type = false;
                }
            }
            ")" => {
                depth -= 1;
                if depth == 0 {
                    return;
                }
            }
            "," if depth == 1 => {
                expect = true;
                in_type = false;
            }
            "*" | "**" | "/" if depth == 1 && !in_type => {}
            ":" | "=" if depth == 1 => in_type = true,
            _ => {
                if expect
                    && !in_type
                    && depth == 1
                    && tokens[at].kind == Kind::Word
                    && !is_keyword(language, &text)
                {
                    renamer.bind_at(language, tokens, at);
                    expect = false;
                }
            }
        }
        at += 1;
    }
}

/// Register a `lambda`'s parameters.
fn python_lambda(renamer: &mut Renamer, language: Language, tokens: &mut [Token], index: usize) {
    let mut at = index + 1;
    let mut depth = 0i32;
    let mut expect = true;
    while at < tokens.len() {
        let text = text_at(tokens, at).to_owned();
        match text.as_str() {
            "(" | "[" | "{" => {
                depth += 1;
                expect = false;
            }
            ")" | "]" | "}" => depth -= 1,
            ":" if depth == 0 => return,
            "," if depth == 0 => expect = true,
            "=" if depth == 0 => expect = false,
            _ => {
                if expect
                    && depth == 0
                    && tokens[at].kind == Kind::Word
                    && !is_keyword(language, &text)
                {
                    renamer.bind_at(language, tokens, at);
                    expect = false;
                }
            }
        }
        at += 1;
    }
}

/// Register a Python `for` target's names.
fn python_for(renamer: &mut Renamer, language: Language, tokens: &mut [Token], index: usize) {
    let mut at = index + 1;
    let mut expect = true;
    while at < tokens.len() {
        let text = text_at(tokens, at).to_owned();
        match text.as_str() {
            "in" => return,
            "," => expect = true,
            "(" | "[" => {}
            _ => {
                if expect && tokens[at].kind == Kind::Word && !is_keyword(language, &text) {
                    renamer.bind_at(language, tokens, at);
                    expect = false;
                }
            }
        }
        at += 1;
    }
}

/// Register a simple Python assignment target at the start of a line.
///
/// Only a bare name or a tuple of bare names is a binding. `self.x = ..`,
/// `items[0] = ..` and `call() = ..` are not, and an annotation stops the
/// target at its `:`.
fn python_assignment(
    renamer: &mut Renamer,
    language: Language,
    tokens: &mut [Token],
    index: usize,
) {
    let mut targets: Vec<usize> = Vec::new();
    let mut at = index;
    while at < tokens.len() {
        let text = text_at(tokens, at).to_owned();
        match text.as_str() {
            "=" | "+=" | "-=" | "*=" | "/=" | "%=" | "&=" | "|=" | "^=" | "//=" | "**=" | ":" => {
                for target in targets {
                    renamer.bind_at(language, tokens, target);
                }
                return;
            }
            "," => {}
            "." | "[" | "(" | ")" | "]" | "{" | "}" => return,
            _ => {
                if tokens[at].kind != Kind::Word || is_keyword(language, &text) {
                    return;
                }
                targets.push(at);
            }
        }
        at += 1;
    }
}

#[cfg(test)]
mod hash_tests {
    use crate::replen_graph::Range;

    use super::*;

    type Test = std::result::Result<(), Box<dyn std::error::Error>>;

    /// The range between two literal markers, as the graph spells a range.
    fn range_of(text: &str, from: &str, to: &str) -> std::result::Result<Range, String> {
        let start = text
            .find(from)
            .ok_or_else(|| format!("`{from}` is not in the text"))?;
        let tail = &text[start..];
        let stop = tail
            .find(to)
            .ok_or_else(|| format!("`{to}` does not follow `{from}`"))?;
        let end = start + stop + to.len();
        let position = |offset: usize| {
            let before = &text[..offset];
            let line = u32::try_from(before.matches('\n').count()).unwrap_or(0);
            let column = offset - before.rfind('\n').map_or(0, |at| at + 1);
            (line, u32::try_from(column).unwrap_or(0))
        };
        let (start_line, start_col) = position(start);
        let (end_line, end_col) = position(end);
        Range::new(start_line, start_col, end_line, end_col).map_err(|error| error.to_string())
    }

    fn fingerprint(
        path: &str,
        text: &str,
        from: &str,
        to: &str,
    ) -> std::result::Result<Fingerprint, Box<dyn std::error::Error>> {
        let file = SourceFile::parse(path, text)?;
        file.fingerprint(
            range_of(text, from, to)?,
            &Hash::of("none"),
            ApiVisibility::Private,
        )
        .map_err(Into::into)
    }

    #[test]
    fn hash_the_same_text_hashes_the_same() {
        assert_eq!(Hash::of("fn f() {}"), Hash::of("fn f() {}"));
        assert_ne!(Hash::of("fn f() {}"), Hash::of("fn f() { }"));
        assert_eq!(Hash::of("fn f() {}").as_str().len(), 64);
        assert!(
            Hash::of("x")
                .as_str()
                .chars()
                .all(|c| c.is_ascii_hexdigit())
        );
    }

    #[test]
    fn hash_parse_refuses_what_it_did_not_write() {
        let valid = "0123456789abcdef".repeat(4);
        assert!(Hash::parse(&valid).is_ok());
        let short = &valid[..63];
        let long = format!("{valid}0");
        let letters = "z".repeat(64);
        for refused in [
            String::new(),
            valid.to_uppercase(),
            short.to_owned(),
            long,
            letters,
        ] {
            assert!(
                Hash::parse(&refused).is_err(),
                "`{refused}` should be refused"
            );
        }
    }

    #[test]
    fn hash_cosmetic_changes_keep_the_fingerprint() -> Test {
        let before = r"/// Opens the gate.
pub fn open(path: &str, retries: u32) -> bool {
    let mut attempts = retries;
    attempts += 1;
    if attempts > 0 { true } else { false }
}
";
        let after = r"/// Opens the gate.
pub fn open(path: &str, retries: u32) -> bool {
    // The same body, laid out differently, with the local renamed.
    let mut tries = retries;

    tries += 1;
    if tries > 0 {
        true
    } else {
        false
    }
}
";
        let one = fingerprint("src/lib.rs", before, "pub fn open", "\n}\n")?;
        let two = fingerprint("src/lib.rs", after, "pub fn open", "\n}\n")?;
        assert_eq!(one.signature(), two.signature());
        assert_eq!(one.body(), two.body());
        Ok(())
    }

    #[test]
    fn hash_rust_a_signature_change_moves_only_the_signature() -> Test {
        let before = r"pub fn open(path: &str) -> bool { true }
";
        let after = r"pub fn open(path: &Path) -> bool { true }
";
        let one = fingerprint("src/lib.rs", before, "pub fn open", "\n")?;
        let two = fingerprint("src/lib.rs", after, "pub fn open", "\n")?;
        assert_ne!(one.signature(), two.signature());
        assert_eq!(one.body(), two.body());
        Ok(())
    }

    #[test]
    fn hash_rust_a_parameter_rename_keeps_the_signature() -> Test {
        let before = "pub fn open(path: &str, retries: u32) -> bool { true }\n";
        let after = "pub fn open(p: &str, attempts: u32) -> bool { true }\n";
        let one = fingerprint("src/lib.rs", before, "pub fn open", "\n")?;
        let two = fingerprint("src/lib.rs", after, "pub fn open", "\n")?;
        assert_eq!(one.signature(), two.signature());
        Ok(())
    }

    #[test]
    fn hash_rust_a_lifetime_rename_keeps_the_fingerprint() -> Test {
        let before = "pub fn open<'a>(x: &'a str) -> &'a str { x }\n";
        let after = "pub fn open<'b>(x: &'b str) -> &'b str { x }\n";
        let one = fingerprint("src/lib.rs", before, "pub fn open", "\n")?;
        let two = fingerprint("src/lib.rs", after, "pub fn open", "\n")?;
        assert_eq!(one.signature(), two.signature());
        assert_eq!(one.body(), two.body());
        Ok(())
    }

    #[test]
    fn hash_rust_raw_strings_are_literals() -> Test {
        let before = "pub fn open() -> &'static str { r#\"a # b\"# }\n";
        let after = "pub fn open() -> &'static str { r#\"a # c\"# }\n";
        let one = fingerprint("src/lib.rs", before, "pub fn open", "\n")?;
        let two = fingerprint("src/lib.rs", after, "pub fn open", "\n")?;
        assert_eq!(one.signature(), two.signature());
        assert_ne!(one.body(), two.body());
        Ok(())
    }

    #[test]
    fn hash_rust_a_body_change_moves_only_the_body() -> Test {
        let before = "pub fn open() -> u32 { 1 }\n";
        let after = "pub fn open() -> u32 { 2 }\n";
        let one = fingerprint("src/lib.rs", before, "pub fn open", "\n")?;
        let two = fingerprint("src/lib.rs", after, "pub fn open", "\n")?;
        assert_eq!(one.signature(), two.signature());
        assert_ne!(one.body(), two.body());
        Ok(())
    }

    #[test]
    fn hash_the_doc_is_part_of_the_signature() -> Test {
        let before = "/// Opens a file.\npub fn open() {}\n";
        let after = "/// Opens the file.\npub fn open() {}\n";
        let one = fingerprint("src/lib.rs", before, "pub fn open", "\n")?;
        let two = fingerprint("src/lib.rs", after, "pub fn open", "\n")?;
        assert_ne!(one.signature(), two.signature());
        assert_eq!(one.body(), two.body());
        Ok(())
    }

    #[test]
    fn hash_a_module_doc_does_not_move_a_symbol() -> Test {
        let before = "//! Module doc.\npub fn open() {}\n";
        let after = "//! A different module doc.\npub fn open() {}\n";
        let one = fingerprint("src/lib.rs", before, "pub fn open", "\n")?;
        let two = fingerprint("src/lib.rs", after, "pub fn open", "\n")?;
        assert_eq!(one.signature(), two.signature());
        assert_eq!(one.body(), two.body());
        Ok(())
    }

    #[test]
    fn hash_a_multiline_block_doc_moves_the_signature() -> Test {
        let before = "/** Opens a file.\n * More about it.\n */\npub fn open() {}\n";
        let after = "/** Opens the file.\n * More about it.\n */\npub fn open() {}\n";
        let one = fingerprint("src/lib.rs", before, "pub fn open", "\n")?;
        let two = fingerprint("src/lib.rs", after, "pub fn open", "\n")?;
        assert_ne!(one.signature(), two.signature());
        assert_eq!(one.body(), two.body());
        Ok(())
    }

    #[test]
    fn hash_a_string_is_not_a_comment() -> Test {
        let before = "pub fn open() -> &'static str { \"// not a comment\" }\n";
        let after = "pub fn open() -> &'static str { \"// not a comment \" }\n";
        let one = fingerprint("src/lib.rs", before, "pub fn open", "\n")?;
        let two = fingerprint("src/lib.rs", after, "pub fn open", "\n")?;
        assert_ne!(one.body(), two.body());
        Ok(())
    }

    #[test]
    fn hash_comments_are_not_part_of_the_body() -> Test {
        let before = "pub fn open() -> u32 { 1 }\n";
        let after = "pub fn open() -> u32 {\n    // a note\n    1 // trailing\n}\n";
        let one = fingerprint("src/lib.rs", before, "pub fn open", "\n")?;
        let two = fingerprint("src/lib.rs", after, "pub fn open", "\n}\n")?;
        assert_eq!(one.body(), two.body());
        Ok(())
    }

    #[test]
    fn hash_python_cosmetic_changes_keep_the_fingerprint() -> Test {
        let before = "def open(path, retries):\n    attempts = retries\n    return attempts + 1\n";
        let after =
            "# opens\ndef open(path, retries):\n    tries = retries\n\n    return tries + 1\n";
        let one = fingerprint(
            "pkg/mod.py",
            before,
            "def open",
            "\n    return attempts + 1\n",
        )?;
        let two = fingerprint("pkg/mod.py", after, "def open", "\n    return tries + 1\n")?;
        assert_eq!(one.signature(), two.signature());
        assert_eq!(one.body(), two.body());
        Ok(())
    }

    #[test]
    fn hash_python_block_structure_is_kept() -> Test {
        let inside = "def f(x):\n    if x:\n        y = 1\n    return x\n";
        let outside = "def f(x):\n    if x:\n        y = 1\n        return x\n";
        let one = fingerprint("pkg/mod.py", inside, "def f", "return x\n")?;
        let two = fingerprint("pkg/mod.py", outside, "def f", "return x\n")?;
        assert_ne!(one.body(), two.body());
        Ok(())
    }

    #[test]
    fn hash_python_a_docstring_is_part_of_the_signature() -> Test {
        let before = "def open():\n    \"\"\"Opens a file.\"\"\"\n    return 1\n";
        let after = "def open():\n    \"\"\"Opens the file.\"\"\"\n    return 1\n";
        let one = fingerprint("pkg/mod.py", before, "def open", "\n    return 1\n")?;
        let two = fingerprint("pkg/mod.py", after, "def open", "\n    return 1\n")?;
        assert_ne!(one.signature(), two.signature());
        Ok(())
    }

    #[test]
    fn hash_cpp_cosmetic_changes_keep_the_fingerprint() -> Test {
        let before = "int load(int value) {\n  return value + 1;\n}\n";
        let after = "// load it\nint load(int value)\n{\n    return value + 1; // one more\n}\n";
        let one = fingerprint("src/load.cc", before, "int load", "\n}\n")?;
        let two = fingerprint("src/load.cc", after, "int load", "\n}\n")?;
        assert_eq!(one.body(), two.body());
        Ok(())
    }

    #[test]
    fn hash_cpp_a_parameter_rename_moves_the_signature_and_body() -> Test {
        let before = "int load(int value) {\n  return value + 1;\n}\n";
        let after = "int load(int v) {\n  return v + 1;\n}\n";
        let one = fingerprint("src/load.cc", before, "int load", "\n}\n")?;
        let two = fingerprint("src/load.cc", after, "int load", "\n}\n")?;
        assert_ne!(one.signature(), two.signature());
        assert_ne!(one.body(), two.body());
        Ok(())
    }

    #[test]
    fn hash_typescript_a_parameter_rename_moves_the_signature_and_body() -> Test {
        let before = "function load(value: number): number { return value + 1; }\n";
        let after = "function load(v: number): number { return v + 1; }\n";
        let one = fingerprint("src/load.ts", before, "function load", "\n")?;
        let two = fingerprint("src/load.ts", after, "function load", "\n")?;
        assert_ne!(one.signature(), two.signature());
        assert_ne!(one.body(), two.body());
        Ok(())
    }

    #[test]
    fn hash_generated_files_are_unknown() -> Test {
        let text = "// Code generated by prost. DO NOT EDIT.\npub fn open() {}\n";
        let file = SourceFile::parse("src/generated.rs", text)?;
        let range = range_of(text, "pub fn open", "\n")?;
        assert_eq!(
            file.fingerprint(range, &Hash::of("none"), ApiVisibility::Private),
            Err(HashDefect::Generated)
        );
        Ok(())
    }

    #[test]
    fn hash_a_macro_definition_is_unknown() -> Test {
        let text = "macro_rules! make {\n    () => { pub fn open() {} };\n}\n";
        let file = SourceFile::parse("src/macros.rs", text)?;
        let range = range_of(text, "pub fn open", "\n")?;
        assert_eq!(
            file.fingerprint(range, &Hash::of("none"), ApiVisibility::Private),
            Err(HashDefect::Macro)
        );
        Ok(())
    }

    #[test]
    fn hash_a_range_that_does_not_fit_is_refused() -> Test {
        let text = "pub fn open() {}\n";
        let file = SourceFile::parse("src/lib.rs", text)?;
        let beyond = Range::new(9, 0, 9, 1)?;
        assert_eq!(
            file.fingerprint(beyond, &Hash::of("none"), ApiVisibility::Private),
            Err(HashDefect::Unlocated)
        );
        Ok(())
    }

    #[test]
    fn hash_a_column_that_is_not_a_boundary_is_refused() -> Test {
        let text = "// \u{e9}\npub fn open() {}\n";
        let file = SourceFile::parse("src/lib.rs", text)?;
        let inside = Range::new(0, 4, 0, 5)?;
        assert_eq!(
            file.fingerprint(inside, &Hash::of("none"), ApiVisibility::Private),
            Err(HashDefect::Unlocated)
        );
        Ok(())
    }

    #[test]
    fn hash_an_unterminated_string_is_refused() -> Test {
        let text = "pub fn open() { \"never closed }\n";
        let file = SourceFile::parse("src/lib.rs", text)?;
        let whole = Range::new(0, 0, 0, u32::try_from(text.len())?)?;
        assert!(matches!(
            file.fingerprint(whole, &Hash::of("none"), ApiVisibility::Private),
            Err(HashDefect::Unparsed(_))
        ));
        Ok(())
    }

    #[test]
    fn hash_an_unsupported_extension_is_refused() {
        assert_eq!(
            SourceFile::parse("script.sh", "echo hi\n").err(),
            Some(HashDefect::UnsupportedLanguage(String::from("script.sh")))
        );
    }

    #[test]
    fn hash_deps_follow_the_referenced_signatures() {
        let one = deps_hash(vec![
            (String::from("kernel::spawn"), Some(Hash::of("a"))),
            (String::from("kernel::wait"), Some(Hash::of("b"))),
        ]);
        let same = deps_hash(vec![
            (String::from("kernel::wait"), Some(Hash::of("b"))),
            (String::from("kernel::spawn"), Some(Hash::of("a"))),
        ]);
        let moved = deps_hash(vec![
            (String::from("kernel::spawn"), Some(Hash::of("changed"))),
            (String::from("kernel::wait"), Some(Hash::of("b"))),
        ]);
        assert_eq!(one, same);
        assert_ne!(one, moved);
    }

    #[test]
    fn hash_a_snippet_is_a_contiguous_run() -> Test {
        let source = canonical(
            Language::Rust,
            "pub fn open() -> u32 {\n    let mut x = 1;\n    x += 1;\n    x\n}\n",
            Rename::None,
        )?;
        let fence = canonical(Language::Rust, "let mut x = 1;\n    x += 1;", Rename::None)?;
        let absent = canonical(Language::Rust, "x += 2;", Rename::None)?;
        assert!(contains(&source, &fence));
        assert!(!contains(&source, &absent));
        assert!(!contains(&source, &[]));
        Ok(())
    }

    #[test]
    fn hash_the_public_api_hash_is_only_on_the_manifest() -> Test {
        let text = "pub fn open() {}\n";
        let file = SourceFile::parse("src/lib.rs", text)?;
        let range = range_of(text, "pub fn open", "\n")?;
        let private = file.fingerprint(range, &Hash::of("none"), ApiVisibility::Private)?;
        let public = file.fingerprint(range, &Hash::of("none"), ApiVisibility::Public)?;
        assert_eq!(private.api(), None);
        assert_eq!(public.signature(), private.signature());
        assert!(public.api().is_some());
        assert_ne!(public.api(), Some(public.signature()));
        Ok(())
    }

    #[test]
    fn hash_an_empty_declaration_is_refused() -> Test {
        let text = "";
        let file = SourceFile::parse("src/lib.rs", text)?;
        let range = Range::new(0, 0, 0, 0)?;
        assert_eq!(
            file.fingerprint(range, &Hash::of("none"), ApiVisibility::Private),
            Err(HashDefect::Empty)
        );
        Ok(())
    }
}
