//! The public API manifest: what a project promises, not what a keyword says.
//!
//! A declaration being visible to the compiler is not a promise to a user.
//! `pub fn` can name an internal helper, a Python name without a leading
//! underscore is reachable by accident, and a C++ header can sit under `src/`.
//! The tier policy ([`crate::replen_coverage::policy`]) therefore never asks the source whether
//! a symbol is public: it asks a [`Manifest`], and this module produces one per
//! language:
//!
//! | language | the manifest is | entry |
//! |---|---|---|
//! | Rust | `cargo public-api --simplified` | the fully qualified item path |
//! | C++ | the project's public headers | one repository-relative header path |
//! | Python | the module's `__all__` | an exported name |
//! | TypeScript | the module's `export` declarations | an exported name |
//! | Luau | the table the module returns | a key of that table |
//!
//! A manifest is a fact about a project, so it is scoped to a
//! [`ProjectKey`]: the same name in another project is not a member.
//!
//! # The tool seam
//!
//! Rust is the one language whose surface needs an external tool, and
//! `cargo public-api` may not be installed. [`ToolRunner`] is the whole seam:
//! [`RustApi::extract`] builds an [`Invocation`], the runner returns the tool's
//! standard output, and the parser turns that output into the manifest. The
//! production runner is [`ProcessRunner`]; a test supplies a fake and never
//! depends on the tool being installed. A missing tool is
//! [`ManifestErrorKind::MissingTool`], and the error's [`ManifestError::exit_code`]
//! is `2`, the harness's cannot-run shape. It can never be read as an empty
//! manifest.
//!
//! # Membership is proven by the manifest
//!
//! [`Manifest`] implements [`PublicApi`], the trait V4.8a's tier policy
//! consults. A symbol is public when the manifest names it, never because its
//! declaration says `pub`, because its name lacks a leading underscore or
//! because its file is under `src/`. The names are compared at a `::` boundary
//! and from either side, because the graph's key is file-local while a manifest
//! spells what the user writes:
//!
//! - a Rust entry `kernel::Kernel::wait` names the symbol keyed
//!   `Kernel::wait` in any file;
//! - a Python entry `open` names the symbol keyed `module::open`.
//!
//! C++ is the exception: a public header is a file-level promise, so its entry
//! is a path and the symbol is public when the file part of its key is listed.
//!
//! # What this module does not do
//!
//! It does not parse C++ declarations. A public header is a promise about
//! everything it declares, so the list of headers is the precise rule; deciding
//! whether a `public:` member belongs to the promise is the compiler's
//! question, not a manifest reader's. It does not resolve TypeScript's plain
//! `export * from` or Python's `from .x import *`: those name another module's
//! manifest, and an empty answer would be a claim this module cannot support.
//! It does not run a tool in a test; the offline gate must pass with
//! `cargo-public-api` absent.
//!
//! # Example
//!
//! ```
//! use replen_base::replen_coverage::hash::Language;
//! use replen_base::replen_coverage::manifest::Manifest;
//! use replen_base::replen_coverage::policy::PublicApi;
//! use replen_base::replen_graph::{ProjectKey, SymbolRef};
//!
//! let project = ProjectKey::parse("kernel")?;
//! let manifest = Manifest::parse(Language::Python, &project, "__all__ = [\"open\"]\n")?;
//! let open = SymbolRef::new(&project, "pkg/api.py#open")?;
//! let hidden = SymbolRef::new(&project, "pkg/api.py#_hidden")?;
//! assert!(manifest.is_public(&open));
//! assert!(!manifest.is_public(&hidden));
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

use std::collections::BTreeSet;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::replen_graph::{ProjectKey, SymbolRef};

use crate::replen_coverage::hash::Language;
use crate::replen_coverage::policy::PublicApi;

/// A manifest that could not be produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestError {
    language: Language,
    kind: ManifestErrorKind,
}

impl ManifestError {
    /// An error about `language`'s manifest.
    const fn new(language: Language, kind: ManifestErrorKind) -> Self {
        Self { language, kind }
    }

    /// The language whose manifest was requested.
    #[must_use]
    pub const fn language(&self) -> Language {
        self.language
    }

    /// What went wrong.
    #[must_use]
    pub const fn kind(&self) -> &ManifestErrorKind {
        &self.kind
    }

    /// The process exit code this refusal maps to.
    ///
    /// A malformed manifest is `1`: the caller supplied text the rule does not
    /// understand, and the caller can fix it. Everything that prevented the
    /// manifest from being produced at all - an unsupported language, a missing
    /// tool, a tool that failed - is `2`, the harness's cannot-run shape.
    #[must_use]
    pub const fn exit_code(&self) -> u8 {
        match &self.kind {
            ManifestErrorKind::Malformed { .. } => 1,
            ManifestErrorKind::Unsupported { .. }
            | ManifestErrorKind::MissingTool { .. }
            | ManifestErrorKind::CannotRun { .. } => 2,
        }
    }

    /// Whether the manifest could not be produced at all.
    #[must_use]
    pub const fn is_cannot_run(&self) -> bool {
        self.exit_code() == 2
    }
}

impl fmt::Display for ManifestError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "the {} public API manifest ",
            self.language.name()
        )?;
        match &self.kind {
            ManifestErrorKind::Unsupported { reason } => {
                write!(formatter, "is unsupported: {reason}")
            }
            ManifestErrorKind::MissingTool { command } => {
                write!(formatter, "cannot run: `{command}` is not installed")
            }
            ManifestErrorKind::CannotRun { command, detail } => {
                write!(formatter, "cannot run: `{command}`: {detail}")
            }
            ManifestErrorKind::Malformed {
                line: Some(line),
                detail,
            } => write!(formatter, "is malformed at line {line}: {detail}"),
            ManifestErrorKind::Malformed { line: None, detail } => {
                write!(formatter, "is malformed: {detail}")
            }
        }
    }
}

impl std::error::Error for ManifestError {}

/// What went wrong while producing a manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManifestErrorKind {
    /// The language has no manifest rule, or the input declares no manifest.
    Unsupported {
        /// Why the manifest cannot be produced.
        reason: String,
    },
    /// The tool that produces the manifest is not installed.
    MissingTool {
        /// The command, as one line.
        command: String,
    },
    /// The tool was found but did not produce a manifest.
    CannotRun {
        /// The command, as one line.
        command: String,
        /// What the tool said.
        detail: String,
    },
    /// The text is not the manifest the language's rule expects.
    Malformed {
        /// The 1-based line, when the error points at one.
        line: Option<usize>,
        /// What is wrong.
        detail: String,
    },
}

/// One external command, ready to run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invocation {
    program: String,
    arguments: Vec<String>,
    directory: PathBuf,
}

impl Invocation {
    /// A command named by `program`, run in `directory`.
    #[must_use]
    pub fn new(
        program: impl Into<String>,
        arguments: Vec<String>,
        directory: impl Into<PathBuf>,
    ) -> Self {
        Self {
            program: program.into(),
            arguments,
            directory: directory.into(),
        }
    }

    /// The program.
    #[must_use]
    pub fn program(&self) -> &str {
        &self.program
    }

    /// The arguments, in order.
    #[must_use]
    pub fn arguments(&self) -> &[String] {
        &self.arguments
    }

    /// The directory the command runs in.
    #[must_use]
    pub fn directory(&self) -> &Path {
        &self.directory
    }

    /// The command as one diagnostic line.
    #[must_use]
    pub fn rendered(&self) -> String {
        let mut rendered = self.program.clone();
        for argument in &self.arguments {
            rendered.push(' ');
            rendered.push_str(argument);
        }
        rendered
    }
}

/// Why a [`ToolRunner`] could not return standard output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolFailure {
    /// The program is not installed.
    MissingTool {
        /// The program that was looked for.
        program: String,
    },
    /// The program was found but did not produce an answer.
    CannotRun {
        /// What went wrong.
        detail: String,
    },
}

/// The seam between a manifest reader and an external tool.
///
/// The only tool a manifest needs is `cargo public-api`, and it need not be
/// installed for the offline gate to pass: a test implements this trait and
/// returns the output a real run would have produced. A missing program is
/// [`ToolFailure::MissingTool`], never an empty string.
pub trait ToolRunner {
    /// Run `invocation` and return its standard output.
    ///
    /// # Errors
    ///
    /// [`ToolFailure::MissingTool`] when the program is not installed, and
    /// [`ToolFailure::CannotRun`] when it cannot be started, exits non-zero or
    /// writes something other than UTF-8.
    fn run(&self, invocation: &Invocation) -> Result<String, ToolFailure>;
}

/// The [`ToolRunner`] that spawns the real process.
///
/// Nothing in the test suite reaches this runner; it exists for the daemon, and
/// it turns both an absent `cargo` and an absent `public-api` subcommand into
/// [`ToolFailure::MissingTool`].
#[derive(Debug, Clone, Copy, Default)]
pub struct ProcessRunner;

impl ToolRunner for ProcessRunner {
    fn run(&self, invocation: &Invocation) -> Result<String, ToolFailure> {
        let output = Command::new(invocation.program())
            .args(invocation.arguments())
            .current_dir(invocation.directory())
            .output();
        let output = match output {
            Ok(output) => output,
            Err(source) if source.kind() == io::ErrorKind::NotFound => {
                return Err(ToolFailure::MissingTool {
                    program: invocation.program().to_owned(),
                });
            }
            Err(source) => {
                return Err(ToolFailure::CannotRun {
                    detail: source.to_string(),
                });
            }
        };
        if output.status.success() {
            return String::from_utf8(output.stdout).map_err(|error| ToolFailure::CannotRun {
                detail: format!("the tool wrote output that is not UTF-8: {error}"),
            });
        }
        let stderr = String::from_utf8_lossy(&output.stderr);
        // Cargo reports an absent subcommand as a normal non-zero exit;
        // `cargo public-api` not being installed is still "cannot run".
        if stderr.contains("no such command") {
            return Err(ToolFailure::MissingTool {
                program: invocation.program().to_owned(),
            });
        }
        let status = output
            .status
            .code()
            .map_or_else(|| "a signal".to_owned(), |code| format!("exit {code}"));
        Err(ToolFailure::CannotRun {
            detail: format!("{status}: {}", stderr.trim()),
        })
    }
}

/// The `cargo public-api` request for one crate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RustApi {
    project: ProjectKey,
    directory: PathBuf,
    package: String,
}

impl RustApi {
    /// A request for `package`, run in `directory`, producing the manifest of
    /// `project`.
    #[must_use]
    pub fn new(
        project: ProjectKey,
        directory: impl Into<PathBuf>,
        package: impl Into<String>,
    ) -> Self {
        Self {
            project,
            directory: directory.into(),
            package: package.into(),
        }
    }

    /// The project the manifest describes.
    #[must_use]
    pub const fn project(&self) -> &ProjectKey {
        &self.project
    }

    /// The directory the command runs in.
    #[must_use]
    pub fn directory(&self) -> &Path {
        &self.directory
    }

    /// The crate whose public API is listed.
    #[must_use]
    pub fn package(&self) -> &str {
        &self.package
    }

    /// The command this request runs.
    #[must_use]
    pub fn invocation(&self) -> Invocation {
        Invocation::new(
            "cargo",
            vec![
                "public-api".to_owned(),
                "--package".to_owned(),
                self.package.clone(),
                "--simplified".to_owned(),
            ],
            self.directory.clone(),
        )
    }

    /// Run `runner` and parse its output as the project's Rust manifest.
    ///
    /// # Errors
    ///
    /// [`ManifestErrorKind::MissingTool`] when the tool is not installed,
    /// [`ManifestErrorKind::CannotRun`] when it fails, and
    /// [`ManifestErrorKind::Malformed`] when its output is not a public API
    /// listing. A missing tool never produces an empty manifest.
    pub fn extract(&self, runner: &dyn ToolRunner) -> Result<Manifest, ManifestError> {
        let invocation = self.invocation();
        let text = runner
            .run(&invocation)
            .map_err(|failure| tool_error(&invocation, failure))?;
        Manifest::parse(Language::Rust, &self.project, &text)
    }
}

/// The manifest error for a failed invocation.
fn tool_error(invocation: &Invocation, failure: ToolFailure) -> ManifestError {
    let command = invocation.rendered();
    let kind = match failure {
        ToolFailure::MissingTool { .. } => ManifestErrorKind::MissingTool { command },
        ToolFailure::CannotRun { detail } => ManifestErrorKind::CannotRun { command, detail },
    };
    ManifestError::new(Language::Rust, kind)
}

/// One project's public API, in one language's spelling.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    project: ProjectKey,
    language: Language,
    entries: BTreeSet<String>,
}

impl Manifest {
    /// Read `text` with `language`'s manifest rule.
    ///
    /// For C++ the text is the list of public headers, one repository-relative
    /// path per line, `#` starting a comment. [`Manifest::from_cpp_headers`] is
    /// the typed form of the `[manifest.cpp] headers` array the policy reads,
    /// and it is the one conversion from that array to this text. For Python,
    /// TypeScript and Luau it is module source, and the rule reads the export
    /// construct. For Rust it is `cargo public-api` output, either captured
    /// from [`RustApi::extract`] or supplied by a caller that already ran the
    /// tool.
    ///
    /// An explicit empty manifest is a fact and is returned as one:
    /// `__all__ = []`, `return {}` and an empty `cargo public-api` listing all
    /// mean "no public items". An *absent* manifest is not empty: a Python
    /// module with no `__all__`, a Luau module that returns no table and a
    /// header list with no entries are [`ManifestErrorKind::Unsupported`], and
    /// so is a language with no rule at all ([`Language::Glsl`] and
    /// [`Language::Json`]).
    ///
    /// # The `pub use` alias policy
    ///
    /// A `pub use kernel::Kernel as PublicKernel` is not a second public item.
    /// The graph keys the definition (`kernel::Kernel`), not the alias, and
    /// `cargo public-api` lists the definition on its own line; the alias name
    /// is therefore not an entry. The underlying definition is the manifest
    /// entry: a user who writes `PublicKernel` reaches an item the manifest
    /// already names, and this reader does not invent an alias symbol the graph
    /// does not have.
    ///
    /// # Errors
    ///
    /// [`ManifestErrorKind::Unsupported`] when the language has no rule or the
    /// input declares no manifest, and [`ManifestErrorKind::Malformed`] when
    /// the text is not the shape the rule reads.
    pub fn parse(
        language: Language,
        project: &ProjectKey,
        text: &str,
    ) -> Result<Self, ManifestError> {
        let entries = match language {
            Language::Rust => parse_rust(text)?,
            Language::Cpp => parse_cpp(text)?,
            Language::Python => parse_python(text)?,
            Language::TypeScript => parse_typescript(text)?,
            Language::Luau => parse_luau(text)?,
            Language::Glsl | Language::Json => {
                return Err(unsupported(
                    language,
                    format!("{} has no public API manifest rule", language.name()),
                ));
            }
        };
        Ok(Self {
            project: project.clone(),
            language,
            entries,
        })
    }

    /// The C++ manifest from the policy's `[manifest.cpp] headers` array.
    ///
    /// The one header input is `[manifest.cpp] headers = [...]` in
    /// `coverage.toml` under the marker. The policy reads that array and calls this
    /// constructor, which is the one conversion from the array to the text
    /// [`Manifest::parse`] reads: one header path per line. No caller joins the
    /// list itself, and there is no second header list.
    ///
    /// # Errors
    ///
    /// The same refusals as the C++ text form: a path that is not
    /// repository-relative is [`ManifestErrorKind::Malformed`], and an empty
    /// list is [`ManifestErrorKind::Unsupported`], never an empty manifest.
    pub fn from_cpp_headers(
        project: &ProjectKey,
        headers: &[String],
    ) -> Result<Self, ManifestError> {
        Self::parse(Language::Cpp, project, &headers.join("\n"))
    }

    /// The project the manifest describes.
    #[must_use]
    pub const fn project(&self) -> &ProjectKey {
        &self.project
    }

    /// The language the manifest was written in.
    #[must_use]
    pub const fn language(&self) -> Language {
        self.language
    }

    /// The manifest's entries, in the language's own spelling.
    ///
    /// For every language but C++ an entry is a public name. For C++ it is a
    /// repository-relative public header path.
    pub fn entries(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().map(String::as_str)
    }

    /// How many entries the manifest has.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the manifest names no public item.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Whether `symbol` is named by this manifest.
    ///
    /// This is the same answer [`PublicApi::is_public`] gives, exposed for a
    /// caller that has not imported the trait.
    #[must_use]
    pub fn contains(&self, symbol: &SymbolRef) -> bool {
        self.is_public(symbol)
    }
}

impl PublicApi for Manifest {
    fn is_public(&self, symbol: &SymbolRef) -> bool {
        if symbol.project() != &self.project {
            return false;
        }
        let Some((path, qualified)) = symbol.key().split_once('#') else {
            return false;
        };
        match self.language {
            // A public header is a promise about its whole file, so the path
            // is the identity and no declaration is scanned.
            Language::Cpp => self.entries.contains(path),
            // The manifest lists names the way the user writes them; the
            // graph's key is file-local.
            _ => self.entries.iter().any(|entry| same_name(entry, qualified)),
        }
    }
}

/// Whether one name is the other, or the other's tail at a `::` boundary.
///
/// `kernel::Kernel::wait` and `Kernel::wait` name the same item from the
/// manifest's side and the graph's side. A boundary is required so `wait` does
/// not match `await`.
fn same_name(left: &str, right: &str) -> bool {
    tail_of(left, right) || tail_of(right, left)
}

/// Whether `short` is `long` or the tail of `long` after `::`.
fn tail_of(long: &str, short: &str) -> bool {
    long == short
        || long
            .strip_suffix(short)
            .is_some_and(|prefix| prefix.ends_with("::"))
}

/// An unsupported-manifest refusal.
fn unsupported(language: Language, reason: impl Into<String>) -> ManifestError {
    ManifestError::new(
        language,
        ManifestErrorKind::Unsupported {
            reason: reason.into(),
        },
    )
}

/// A malformed-manifest refusal.
fn malformed(language: Language, line: Option<usize>, detail: impl Into<String>) -> ManifestError {
    ManifestError::new(
        language,
        ManifestErrorKind::Malformed {
            line,
            detail: detail.into(),
        },
    )
}

// Rust ---------------------------------------------------------------------

/// Read `cargo public-api --simplified` output.
///
/// The tool prints one item per line: an optional set of attributes, `pub`,
/// optional modifiers, the item kind, and the fully qualified path, followed by
/// the signature. `use` and `extern crate` lines are re-exports, not
/// definitions, and every declared item is already listed on its own line, so
/// they are skipped. An empty listing is a real answer: the crate has no public
/// items.
///
/// # The `pub use` policy
///
/// A `pub use kernel::Kernel as PublicKernel` is not a second public item. The
/// graph keys the definition (`kernel::Kernel`), not the alias, and
/// `cargo public-api` lists the definition on its own line; the alias name is
/// therefore not an entry. The underlying definition is the manifest entry: a
/// user who writes `PublicKernel` reaches an item the manifest already names.
/// This reader does not invent an alias symbol the graph does not have.
fn parse_rust(text: &str) -> Result<BTreeSet<String>, ManifestError> {
    let mut entries = BTreeSet::new();
    for (index, raw) in text.lines().enumerate() {
        let line = strip_rust_attributes(raw);
        let Some(rest) = line.strip_prefix("pub ") else {
            // An `impl` line has no visibility and is not an item definition.
            continue;
        };
        let Some(rest) = rust_definition(rest.trim_start()) else {
            continue;
        };
        let Some(path) = rust_path(rest) else {
            return Err(malformed(
                Language::Rust,
                Some(index + 1),
                "the `pub` item has no item path",
            ));
        };
        entries.insert(path);
    }
    Ok(entries)
}

/// Drop leading `#[...]` attributes from a tool line.
fn strip_rust_attributes(line: &str) -> &str {
    let mut line = line.trim_start();
    while line.starts_with("#[") {
        let Some(end) = line.find(']') else {
            return line;
        };
        line = line[end + 1..].trim_start();
    }
    line
}

/// Skip the modifiers and kind of a `pub` item, returning the path text.
///
/// `None` means the line defines nothing this manifest can name: a `use`, an
/// `extern crate`, or a token stream the reader does not recognise.
fn rust_definition(text: &str) -> Option<&str> {
    let mut rest = text;
    loop {
        let (token, tail) = split_word(rest);
        match token {
            "async" | "const" | "unsafe" | "mut" => rest = tail,
            "extern" => {
                rest = tail;
                // `extern "C" fn` carries a string between the modifier and
                // the kind; it is not part of the path.
                if let Some(after_quote) = rest.strip_prefix('"') {
                    let end = after_quote.find('"')?;
                    rest = after_quote[end + 1..].trim_start();
                }
            }
            "fn" | "struct" | "enum" | "trait" | "mod" | "type" | "union" | "macro" => {
                return Some(tail);
            }
            "static" => return Some(tail.strip_prefix("mut ").unwrap_or(tail)),
            "" | "use" | "crate" => return None,
            _ => return Some(rest),
        }
    }
}

/// The first whitespace-delimited token, and the rest with leading space gone.
fn split_word(text: &str) -> (&str, &str) {
    let text = text.trim_start();
    let end = text.find(char::is_whitespace).unwrap_or(text.len());
    (&text[..end], text[end..].trim_start())
}

/// Extract the item path from the text after its kind.
///
/// Generic arguments are dropped (`Kernel<'a>::wait<T>` becomes
/// `Kernel::wait`), a field's `: type` ends the path, and an item's argument
/// list ends it. The impl-for-unit spelling `()::for_unit` is kept, because the
/// tool emits it for a public trait impl on `()`.
fn rust_path(text: &str) -> Option<String> {
    let mut path = String::new();
    let mut depth = 0usize;
    let mut chars = text.char_indices().peekable();
    while let Some((index, ch)) = chars.next() {
        match ch {
            '<' => depth += 1,
            '>' if depth > 0 => depth -= 1,
            _ if depth > 0 => {}
            '(' if path.is_empty() && text[index..].starts_with("()") => {
                path.push_str("()");
                chars.next();
            }
            '(' | ' ' | '=' | ',' | ';' => break,
            ':' => {
                if matches!(chars.peek(), Some((_, ':'))) {
                    chars.next();
                    path.push_str("::");
                } else {
                    break;
                }
            }
            _ => path.push(ch),
        }
    }
    let path = path.trim_end_matches('!');
    if path.is_empty() {
        None
    } else {
        Some(path.to_owned())
    }
}

// C++ ----------------------------------------------------------------------

/// Read the list of public headers.
///
/// One repository-relative path per line; `#` starts a comment. A header is a
/// file-level public promise, so the path is the entry and no C++ declaration
/// is parsed. An empty list is not a manifest: it is an unsupported answer,
/// because a project that has C++ and declares no public header is far more
/// likely to be missing its list than to have no surface.
fn parse_cpp(text: &str) -> Result<BTreeSet<String>, ManifestError> {
    let mut entries = BTreeSet::new();
    for (index, raw) in text.lines().enumerate() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let path = line.strip_prefix("./").unwrap_or(line);
        if path.starts_with('/') || path.split('/').any(|part| part == "..") {
            return Err(malformed(
                Language::Cpp,
                Some(index + 1),
                format!("`{line}` is not a repository-relative header path"),
            ));
        }
        entries.insert(path.to_owned());
    }
    if entries.is_empty() {
        return Err(unsupported(
            Language::Cpp,
            "the header list declares no public header",
        ));
    }
    Ok(entries)
}

// Python -------------------------------------------------------------------

/// Read the names a module exports in `__all__`.
///
/// `__all__` is the manifest; a module without one is unsupported, because the
/// implicit rule (everything not starting with `_`) is exactly the name-based
/// guess V4.8 rejects. A plain `__all__ = [...]` rebinds the list, so the last
/// plain assignment is the manifest and an earlier one is not; `__all__ +=
/// [...]` extends the list, as Python does. An explicit empty list is a real
/// empty manifest.
fn parse_python(text: &str) -> Result<BTreeSet<String>, ManifestError> {
    let text = strip_python_comments(text);
    let mut entries = BTreeSet::new();
    let mut found = false;
    let mut cursor = 0usize;
    while let Some(offset) = text[cursor..].find("__all__") {
        let start = cursor + offset;
        let line_start = text[..start].rfind('\n').map_or(0, |newline| newline + 1);
        // Only an unindented, module-level assignment is the module's export
        // list; an `__all__` inside a class or function is not.
        if !text[line_start..start].is_empty() {
            cursor = start + "__all__".len();
            continue;
        }
        let line = text[..start].matches('\n').count() + 1;
        let after = text[start + "__all__".len()..].trim_start();
        let (list, union) = if let Some(list) = after.strip_prefix("+=") {
            (list, true)
        } else if let Some(list) = after.strip_prefix('=') {
            (list, false)
        } else {
            cursor = start + "__all__".len();
            continue;
        };
        found = true;
        let list = python_string_list(list.trim_start(), line)?;
        if union {
            entries.extend(list);
        } else {
            entries = list;
        }
        cursor = start + "__all__".len();
    }
    if !found {
        return Err(unsupported(
            Language::Python,
            "the module declares no `__all__` export list",
        ));
    }
    Ok(entries)
}

/// Replace Python comments with spaces, preserving lines and strings.
fn strip_python_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    while let Some(ch) = chars.next() {
        if let Some(q) = quote {
            out.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '\'' | '"' => {
                quote = Some(ch);
                out.push(ch);
            }
            '#' => {
                for next in chars.by_ref() {
                    if next == '\n' {
                        out.push('\n');
                        break;
                    }
                }
            }
            _ => out.push(ch),
        }
    }
    out
}

/// Read one `__all__` list or tuple literal.
fn python_string_list(text: &str, line: usize) -> Result<BTreeSet<String>, ManifestError> {
    let mut entries = BTreeSet::new();
    let mut chars = text.char_indices();
    let close = match chars.next() {
        Some((_, '[')) => ']',
        Some((_, '(')) => ')',
        _ => {
            return Err(malformed(
                Language::Python,
                Some(line),
                "`__all__` is not a list or tuple literal",
            ));
        }
    };
    let mut item = String::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut depth = 0usize;
    for (index, ch) in chars {
        if let Some(q) = quote {
            item.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '\'' | '"' => {
                quote = Some(ch);
                item.push(ch);
            }
            '[' | '(' => {
                depth += 1;
                item.push(ch);
            }
            ']' | ')' if depth > 0 => {
                depth -= 1;
                item.push(ch);
            }
            ']' | ')' if depth == 0 && ch == close => {
                python_item(&item, line, &mut entries)?;
                // `__all__ = [...] + other.__all__` names names this reader
                // cannot see; it is refused rather than silently truncated.
                let rest = &text[index + ch.len_utf8()..];
                if !rest.lines().next().unwrap_or("").trim().is_empty() {
                    return Err(malformed(
                        Language::Python,
                        Some(line),
                        "text follows the `__all__` literal on the same line",
                    ));
                }
                return Ok(entries);
            }
            ',' if depth == 0 => {
                python_item(&item, line, &mut entries)?;
                item.clear();
            }
            _ => item.push(ch),
        }
    }
    Err(malformed(
        Language::Python,
        Some(line),
        "`__all__` is not closed",
    ))
}

/// Add one `__all__` item, which must be a string literal.
fn python_item(
    item: &str,
    line: usize,
    entries: &mut BTreeSet<String>,
) -> Result<(), ManifestError> {
    let item = item.trim();
    if item.is_empty() {
        return Ok(());
    }
    let Some((name, rest)) = quoted_string(item) else {
        return Err(malformed(
            Language::Python,
            Some(line),
            format!("`{item}` in `__all__` is not a string literal"),
        ));
    };
    if !rest.trim().is_empty() {
        return Err(malformed(
            Language::Python,
            Some(line),
            format!("`{item}` in `__all__` has text after the string"),
        ));
    }
    if name.is_empty() {
        return Err(malformed(
            Language::Python,
            Some(line),
            "`__all__` names an empty export",
        ));
    }
    entries.insert(name);
    Ok(())
}

// TypeScript ---------------------------------------------------------------

/// Read a module's `export` declarations.
///
/// Named exports, `export default`, and `export { a as b }` lists are read.
/// `export * as ns from "..."` is a named local export and records `ns`; a
/// plain `export * from "..."` and `export =` name another module's manifest
/// and no local name, so a module whose only export is one of them is
/// unsupported rather than reported as empty. `export {}` is an explicit empty
/// manifest.
fn parse_typescript(text: &str) -> Result<BTreeSet<String>, ManifestError> {
    let text = strip_typescript_comments(text);
    let mut entries = BTreeSet::new();
    let mut exported = false;
    let mut wildcard = false;
    for (index, raw) in text.lines().enumerate() {
        let line = raw.trim();
        let Some(rest) = line.strip_prefix("export ") else {
            continue;
        };
        exported = true;
        let mut rest = rest.trim_start();
        if let Some(after) = rest.strip_prefix("declare ") {
            rest = after.trim_start();
        }
        let default = rest.strip_prefix("default ").is_some_and(|after| {
            rest = after.trim_start();
            true
        });
        if let Some(list) = rest.strip_prefix("type {") {
            let Some(close) = list.find('}') else {
                return Err(malformed(
                    Language::TypeScript,
                    Some(index + 1),
                    "the re-export list is not closed on its line",
                ));
            };
            typescript_export_list(&list[..close], &mut entries);
            continue;
        }
        if rest.starts_with('{') {
            let Some(close) = rest.find('}') else {
                return Err(malformed(
                    Language::TypeScript,
                    Some(index + 1),
                    "the re-export list is not closed on its line",
                ));
            };
            typescript_export_list(&rest[1..close], &mut entries);
            continue;
        }
        if let Some(after) = rest.strip_prefix("* as ")
            && let Some((name, _)) = read_identifier(after)
        {
            // `export * as ns from "..."` binds the namespace to the local
            // name `ns`; it is a named export, not a wildcard of the other
            // module's names.
            entries.insert(name.to_owned());
            continue;
        }
        if rest.starts_with('*') || rest.starts_with("as ") || rest.starts_with('=') {
            wildcard = true;
            continue;
        }
        if let Some(name) = typescript_declared_name(rest) {
            entries.insert(name.to_owned());
        } else if default {
            // `export default 42` and an anonymous default function or class
            // are still exports; the symbol has no name, so the manifest
            // spells it `default`.
            entries.insert("default".to_owned());
        }
    }
    if !exported {
        return Err(unsupported(
            Language::TypeScript,
            "the module has no `export` declaration",
        ));
    }
    if entries.is_empty() && wildcard {
        return Err(unsupported(
            Language::TypeScript,
            "the module only re-exports another module",
        ));
    }
    Ok(entries)
}

/// Read `a, b as c` from an export list.
fn typescript_export_list(list: &str, entries: &mut BTreeSet<String>) {
    for part in list.split(',') {
        let part = part.trim();
        let part = part.strip_prefix("type ").unwrap_or(part).trim();
        if part.is_empty() {
            continue;
        }
        let exported = part
            .rsplit_once(" as ")
            .map_or(part, |(_, exported)| exported.trim());
        if let Some((name, _)) = read_identifier(exported) {
            entries.insert(name.to_owned());
        }
    }
}

/// The name an `export` declaration introduces, when it introduces one.
fn typescript_declared_name(text: &str) -> Option<&str> {
    let (token, tail) = split_word(text);
    match token {
        "async" | "abstract" => typescript_declared_name(tail),
        "function" => {
            let tail = tail.trim_start().strip_prefix('*').unwrap_or(tail);
            read_identifier(tail).map(|(name, _)| name)
        }
        "class" | "interface" | "type" | "enum" | "namespace" | "module" => {
            read_identifier(tail).map(|(name, _)| name)
        }
        "const" | "let" | "var" => {
            let after = tail.trim_start();
            if let Some(after) = after.strip_prefix("enum ") {
                return read_identifier(after).map(|(name, _)| name);
            }
            read_identifier(after).map(|(name, _)| name)
        }
        _ => None,
    }
}

/// Replace TypeScript comments with spaces, preserving lines and strings.
fn strip_typescript_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    while let Some(ch) = chars.next() {
        if let Some(q) = quote {
            out.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '\'' | '"' | '`' => {
                quote = Some(ch);
                out.push(ch);
            }
            '/' if chars.peek() == Some(&'/') => {
                chars.next();
                for next in chars.by_ref() {
                    if next == '\n' {
                        out.push('\n');
                        break;
                    }
                }
            }
            '/' if chars.peek() == Some(&'*') => {
                chars.next();
                let mut previous = '\0';
                for next in chars.by_ref() {
                    if next == '\n' {
                        out.push('\n');
                    }
                    if previous == '*' && next == '/' {
                        break;
                    }
                    previous = next;
                }
                out.push(' ');
            }
            _ => out.push(ch),
        }
    }
    out
}

// Luau ---------------------------------------------------------------------

/// Read the keys of the table a module returns.
///
/// `return { open = open }` is read directly. `return Module`, where `Module`
/// is a table declared in the file, also reads `function Module.open()`,
/// `Module.open = ...` and `Module["open"] = ...`. A module that returns no
/// table has no manifest; `return {}` is an explicit empty one.
fn parse_luau(text: &str) -> Result<BTreeSet<String>, ManifestError> {
    let text = strip_luau_comments(text);
    let Some((line, value)) = luau_module_return(&text) else {
        return Err(unsupported(
            Language::Luau,
            "the module returns no exported table",
        ));
    };
    let value = value.trim_start();
    if value.starts_with('{') {
        return luau_table_keys(value, line);
    }
    let Some((name, _)) = read_identifier(value) else {
        return Err(unsupported(
            Language::Luau,
            "the module returns no exported table",
        ));
    };
    let mut entries = BTreeSet::new();
    let mut declared = false;
    if let Some((table_line, table)) = luau_table_assignment(&text, name) {
        declared = true;
        entries.extend(luau_table_keys(table, table_line)?);
    }
    entries.extend(luau_members(&text, name));
    if entries.is_empty() && !declared {
        return Err(unsupported(
            Language::Luau,
            format!("the module returns `{name}`, which is not a table it declares"),
        ));
    }
    Ok(entries)
}

/// The module-level `return` line, and its value text.
fn luau_module_return(text: &str) -> Option<(usize, &str)> {
    for (index, raw) in text.lines().enumerate() {
        let Some(rest) = raw.strip_prefix("return") else {
            continue;
        };
        if rest.is_empty() || rest.starts_with(char::is_whitespace) {
            return Some((index + 1, rest.trim_start()));
        }
    }
    None
}

/// The table literal assigned to `name`, and the line it starts on.
fn luau_table_assignment<'a>(text: &'a str, name: &str) -> Option<(usize, &'a str)> {
    for (index, raw) in text.lines().enumerate() {
        let line = raw.trim();
        let line = line.strip_prefix("local ").unwrap_or(line);
        let Some(rest) = line.strip_prefix(name) else {
            continue;
        };
        let rest = rest.trim_start();
        let Some(rest) = rest.strip_prefix('=') else {
            continue;
        };
        let rest = rest.trim_start();
        if rest.starts_with('{') {
            return Some((index + 1, rest));
        }
    }
    None
}

/// Read the named keys of one table literal.
fn luau_table_keys(text: &str, line: usize) -> Result<BTreeSet<String>, ManifestError> {
    let mut entries = BTreeSet::new();
    let mut depth = 0usize;
    let mut field = String::new();
    for ch in text.chars() {
        match ch {
            '{' | '(' | '[' => {
                depth += 1;
                if depth > 1 {
                    field.push(ch);
                }
            }
            '}' | ')' | ']' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    if let Some(key) = luau_field_key(&field) {
                        entries.insert(key);
                    }
                    return Ok(entries);
                }
                field.push(ch);
            }
            ',' if depth == 1 => {
                if let Some(key) = luau_field_key(&field) {
                    entries.insert(key);
                }
                field.clear();
            }
            _ => {
                if depth >= 1 {
                    field.push(ch);
                }
            }
        }
    }
    Err(malformed(
        Language::Luau,
        Some(line),
        "the exported table is not closed",
    ))
}

/// The key of one table field, when the field is `key = value`.
fn luau_field_key(field: &str) -> Option<String> {
    let field = field.trim();
    if let Some(rest) = field.strip_prefix('[') {
        let (name, rest) = quoted_string(rest)?;
        let rest = rest.trim_start();
        let rest = rest.strip_prefix(']')?.trim_start();
        return rest.starts_with('=').then_some(name);
    }
    let (name, rest) = read_identifier(field)?;
    rest.trim_start().starts_with('=').then(|| name.to_owned())
}

/// Member assignments on the returned table.
fn luau_members(text: &str, name: &str) -> BTreeSet<String> {
    let mut entries = BTreeSet::new();
    for raw in text.lines() {
        let line = raw.trim();
        let line = line.strip_prefix("local ").unwrap_or(line);
        let line = line.strip_prefix("function ").unwrap_or(line);
        let Some(rest) = line.strip_prefix(name) else {
            continue;
        };
        let rest = rest.trim_start();
        if let Some(after) = rest.strip_prefix('.').or_else(|| rest.strip_prefix(':')) {
            if let Some((member, rest)) = read_identifier(after) {
                let rest = rest.trim_start();
                if rest.starts_with('(') || rest.starts_with('=') {
                    entries.insert(member.to_owned());
                }
            }
        } else if let Some(after) = rest.strip_prefix('[')
            && let Some((member, rest)) = quoted_string(after)
        {
            let rest = rest.trim_start();
            if rest.starts_with(']') && rest[1..].trim_start().starts_with('=') {
                entries.insert(member);
            }
        }
    }
    entries
}

/// Replace Luau comments with spaces, preserving lines and strings.
fn strip_luau_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    while let Some(ch) = chars.next() {
        if let Some(q) = quote {
            out.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '\'' | '"' => {
                quote = Some(ch);
                out.push(ch);
            }
            '-' if chars.peek() == Some(&'-') => {
                chars.next();
                let block = chars.peek() == Some(&'[') && {
                    chars.next();
                    chars.peek() == Some(&'[')
                };
                if block {
                    chars.next();
                    let mut previous = '\0';
                    for next in chars.by_ref() {
                        if next == '\n' {
                            out.push('\n');
                        }
                        if previous == ']' && next == ']' {
                            break;
                        }
                        previous = next;
                    }
                    out.push(' ');
                    continue;
                }
                for next in chars.by_ref() {
                    if next == '\n' {
                        out.push('\n');
                        break;
                    }
                }
            }
            _ => out.push(ch),
        }
    }
    out
}

// Shared -------------------------------------------------------------------

/// One identifier from the language's identifier grammar.
fn read_identifier(text: &str) -> Option<(&str, &str)> {
    let text = text.trim_start();
    let mut chars = text.char_indices();
    let (_, first) = chars.next()?;
    if !(first.is_alphabetic() || first == '_' || first == '$') {
        return None;
    }
    let mut end = first.len_utf8();
    for (index, ch) in chars {
        if ch.is_alphanumeric() || ch == '_' || ch == '$' {
            end = index + ch.len_utf8();
        } else {
            break;
        }
    }
    Some((&text[..end], &text[end..]))
}

/// One single- or triple-quoted string literal, and the text after it.
fn quoted_string(text: &str) -> Option<(String, &str)> {
    let text = text.trim_start();
    let quote = text.chars().next()?;
    if quote != '\'' && quote != '"' {
        return None;
    }
    let triple = format!("{quote}{quote}{quote}");
    if let Some(body) = text.strip_prefix(&triple) {
        let end = body.find(&triple)?;
        let rest = &body[end + triple.len()..];
        return Some((unescape(&body[..end]), rest));
    }
    let body = &text[quote.len_utf8()..];
    let mut escaped = false;
    for (index, ch) in body.char_indices() {
        if escaped {
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == quote {
            let end = quote.len_utf8() + index;
            return Some((unescape(&body[..index]), &body[end..]));
        }
    }
    None
}

/// Resolve the escape sequences a manifest name can contain.
fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        if let Some(next) = chars.next() {
            out.push(match next {
                'n' => '\n',
                'r' => '\r',
                't' => '\t',
                other => other,
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    //! The manifest tests. Every name begins `manifest_` so the item's evidence
    //! command (`cargo test -- manifest_`) selects exactly this module.

    use std::cell::RefCell;
    use std::error::Error;
    use std::path::Path as FsPath;

    use crate::replen_graph::{ProjectKey, SymbolRef};

    use crate::replen_coverage::hash::Language;
    use crate::replen_coverage::policy::{Policy, Provenance, Target, TargetShape, Tier};

    use super::{Invocation, Manifest, ManifestErrorKind, RustApi, ToolFailure, ToolRunner};

    type Test = Result<(), Box<dyn Error>>;

    /// The manifest fixtures.
    const ROOT: &str = concat!(
        concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-coverage"),
        "/../../fixtures/coverage/manifest"
    );

    /// One committed fixture.
    fn fixture(name: &str) -> Result<String, Box<dyn Error>> {
        let path = FsPath::new(ROOT).join(name);
        std::fs::read_to_string(&path)
            .map_err(|error| format!("{}: {error}", path.display()).into())
    }

    /// The project every fixture belongs to.
    fn project() -> Result<ProjectKey, Box<dyn Error>> {
        Ok(ProjectKey::parse("kernel")?)
    }

    /// A symbol in the fixture project.
    fn symbol(path: &str, qualified: &str) -> Result<SymbolRef, Box<dyn Error>> {
        let project = project()?;
        Ok(SymbolRef::new(&project, format!("{path}#{qualified}"))?)
    }

    /// A manifest from one fixture.
    fn manifest(language: Language, name: &str) -> Result<Manifest, Box<dyn Error>> {
        let project = project()?;
        Ok(Manifest::parse(language, &project, &fixture(name)?)?)
    }

    /// A runner that records the invocation and returns a fixed answer.
    struct FakeRunner {
        invocation: RefCell<Option<Invocation>>,
        answer: Result<String, ToolFailure>,
    }

    impl FakeRunner {
        fn new(answer: Result<String, ToolFailure>) -> Self {
            Self {
                invocation: RefCell::new(None),
                answer,
            }
        }

        fn invocation(&self) -> Result<Invocation, Box<dyn Error>> {
            self.invocation
                .borrow()
                .clone()
                .ok_or_else(|| "the runner was not invoked".into())
        }
    }

    impl ToolRunner for FakeRunner {
        fn run(&self, invocation: &Invocation) -> Result<String, ToolFailure> {
            *self.invocation.borrow_mut() = Some(invocation.clone());
            self.answer.clone()
        }
    }

    #[test]
    fn manifest_rust_reads_cargo_public_api_output() -> Test {
        let manifest = manifest(Language::Rust, "rust.txt")?;
        let entries: Vec<&str> = manifest.entries().collect();
        assert_eq!(
            entries,
            [
                "kernel",
                "kernel::DEFAULT_LANES",
                "kernel::Kernel",
                "kernel::Kernel::hidden_generic",
                "kernel::Kernel::name",
                "kernel::Kernel::spawn",
                "kernel::Kernel::wait",
                "kernel::open",
            ]
        );
        assert!(!entries.contains(&"PublicKernel"));
        Ok(())
    }

    #[test]
    fn manifest_rust_pub_use_alias_names_the_underlying_definition() -> Test {
        // The fixture's `pub use kernel::Kernel as PublicKernel` is a
        // re-export, not a second item. The graph keys the definition, so the
        // definition is the entry and the alias is not.
        let manifest = manifest(Language::Rust, "rust.txt")?;
        let entries: Vec<&str> = manifest.entries().collect();
        assert!(entries.contains(&"kernel::Kernel"));
        assert!(!entries.contains(&"PublicKernel"));
        assert!(manifest.contains(&symbol("crates/kernel/src/lib.rs", "Kernel")?));
        assert!(!manifest.contains(&symbol("crates/kernel/src/lib.rs", "PublicKernel")?));
        Ok(())
    }

    #[test]
    fn manifest_rust_manifest_comes_from_the_tool_seam() -> Test {
        let output = fixture("rust.txt")?;
        let runner = FakeRunner::new(Ok(output));
        let api = RustApi::new(project()?, "/workspace", "replen-kernel");
        let manifest = api.extract(&runner)?;
        assert_eq!(manifest.language(), Language::Rust);
        assert!(manifest.contains(&symbol("crates/kernel/src/lib.rs", "Kernel::wait")?));
        let invocation = runner.invocation()?;
        assert_eq!(invocation.program(), "cargo");
        assert_eq!(
            invocation
                .arguments()
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join(" "),
            "public-api --package replen-kernel --simplified"
        );
        assert_eq!(invocation.directory(), FsPath::new("/workspace"));
        Ok(())
    }

    #[test]
    fn manifest_cpp_reads_the_public_header_list() -> Test {
        let manifest = manifest(Language::Cpp, "headers.txt")?;
        assert_eq!(manifest.len(), 2);
        let public = symbol("include/kernel/kernel.hpp", "kernel::Kernel::wait")?;
        let private = symbol("src/kernel.cc", "kernel::Kernel::wait")?;
        assert!(manifest.contains(&public));
        assert!(!manifest.contains(&private));
        Ok(())
    }

    #[test]
    fn manifest_cpp_header_list_has_one_typed_input() -> Test {
        let project = project()?;
        let headers = [
            "include/kernel/kernel.hpp".to_owned(),
            "include/kernel/handle.hpp".to_owned(),
        ];
        let typed = Manifest::from_cpp_headers(&project, &headers)?;
        assert_eq!(typed, manifest(Language::Cpp, "headers.txt")?);
        assert_eq!(
            typed,
            Manifest::parse(Language::Cpp, &project, &headers.join("\n"))?
        );
        let Err(error) = Manifest::from_cpp_headers(&project, &["/abs/a.hpp".to_owned()]) else {
            return Err("an absolute header path was accepted".into());
        };
        assert!(matches!(
            error.kind(),
            ManifestErrorKind::Malformed { line: Some(1), .. }
        ));
        assert_eq!(error.exit_code(), 1);
        let Err(error) = Manifest::from_cpp_headers(&project, &[]) else {
            return Err("an empty header list was read as a manifest".into());
        };
        assert!(matches!(
            error.kind(),
            ManifestErrorKind::Unsupported { .. }
        ));
        Ok(())
    }

    #[test]
    fn manifest_python_reads_all() -> Test {
        let manifest = manifest(Language::Python, "python.py")?;
        let entries: Vec<&str> = manifest.entries().collect();
        assert_eq!(entries, ["Kernel", "close", "open"]);
        assert!(manifest.contains(&symbol("pkg/api.py", "open")?));
        assert!(!manifest.contains(&symbol("pkg/api.py", "_hidden")?));
        Ok(())
    }

    #[test]
    fn manifest_python_rebinding_resets_all() -> Test {
        let project = project()?;
        let manifest = Manifest::parse(
            Language::Python,
            &project,
            "__all__ = [\"open\"]\n__all__ = [\"close\"]\n",
        )?;
        assert_eq!(manifest.entries().collect::<Vec<_>>(), ["close"]);
        assert!(!manifest.contains(&symbol("pkg/api.py", "open")?));
        Ok(())
    }

    #[test]
    fn manifest_python_augmented_all_unions() -> Test {
        let project = project()?;
        let manifest = Manifest::parse(
            Language::Python,
            &project,
            "__all__ = [\"open\"]\n__all__ += [\"close\"]\n",
        )?;
        assert_eq!(manifest.entries().collect::<Vec<_>>(), ["close", "open"]);
        Ok(())
    }

    #[test]
    fn manifest_python_torn_all_is_malformed() -> Test {
        let Err(error) =
            Manifest::parse(Language::Python, &project()?, "__all__ = ['a'] + other\n")
        else {
            return Err("a torn `__all__` was read as a manifest".into());
        };
        assert!(matches!(
            error.kind(),
            ManifestErrorKind::Malformed { line: Some(1), .. }
        ));
        assert_eq!(error.exit_code(), 1);
        Ok(())
    }

    #[test]
    fn manifest_typescript_reads_the_exports() -> Test {
        let manifest = manifest(Language::TypeScript, "typescript.ts")?;
        let entries: Vec<&str> = manifest.entries().collect();
        assert_eq!(
            entries,
            [
                "Config",
                "DEFAULT_LANES",
                "Handle",
                "Kernel",
                "Mode",
                "boot",
                "close",
                "open",
                "openPath",
            ]
        );
        assert!(manifest.contains(&symbol("web/api.ts", "open")?));
        assert!(!manifest.contains(&symbol("web/api.ts", "hidden")?));
        Ok(())
    }

    #[test]
    fn manifest_typescript_namespace_reexport_is_a_named_export() -> Test {
        let project = project()?;
        let manifest = Manifest::parse(
            Language::TypeScript,
            &project,
            "export * as kernel from \"./kernel\";\n",
        )?;
        assert_eq!(manifest.entries().collect::<Vec<_>>(), ["kernel"]);
        assert!(manifest.contains(&symbol("web/api.ts", "kernel")?));
        Ok(())
    }

    #[test]
    fn manifest_typescript_wildcard_only_reexport_refuses() -> Test {
        let project = project()?;
        for text in ["export * from \"./kernel\";\n", "export = Kernel;\n"] {
            let Err(error) = Manifest::parse(Language::TypeScript, &project, text) else {
                return Err(format!("`{text}` was read as a manifest").into());
            };
            assert!(matches!(
                error.kind(),
                ManifestErrorKind::Unsupported { .. }
            ));
            assert_eq!(error.exit_code(), 2);
        }
        Ok(())
    }

    #[test]
    fn manifest_typescript_anonymous_default_records_default() -> Test {
        let project = project()?;
        for text in ["export default function () {}\n", "export default 42;\n"] {
            let manifest = Manifest::parse(Language::TypeScript, &project, text)?;
            assert_eq!(
                manifest.entries().collect::<Vec<_>>(),
                ["default"],
                "{text}"
            );
        }
        Ok(())
    }

    #[test]
    fn manifest_luau_reads_the_exported_table() -> Test {
        let manifest = manifest(Language::Luau, "luau.luau")?;
        let entries: Vec<&str> = manifest.entries().collect();
        assert_eq!(entries, ["close", "open", "spawn", "wait"]);
        assert!(manifest.contains(&symbol("src/api.luau", "open")?));
        assert!(!manifest.contains(&symbol("src/api.luau", "hidden")?));
        Ok(())
    }

    #[test]
    fn manifest_missing_tool_is_cannot_run_not_an_empty_api() -> Test {
        let runner = FakeRunner::new(Err(ToolFailure::MissingTool {
            program: "cargo".to_owned(),
        }));
        let api = RustApi::new(project()?, "/workspace", "replen-kernel");
        let Err(error) = api.extract(&runner) else {
            return Err("a missing tool was read as an empty public API".into());
        };
        assert_eq!(error.exit_code(), 2);
        assert!(error.is_cannot_run());
        assert!(matches!(
            error.kind(),
            ManifestErrorKind::MissingTool { command } if command.contains("cargo public-api")
        ));
        let invocation = runner.invocation()?;
        assert_eq!(invocation.program(), "cargo");
        assert_eq!(invocation.arguments()[0], "public-api");
        Ok(())
    }

    #[test]
    fn manifest_tool_failure_is_cannot_run() -> Test {
        let runner = FakeRunner::new(Err(ToolFailure::CannotRun {
            detail: "exit 101: rustdoc failed".to_owned(),
        }));
        let api = RustApi::new(project()?, "/workspace", "replen-kernel");
        let Err(error) = api.extract(&runner) else {
            return Err("a failed tool was read as an empty public API".into());
        };
        assert_eq!(error.exit_code(), 2);
        assert!(matches!(
            error.kind(),
            ManifestErrorKind::CannotRun { command, detail }
                if command.contains("cargo public-api") && detail.contains("rustdoc")
        ));
        Ok(())
    }

    #[test]
    fn manifest_unsupported_language_is_a_typed_refusal() -> Test {
        let Err(error) = Manifest::parse(Language::Glsl, &project()?, "void main() {}\n") else {
            return Err("glsl has no manifest rule".into());
        };
        assert_eq!(error.language(), Language::Glsl);
        assert!(matches!(
            error.kind(),
            ManifestErrorKind::Unsupported { reason } if reason.contains("glsl")
        ));
        assert_eq!(error.exit_code(), 2);
        Ok(())
    }

    #[test]
    fn manifest_absent_manifest_is_not_an_empty_one() -> Test {
        let Err(error) = Manifest::parse(Language::Python, &project()?, "def open(): pass\n")
        else {
            return Err("a module without __all__ was read as a manifest".into());
        };
        assert!(matches!(
            error.kind(),
            ManifestErrorKind::Unsupported { reason } if reason.contains("__all__")
        ));
        let Err(error) = Manifest::parse(Language::Luau, &project()?, "-- no exports\n") else {
            return Err("a module without a returned table was read as a manifest".into());
        };
        assert!(matches!(
            error.kind(),
            ManifestErrorKind::Unsupported { .. }
        ));
        let Err(error) = Manifest::parse(Language::Cpp, &project()?, "# no headers\n") else {
            return Err("an empty header list was read as a manifest".into());
        };
        assert!(matches!(
            error.kind(),
            ManifestErrorKind::Unsupported { .. }
        ));
        Ok(())
    }

    #[test]
    fn manifest_explicit_empty_is_a_manifest() -> Test {
        let project = project()?;
        assert!(Manifest::parse(Language::Python, &project, "__all__ = []\n")?.is_empty());
        assert!(Manifest::parse(Language::Luau, &project, "return {}\n")?.is_empty());
        assert!(Manifest::parse(Language::Rust, &project, "impl kernel::Kernel\n")?.is_empty());
        Ok(())
    }

    #[test]
    fn manifest_pub_alone_is_not_proof_of_the_public_api() -> Test {
        let source = fixture("rust-source.rs")?;
        assert!(source.contains("pub fn hidden"));
        let manifest = manifest(Language::Rust, "rust.txt")?;
        let hidden = symbol("crates/kernel/src/lib.rs", "hidden")?;
        let open = symbol("crates/kernel/src/lib.rs", "open")?;
        assert!(!manifest.contains(&hidden));
        assert!(manifest.contains(&open));
        Ok(())
    }

    #[test]
    fn manifest_policy_tier_reads_the_manifest_and_no_other_list() -> Test {
        let path = concat!(
            concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-coverage"),
            "/../../fixtures/coverage/policy/valid.toml"
        );
        let text = std::fs::read_to_string(path)?;
        let policy = Policy::parse(&text, "fixtures/coverage/policy/valid.toml")?;
        let manifest = manifest(Language::Rust, "rust.txt")?;
        let open = symbol("crates/kernel/src/lib.rs", "open")?;
        let hidden = symbol("crates/kernel/src/lib.rs", "hidden")?;
        let target = |symbol| Target {
            path: "crates/kernel/src/lib.rs",
            shape: TargetShape::Symbol,
            category: None,
            provenance: Provenance::Authored,
            symbol: Some(symbol),
        };
        assert_eq!(policy.tier(&target(&open), &manifest)?, Tier::High);
        assert_eq!(policy.tier(&target(&hidden), &manifest)?, Tier::Low);
        Ok(())
    }

    #[test]
    fn manifest_malformed_text_is_refused_with_its_line() -> Test {
        let Err(error) = Manifest::parse(Language::Cpp, &project()?, "include/a.hpp\n/abs/a.hpp\n")
        else {
            return Err("an absolute path was accepted".into());
        };
        assert!(matches!(
            error.kind(),
            ManifestErrorKind::Malformed { line: Some(2), .. }
        ));
        assert_eq!(error.exit_code(), 1);
        let Err(error) = Manifest::parse(Language::Python, &project()?, "__all__ = [open]\n")
        else {
            return Err("a bare name was accepted in `__all__`".into());
        };
        assert!(matches!(
            error.kind(),
            ManifestErrorKind::Malformed { line: Some(1), .. }
        ));
        Ok(())
    }
}
