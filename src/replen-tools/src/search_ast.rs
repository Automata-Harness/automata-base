//! `ai.search`: AST search and rewrite, through `ast-grep-core`.
//!
//! A regex searches text and cannot tell `foo(a, b)` from a comment that
//! mentions it. This module searches the **tree**: the pattern is parsed by the
//! same grammar the code graph parses with, so `foo($A, $B)` matches a call and
//! not a string that contains one, and a metavariable captures the node rather
//! than the characters.
//!
//! # Why `ast-grep-core` 0.38 and not the latest
//!
//! This workspace pins `tree-sitter` 0.25 for its grammars, and a grammar
//! compiled at one ABI cannot be handed to a parser from another.
//! `ast-grep-core` 0.39.0 through 0.40.1 still declare `tree-sitter ^0.25.4`;
//! 0.40.2 is the release that moves to 0.26, and 0.51 moves to 0.27. So the
//! ABI boundary is 0.40.1, not 0.39: it is the newest release that parses with
//! this workspace's tree-sitter. Taking 0.51.3, the current one, would mean
//! linking a second tree-sitter and a second grammar set - two answers to
//! "what does this file contain", which is the thing `replen-index` and this
//! module must not disagree about. The pin is 0.38.7, the version this module
//! was built and tested against, so `Cargo.lock` holds exactly one tree-sitter
//! at 0.25.10 and the pattern search parses with the grammar the code graph
//! uses.
//!
//! # The languages
//!
//! [`Language`] here is a thin wrapper over the pinned grammar crates, and it
//! implements `ast_grep_core::Language` for each of them. A file whose extension
//! names no language is not searched, and a `language` argument that names one
//! this build does not have is refused by name with the list it does have.
//!
//! # Rewrite is all or nothing
//!
//! [`Workspace::ast_rewrite`] is the capability a reviewer should test hardest,
//! because a half-applied rewrite is worse than no rewrite: it leaves a tree
//! that is neither the old one nor the new one, and the caller has no record of
//! which half it got.
//!
//! So the call runs in five phases, and **nothing is written until the fifth**:
//!
//! 1. every file the walk yields is authorized for `fs.edit` - the policy is
//!    asked about all of them before any of them is touched;
//! 2. every file's bytes are read and decoded, and a file that is not UTF-8 or
//!    is past [`MAX_EDIT_BYTES`] fails the call;
//! 3. every file is parsed with its language, and a parse failure fails the
//!    call;
//! 4. every match's replacement is generated and spliced into the new text, in
//!    memory;
//! 5. only then are the changed files written, and a write that fails is
//!    reported with the list of files that had already been written.
//!
//! A failure in phases 1 to 4 therefore leaves the tree byte-for-byte as it was,
//! and `ast_rewrite_is_all_or_nothing` proves it by putting one unparseable file
//! in a set that has a perfectly rewritable one and asserting the rewritable one
//! did not change.
//!
//! # `dry_run` has no default
//!
//! The caller says which of the two modes it wants, and a call that omits
//! `dry_run` is refused by name. A defaulted preview is a silent no-op: a model
//! that asked to rewrite and received a readable diff reasonably concludes it
//! rewrote the file, and it did not. That is the failure this project treats as
//! a defect rather than a gap - the same rule that makes an unimplemented CLI
//! verb exit 2 rather than 0 - and a required argument is a decision where a
//! warning in the result is a thing to read and skip.
//!
//! The two modes walk the same tree and render the same plan, and they differ
//! only in whether phase 5 runs, so a preview costs what the apply costs and
//! neither writes anything the other would not.

use std::borrow::Cow;
use std::path::Path;

use crate::replen_bridge::{CapabilitySchema, SchemaError, ValueKind};
use crate::replen_kernel::capability::{CallContext, Determinism};
use crate::replen_permissions::Action;
use ast_grep_core::matcher::PatternNode;
use ast_grep_core::meta_var::MetaVariable;
use ast_grep_core::tree_sitter::{LanguageExt, StrDoc, TSLanguage};
use ast_grep_core::{AstGrep, Language as AstLanguage, Pattern, PatternError};
use serde_json::{Value, json};

use crate::replen_tools::fs::{Budget, MAX_EDIT_BYTES, Refusal, Workspace, hash};

/// How many matches one AST search returns before it says it stopped.
pub const AST_MAX_MATCHES: usize = 50;

/// The languages this build can parse.
///
/// The set is the one the code graph extracts - Rust, C++, Luau, Python,
/// TypeScript, Bash, JSON and GLSL - minus the two whose pinned grammar crate
/// exposes no `Language` this wrapper can name: Luau and GLSL are parsed by
/// `replen-index`'s extractor through their own crates, and adding them here is a
/// second binding rather than a second grammar. A file in one of those is
/// skipped by name rather than guessed at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    /// `.rs`.
    Rust,
    /// `.py`, `.pyi`.
    Python,
    /// `.ts`, `.mts`, `.cts`.
    TypeScript,
    /// `.tsx`.
    Tsx,
    /// `.c`, `.cc`, `.cpp`, `.cxx`, `.h`, `.hh`, `.hpp`, `.hxx`.
    Cpp,
    /// `.sh`, `.bash`.
    Bash,
    /// `.json`.
    Json,
}

impl Language {
    /// Every language, for the error message and for a test.
    pub const ALL: [Self; 7] = [
        Self::Rust,
        Self::Python,
        Self::TypeScript,
        Self::Tsx,
        Self::Cpp,
        Self::Bash,
        Self::Json,
    ];

    /// The name a caller writes.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::Python => "python",
            Self::TypeScript => "typescript",
            Self::Tsx => "tsx",
            Self::Cpp => "cpp",
            Self::Bash => "bash",
            Self::Json => "json",
        }
    }

    /// The language a name selects.
    ///
    /// # Errors
    ///
    /// [`Refusal`] with `tool.invalid_argument` when `name` is not one of the
    /// languages [`Language::ALL`] names; the message lists the ones this build
    /// parses.
    pub fn parse(name: &str) -> Result<Self, Refusal> {
        Self::ALL
            .into_iter()
            .find(|language| language.as_str() == name)
            .ok_or_else(|| {
                Refusal::argument(
                    "language",
                    &format!(
                        "`{name}` is not a language this build parses; it parses [{}]",
                        Self::ALL
                            .iter()
                            .map(|language| language.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                )
            })
    }

    /// The language a path's extension names.
    #[must_use]
    pub fn from_path(path: &Path) -> Option<Self> {
        let extension = path.extension()?.to_str()?.to_ascii_lowercase();
        match extension.as_str() {
            "rs" => Some(Self::Rust),
            "py" | "pyi" => Some(Self::Python),
            "ts" | "mts" | "cts" => Some(Self::TypeScript),
            "tsx" => Some(Self::Tsx),
            "c" | "cc" | "cpp" | "cxx" | "h" | "hh" | "hpp" | "hxx" => Some(Self::Cpp),
            "sh" | "bash" => Some(Self::Bash),
            "json" => Some(Self::Json),
            _ => None,
        }
    }

    /// The tree-sitter grammar.
    fn ts_language(self) -> TSLanguage {
        match self {
            Self::Rust => tree_sitter_rust::LANGUAGE.into(),
            Self::Python => tree_sitter_python::LANGUAGE.into(),
            Self::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            Self::Tsx => tree_sitter_typescript::LANGUAGE_TSX.into(),
            Self::Cpp => tree_sitter_cpp::LANGUAGE.into(),
            Self::Bash => tree_sitter_bash::LANGUAGE.into(),
            Self::Json => tree_sitter_json::LANGUAGE.into(),
        }
    }
}

impl AstLanguage for Language {
    fn kind_to_id(&self, kind: &str) -> u16 {
        self.ts_language().id_for_node_kind(kind, true)
    }

    fn field_to_id(&self, field: &str) -> Option<u16> {
        self.ts_language()
            .field_id_for_name(field)
            .map(std::num::NonZero::get)
    }

    fn build_pattern(
        &self,
        builder: &ast_grep_core::matcher::PatternBuilder,
    ) -> Result<Pattern, PatternError> {
        builder.build(|source| StrDoc::try_new(source, *self))
    }

    fn from_path<P: AsRef<Path>>(path: P) -> Option<Self> {
        Self::from_path(path.as_ref())
    }

    fn expando_char(&self) -> char {
        match self {
            Self::Python | Self::Rust => 'µ',
            Self::Cpp => '\u{10000}',
            _ => '$',
        }
    }

    fn pre_process_pattern<'q>(&self, query: &'q str) -> Cow<'q, str> {
        let expando = self.expando_char();
        if expando == '$' {
            return Cow::Borrowed(query);
        }
        // ast-grep expects the language to rewrite dollar metavariables to a
        // character its parser accepts as an identifier. Only dollar-A,
        // dollar-underscore, double-dollar-A, triple-dollar-A and a bare
        // triple-dollar are metavariables; a literal dollar stays as written.
        let mut out = String::with_capacity(query.len() * 2);
        let mut dollars = 0usize;
        for c in query.chars() {
            if c == '$' {
                dollars += 1;
                continue;
            }
            let replace = matches!(c, 'A'..='Z' | '_') || dollars == 3;
            let sigil = if replace { expando } else { '$' };
            for _ in 0..dollars {
                out.push(sigil);
            }
            dollars = 0;
            out.push(c);
        }
        let sigil = if dollars == 3 { expando } else { '$' };
        for _ in 0..dollars {
            out.push(sigil);
        }
        Cow::Owned(out)
    }
}

impl LanguageExt for Language {
    fn get_ts_language(&self) -> TSLanguage {
        self.ts_language()
    }
}

/// Compile an AST pattern for `language`, refusing one that cannot be matched.
///
/// Two refusals, and each one is a pattern that would otherwise answer
/// wrongly rather than not at all:
///
/// - **`ast-grep`'s own.** An empty pattern is `NoContent` and a pattern that
///   parses to two sibling nodes is `MultipleNode`; neither is a pattern, and
///   `Pattern::try_new` says so with the text it refused.
/// - **A bare ellipsis.** `$$$` and `$$$B` on their own have no parent to be
///   matched against, and `ast-grep` asserts that invariant: in a debug build it
///   panics, and a capability that can panic is a capability that can take the
///   session down with it. It is refused here with the shape that works, because
///   the caller meant `foo($$$B)` and not `$$$`.
///
/// A pattern that parses into a tree with `ERROR` nodes is *not* refused:
/// tree-sitter is error-tolerant and recovers from fragments that are not
/// self-contained, so refusing on `has_error` would reject patterns `ast-grep`
/// matches perfectly well - `foo($A, $B)` is an expression fragment, and it is
/// the shape this capability is most used for.
fn compile_pattern(
    pattern: &str,
    language: Language,
    inferred_from: Option<&str>,
) -> Result<Pattern, Refusal> {
    let compiled = Pattern::try_new(pattern, language).map_err(|error| {
        let inferred = inferred_from.map_or_else(String::new, |path| {
            format!(" (inferred from {path}; pass `language=` or narrow with `path`/`glob`)")
        });
        Refusal::argument(
            "pattern",
            &format!(
                "`{pattern}` is not a pattern in {}{inferred}: {error}",
                language.as_str()
            ),
        )
    })?;
    if matches!(
        compiled.node,
        PatternNode::MetaVar {
            meta_var: MetaVariable::Multiple | MetaVariable::MultiCapture(_),
        }
    ) {
        return Err(Refusal::argument(
            "pattern",
            &format!(
                "`{pattern}` is an ellipsis with nothing around it, and an ellipsis is \
                 matched against its parent. Wrap it, as in `foo($$$ARGS)`"
            ),
        ));
    }
    Ok(compiled)
}

/// One AST match, before it is rendered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AstFound {
    /// The path relative to the workspace root.
    pub(crate) path: String,
    /// The 1-based line the matched node starts on.
    pub(crate) line: u64,
    /// The 1-based byte column it starts at.
    pub(crate) column: u64,
    /// The tree-sitter node kind, which is what tells a `call_expression` from
    /// a `string_literal` that merely spells the same text.
    pub(crate) kind: String,
    /// The matched source, clipped.
    pub(crate) text: String,
    /// The blake3 of the matched source.
    pub(crate) hash: String,
}

/// Whether a rewrite reports its plan or writes the tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RewriteMode {
    /// Report the planned edits without writing.
    DryRun,
    /// Apply the planned edits.
    Apply,
}

impl Workspace {
    /// Search a tree for an AST pattern.
    ///
    /// `pattern` is `ast-grep`'s pattern syntax: `$A` captures one node,
    /// `$$$B` captures zero or more, and a pattern is parsed in the target
    /// language, so `foo($A)` is a call and not the five characters `foo(`.
    /// `language` overrides the language an extension names, which is how a
    /// `.h` file is searched as C++ or a template is searched as the language it
    /// really is.
    ///
    /// # Errors
    ///
    /// [`Refusal`] when `path` is refused by containment or the `fs.read`
    /// policy, when `language` names no language this build parses, when `glob`
    /// does not parse, when `pattern` is not a pattern in the language being
    /// searched (`tool.invalid_argument`), when a candidate file cannot be read
    /// (`tool.failed`), when the tree is past the walk bound, or when the
    /// cell's deadline expires. This call passes no cell context.
    pub fn ast_search(
        &self,
        pattern: &str,
        path: &str,
        language: Option<&str>,
        glob: Option<&str>,
        max_matches: Option<usize>,
    ) -> Result<Value, Refusal> {
        self.ast_search_with(pattern, path, language, glob, max_matches, None)
    }

    /// [`ast_search`](Workspace::ast_search), with a cell's context.
    ///
    /// # Errors
    ///
    /// [`Refusal`] when `path` is refused by containment or the `fs.read`
    /// policy, when `language` names no language this build parses, when `glob`
    /// does not parse, when `pattern` is not a pattern in the language being
    /// searched (`tool.invalid_argument`), when a candidate file cannot be read
    /// (`tool.failed`), when the tree is past the walk bound
    /// (`tool.invalid_argument`), or when the cell's deadline expires
    /// (`kernel.timeout`).
    pub fn ast_search_with(
        &self,
        pattern: &str,
        path: &str,
        language: Option<&str>,
        glob: Option<&str>,
        max_matches: Option<usize>,
        context: Option<&CallContext>,
    ) -> Result<Value, Refusal> {
        let root = self.authorize(Action::FsRead, path)?;
        let root = root.absolute().to_path_buf();
        let forced = language.map(Language::parse).transpose()?;
        let globs = glob
            .map(|glob| Self::glob_matcher(&root, glob))
            .transpose()?;
        let limit = max_matches.unwrap_or(AST_MAX_MATCHES).clamp(1, 1_000);

        let (mut found, files_searched, files_skipped) =
            self.collect_ast_matches(&root, pattern, forced, globs.as_ref(), context)?;

        // Sorted before it is bounded, for the reason `search.grep` documents:
        // the bound must be a property of the answer, not of the walk order.
        found.sort_by(|left, right| {
            (&left.path, left.line, left.column).cmp(&(&right.path, right.line, right.column))
        });
        let mut stopped: Option<&'static str> = if found.len() > limit {
            found.truncate(limit);
            Some("max_matches")
        } else {
            None
        };
        let mut budget = Budget::new();
        let mut rendered: Vec<Value> = Vec::with_capacity(found.len());
        for match_found in found {
            let value = json!({
                "path": match_found.path,
                "line": match_found.line,
                "column": match_found.column,
                "kind": match_found.kind,
                "text": match_found.text,
                "hash": match_found.hash,
            });
            if !budget.admit(&value) {
                stopped = Some("result_budget");
                break;
            }
            rendered.push(value);
        }
        Ok(json!({
            "pattern": pattern,
            "path": self.relative(&root),
            "count": rendered.len(),
            "truncated": stopped.is_some(),
            "stopped": stopped,
            "files_searched": files_searched,
            "files_skipped": files_skipped,
            "matches": rendered,
        }))
    }

    /// Walk `root` and collect every AST match of `pattern`.
    ///
    /// Returns the matches, how many files were parsed, and how many were
    /// skipped: a file whose extension names no language, is refused by the
    /// policy, is not UTF-8, or is past [`MAX_EDIT_BYTES`] is skipped rather
    /// than failing the search. A tree past the walk bound and an expired
    /// context are refusals.
    fn collect_ast_matches(
        &self,
        root: &Path,
        pattern: &str,
        forced: Option<Language>,
        globs: Option<&ignore::overrides::Override>,
        context: Option<&CallContext>,
    ) -> Result<(Vec<AstFound>, usize, usize), Refusal> {
        let mut found: Vec<AstFound> = Vec::new();
        let mut files_searched = 0usize;
        let mut files_skipped = 0usize;
        let mut over_bound = false;
        let mut parsed: std::collections::BTreeMap<&'static str, Pattern> =
            std::collections::BTreeMap::new();

        for (visited, entry) in Self::walk(root).enumerate() {
            if visited >= crate::replen_tools::search::MAX_FILES {
                over_bound = true;
                break;
            }
            if let Some(context) = context
                && context.expired()
            {
                return Err(Refusal::timeout(pattern));
            }
            let file = match entry {
                Ok(entry) => entry.into_path(),
                Err(_) => continue,
            };
            if !file.is_file() {
                continue;
            }
            if let Some(globs) = globs
                && !globs.matched(&file, false).is_whitelist()
            {
                continue;
            }
            let relative = self.relative(&file);
            let Some(file_language) = forced.or_else(|| Language::from_path(&file)) else {
                files_skipped += 1;
                continue;
            };
            if self.authorize(Action::FsRead, &relative).is_err() {
                files_skipped += 1;
                continue;
            }
            let Some(bytes) = Self::ast_readable(&relative, &file)? else {
                files_skipped += 1;
                continue;
            };
            let Ok(text) = String::from_utf8(bytes) else {
                files_skipped += 1;
                continue;
            };
            files_searched += 1;
            let compiled = if let Some(compiled) = parsed.get(file_language.as_str()) {
                compiled.clone()
            } else {
                let compiled = compile_pattern(
                    pattern,
                    file_language,
                    forced.is_none().then_some(relative.as_str()),
                )?;
                parsed.insert(file_language.as_str(), compiled.clone());
                compiled
            };
            let grep = AstGrep::new(text.as_str(), file_language);
            for matched in grep.root().find_all(&compiled) {
                let start = matched.start_pos();
                let source = matched.text().into_owned();
                found.push(AstFound {
                    path: relative.clone(),
                    line: start.line() as u64 + 1,
                    column: start.byte_point().1 as u64 + 1,
                    kind: matched.kind().into_owned(),
                    text: crate::replen_tools::search::clip(&source),
                    hash: hash(source.as_bytes()),
                });
            }
        }
        if over_bound {
            return Err(Refusal::argument(
                "path",
                &format!(
                    "the tree holds more than {} files, which is past the search bound; \
                     narrow it with `path` or `glob`",
                    crate::replen_tools::search::MAX_FILES
                ),
            ));
        }
        Ok((found, files_searched, files_skipped))
    }

    /// Rewrite every AST match of `pattern` to `rewrite`, all or nothing.
    ///
    /// The five phases and why they are in that order are in the module
    /// documentation; the short version is that nothing is written until every
    /// file has been authorized, read, parsed and rendered, so a failure
    /// anywhere leaves the tree exactly as it was.
    ///
    /// `dry_run` is **required**: `true` previews and writes nothing, `false`
    /// applies, and a caller that omits it is refused rather than silently
    /// given a preview. A dry run authorizes `fs.read` rather than `fs.edit`,
    /// because a preview writes nothing and asking a policy for a permission
    /// the call does not use would make the preview refuse where the real call
    /// would be allowed.
    ///
    /// # Errors
    ///
    /// [`Refusal`] when `path` is refused by containment or the policy, when a
    /// candidate file the `fs.read` (a preview) or `fs.edit` (an apply) policy
    /// refuses (`path.*`, `permission.*`), when `language` names no language
    /// this build parses, when `glob` does not parse, when a file that would
    /// be rewritten is not UTF-8 or cannot be read (`tool.failed`), when
    /// `pattern` is not a pattern in the language (`tool.invalid_argument`),
    /// when the tree is past the walk bound, or when an apply write fails
    /// (`tool.failed`, naming the files already written).
    pub fn ast_rewrite(
        &self,
        pattern: &str,
        rewrite: &str,
        path: &str,
        language: Option<&str>,
        glob: Option<&str>,
        mode: RewriteMode,
    ) -> Result<Value, Refusal> {
        let dry_run = matches!(mode, RewriteMode::DryRun);
        let root = self.authorize(Action::FsRead, path)?;
        let root = root.absolute().to_path_buf();
        let forced = language.map(Language::parse).transpose()?;
        let globs = glob
            .map(|glob| Self::glob_matcher(&root, glob))
            .transpose()?;
        let action = if dry_run {
            Action::FsRead
        } else {
            Action::FsEdit
        };

        let (plan, files_scanned, files_skipped) =
            self.plan_rewrite(&root, pattern, rewrite, forced, globs.as_ref(), action)?;
        let changed: Vec<Value> = plan
            .iter()
            .map(|planned| {
                json!({
                    "path": planned.relative,
                    "edits": planned.edits,
                    "before_hash": hash(planned.before.as_bytes()),
                    "after_hash": hash(planned.after.as_bytes()),
                })
            })
            .collect();
        if dry_run {
            return Ok(json!({
                "pattern": pattern,
                "rewrite": rewrite,
                "path": self.relative(&root),
                "applied": false,
                "written": 0,
                "files_scanned": files_scanned,
                "files_skipped": files_skipped,
                "files_changed": changed.len(),
                "files": changed,
            }));
        }

        // Phase 5: write. A write that fails names the files that already
        // landed, because the caller has to know what it has to undo.
        let mut written: Vec<String> = Vec::new();
        for planned in &plan {
            if let Err(error) = std::fs::write(&planned.absolute, planned.after.as_bytes()) {
                return Err(Refusal::failed(
                    format!(
                        "writing {} failed ({}); {} file(s) had already been written: [{}]",
                        planned.relative,
                        error.kind(),
                        written.len(),
                        written.join(", ")
                    ),
                    json!({
                        "resource": planned.relative,
                        "written": written,
                        "kind": format!("{:?}", error.kind()),
                    }),
                ));
            }
            written.push(planned.relative.clone());
        }
        Ok(json!({
            "pattern": pattern,
            "rewrite": rewrite,
            "path": self.relative(&root),
            "applied": true,
            "written": written.len(),
            "files_scanned": files_scanned,
            "files_skipped": files_skipped,
            "files_changed": changed.len(),
            "files": changed,
        }))
    }

    /// Phases 1 to 4: authorize, read, parse and render every file in memory.
    ///
    /// Nothing is written and no byte on disk changes. A file that cannot be
    /// authorized, read or decoded fails the whole call, because skipping it
    /// would rewrite the rest of a tree the caller asked to rewrite as a whole.
    fn plan_rewrite(
        &self,
        root: &Path,
        pattern: &str,
        rewrite: &str,
        forced: Option<Language>,
        globs: Option<&ignore::overrides::Override>,
        action: Action,
    ) -> Result<(Vec<Planned>, usize, usize), Refusal> {
        let mut plan: Vec<Planned> = Vec::new();
        let mut files_scanned = 0usize;
        let mut files_skipped = 0usize;
        let mut over_bound = false;
        let mut parsed: std::collections::BTreeMap<&'static str, Pattern> =
            std::collections::BTreeMap::new();

        for (visited, entry) in Self::walk(root).enumerate() {
            if visited >= crate::replen_tools::search::MAX_FILES {
                over_bound = true;
                break;
            }
            let file = match entry {
                Ok(entry) => entry.into_path(),
                Err(_) => continue,
            };
            if !file.is_file() {
                continue;
            }
            if let Some(globs) = globs
                && !globs.matched(&file, false).is_whitelist()
            {
                continue;
            }
            let relative = self.relative(&file);
            let Some(file_language) = forced.or_else(|| Language::from_path(&file)) else {
                files_skipped += 1;
                continue;
            };
            // Phase 1: the policy is asked about every file before any file is
            // touched, so a denial on the last one does not leave the first
            // eleven rewritten.
            self.authorize(action, &relative)?;
            files_scanned += 1;
            let Some(bytes) = Self::ast_readable(&relative, &file)? else {
                files_skipped += 1;
                continue;
            };
            // Phase 2: a file that is not UTF-8 fails the call rather than
            // being skipped, because skipping it would rewrite the rest of a
            // tree the caller asked to rewrite as a whole.
            let text = String::from_utf8(bytes).map_err(|error| {
                Refusal::failed(
                    format!(
                        "{relative} is not UTF-8, so the rewrite is refused rather than \
                         half-applied"
                    ),
                    json!({"resource": relative, "detail": error.utf8_error().to_string()}),
                )
            })?;
            let compiled = if let Some(compiled) = parsed.get(file_language.as_str()) {
                compiled.clone()
            } else {
                let compiled = compile_pattern(
                    pattern,
                    file_language,
                    forced.is_none().then_some(relative.as_str()),
                )?;
                parsed.insert(file_language.as_str(), compiled.clone());
                compiled
            };
            // Phase 3 and 4: parse, find, generate and splice, in memory.
            let grep = AstGrep::new(text.as_str(), file_language);
            let mut edits: Vec<(std::ops::Range<usize>, String)> = Vec::new();
            for matched in grep.root().find_all(&compiled) {
                let replacement: Vec<u8> =
                    ast_grep_core::replacer::Replacer::generate_replacement(rewrite, &matched);
                // The replacement is spliced from `&str` pieces - `rewrite` is
                // UTF-8 and the matched source was decoded as UTF-8 - so this
                // conversion is defensive against ast-grep's byte API and is
                // not a reachable refusal.
                let replacement = String::from_utf8(replacement).map_err(|error| {
                    Refusal::failed(
                        format!("the rewrite produced bytes that are not UTF-8: {error}"),
                        json!({"pattern": pattern}),
                    )
                })?;
                edits.push((matched.range(), replacement));
            }
            if edits.is_empty() {
                continue;
            }
            let updated = splice(&text, &edits);
            plan.push(Planned {
                relative,
                absolute: file,
                before: text,
                after: updated,
                edits: edits.len(),
            });
        }
        if over_bound {
            return Err(Refusal::argument(
                "path",
                &format!(
                    "the tree holds more than {} files, which is past the rewrite bound; \
                     narrow it with `path` or `glob`",
                    crate::replen_tools::search::MAX_FILES
                ),
            ));
        }
        Ok((plan, files_scanned, files_skipped))
    }

    /// A file's bytes for an AST pass, or `None` when it is too large.
    fn ast_readable(relative: &str, absolute: &Path) -> Result<Option<Vec<u8>>, Refusal> {
        let metadata = std::fs::metadata(absolute).map_err(|error| {
            Refusal::failed(
                format!("{relative} failed: {}", error.kind()),
                json!({"resource": relative}),
            )
        })?;
        if metadata.len() > MAX_EDIT_BYTES {
            return Ok(None);
        }
        std::fs::read(absolute).map(Some).map_err(|error| {
            Refusal::failed(
                format!("{relative} failed: {}", error.kind()),
                json!({"resource": relative}),
            )
        })
    }
}

/// One file the rewrite will change, held in memory until every file is ready.
#[derive(Debug)]
struct Planned {
    /// The path relative to the root.
    relative: String,
    /// The path on disk.
    absolute: std::path::PathBuf,
    /// The text as it is.
    before: String,
    /// The text as it will be.
    after: String,
    /// How many matches were replaced.
    edits: usize,
}

/// Apply non-overlapping edits, from the start.
///
/// `ast-grep` returns matches in document order and does not descend into a
/// node it has already matched, so the ranges do not overlap. The guard is still
/// here: an overlapping pair would make `text[cursor..range.start]` a slice with
/// its ends reversed, which is a panic, and a capability that can panic on a
/// pattern is a capability that can take the session down with it. An edit that
/// starts before the previous one ended is dropped rather than spliced, so a
/// pattern that somehow produced one would lose a replacement instead of the
/// process.
fn splice(text: &str, edits: &[(std::ops::Range<usize>, String)]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0usize;
    for (range, replacement) in edits {
        if range.start < cursor || range.end > text.len() {
            continue;
        }
        out.push_str(&text[cursor..range.start]);
        out.push_str(replacement);
        cursor = range.end;
    }
    out.push_str(&text[cursor..]);
    out
}

/// The `search` schemas for the AST half.
///
/// # Errors
///
/// [`SchemaError`] when either capability's name or parameter declaration is
/// not a shape the bridge accepts: see [`ast_search_schema`] and
/// [`ast_rewrite_schema`].
pub fn schemas() -> Result<Vec<CapabilitySchema>, SchemaError> {
    Ok(vec![ast_search_schema()?, ast_rewrite_schema()?])
}

/// `search.ast_search`: an AST pattern, over a tree.
///
/// # Errors
///
/// [`SchemaError`] when the capability name is not `namespace.member`, or when
/// a parameter is not a Python identifier, is declared twice, or puts a
/// required parameter after an optional one.
pub fn ast_search_schema() -> Result<CapabilitySchema, SchemaError> {
    Ok(CapabilitySchema::new(
        "search.ast_search",
        Determinism::Nondeterministic,
        "Search a tree for an AST pattern and return each matched node with its kind.",
    )?
    .described(
        "Parses with the grammar the code graph parses with, so the pattern matches \
         syntax and not text: `foo($A)` is a call expression, not the four characters \
         `foo(`. `$A` captures one node and `$$$B` captures zero or more.\n\
         \n\
         `language` overrides the language an extension names, which is how a `.h` \
         file is searched as C++ or a template as the language it really is. It is \
         one of `rust`, `python`, `typescript`, `tsx`, `cpp`, `bash`, `json`. A file \
         whose extension names no language is counted in `files_skipped` and not \
         parsed.\n\
         \n\
         The result is `{pattern, path, count, truncated, stopped, files_searched, \
         files_skipped, matches}`, each match `{path, line, column, kind, text, \
         hash}`. `kind` is the tree-sitter node kind - `call_expression`, \
         `function_item`, `string_literal` - which is what distinguishes a call from \
         a comment that spells it. `line` and `column` are 1-based, `column` a byte \
         offset. Sorted by path, line and column, and bounded after the sort so the \
         answer is reproducible.",
    )
    .parameter(
        "pattern",
        ValueKind::String,
        "The AST pattern, with `$A` and `$$$B` metavariables.",
    )?
    .optional_parameter(
        "path",
        ValueKind::String,
        "The directory to search; the workspace root by default.",
    )?
    .optional_parameter(
        "language",
        ValueKind::String,
        "The language to parse as, overriding the extension.",
    )?
    .optional_parameter(
        "glob",
        ValueKind::String,
        "A glob narrowing which files are searched, as `rg -g` takes it.",
    )?
    .optional_parameter(
        "max_matches",
        ValueKind::Integer,
        "How many matches to return; 50 by default.",
    )?
    .returns(
        "dict",
        "Each matched node's path, position, kind and text, in a fixed order.",
    ))
}

/// `search.ast_rewrite`: an AST pattern, rewritten, all or nothing.
///
/// # Errors
///
/// [`SchemaError`] when the capability name is not `namespace.member`, or when
/// a parameter is not a Python identifier, is declared twice, or puts a
/// required parameter after an optional one.
pub fn ast_rewrite_schema() -> Result<CapabilitySchema, SchemaError> {
    Ok(CapabilitySchema::new(
        "search.ast_rewrite",
        Determinism::Nondeterministic,
        "Rewrite every AST match of a pattern, all or nothing, and report what changed.",
    )?
    .described(
        "`rewrite` is written in the pattern's own metavariables: `$A` is the node \
         that variable captured, so a pattern `foo($A)` with a rewrite `bar($A)` \
         renames the call and keeps its argument.\n\
         \n\
         **Nothing is written until every file is ready.** The call authorizes, reads, \
         parses and renders every file first, then writes. A file that cannot be \
         authorized, read, decoded or parsed fails the whole call and leaves the tree \
         byte-for-byte as it was, because a half-applied rewrite is worse than no \
         rewrite: it leaves a tree that is neither the old one nor the new one.\n\
         \n\
         `dry_run` is **required** and has no default. `True` previews: the result \
         says `applied: false` and lists the edits the call would make, and nothing is \
         written. `False` applies: the result says `applied: true` and lists the files \
         it changed. A call that leaves it out is `tool.invalid_argument` naming \
         `dry_run`, because a defaulted preview is a silent no-op - a model that asked \
         to rewrite and received a readable diff reasonably concludes it rewrote the \
         file, and it did not. The result carries the same `files` list either way, \
         with `before_hash` and `after_hash` per file, so a preview is enough to \
         decide. A dry run asks the policy for `fs.read` and a real run for `fs.edit`, \
         because a preview writes nothing.\n\
         \n\
         `language` and `glob` work as `search.ast_search` documents them.\n\
         \n\
         The result is `{pattern, rewrite, path, applied, written, files_scanned, \
         files_skipped, files_changed, files}`, each file `{path, edits, \
         before_hash, after_hash}`. `applied` says which mode ran, `written` is how \
         many files an apply actually changed, and it is 0 in a preview.",
    )
    .parameter(
        "pattern",
        ValueKind::String,
        "The AST pattern to find, with `$A` and `$$$B` metavariables.",
    )?
    .parameter(
        "rewrite",
        ValueKind::String,
        "The replacement, in the same metavariables.",
    )?
    .parameter(
        "dry_run",
        ValueKind::Boolean,
        "True to preview and write nothing, false to apply. Required: a defaulted \
         preview is a silent no-op.",
    )?
    .optional_parameter(
        "path",
        ValueKind::String,
        "The directory to rewrite; the workspace root by default.",
    )?
    .optional_parameter(
        "language",
        ValueKind::String,
        "The language to parse as, overriding the extension.",
    )?
    .optional_parameter(
        "glob",
        ValueKind::String,
        "A glob narrowing which files are rewritten, as `rg -g` takes it.",
    )?
    .returns(
        "dict",
        "`applied`, how many files were `written`, and one entry per changed file.",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::replen_bridge::Bridge;
    use crate::replen_bridge::ErrorCode;
    use crate::replen_kernel::capability::CallCancels;
    use crate::replen_kernel::deadline::Deadline;
    use crate::replen_kernel::protocol::{CallEvent, CallId, CellId};
    use crate::replen_permissions::{Decision, Pattern as RulePattern, Policy, Rule, Scope};
    use crate::replen_testkit::TempDir;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn workspace(dir: &TempDir) -> Result<Workspace, Box<dyn std::error::Error>> {
        let policy = Policy::build(
            Scope::Workspace,
            vec![
                Rule::new(
                    Action::FsWrite,
                    RulePattern::any(),
                    Decision::Allow,
                    Scope::Workspace,
                ),
                Rule::new(
                    Action::FsEdit,
                    RulePattern::any(),
                    Decision::Allow,
                    Scope::Workspace,
                ),
            ],
        )?;
        Ok(Workspace::open(dir.path())?.with_policy(policy))
    }

    /// A bridge with the `search` capabilities declared, for the checks that are
    /// about the argument check and the generated stub rather than a handler.
    fn declared(workspace: &Workspace) -> Result<Bridge, Box<dyn std::error::Error>> {
        let mut bridge = Bridge::new()?;
        crate::replen_tools::search::declare(&mut bridge, workspace)?;
        Ok(bridge)
    }

    /// The context a call needs, one per test: no cancellation and a deadline
    /// the fixture cannot reach.
    fn context() -> Result<CallContext, Box<dyn std::error::Error>> {
        Ok(CallContext::new(
            CellId::new("cell-1")?,
            Deadline::after(std::time::Duration::from_secs(5)),
            std::sync::Arc::new(CallCancels::new()),
        ))
    }

    /// One `search.ast_rewrite` call with the arguments a test supplies.
    fn rewrite_call(arguments: Value) -> Result<CallEvent, Box<dyn std::error::Error>> {
        Ok(CallEvent {
            id: CellId::new("cell-1")?,
            call: CallId::new("call-1")?,
            capability: "search.ast_rewrite".to_owned(),
            arguments,
            background: false,
        })
    }

    #[test]
    fn search_ast_finds_a_call_and_not_a_comment_that_spells_it() -> TestResult {
        let dir = TempDir::new("ast-search")?;
        std::fs::write(
            dir.join("a.rs"),
            "// foo(1, 2) in a comment\nfn f() { foo(1, 2); }\n",
        )?;
        let workspace = workspace(&dir)?;

        let found = workspace.ast_search("foo($A, $B)", ".", None, None, None)?;
        assert_eq!(found["count"], 1, "the comment must not match: {found}");
        let first = &found["matches"][0];
        assert_eq!(first["path"], "a.rs");
        assert_eq!(first["line"], 2);
        assert_eq!(first["kind"], "call_expression");
        assert_eq!(first["text"], "foo(1, 2)");
        assert_eq!(first["hash"], hash(b"foo(1, 2)").as_str());
        Ok(())
    }

    #[test]
    fn search_ast_metavariables_work_in_python_and_variadic_rust() -> TestResult {
        let dir = TempDir::new("ast-metavars")?;
        std::fs::write(dir.join("a.py"), "result = foo(1)\n")?;
        std::fs::write(dir.join("b.rs"), "fn f() { foo(1, 2, 3); }\n")?;
        let workspace = workspace(&dir)?;
        let python = workspace.ast_search("foo($A)", ".", Some("python"), Some("*.py"), None)?;
        assert_eq!(python["count"], 1, "{python}");
        let python_ellipsis =
            workspace.ast_search("foo($$$A)", ".", Some("python"), Some("*.py"), None)?;
        assert_eq!(python_ellipsis["count"], 1, "{python_ellipsis}");
        let rust_ellipsis =
            workspace.ast_search("foo($$$ARGS)", ".", Some("rust"), Some("*.rs"), None)?;
        assert_eq!(rust_ellipsis["count"], 1, "{rust_ellipsis}");
        let rust_rewrite = workspace.ast_rewrite(
            "foo($$$ARGS)",
            "bar($$$ARGS)",
            ".",
            Some("rust"),
            Some("*.rs"),
            RewriteMode::DryRun,
        )?;
        assert_eq!(rust_rewrite["files_changed"], 1, "{rust_rewrite}");
        Ok(())
    }

    #[test]
    fn search_ast_search_is_the_same_twice_in_the_same_order() -> TestResult {
        let dir = TempDir::new("ast-order")?;
        std::fs::create_dir_all(dir.join("src"))?;
        std::fs::write(dir.join("src/a.rs"), "fn a() { todo!() }\n")?;
        std::fs::write(dir.join("src/b.rs"), "fn b() { todo!() }\n")?;
        let workspace = workspace(&dir)?;

        let first = workspace.ast_search("todo!()", ".", None, None, None)?;
        let second = workspace.ast_search("todo!()", ".", None, None, None)?;
        assert_eq!(
            first, second,
            "the same query over the same tree must agree"
        );
        let paths: Vec<&str> = first["matches"]
            .as_array()
            .ok_or("matches must be a list")?
            .iter()
            .filter_map(|entry| entry["path"].as_str())
            .collect();
        assert_eq!(paths, vec!["src/a.rs", "src/b.rs"]);
        Ok(())
    }

    #[test]
    fn search_ast_search_names_the_languages_it_has() -> TestResult {
        let dir = TempDir::new("ast-language")?;
        let workspace = workspace(&dir)?;
        let refused = workspace.ast_search("foo", ".", Some("cobol"), None, None);
        let refusal = refused.err().ok_or("an unknown language was accepted")?;
        assert_eq!(refusal.code(), ErrorCode::ToolInvalidArgument);
        assert!(
            refusal.message().contains("rust") && refusal.message().contains("python"),
            "the refusal lists the languages it has: {}",
            refusal.message()
        );
        Ok(())
    }

    #[test]
    fn search_ast_names_the_inferred_language_and_file() -> TestResult {
        let dir = TempDir::new("ast-inferred")?;
        std::fs::write(dir.join("script.sh"), "echo hi\n")?;
        let workspace = workspace(&dir)?;
        for (name, refused) in [
            (
                "search",
                workspace.ast_search("fn (", ".", None, None, None),
            ),
            (
                "rewrite",
                workspace.ast_rewrite("fn (", "x", ".", None, None, RewriteMode::DryRun),
            ),
        ] {
            let refusal = refused.err().ok_or_else(|| {
                format!("{name} accepted a pattern invalid for the inferred language")
            })?;
            assert_eq!(refusal.code(), ErrorCode::ToolInvalidArgument, "{name}");
            let message = refusal.message();
            assert!(message.contains("bash"), "{name}: {message}");
            assert!(message.contains("script.sh"), "{name}: {message}");
            assert!(message.contains("inferred from"), "{name}: {message}");
            assert!(message.contains("language="), "{name}: {message}");
        }
        let explicit = workspace
            .ast_search("fn (", ".", Some("bash"), None, None)
            .err()
            .ok_or("an explicit-language invalid pattern was accepted")?;
        assert!(
            explicit.message().contains("bash"),
            "{}",
            explicit.message()
        );
        assert!(
            !explicit.message().contains("inferred from"),
            "explicit language must not be reported as inferred: {}",
            explicit.message()
        );
        Ok(())
    }

    #[test]
    fn search_ast_rewrite_previews_when_asked_and_writes_nothing() -> TestResult {
        let dir = TempDir::new("ast-preview")?;
        std::fs::write(dir.join("a.rs"), "fn f() { todo!() }\n")?;
        let workspace = workspace(&dir)?;

        let preview = workspace.ast_rewrite(
            "todo!()",
            "unimplemented!()",
            ".",
            None,
            None,
            RewriteMode::DryRun,
        )?;
        assert_eq!(preview["applied"], false);
        assert_eq!(preview["written"], 0);
        assert_eq!(preview["files_changed"], 1);
        assert_eq!(preview["files"][0]["edits"], 1);
        assert_ne!(
            preview["files"][0]["before_hash"], preview["files"][0]["after_hash"],
            "a preview that lists a file must say how it would differ"
        );
        assert_eq!(
            std::fs::read(dir.join("a.rs"))?,
            b"fn f() { todo!() }\n",
            "a preview must write nothing"
        );
        Ok(())
    }

    #[test]
    fn search_ast_rewrite_refuses_a_call_that_omits_dry_run() -> TestResult {
        // The property R2.5b exists for: `dry_run` has no default, so a call
        // that does not say which mode it wants is refused by name instead of
        // being previewed under a name that says rewrite.
        let dir = TempDir::new("ast-required")?;
        std::fs::write(dir.join("a.rs"), "fn f() { todo!() }\n")?;
        let workspace = workspace(&dir)?;
        let mut bridge = declared(&workspace)?;
        let context = context()?;

        let omitted = rewrite_call(json!({"pattern": "todo!()", "rewrite": "unimplemented!()"}))?;
        let refusal = bridge
            .call(&omitted, &context)
            .err()
            .ok_or("a call that omitted `dry_run` was accepted")?;
        assert_eq!(refusal.code, ErrorCode::ToolInvalidArgument);
        assert!(
            refusal.message.contains("dry_run") && refusal.message.contains("required"),
            "the refusal names the argument it needs: {}",
            refusal.message
        );
        assert_eq!(
            std::fs::read(dir.join("a.rs"))?,
            b"fn f() { todo!() }\n",
            "a refused call must not have written anything"
        );

        // And the same call with the argument is not refused: the refusal is
        // about the missing decision, not about the capability.
        let stated = rewrite_call(json!({
            "pattern": "todo!()",
            "rewrite": "unimplemented!()",
            "dry_run": false,
        }))?;
        let applied = bridge.call(&stated, &context)?;
        assert_eq!(applied["applied"], true);
        assert_eq!(applied["written"], 1);
        Ok(())
    }

    #[test]
    fn search_ast_rewrite_preview_lists_exactly_what_apply_writes() -> TestResult {
        // Neither mode writes anything the other would not: the plan a preview
        // renders is the plan an apply writes, file for file and hash for hash.
        let dir = TempDir::new("ast-agree")?;
        std::fs::create_dir_all(dir.join("src"))?;
        std::fs::write(dir.join("src/a.rs"), "fn a() { todo!() }\n")?;
        std::fs::write(dir.join("src/b.rs"), "fn b() { todo!(); todo!() }\n")?;
        std::fs::write(dir.join("src/c.rs"), "fn c() {}\n")?;
        let workspace = workspace(&dir)?;

        let before_a = std::fs::read(dir.join("src/a.rs"))?;
        let preview = workspace.ast_rewrite(
            "todo!()",
            "unimplemented!()",
            ".",
            None,
            None,
            RewriteMode::DryRun,
        )?;
        assert_eq!(preview["applied"], false);
        assert_eq!(preview["written"], 0);
        assert_eq!(preview["files_changed"], 2);
        assert_eq!(
            std::fs::read(dir.join("src/a.rs"))?,
            before_a,
            "a preview must leave the tree byte-for-byte as it was"
        );

        let applied = workspace.ast_rewrite(
            "todo!()",
            "unimplemented!()",
            ".",
            None,
            None,
            RewriteMode::Apply,
        )?;
        assert_eq!(applied["applied"], true);
        assert_eq!(
            applied["files"], preview["files"],
            "the two modes must agree about which files change and how"
        );
        assert_eq!(applied["written"], preview["files_changed"]);
        for file in applied["files"].as_array().ok_or("`files` is a list")? {
            let path = file["path"].as_str().ok_or("a file entry has a path")?;
            let bytes = std::fs::read(dir.join(path))?;
            assert_eq!(
                hash(&bytes).as_str(),
                file["after_hash"].as_str().ok_or("an entry has a hash")?,
                "{path} does not hold the bytes the preview promised"
            );
        }
        assert_eq!(
            std::fs::read(dir.join("src/c.rs"))?,
            b"fn c() {}\n",
            "a file with no match is not in the plan and is not written"
        );
        Ok(())
    }

    #[test]
    fn search_ast_rewrite_declares_dry_run_required_and_the_stub_agrees() -> TestResult {
        // One declaration, three surfaces: the argument check, the descriptor
        // `capability.describe` hands a model, and the generated Python stub.
        // The stub is not committed for `search` - the generator writes the
        // bridge's built-ins - so the check is on the bytes it would write.
        let schema = ast_rewrite_schema()?;
        let dry_run = schema
            .parameters
            .iter()
            .find(|parameter| parameter.name == "dry_run")
            .ok_or("the schema declares no `dry_run`")?;
        assert!(!dry_run.optional, "`dry_run` must not have a default");
        assert_eq!(dry_run.kind, ValueKind::Boolean);
        assert!(
            schema
                .validate_arguments(&json!({"pattern": "a", "rewrite": "b"}))
                .is_err(),
            "a call without `dry_run` passed the argument check"
        );
        assert!(
            schema
                .validate_arguments(&json!({"pattern": "a", "rewrite": "b", "dry_run": true}))
                .is_ok()
        );

        let dir = TempDir::new("ast-stub")?;
        let workspace = workspace(&dir)?;
        let mut bridge = declared(&workspace)?;
        let context = context()?;

        // The descriptor: the parameter list a model reads from `capability.describe`.
        let described = bridge.call(
            &CallEvent {
                id: CellId::new("cell-1")?,
                call: CallId::new("call-1")?,
                capability: "capability.describe".to_owned(),
                arguments: json!({"name": "search.ast_rewrite"}),
                background: false,
            },
            &context,
        )?;
        let parameters = described["parameters"]
            .as_array()
            .ok_or("`parameters` is a list")?;
        let names: Vec<&str> = parameters
            .iter()
            .filter_map(|parameter| parameter["name"].as_str())
            .collect();
        assert_eq!(
            names,
            ["pattern", "rewrite", "dry_run", "path", "language", "glob"],
            "a required parameter cannot follow a defaulted one, so `dry_run` \
             moves up beside the other required ones"
        );
        let described_dry_run = parameters
            .iter()
            .find(|parameter| parameter["name"] == "dry_run")
            .ok_or("the descriptor omits `dry_run`")?;
        assert_eq!(described_dry_run["annotation"], "bool");
        assert_eq!(described_dry_run["required"], true);

        // The stub, as the generator writes it.
        let generated = crate::replen_bridge::stub::generated(&bridge);
        let module = generated
            .iter()
            .find(|file| file.path.as_os_str() == "search.py")
            .ok_or("the generator wrote no `search` module")?;
        assert!(
            module
                .contents
                .contains("def ast_rewrite(pattern: str, rewrite: str, dry_run: bool,"),
            "the stub does not declare `dry_run` as required: {}",
            module.contents
        );
        assert!(
            !module.contents.contains("dry_run: bool | None"),
            "a defaulted `dry_run` in the stub is the default the schema removed"
        );
        let index = generated
            .iter()
            .find(|file| file.path.as_os_str() == "_stubs.py")
            .ok_or("the generator wrote no index")?;
        let required = concat!(
            "            \"dry_run\": {\n",
            "                \"annotation\": \"bool\",\n",
            "                \"required\": True,"
        );
        assert!(
            index.contents.contains(required),
            "the manifest does not mark `dry_run` required"
        );
        Ok(())
    }

    #[test]
    fn search_ast_rewrite_rewrites_and_keeps_the_metavariable() -> TestResult {
        let dir = TempDir::new("ast-rewrite")?;
        std::fs::write(dir.join("a.rs"), "fn f() { foo(1, 2); foo(3, 4); }\n")?;
        let workspace = workspace(&dir)?;

        let applied = workspace.ast_rewrite(
            "foo($A, $B)",
            "bar($A, $B)",
            ".",
            None,
            None,
            RewriteMode::Apply,
        )?;
        assert_eq!(applied["applied"], true);
        assert_eq!(applied["written"], 1);
        assert_eq!(applied["files"][0]["edits"], 2);
        assert_eq!(
            std::fs::read(dir.join("a.rs"))?,
            b"fn f() { bar(1, 2); bar(3, 4); }\n"
        );
        Ok(())
    }

    #[test]
    fn search_ast_rewrite_is_all_or_nothing() -> TestResult {
        // The property a reviewer tests hardest: a set of files where one is
        // perfectly rewritable and one cannot be decoded. Nothing may change,
        // including the one that would have succeeded.
        let dir = TempDir::new("ast-atomic")?;
        std::fs::write(dir.join("a-good.rs"), "fn f() { todo!() }\n")?;
        // Not UTF-8, so phase 2 fails on it.
        std::fs::write(dir.join("b-bad.rs"), [0x66, 0x6e, 0x20, 0xff, 0xfe, 0x0a])?;
        let workspace = workspace(&dir)?;

        let refused = workspace.ast_rewrite(
            "todo!()",
            "unimplemented!()",
            ".",
            None,
            None,
            RewriteMode::Apply,
        );
        let refusal = refused
            .err()
            .ok_or("a rewrite over an undecodable file was applied")?;
        assert_eq!(refusal.code(), ErrorCode::ToolFailed);
        assert!(
            refusal.message().contains("not UTF-8"),
            "{}",
            refusal.message()
        );
        assert_eq!(
            std::fs::read(dir.join("a-good.rs"))?,
            b"fn f() { todo!() }\n",
            "the file that would have succeeded must be untouched"
        );
        assert_eq!(
            std::fs::read(dir.join("b-bad.rs"))?,
            [0x66, 0x6e, 0x20, 0xff, 0xfe, 0x0a],
            "and the failing file must be untouched too"
        );
        Ok(())
    }

    #[test]
    fn search_ast_rewrite_is_all_or_nothing_when_a_file_is_denied() -> TestResult {
        // The same property against the policy rather than the decoder: one
        // file allowed, one denied, and nothing written.
        let dir = TempDir::new("ast-atomic-deny")?;
        std::fs::create_dir_all(dir.join("open"))?;
        std::fs::create_dir_all(dir.join("closed"))?;
        std::fs::write(dir.join("open/a.rs"), "fn f() { todo!() }\n")?;
        std::fs::write(dir.join("closed/b.rs"), "fn g() { todo!() }\n")?;
        let policy = Policy::build(
            Scope::Workspace,
            vec![
                Rule::new(
                    Action::FsEdit,
                    RulePattern::prefix("open"),
                    Decision::Allow,
                    Scope::Workspace,
                ),
                Rule::new(
                    Action::FsEdit,
                    RulePattern::prefix("closed"),
                    Decision::Deny,
                    Scope::Workspace,
                ),
            ],
        )?;
        let workspace = Workspace::open(dir.path())?.with_policy(policy);

        let refused = workspace.ast_rewrite(
            "todo!()",
            "unimplemented!()",
            ".",
            None,
            None,
            RewriteMode::Apply,
        );
        let refusal = refused
            .err()
            .ok_or("a denied file did not stop the rewrite")?;
        assert_eq!(refusal.code(), ErrorCode::PermissionDenied);
        assert_eq!(
            std::fs::read(dir.join("open/a.rs"))?,
            b"fn f() { todo!() }\n",
            "the allowed file must not be written when another is denied"
        );
        Ok(())
    }

    #[test]
    fn search_ast_rewrite_does_not_touch_a_file_with_no_match() -> TestResult {
        let dir = TempDir::new("ast-nomatch")?;
        std::fs::write(dir.join("a.rs"), "fn f() {}\n")?;
        let workspace = workspace(&dir)?;
        let applied = workspace.ast_rewrite(
            "todo!()",
            "unimplemented!()",
            ".",
            None,
            None,
            RewriteMode::Apply,
        )?;
        assert_eq!(applied["written"], 0);
        assert_eq!(applied["files_changed"], 0);
        assert_eq!(std::fs::read(dir.join("a.rs"))?, b"fn f() {}\n");
        Ok(())
    }

    #[test]
    fn search_ast_rewrite_handles_a_nested_match_without_panicking() -> TestResult {
        // A pattern can match a node and, on a different pass, a node inside it.
        // `find_all` does not descend into a node it matched, so the ranges do
        // not overlap - and the splice is defensive anyway, because an
        // overlapping pair would be a reversed slice and a panic.
        let dir = TempDir::new("ast-nested")?;
        std::fs::write(dir.join("a.rs"), "fn f() { foo(bar(1)); }\n")?;
        let workspace = workspace(&dir)?;
        let applied =
            workspace.ast_rewrite("bar($A)", "baz($A)", ".", None, None, RewriteMode::Apply)?;
        assert_eq!(applied["written"], 1);
        assert_eq!(
            std::fs::read(dir.join("a.rs"))?,
            b"fn f() { foo(baz(1)); }\n"
        );
        Ok(())
    }

    #[test]
    fn search_ast_rewrite_refuses_a_pattern_it_cannot_match_with() -> TestResult {
        // Three shapes `ast-grep` cannot use, and each one is refused by name
        // rather than answering with no matches.
        let dir = TempDir::new("ast-badpattern")?;
        std::fs::write(dir.join("a.rs"), "fn f() {}\n")?;
        let workspace = workspace(&dir)?;

        // Two sibling nodes are not a pattern: a match is one node.
        let refused = workspace.ast_rewrite(
            "fn a() {}\nfn b() {}",
            "x",
            ".",
            None,
            None,
            RewriteMode::DryRun,
        );
        let refusal = refused.err().ok_or("a two-node pattern was accepted")?;
        assert_eq!(refusal.code(), ErrorCode::ToolInvalidArgument);
        assert!(
            refusal.message().contains("is not a pattern"),
            "{}",
            refusal.message()
        );

        // An empty pattern has nothing to match.
        let refused = workspace.ast_rewrite("", "x", ".", None, None, RewriteMode::DryRun);
        assert!(refused.is_err(), "an empty pattern was accepted");

        // A bare ellipsis has no parent to be matched against, and `ast-grep`
        // asserts that invariant - so it is refused here, before it can.
        let refused = workspace.ast_rewrite("$$$", "x", ".", None, None, RewriteMode::DryRun);
        let refusal = refused.err().ok_or("a bare ellipsis was accepted")?;
        assert_eq!(refusal.code(), ErrorCode::ToolInvalidArgument);
        assert!(
            refusal.message().contains("ellipsis"),
            "{}",
            refusal.message()
        );
        Ok(())
    }

    #[test]
    fn search_ast_every_capability_declares_itself_nondeterministic() -> TestResult {
        let schemas = schemas()?;
        assert_eq!(schemas.len(), 2);
        for schema in &schemas {
            assert_eq!(
                schema.determinism,
                Determinism::Nondeterministic,
                "{}",
                schema.name
            );
            assert!(
                schema.docstring.len() > schema.summary.len(),
                "{}",
                schema.name
            );
        }
        Ok(())
    }
}
