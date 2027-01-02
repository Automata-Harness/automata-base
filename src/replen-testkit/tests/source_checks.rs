//! The source discipline that catches the accidents the runtime guards cannot
//! see.
//!
//! [`replen_base::replen_testkit::NoNetwork`] counts what goes through [`replen_base::replen_testkit::Net`], and
//! [`replen_base::replen_testkit::NoClock`] panics when `SystemClock` is read. Neither can stop
//! a raw `std::net::TcpStream::connect` or a direct `SystemTime::now` written
//! into a testkit file: safe Rust cannot intercept either. This file is the
//! other half of the claim, and it is deterministic by construction -- it reads
//! the crate's own sources and fails the suite when an ordinary spelling of a
//! forbidden name appears where it does not belong.
//!
//! It is a guardrail against accident, not containment: a crate outside this
//! tree is out of its reach. What it guarantees is narrower and worth having:
//! *this* crate cannot grow a second ordinary socket path, or a wall-clock read
//! in a test, without a red suite.
//!
//! The scanner is a real one, not a line-prefix filter. It tracks block
//! comments (nested, as Rust allows), string and character literals, and
//! doc-comment code: backtick fences and `CommonMark` indented code blocks alike.
//! A line prefix is not enough: code after the `*/` that closes a block comment
//! is a call site, a `//` inside a string starts nothing, and rustdoc compiles
//! and runs both a `///` fence and an indented `///` block. All are scanned as
//! code here, while prose in a comment is not.
//!
//! Doc text is read from `///` and `//!` comments only. Rustdoc also reads the
//! attribute spelling `#[doc = "..."]`, whose string body is not a comment;
//! rather than decode every literal spelling, the scan refuses a `#[doc]`
//! attribute that sits on one code line, `#[doc(hidden)]` included and
//! whitespace between its tokens allowed. That is one rule to enforce instead
//! of a second markdown reader to get wrong. An attribute split by a comment or
//! a newline is an accepted limit, listed below.
//!
//! # What the accident scope covers
//!
//! - The ordinary `std::net` spelling outside the shim (`src/net.rs`) and the
//!   required real-listener control in `tests/guards.rs`.
//! - One ordinary `TcpStream::connect` / `<TcpStream>::connect` site line: the
//!   policy-gated handle in `Net::with`. A second ordinary spelling on another
//!   line reds.
//! - A fenced or four-space-indented `///` doctest, and a simple one-line
//!   `#[doc = "..."]` attribute fence.
//! - The TOML target roots: a `[[bin]]`, `[[test]]`, `[[bench]]` or
//!   `[[example]]` target in table, inline-array or dotted-key form, a
//!   `package.build` path and a `lib.path`.
//! - An ordinary `use ... as` or `type ... = ...TcpStream` alias, including the
//!   parenthesized, line-split and spaced-`::` spellings.
//! - A clock read outside the clock adapter and the two fixture-naming
//!   functions, including inside either fixture module's `#[cfg(test)] mod
//!   tests`.
//! - The guard file and the near-miss pin: deleting `tests/guards.rs` reds, and
//!   `tests/quirks.rs` pins `Quirk::all()` to a written-out golden label list
//!   and the `exhibited_by` near-miss table to its exact cases.
//!
//! # Accepted limits
//!
//! These are deliberate evasions, not accidents. None is tested: a test that
//! asserts a hole would guard the defect.
//!
//! - A fully qualified `<std::net::TcpStream>::connect`.
//! - Two connects on one line: sites are deduplicated by line.
//! - `r#connect` and `r#TcpStream`: raw identifiers do not match the needles.
//! - A `/** */` block doc comment.
//! - A `#[doc]` attribute split by a comment or a newline.
//! - A spaced `std :: net`.
//! - Macro, `include!` and `#[path]` indirection to a file outside `src/` and
//!   `tests/`.
//!
//! The actual boundary is Landlock in `replen-sandbox-exec` and the permission
//! broker; this check catches accidents.
//!
//! # What is scanned
//!
//! [`rust_files`] walks this crate's `src/` and `tests/` trees. A different
//! target root would sit outside the walk, so a test below refuses a
//! `build.rs`, a `benches/` or `examples/` directory, a `[[bin]]`, `[[test]]`,
//! `[[bench]]` or `[[example]]` target in any TOML spelling, a `package.build`
//! path and a `lib.path`. The scope is this crate, not the workspace.
//!
//! The walk is the boundary: a file a `#[path]` or `include!` pulls in from
//! outside `src/` and `tests/` is not one of the scanned files. Nothing here can
//! see it, and this module does not claim otherwise.
//!
//! The needles are built with `concat!` so this file does not match itself.

use std::iter::Peekable;
use std::path::{Path, PathBuf};
use std::str::CharIndices;

/// The shim module, allowed to name the standard library's network types.
const SHIM: &str = "src/net.rs";

/// The one guard test that binds a real listener.
///
/// It is required, not merely allowlisted: deleting it used to leave the source
/// checks green because the shim's own imports met the old `sanctioned >= 2`
/// floor. Its control line is what proves the shim opens a real socket when the
/// policy allows it.
const GUARD_FILE: &str = "tests/guards.rs";

/// The control line [`GUARD_FILE`] must carry: a real listener bind.
const GUARD_CONTROL: &str = concat!("TcpListener::", "bind");

/// Whether a code line carries a doc attribute in the ordinary spelling.
///
/// Rustdoc reads `#[doc = "..."]` as doc text, and a fence inside one is a
/// doctest. The scanner reads doc text from `///` and `//!` comments only: an
/// attribute's string body is not a comment, and a refusal is one spelling to
/// enforce rather than a second literal decoder to get wrong. An attribute
/// whose tokens all sit on one code line is refused, `#[doc(hidden)]`
/// included, and whitespace between the tokens (`# [ doc = ... ]`) does not
/// hide it. A `doc = ...` nested in `cfg_attr` is refused with it. An
/// attribute split by a comment or a newline is an accepted limit: see the
/// module docs.
fn doc_attribute(code: &str) -> bool {
    let mut from = 0_usize;
    while let Some(found) = code[from..].find('#') {
        let at = from.saturating_add(found);
        let rest = code[at.saturating_add(1)..].trim_start();
        let rest = rest.strip_prefix('!').map_or(rest, str::trim_start);
        if let Some(body) = rest.strip_prefix('[') {
            let own = body.trim_start().strip_prefix("doc");
            if own.is_some_and(|after| {
                after.starts_with(|ch: char| !ch.is_alphanumeric() && ch != '_')
            }) {
                return true;
            }
            if keyword_end(body, "doc").is_some_and(|end| body[end..].trim_start().starts_with('='))
            {
                return true;
            }
        }
        from = at.saturating_add(1);
    }
    false
}

/// The clock adapter, allowed to read the host clock throughout its file.
const CLOCK_ADAPTER: &str = "src/clock.rs";

/// The two fixture-naming functions allowed to read the clock.
///
/// The exemption is the function, not the file. Both modules also carry a
/// `#[cfg(test)] mod tests`, and a whole-file exemption let a host-clock read
/// added to either test module pass. The signature prefix is pinned as well, so
/// renaming the naming function reds.
const CLOCK_FIXTURES: &[(&str, &str)] = &[
    ("src/tempdir.rs", "pub fn new("),
    ("src/socket.rs", "pub fn new("),
];

/// The one import the two fixture modules may use to reach the clock.
///
/// Built in pieces so this file does not match itself.
const CLOCK_IMPORT: &str = concat!("use std", "::time::{", "System", "Time, UNIX_EPOCH};");

/// A floor on the scan, so a broken walk cannot pass by reading nothing.
const MIN_FILES: usize = 20;

fn root() -> &'static Path {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-testkit"))
}

fn rust_files() -> Vec<PathBuf> {
    let mut files = Vec::new();
    for directory in ["src", "tests"] {
        walk(&root().join(directory), &mut files);
    }
    files.sort();
    files
}

fn walk(directory: &Path, files: &mut Vec<PathBuf>) {
    let entries = std::fs::read_dir(directory)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", directory.display()));
    for entry in entries {
        let entry =
            entry.unwrap_or_else(|error| panic!("cannot list {}: {error}", directory.display()));
        let path = entry.path();
        let kind = entry
            .file_type()
            .unwrap_or_else(|error| panic!("cannot stat {}: {error}", path.display()));
        if kind.is_dir() {
            walk(&path, files);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            files.push(path);
        }
    }
}

fn relative(path: &Path) -> String {
    path.strip_prefix(root())
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()))
}

/// The manifest target root outside the walk, if one is declared.
///
/// [`rust_files`] walks `src/` and `tests/`; every other root Cargo compiles
/// sits outside it. The dangerous shapes are a `[[bin]]` (which Cargo also runs
/// as a test target), a `[[test]]`, `[[bench]]` or `[[example]]` target, a
/// `package.build` path and a `lib.path`. The manifest is **parsed as TOML**,
/// not read line by line: `bin = [{ path = ... }]`, `lib = { path = ... }` and
/// `lib.path = ...` declare the same target as the table form, and a line
/// scanner read none of them. The manifest is data so the probe below can feed
/// it a hostile one without the real tree ever carrying the target.
fn target_root_offence(manifest: &str) -> Option<String> {
    let document: toml::Table = match manifest.parse() {
        Ok(document) => document,
        Err(error) => {
            return Some(format!(
                "Cargo.toml is not valid TOML ({error}); the source scan cannot read its target \
                 roots and will not guess at them"
            ));
        }
    };
    for target in ["bin", "test", "bench", "example"] {
        let declared = document.get(target).is_some_and(
            |value| !matches!(value, toml::Value::Array(entries) if entries.is_empty()),
        );
        if declared {
            return Some(format!(
                "Cargo.toml declares a `{target}` target (table, inline array or dotted key). \
                 The source scan walks src/ and tests/ only; widen rust_files() before using one."
            ));
        }
    }
    if document
        .get("package")
        .and_then(toml::Value::as_table)
        .and_then(|package| package.get("build"))
        .is_some_and(|build| !matches!(build, toml::Value::Boolean(false)))
    {
        return Some(
            "Cargo.toml sets `package.build`. A build script outside the root is compiled and \
             run; widen rust_files() before using one."
                .to_owned(),
        );
    }
    if document
        .get("lib")
        .and_then(toml::Value::as_table)
        .is_some_and(|lib| lib.contains_key("path"))
    {
        return Some(
            "Cargo.toml sets `lib.path`. The library root must stay in src/; widen rust_files() \
             before moving it."
                .to_owned(),
        );
    }
    None
}

/// The scan covers exactly the crate's declared Rust target roots.
///
/// [`rust_files`] walks `src/` and `tests/`. Every other target root Cargo
/// allows -- a `build.rs`, a `benches/` or `examples/` directory, a `bin`,
/// `test`, `bench` or `example` target in any TOML spelling, a
/// `package.build` path, or a `lib.path` -- would sit outside that walk, so
/// this test refuses one until the walk is widened. The module docs state the
/// scope; this test keeps it from drifting silently.
#[test]
fn the_scan_roots_are_the_declared_target_roots() {
    for absent in ["build.rs", "benches", "examples"] {
        assert!(
            !root().join(absent).exists(),
            "the source scan walks src/ and tests/ only; add {absent} to rust_files() \
             before using it"
        );
    }
    assert!(
        !root().join("Cargo.toml").exists(),
        "the testkit module must not carry a nested Cargo manifest; the root package manifest owns targets"
    );
}

/// Each target root the walk cannot see is refused, with a plain control.
#[test]
fn a_target_root_outside_the_walk_is_refused() {
    let cases: [(&str, &str, bool); 12] = [
        (
            "a plain manifest",
            "[package]\nname = \"probe\"\nbuild = false\n",
            false,
        ),
        (
            "a quoted build key",
            "[package]\nname = \"probe\"\n\"build\" = \"tools/build.rs\"\n",
            true,
        ),
        (
            "a quoted [lib] table",
            "[package]\nname = \"probe\"\n\n[\"lib\"]\npath = \"tools/lib_probe.rs\"\n",
            true,
        ),
        (
            "a [[bin]] path",
            "[package]\nname = \"probe\"\n\n[[bin]]\nname = \"probe\"\npath = \"tools/scan_probe.rs\"\n",
            true,
        ),
        (
            "a manifest build path",
            "[package]\nname = \"probe\"\nbuild = \"tools/build.rs\"\n",
            true,
        ),
        (
            "a [lib] path",
            "[package]\nname = \"probe\"\n\n[lib]\npath = \"tools/lib_probe.rs\"\n",
            true,
        ),
        (
            "a [[test]] path",
            "[package]\nname = \"probe\"\n\n[[test]]\nname = \"probe\"\npath = \"tools/test_probe.rs\"\n",
            true,
        ),
        (
            "an inline bin array",
            "bin = [{ name = \"scan_probe\", path = \"tools/scan_probe.rs\" }]\n[package]\nname = \"probe\"\n",
            true,
        ),
        (
            "an inline test array",
            "test = [{ name = \"probe\", path = \"tools/test_probe.rs\" }]\n[package]\nname = \"probe\"\n",
            true,
        ),
        (
            "an inline [lib] table",
            "lib = { path = \"tools/lib_probe.rs\" }\n[package]\nname = \"probe\"\n",
            true,
        ),
        (
            "a dotted lib path",
            "lib.path = \"tools/lib_probe.rs\"\n[package]\nname = \"probe\"\n",
            true,
        ),
        (
            "an empty inline target array",
            "bin = []\n[package]\nname = \"probe\"\n",
            false,
        ),
    ];
    for (label, manifest, should_refuse) in cases {
        assert_eq!(
            target_root_offence(manifest).is_some(),
            should_refuse,
            "the target-root guard misclassified: {label}"
        );
    }
}

// ------------------------------------------------------------------- scanner

/// Every line's code portions, with the line's zero-based index.
///
/// A line that yields no code is omitted. The index is the line's position in
/// `text`, so a caller can name it in a failure message.
fn code_lines(text: &str) -> Vec<(usize, String)> {
    let mut scanner = Scanner::default();
    let mut lines = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let code = scanner.line(line);
        if !code.trim().is_empty() {
            lines.push((index, code));
        }
    }
    lines
}

/// What the scanner is inside of at a character boundary.
#[derive(Clone, Copy, Debug, Default)]
enum StringState {
    /// Ordinary code.
    #[default]
    Outside,
    /// A normal `"..."` string, where a backslash escapes the next character.
    Normal,
    /// A raw string closed by `"` followed by this many `#`s.
    Raw(usize),
}

/// A small Rust lexer, enough to tell code from comments.
///
/// It is not a parser: it tracks block-comment depth, normal and raw strings,
/// character literals, and doc-comment fences. Those are exactly the states
/// that decide whether a forbidden name is a call site or prose.
#[derive(Debug, Default)]
struct Scanner {
    block_comment: usize,
    string: StringState,
    /// The backtick width of an open doc-comment fence.
    fence: Option<usize>,
}

/// Whether a fragment is a doc-comment body or ordinary code.
#[derive(Clone, Copy)]
enum DocMode {
    Doc,
    Code,
}

impl Scanner {
    /// Scan one line, returning its code portions.
    fn line(&mut self, line: &str) -> String {
        let mut code = String::new();
        self.scan_fragment(line, &mut code, DocMode::Doc);
        code
    }

    /// Scan one fragment as code, skipping comments and literal contents.
    ///
    /// `doc` is on for a real source line, where `///` and `//!` open a doctest
    /// fence; a doctest fence body is scanned with it off, so a `//` inside the
    /// fence is an ordinary comment rather than a nested doc comment.
    fn scan_fragment(&mut self, line: &str, code: &mut String, doc: DocMode) {
        let mut chars = line.char_indices().peekable();
        while let Some((offset, ch)) = chars.next() {
            if self.block_comment > 0 {
                self.scan_block_comment(ch, &mut chars);
            } else if matches!(self.string, StringState::Outside) {
                if !self.scan_code(line, offset, ch, &mut chars, code, doc) {
                    break;
                }
            } else {
                self.scan_string(ch, &mut chars);
            }
        }
    }

    /// Feed one doc-comment body into the fence state.
    ///
    /// The markers are structure, not code. A fenced body is code: rustdoc
    /// compiles and runs it, so a forbidden name there is a real call site, and
    /// its own comments and strings are scanned like any other code. So is a
    /// `CommonMark` indented code block (four spaces, or a tab, after the
    /// conventional space rustdoc strips): it is equally a doctest, and
    /// scanning only fences let one hide a call.
    fn push_doc(&mut self, body: &str, code: &mut String) {
        let trimmed = body.trim_start();
        if let Some(width) = self.fence {
            if backtick_width(trimmed) >= width {
                self.fence = None;
            } else {
                self.scan_fragment(body, code, DocMode::Code);
            }
            return;
        }
        // Up to three spaces may indent a fence; four make an indented code
        // block. The order matters: `    ```` is code that contains backticks,
        // not a fence.
        let indentation = body.len().saturating_sub(trimmed.len());
        if body.starts_with('\t') || indentation >= 4 {
            self.scan_fragment(body, code, DocMode::Code);
            return;
        }
        let width = backtick_width(trimmed);
        if width >= 3 {
            self.fence = Some(width);
        }
    }

    /// Scan one character of a block comment.
    fn scan_block_comment(&mut self, ch: char, chars: &mut Peekable<CharIndices<'_>>) {
        match (ch, chars.peek().map(|(_, next)| *next)) {
            ('/', Some('*')) => {
                chars.next();
                self.block_comment = self.block_comment.saturating_add(1);
            }
            ('*', Some('/')) => {
                chars.next();
                self.block_comment = self.block_comment.saturating_sub(1);
            }
            _ => {}
        }
    }

    /// Scan one character of a string literal.
    ///
    /// The literal's contents are skipped, never appended: a call site written
    /// inside a string is text, not code, and a check that scans it reds on a
    /// file that merely mentions the forbidden name.
    fn scan_string(&mut self, ch: char, chars: &mut Peekable<CharIndices<'_>>) {
        match self.string {
            StringState::Outside => {}
            StringState::Normal => {
                if ch == '\\' {
                    chars.next();
                } else if ch == '"' {
                    self.string = StringState::Outside;
                }
            }
            StringState::Raw(hashes) => {
                if ch == '"' {
                    let mut closed = 0_usize;
                    while closed < hashes {
                        if let Some((_, '#')) = chars.peek() {
                            chars.next();
                            closed = closed.saturating_add(1);
                        } else {
                            break;
                        }
                    }
                    if closed == hashes {
                        self.string = StringState::Outside;
                    }
                }
            }
        }
    }

    /// Scan one character at code position.
    ///
    /// Returns `false` when the rest of the line is a line comment, so the
    /// caller can stop without rescanning the comment as code.
    fn scan_code(
        &mut self,
        line: &str,
        offset: usize,
        ch: char,
        chars: &mut Peekable<CharIndices<'_>>,
        code: &mut String,
        doc: DocMode,
    ) -> bool {
        match ch {
            '"' => {
                code.push(ch);
                self.string = StringState::Normal;
            }
            '\'' => Self::scan_char_literal(line, offset, chars, code),
            '/' => match chars.peek().map(|(_, next)| *next) {
                Some('/') => {
                    chars.next();
                    if matches!(doc, DocMode::Doc)
                        && let Some(body) = doc_body(&line[offset.saturating_add(2)..])
                    {
                        self.push_doc(body, code);
                    }
                    return false;
                }
                Some('*') => {
                    chars.next();
                    self.block_comment = 1;
                }
                _ => code.push(ch),
            },
            'r' | 'b' => {
                if !self.scan_raw_string(line, offset, ch, chars) {
                    code.push(ch);
                }
            }
            _ => code.push(ch),
        }
        true
    }

    /// Skip a character literal so its quote cannot be read as a string's.
    ///
    /// A `'` that is not a character literal is a lifetime (`'static`, `'_`),
    /// and is left in the code where it belongs.
    fn scan_char_literal(
        line: &str,
        offset: usize,
        chars: &mut Peekable<CharIndices<'_>>,
        code: &mut String,
    ) {
        let Some(length) = char_literal_len(line, offset) else {
            code.push('\'');
            return;
        };
        let end = offset.saturating_add(length);
        while chars.peek().is_some_and(|(next, _)| *next < end) {
            chars.next();
        }
    }

    /// Enter a raw string at `offset`, if one starts there.
    ///
    /// Returns `false` when the character is ordinary code; a `b"..."` byte
    /// string is left for the normal-string rule, which starts at its quote.
    fn scan_raw_string(
        &mut self,
        line: &str,
        offset: usize,
        first: char,
        chars: &mut Peekable<CharIndices<'_>>,
    ) -> bool {
        let Some(hashes) = raw_string_start(line, offset) else {
            return false;
        };
        let prefix = if first == 'b' { 2 } else { 1 };
        let opening = offset
            .saturating_add(prefix)
            .saturating_add(hashes)
            .saturating_add(1);
        while chars.peek().is_some_and(|(next, _)| *next < opening) {
            chars.next();
        }
        self.string = StringState::Raw(hashes);
        true
    }
}

/// The markdown body of a `///` or `//!` comment, given the text after `//`.
///
/// `////` is a plain comment, not a doc comment, so it is refused here. Rustdoc
/// removes at most one space between the marker and the text; the indentation
/// that remains is what decides whether the body is an indented code block.
fn doc_body(rest: &str) -> Option<&str> {
    let body = if let Some(body) = rest.strip_prefix('/') {
        if body.starts_with('/') {
            return None;
        }
        body
    } else {
        rest.strip_prefix('!')?
    };
    Some(body.strip_prefix(' ').unwrap_or(body))
}

/// How many backticks `body` starts with.
fn backtick_width(body: &str) -> usize {
    body.bytes().take_while(|byte| *byte == b'`').count()
}

/// The hash count of a raw string starting at `offset`, if one does.
fn raw_string_start(line: &str, offset: usize) -> Option<usize> {
    let rest = &line[offset..];
    let after_prefix = if let Some(rest) = rest.strip_prefix("br") {
        rest
    } else {
        rest.strip_prefix('r')?
    };
    let mut hashes = 0_usize;
    for ch in after_prefix.chars() {
        match ch {
            '#' => hashes = hashes.saturating_add(1),
            '"' => return Some(hashes),
            _ => return None,
        }
    }
    None
}

/// The byte length of the character literal starting at `offset`, if the `'`
/// there starts one rather than a lifetime.
fn char_literal_len(line: &str, offset: usize) -> Option<usize> {
    let rest = &line[offset.saturating_add(1)..];
    let mut chars = rest.chars();
    let first = chars.next()?;
    if first == '\\' {
        let mut length = 1_usize; // the backslash
        let escaped = chars.next()?;
        length = length.saturating_add(escaped.len_utf8());
        for ch in chars {
            length = length.saturating_add(ch.len_utf8());
            if ch == '\'' {
                return Some(1_usize.saturating_add(length));
            }
        }
        return None;
    }
    let second = chars.next()?;
    (second == '\'').then_some(1_usize.saturating_add(first.len_utf8()) + 1)
}

// -------------------------------------------------------------- network rule

/// The network offence a file set commits, if any.
///
/// The files are data so the scanner probes below can prove the rule reds
/// without the real tree ever containing a forbidden call.
fn net_offence(files: &[(String, String)]) -> Option<String> {
    let needle = concat!("std", "::net");
    let mut shim_lines = 0_usize;
    let mut guard = false;
    let mut guard_lines = 0_usize;
    let mut guard_control = false;

    for (name, text) in files {
        if name == GUARD_FILE {
            guard = true;
            guard_control = code_lines(text)
                .iter()
                .any(|(_, code)| code.contains(GUARD_CONTROL));
        }
        for (line, code) in code_lines(text) {
            if doc_attribute(&code) {
                return Some(format!(
                    "{name}:{} names a `#[doc]` attribute. The scanner reads doc text from \
                     `///` and `//!` comments only; the attribute spelling is refused because \
                     its string body is not a comment, and a doctest hidden in one would not be \
                     scanned.",
                    line.saturating_add(1)
                ));
            }
            if !code.contains(needle) {
                continue;
            }
            let allowed = match name.as_str() {
                SHIM => {
                    shim_lines = shim_lines.saturating_add(1);
                    true
                }
                GUARD_FILE if code.contains("TcpListener") => {
                    guard_lines = guard_lines.saturating_add(1);
                    true
                }
                _ => false,
            };
            if !allowed {
                return Some(format!(
                    "{name}:{} names {needle}. The only sanctioned uses are the shim module ({SHIM}) \
                     and the real-listener import in {GUARD_FILE}; a test that reaches the network \
                     must go through `Net`.",
                    line.saturating_add(1)
                ));
            }
        }
    }

    if shim_lines == 0 {
        return Some(format!(
            "the scan found no sanctioned network line in {SHIM}; it is not reading the shim"
        ));
    }
    if !guard {
        return Some(format!(
            "{GUARD_FILE} is required and was not scanned. It is the real-listener control that \
             proves the shim is not a function that always says no."
        ));
    }
    if guard_lines == 0 {
        return Some(format!(
            "{GUARD_FILE} must carry the sanctioned {needle} import for its listener; the control \
             cannot be compiled without it"
        ));
    }
    if !guard_control {
        return Some(format!(
            "{GUARD_FILE} must bind a real listener (`{GUARD_CONTROL}`); deleting the control \
             leaves only tests that expect a refusal"
        ));
    }
    None
}

/// No testkit file outside the shim may name the ordinary `std::net` spelling.
///
/// This is the check the mutation "insert `TcpStream::connect` into
/// `TempWorkspace::fixture`" has to fail: the ordinary `use std::net` (or the
/// qualified path) that the insertion needs is refused here before any test
/// runs. A spaced `std :: net` is an accepted limit; see the module docs.
#[test]
fn std_net_is_confined_to_the_shim_and_the_guard_file() {
    let files = rust_files();
    assert!(
        files.len() >= MIN_FILES,
        "the scan found {} files, fewer than the floor of {MIN_FILES}; it is not reading the crate",
        files.len()
    );
    let data: Vec<(String, String)> = files
        .iter()
        .map(|file| (relative(file), read(file)))
        .collect();
    if let Some(offence) = net_offence(&data) {
        panic!("{offence}");
    }
}

/// The scanner must tell code from prose, and a string from a call site.
///
/// This is the committed half of the probe: with a line-prefix filter, the
/// red cases pass and the green controls stay green, so the test reds. A string
/// literal's contents are text: it may name the forbidden call without becoming
/// one, in ordinary code and in a doctest fence alike.
#[test]
fn the_scanner_tells_code_from_prose() {
    let needle = concat!("std", "::net");
    let connect = concat!("TcpStream::", "connect");
    let call = format!("{needle}::{connect}(\"127.0.0.1:1\")");
    let cases: [(&str, String, bool); 11] = [
        (
            "code before a line comment",
            format!("let _ = {call}; // the comment starts here\n"),
            true,
        ),
        (
            "code after a block-comment close",
            format!("/* prose */ let _ = {call};\n"),
            true,
        ),
        (
            "a doc-comment code fence",
            format!("/// ```\n/// let _ = {call};\n/// ```\n"),
            true,
        ),
        (
            "prose in comments",
            format!("// let _ = {call};\n/* let _ = {call}; */\n/// let _ = {call};\n"),
            false,
        ),
        (
            "a string literal",
            format!("let _ = r#\"{call}\"#;\n"),
            false,
        ),
        (
            "a string literal in a doc-comment code fence",
            format!("/// ```\n/// let _ = r#\"{call}\"#;\n/// ```\n"),
            false,
        ),
        (
            "an indented doc-comment code block",
            format!("///     let _ = {call};\n"),
            true,
        ),
        (
            "a doc attribute fence",
            format!("#[doc = \"```\"]\n#[doc = r#\"let _ = {call};\"#]\n#[doc = \"```\"]\n"),
            true,
        ),
        (
            "indented prose in a doc comment",
            format!("///    the name {needle} is prose here, not a call site\n"),
            false,
        ),
        (
            "a doc attribute with spaced tokens",
            format!(
                "# [ doc = \"```\" ]\n# [ doc = r#\"let _ = {call};\"# ]\n# [ doc = \"```\" ]\n"
            ),
            true,
        ),
        (
            "a doc attribute nested in cfg_attr",
            format!("#[cfg_attr(all(), doc = r#\"let _ = {call};\"#)]\n"),
            true,
        ),
    ];
    for (label, text, should_red) in cases {
        let mut files = allowed_net_files();
        files.push((String::from("src/workspace.rs"), text));
        assert_eq!(
            net_offence(&files).is_some(),
            should_red,
            "the scanner misclassified: {label}"
        );
    }
}

/// The real-listener control is required, not merely allowlisted.
///
/// Deleting `tests/guards.rs` leaves only the shim's own imports, and deleting
/// its bind leaves a file whose import proves nothing.
#[test]
fn the_real_listener_control_is_required() {
    let mut files = allowed_net_files();
    files.retain(|(name, _)| name.as_str() != GUARD_FILE);
    assert!(
        net_offence(&files).is_some(),
        "deleting the guard file must red the network check"
    );

    let needle = concat!("std", "::net");
    let mut files = allowed_net_files();
    files.retain(|(name, _)| name.as_str() != GUARD_FILE);
    files.push((
        String::from(GUARD_FILE),
        format!("use {needle}::TcpListener;\n"),
    ));
    assert!(
        net_offence(&files).is_some(),
        "a guard file without its listener bind must red the network check"
    );
}

/// The synthetic shim and guard file [`net_offence`] needs to reach a candidate.
fn allowed_net_files() -> Vec<(String, String)> {
    let needle = concat!("std", "::net");
    vec![
        (
            String::from(SHIM),
            format!("use {needle}::{{TcpStream}};\n"),
        ),
        (
            String::from(GUARD_FILE),
            format!("use {needle}::TcpListener;\nfn control() {{ let _ = {GUARD_CONTROL}; }}\n"),
        ),
    ]
}

/// The source files of the crate, as `(relative name, text)` pairs.
fn source_files() -> Vec<(String, String)> {
    rust_files()
        .iter()
        .map(|file| (relative(file), read(file)))
        .collect()
}

/// The byte offset just past `keyword` where it is a whole word.
///
/// A word is bounded by anything that cannot continue an identifier, so `use`
/// matches in `use std::net` but not in `unused`, and `type` matches in
/// `type S` but not in `prototype`.
fn keyword_end(code: &str, keyword: &str) -> Option<usize> {
    let mut from = 0_usize;
    while let Some(found) = code[from..].find(keyword) {
        let start = from.saturating_add(found);
        let end = start.saturating_add(keyword.len());
        let boundary = |ch: Option<char>| ch.is_none_or(|ch| !ch.is_alphanumeric() && ch != '_');
        if boundary(code[..start].chars().next_back()) && boundary(code[end..].chars().next()) {
            return Some(end);
        }
        from = end;
    }
    None
}

/// Whether a use declaration's body aliases `TcpStream`.
///
/// `use std::net::TcpStream as S` is the shape that hides a `S::connect` from
/// the site count. A cast is not an alias: the marker is the `as` of a use
/// declaration whose left side names `TcpStream`, so `value as i32` is not
/// misclassified. The body may be a continuation, so the declaration can break
/// between `TcpStream` and `as`.
fn alias_in_use_body(body: &str, needle: &str) -> bool {
    let mut previous: Option<&str> = None;
    for word in body.split_whitespace() {
        if word == "as" && previous.is_some_and(|word| word.ends_with(needle)) {
            return true;
        }
        previous = Some(word);
    }
    false
}

/// The text with balanced parentheses around it removed, repeatedly.
///
/// `type S = (TcpStream)` is the same alias as `type S = TcpStream`, and
/// rustfmt keeps the parentheses. Only a pair that encloses the whole text is
/// stripped, and only when the inner text's parentheses balance: `(TcpStream,)`
/// and `fn(...) -> ...` are left alone.
fn strip_balanced_parens(text: &str) -> &str {
    let mut text = text.trim();
    loop {
        let Some(inner) = text
            .strip_prefix('(')
            .and_then(|rest| rest.strip_suffix(')'))
        else {
            return text;
        };
        let mut depth = 0_usize;
        let mut balanced = true;
        for ch in inner.chars() {
            match ch {
                '(' => depth = depth.saturating_add(1),
                ')' => {
                    if depth == 0 {
                        balanced = false;
                        break;
                    }
                    depth = depth.saturating_sub(1);
                }
                _ => {}
            }
        }
        if !balanced || depth != 0 {
            return text;
        }
        text = inner.trim();
    }
}

/// Whether a type-alias right-hand side is an ordinary path to `TcpStream`.
///
/// `type S = std::net::TcpStream` and `type S = TcpStream` make `S::connect`
/// a second site. So does the parenthesized spelling, and whitespace around the
/// `::` separators, because the compiler ignores both. A function-pointer
/// alias such as the shim's
/// `type Dial = fn(SocketAddr) -> io::Result<TcpStream>` is not one: its right
/// side ends in `>`, and `Dial::connect` does not exist. A raw
/// `r#TcpStream` is an accepted limit, listed in the module docs.
fn rhs_names_tcp_stream(rhs: &str, needle: &str) -> bool {
    let rhs = rhs.split(';').next().unwrap_or(rhs);
    let compact: String = strip_balanced_parens(rhs)
        .chars()
        .filter(|ch| !ch.is_whitespace())
        .collect();
    compact == needle || compact.ends_with(&format!("::{needle}"))
}

/// Whether a `type` declaration's accumulated body aliases `TcpStream`
/// in the ordinary spelling.
///
/// The body is everything after the `type` keyword, so the declaration may
/// break between `type` and its name, or around the `=`.
fn type_body_names_tcp_stream(body: &str, needle: &str) -> bool {
    body.split_once('=')
        .is_some_and(|(_, rhs)| rhs_names_tcp_stream(rhs, needle))
}

/// Every ordinary `TcpStream` alias the files declare, as `file:line`.
fn alias_offences(files: &[(String, String)]) -> Vec<String> {
    let needle = concat!("Tcp", "Stream");
    let mut found = Vec::new();
    for (name, text) in files {
        let mut use_body: Option<String> = None;
        let mut type_body: Option<String> = None;
        for (index, code) in code_lines(text) {
            let mut alias = false;
            if let Some(body) = use_body.as_mut() {
                body.push(' ');
                body.push_str(&code);
                alias = alias_in_use_body(body, needle);
                if code.contains(';') {
                    use_body = None;
                }
            } else if let Some(use_end) = keyword_end(&code, "use") {
                let body = code[use_end..].to_owned();
                alias = alias_in_use_body(&body, needle);
                if !body.contains(';') {
                    use_body = Some(body);
                }
            }
            if let Some(body) = type_body.as_mut() {
                body.push(' ');
                body.push_str(&code);
                if type_body_names_tcp_stream(body, needle) {
                    alias = true;
                }
                if code.contains(';') {
                    type_body = None;
                }
            } else if let Some(after_type) = keyword_end(&code, "type") {
                let body = code[after_type..].to_owned();
                if type_body_names_tcp_stream(&body, needle) {
                    alias = true;
                }
                if !code.contains(';') {
                    type_body = Some(body);
                }
            }
            if alias {
                found.push(format!("{name}:{}", index.saturating_add(1)));
            }
        }
    }
    found
}

/// The ordinary spellings of a `TcpStream::connect` site.
///
/// `<TcpStream>::connect` is the qualified form of the same path and compiles
/// to the same call. A needle that only knew the plain spelling missed it, so
/// both are searched; the plain form is a substring of the qualified one only
/// when the `>` is absent, so the two cannot double-count one site. A fully
/// qualified `<std::net::TcpStream>::connect` and `r#connect` are accepted
/// limits, listed in the module docs.
const CONNECT_NEEDLES: [&str; 2] = [
    concat!("TcpStream::", "connect"),
    concat!("<Tcp", "Stream>::connect"),
];

/// Every ordinary `TcpStream::connect` site in `text`, as zero-based line
/// indices.
///
/// The code portions of the lines are joined with their whitespace removed, so
/// a path split between lines (`TcpStream::` then `connect`) or written with
/// spaces around `::` is still one site. Rust allows whitespace between tokens,
/// and comments are whitespace the scanner already dropped, so the join cannot
/// invent a call the compiler would not see. A line may carry more than one
/// spelling; the result is sorted and deduplicated by line, so two connects on
/// one line are an accepted limit.
fn connect_sites(text: &str) -> Vec<usize> {
    let mut joined = String::new();
    let mut starts: Vec<(usize, usize)> = Vec::new();
    for (index, code) in code_lines(text) {
        starts.push((joined.len(), index));
        joined.extend(code.chars().filter(|ch| !ch.is_whitespace()));
    }
    let mut sites = Vec::new();
    for needle in CONNECT_NEEDLES {
        let mut from = 0_usize;
        while let Some(found) = joined[from..].find(needle) {
            let at = from.saturating_add(found);
            let line = starts
                .iter()
                .rev()
                .find(|(offset, _)| *offset <= at)
                .map_or(0, |(_, index)| *index);
            sites.push(line);
            from = at.saturating_add(needle.len());
        }
    }
    sites.sort_unstable();
    sites.dedup();
    sites
}

/// There is one ordinary TCP connect site line in the crate, and it is
/// `Net::with`.
///
/// The shim's policy decides whether the stored connect site is reached; a
/// second ordinary `TcpStream::connect` / `<TcpStream>::connect` spelling on
/// another line -- in a test, in a module, or written straight into the
/// `Policy::Deny` arm -- reds here. Whitespace between the path's tokens is
/// joined out, so `TcpStream::` at the end of a line and `connect` at the
/// start of the next are the same site to this scan as to the compiler. An
/// ordinary `TcpStream` alias is refused too: an alias hides the second site
/// from this scan. Two connects on one line are an accepted limit; see the
/// module docs.
#[test]
fn the_tcp_connect_site_is_unique_and_named_with() {
    let needle = concat!("TcpStream::", "connect");
    let alias_needle = concat!("Tcp", "Stream");
    let files = source_files();
    let aliases = alias_offences(&files);
    let sites: Vec<(String, usize, String)> = files
        .iter()
        .flat_map(|(name, text)| {
            connect_sites(text)
                .into_iter()
                .map(|index| (name.clone(), index, text.clone()))
        })
        .collect();
    assert!(
        aliases.is_empty(),
        "a `{alias_needle}` alias hides the one connect site; found {aliases:?}"
    );
    assert_eq!(
        sites.len(),
        1,
        "there must be exactly one `{needle}` site, found {:?}",
        sites
            .iter()
            .map(|(name, line, _)| format!("{name}:{}", line.saturating_add(1)))
            .collect::<Vec<_>>()
    );

    let Some((name, index, text)) = sites.first() else {
        panic!("there must be exactly one `{needle}` site");
    };
    assert_eq!(
        name, "src/net.rs",
        "the one connect site belongs in the shim module"
    );
    let lines: Vec<&str> = text.lines().collect();
    let owner = lines
        .get(..=*index)
        .and_then(|lines| {
            lines
                .iter()
                .rev()
                .map(|line| line.trim_start())
                .find(|line| {
                    line.starts_with("fn ")
                        || line.starts_with("pub fn ")
                        || line.starts_with("const fn ")
                })
        })
        .unwrap_or("<no function>");
    assert!(
        owner.starts_with("pub fn with("),
        "the connect site must be inside `Net::with`, found {owner:?}"
    );
}

/// An ordinary `TcpStream` alias is refused, and a cast beside an import is
/// not.
///
/// `type S = std::net::TcpStream; S::connect(...)` leaves the site count at one
/// because `S::connect` does not spell `TcpStream::connect`; the alias
/// declaration is the thing refused. The cast control is the advisory shape:
/// `" as "` alone is not an alias marker, only a `use` or a `type` declaration
/// is. A raw `r#TcpStream` alias is an accepted limit; see the module docs.
#[test]
fn a_tcp_stream_alias_is_refused() {
    let needle = concat!("Tcp", "Stream");
    let cases: [(&str, String, bool); 10] = [
        (
            "a type alias used for a connect",
            format!("type S = std::net::{needle};\nlet _ = S::connect(\"127.0.0.1:1\");\n"),
            true,
        ),
        (
            "a type alias split across lines",
            format!("type S =\n    std::net::{needle};\nlet _ = S::connect(\"127.0.0.1:1\");\n"),
            true,
        ),
        (
            "a use alias",
            format!("use std::net::{needle} as S;\nlet _ = S::connect(\"127.0.0.1:1\");\n"),
            true,
        ),
        (
            "a use alias split before `as`",
            format!("use std::net::{needle}\n    as S;\nlet _ = S::connect(\"127.0.0.1:1\");\n"),
            true,
        ),
        (
            "a parenthesized type alias",
            format!("type S = (std::net::{needle});\nlet _ = S::connect(\"127.0.0.1:1\");\n"),
            true,
        ),
        (
            "a parenthesized type alias split across lines",
            format!("type S =\n    (std::net::{needle});\nlet _ = S::connect(\"127.0.0.1:1\");\n"),
            true,
        ),
        (
            "a type alias spaced around the path separators",
            format!("type S = ( std :: net :: {needle} );\nlet _ = S::connect(\"127.0.0.1:1\");\n"),
            true,
        ),
        (
            "a type keyword split from its name",
            format!("type\nS = (std::net::{needle});\nlet _ = S::connect(\"127.0.0.1:1\");\n"),
            true,
        ),
        (
            "a cast on a line that names TcpStream",
            format!("fn cast(_stream: {needle}, value: u8) -> i32 {{ value as i32 }}\n"),
            false,
        ),
        (
            "the shim's function-pointer alias",
            format!("type Dial = fn(SocketAddr) -> io::Result<{needle}>;\n"),
            false,
        ),
    ];
    for (label, text, should_refuse) in cases {
        let files = vec![(String::from("src/net.rs"), text)];
        assert_eq!(
            !alias_offences(&files).is_empty(),
            should_refuse,
            "the alias detector misclassified: {label}"
        );
    }
}

/// The connect-site scanner knows the `<TcpStream>`-qualified and split
/// spellings.
///
/// `<TcpStream>::connect` calls the same function as `TcpStream::connect`, and
/// a path may break between its tokens; both are one site. A string literal is
/// still text, not a call. A fully qualified `<std::net::TcpStream>::connect`
/// is an accepted limit; see the module docs.
#[test]
fn a_qualified_or_split_connect_is_still_a_site() {
    let qualified = concat!("<Tcp", "Stream>::connect");
    let split = "TcpStream::\n    connect(\"127.0.0.1:1\");\n";
    let spac = "TcpStream :: connect(\"127.0.0.1:1\");\n";
    let quoted = format!("let _ = r#\"{qualified}(\"127.0.0.1:1\");\"#;\n");
    for (label, text) in [
        (
            "the qualified form",
            format!("let _ = {qualified}(\"127.0.0.1:1\");\n"),
        ),
        ("a path split across lines", split.to_owned()),
        ("spaces around the separators", spac.to_owned()),
    ] {
        assert_eq!(
            connect_sites(&text),
            vec![0],
            "the connect-site scanner missed {label}"
        );
    }
    assert!(
        connect_sites(&quoted).is_empty(),
        "a string literal is text, not a site"
    );
}

// ---------------------------------------------------------------- clock rule

/// Whether `name` may name the platform clock on the line at `index`.
fn clock_allowed(name: &str, index: usize, code: &str, text: &str) -> bool {
    if name == CLOCK_ADAPTER {
        return true;
    }
    if code.trim() == CLOCK_IMPORT && CLOCK_FIXTURES.iter().any(|(file, _)| *file == name) {
        return true;
    }
    let lines: Vec<&str> = text.lines().collect();
    let owner = lines
        .get(..=index)
        .and_then(|lines| {
            lines
                .iter()
                .rev()
                .map(|line| line.trim_start())
                .find(|line| {
                    line.starts_with("fn ")
                        || line.starts_with("pub fn ")
                        || line.starts_with("const fn ")
                })
        })
        .unwrap_or("<no function>");
    CLOCK_FIXTURES
        .iter()
        .any(|(file, function)| *file == name && owner.starts_with(function))
}

/// The clock offence one file commits, if any.
fn clock_offence(name: &str, text: &str) -> Option<String> {
    let names = [concat!("std", "::time"), concat!("System", "Time")];
    for (index, code) in code_lines(text) {
        if !names.iter().any(|needle| code.contains(needle)) {
            continue;
        }
        if !clock_allowed(name, index, &code, text) {
            return Some(format!(
                "{name}:{} names the platform clock. Only {CLOCK_ADAPTER} (the adapter) and the \
                 two fixture-naming functions ({}) may: a test or a run must take the injected \
                 `FakeClock`, and a read added to either module's test module reds here.",
                index.saturating_add(1),
                CLOCK_FIXTURES
                    .iter()
                    .map(|(file, function)| format!("{file}:{function}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
    }
    None
}

/// No test and no module outside the adapter may name the platform clock in
/// the ordinary spelling.
///
/// `NoClock` catches a `SystemClock` wiring bug at runtime; this check catches
/// the other reach into the host clock, `std::time::SystemTime::now`, which safe
/// Rust cannot intercept. A determinism run that folds it into its state is a
/// red suite here. The fixture exemption is the naming function, not the file:
/// both fixture modules carry a `#[cfg(test)] mod tests`. Macro,
/// `include!` and `#[path]` indirection is an accepted limit; see the module
/// docs.
#[test]
fn the_wall_clock_is_confined_to_the_adapter_and_fixture_naming() {
    let names = [concat!("std", "::time"), concat!("System", "Time")];
    let mut found = 0_usize;
    for file in rust_files() {
        let name = relative(&file);
        let text = read(&file);
        found = found.saturating_add(
            code_lines(&text)
                .iter()
                .filter(|(_, code)| names.iter().any(|needle| code.contains(needle)))
                .count(),
        );
        if let Some(offence) = clock_offence(&name, &text) {
            panic!("{offence}");
        }
    }
    assert!(
        found >= 3,
        "the scan found no sanctioned clock line; check that it reads the adapter and the two \
         fixture modules"
    );
}

/// A clock read in either fixture's test module must red.
///
/// The control is the same read inside the fixture-naming function, which is
/// the one the exemption is named for.
#[test]
fn a_clock_read_in_a_fixture_test_module_is_refused() {
    let clock = concat!("System", "Time");
    for fixture in ["src/tempdir.rs", "src/socket.rs"] {
        let text = format!(
            "{}\n\npub fn new() {{\n    let _ = {clock}::now();\n}}\n\n#[cfg(test)]\nmod tests {{\n    #[test]\n    fn leaked() {{\n        let _ = {clock}::now();\n    }}\n}}\n",
            clock_import()
        );
        assert!(
            clock_offence(fixture, &text).is_some(),
            "a clock read in {fixture}'s test module must be refused"
        );

        let text = format!(
            "{}\n\npub fn new() {{\n    let _ = {clock}::now();\n}}\n",
            clock_import()
        );
        assert!(
            clock_offence(fixture, &text).is_none(),
            "the fixture's own naming read is sanctioned in {fixture}"
        );
    }
}

/// The exact import the fixture modules use, built once so the probe and the
/// rule cannot disagree about it.
const fn clock_import() -> &'static str {
    CLOCK_IMPORT
}
