//! `ai.search`: regex grep, glob and AST search over a tree, in process.
//!
//! Four capabilities - `grep`, `glob`, `ast_search`, `ast_rewrite` - and all of
//! them walk with `ignore` rather than a hand-written walker. `.gitignore` is a
//! small language with negation,
//! anchoring, directory-only patterns and a precedence order that is easy to
//! get nearly right; `ignore` is the implementation ripgrep ships, so the files
//! this module searches are the files `rg` searches. `replen-index`'s discovery
//! uses the same walker for the same reason, and a second matcher would be a
//! second answer to "is this file in the project".
//!
//! # The matcher is ripgrep's, and it is a regex
//!
//! `search.grep` compiles its pattern with `grep-regex` and searches with
//! `grep-searcher`, the two crates `rg` itself is built from. That buys three
//! things a hand-written scan cannot: the same regex dialect (so `\bfoo\b`,
//! alternation, anchors and `\p{Greek}` behave as they do in `rg`), the same
//! line-oriented searcher with its binary detection, and a parallel walk
//! (`WalkBuilder::build_parallel`) that uses every core. The walk is
//! `ignore`'s; nothing in this module reads a directory itself.
//!
//! # No process is spawned
//!
//! Nothing here runs `rg`, `find` or `grep`. A spawn would cost a fork, an
//! exec, a pipe and an argv, and it would put the pattern on a command line
//! where quoting is the caller's problem; the walker and the matcher are
//! libraries, so the work happens in this process. `search_no_process_is_spawned`
//! reads the module's own source and refuses the two spellings that would start
//! one, which is the structural form of the checklist item "no tool spawns `rg`
//! or `find`".
//!
//! # The order is a property, not a hope
//!
//! A filesystem hands directory entries back in whatever order it stores them,
//! a `HashMap` hands keys back in an order that changes with the hash seed, and
//! a parallel walk hands files to threads in whatever order they finish in.
//! Any of the three would make "the same query over the same tree" a different
//! sequence on the next run, which breaks replay and makes a golden file
//! worthless.
//!
//! So the result is sorted by path, line and column before it is returned, and
//! the sort is total and explicit. Two consequences follow, and both matter:
//!
//! - **The walk runs to completion before the result is bounded.** Stopping the
//!   walk at `max_matches` would make the *set* depend on which thread got there
//!   first, so the bound is applied after the sort, where it is a property of
//!   the answer and not of the schedule.
//! - **A tree too large to search is a refusal, not a truncation.** [`MAX_FILES`]
//!   stops the walk, but which files it stopped on is not deterministic, so a
//!   truncated answer would not be reproducible. The call is refused by name
//!   instead, which is the same answer every time.
//!
//! # What is searched
//!
//! The same four filters `replen-index` applies, for the same reasons: hidden
//! files are skipped, `.gitignore` and `.ignore` are honoured, the *global* git
//! ignore is not read (it lives in the user's home directory, so honouring it
//! would make the answer depend on whose machine ran it), and a symlink is
//! reported but never descended into. A file that looks binary - a NUL byte in
//! the first few kilobytes - is skipped and counted, because a match in a PNG
//! is noise and reading a large binary is a cost with no answer.
//!
//! Every file the walk yields is checked twice before it is opened: containment
//! through [`Workspace::containment`], which proves the path is inside the root
//! after its symlinks are followed, and `fs.read` through the broker, which is
//! the policy question. A symlink inside the tree that points outside is
//! therefore not read even though the walker yielded it.

use std::fs;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use crate::replen_bridge::{
    Bridge, CapabilitySchema, DeclareError, ErrorCode, NativeHandler, SchemaError, ValueKind,
};
use crate::replen_kernel::capability::{CallContext, Determinism};
use crate::replen_permissions::Action;
use grep_matcher::Matcher;
use grep_regex::RegexMatcherBuilder;
use grep_searcher::SearcherBuilder;
use grep_searcher::sinks::UTF8;
use ignore::overrides::OverrideBuilder;
use ignore::{WalkBuilder, WalkState};
use serde_json::{Value, json};

use crate::replen_tools::fs::{Budget, LINE_CLIP_CHARS, Refusal, Workspace, hash};

/// The largest file a search will read.
///
/// Two MiB, the same cap `replen-index` puts on an indexed file. A match in a
/// larger file is a match in a generated artefact, and reading it costs the
/// search its bound for an answer nobody wants.
pub const MAX_SEARCH_BYTES: u64 = 2 * 1024 * 1024;

/// How much of a file is read to decide whether it is binary.
pub const BINARY_SNIFF_BYTES: usize = 8 * 1024;

/// How many files one walk may visit before it stops.
///
/// A bound on the walk as well as on the result, because a search of a tree
/// with a million files is a search whose answer nobody reads. The stop is
/// reported as `truncated`, never as a quiet success.
pub const MAX_FILES: usize = 50_000;

/// Whether a pattern match is case-sensitive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CaseSensitivity {
    /// Match the exact case.
    Sensitive,
    /// Fold ASCII case while matching.
    Insensitive,
}

impl Workspace {
    /// Search a tree for a regular expression.
    ///
    /// The pattern is compiled by `grep-regex`, so it is the regex dialect `rg`
    /// speaks: `\bword\b`, alternation, anchors, character classes and the
    /// Unicode properties the crate enables. An invalid pattern is refused with
    /// `tool.invalid_argument` naming the pattern and the compiler's reason,
    /// rather than searched for as literal text that matches nothing.
    ///
    /// `glob` narrows which files are searched, with gitignore semantics: no
    /// slash means any file of that name at any depth, `**` crosses
    /// directories, and a leading `!` excludes. It is `rg -g`, except that it
    /// only narrows - a pattern does not un-ignore a file `.gitignore` excluded.
    ///
    /// # Errors
    ///
    /// The refusals [`Workspace::grep_with`] produces: an invalid or empty
    /// `pattern`, a path refused by containment or the `fs.read` policy, a
    /// malformed `glob`, a tree past [`MAX_FILES`], and an expired cell
    /// deadline. This call passes no cell context, so the deadline does not
    /// expire.
    pub fn grep(
        &self,
        pattern: &str,
        path: &str,
        glob: Option<&str>,
        sensitivity: CaseSensitivity,
        max_matches: Option<usize>,
    ) -> Result<Value, Refusal> {
        self.grep_with(pattern, path, glob, sensitivity, max_matches, None)
    }

    /// [`grep`](Workspace::grep), with a cell's context to bound the work.
    ///
    /// # Errors
    ///
    /// [`Refusal`] when `pattern` is empty or does not compile
    /// (`tool.invalid_argument`), when `path` is refused by containment or the
    /// `fs.read` policy, when `glob` does not parse (`tool.invalid_argument`),
    /// when the tree holds more than [`MAX_FILES`] files
    /// (`tool.invalid_argument`), or when the cell's deadline expires during
    /// the walk (`kernel.timeout`). A skipped file - binary, denied, or outside
    /// the root - is counted, not refused.
    pub fn grep_with(
        &self,
        pattern: &str,
        path: &str,
        glob: Option<&str>,
        sensitivity: CaseSensitivity,
        max_matches: Option<usize>,
        context: Option<&CallContext>,
    ) -> Result<Value, Refusal> {
        let root = self.authorize(Action::FsRead, path)?;
        let root = root.absolute().to_path_buf();
        let matcher = compile(pattern, sensitivity)?;
        let globs = glob
            .map(|glob| Self::glob_matcher(&root, glob))
            .transpose()?;
        let limit = max_matches.unwrap_or(50).clamp(1, 1_000);

        let walk = GrepWalk::new(self, pattern, &matcher, globs.as_ref(), context);
        walk.run(&root);
        let mut hits = walk.take_matches()?;
        // The sort that makes the answer a property of the tree rather than of
        // the thread schedule.
        hits.sort_by(|left, right| {
            (&left.path, left.line, left.column).cmp(&(&right.path, right.line, right.column))
        });
        let mut stopped: Option<&'static str> = if hits.len() > limit {
            hits.truncate(limit);
            Some("max_matches")
        } else {
            None
        };
        let mut budget = Budget::new();
        let mut rendered: Vec<Value> = Vec::with_capacity(hits.len());
        for hit in hits {
            let value = json!({
                "path": hit.path,
                "line": hit.line,
                "column": hit.column,
                "text": hit.text,
                "hash": hit.hash,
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
            "files_searched": walk.searched.load(Ordering::Relaxed),
            "files_skipped_binary": walk.skipped_binary.load(Ordering::Relaxed),
            "files_skipped_denied": walk.skipped_denied.load(Ordering::Relaxed),
            "files_skipped_escaped": walk.skipped_escaped.load(Ordering::Relaxed),
            "matches": rendered,
        }))
    }

    /// List the paths in a tree that a glob matches, sorted.
    ///
    /// The glob is gitignore's, through `ignore`'s override matcher, which is
    /// what `rg -g` uses: `*.rs` is every Rust file at any depth, `src/**` is
    /// everything under `src`, and a leading `!` excludes. A malformed glob is
    /// refused by name rather than treated as a name that matches nothing,
    /// because a pattern that silently matches nothing looks like an empty
    /// directory.
    ///
    /// A path the walk yields but the workspace refuses is counted, not just
    /// dropped: `files_skipped_denied` and `files_skipped_escaped` are the same
    /// two counters `search.grep` reports, for the same reason. Without them an
    /// empty `paths` cannot be told from a `paths` that is empty because every
    /// candidate was outside the workspace or denied by the policy.
    ///
    /// # Errors
    ///
    /// [`Refusal`] with `tool.invalid_argument` when `pattern` is empty or does
    /// not parse; when `path` is refused by containment or the policy
    /// (`path.*`, `permission.*`); and `tool.failed` when an entry the walk
    /// yields cannot be read.
    pub fn glob(
        &self,
        pattern: &str,
        path: &str,
        max_paths: Option<usize>,
    ) -> Result<Value, Refusal> {
        if pattern.is_empty() {
            return Err(Refusal::argument("pattern", "it is empty"));
        }
        let root = self.authorize(Action::FsList, path)?;
        let root = root.absolute().to_path_buf();
        let limit = max_paths.unwrap_or(1_000).clamp(1, 10_000);
        let matcher = Self::glob_matcher(&root, pattern)?;
        let mut budget = Budget::new();
        let mut paths: Vec<Value> = Vec::new();
        let mut stopped: Option<&'static str> = None;
        let mut skipped_denied: usize = 0;
        let mut skipped_escaped: usize = 0;

        for (visited, entry) in Self::walk(&root).enumerate() {
            if paths.len() >= limit {
                stopped = Some("max_paths");
                break;
            }
            if visited >= MAX_FILES {
                stopped = Some("max_files");
                break;
            }
            let file = entry
                .map_err(|error| {
                    Refusal::failed(
                        format!("the walk of {} failed: {error}", self.relative(&root)),
                        json!({"root": self.relative(&root)}),
                    )
                })?
                .into_path();
            if !file.is_file() {
                continue;
            }
            if !matcher.matched(&file, false).is_whitelist() {
                continue;
            }
            let relative = self.relative(&file);
            // The same two refusals `search.grep` counts, counted rather than
            // dropped: an empty `paths` that is empty because every candidate
            // was outside the workspace reads exactly like an empty tree.
            match self.authorize(Action::FsRead, &relative) {
                Ok(_) => {}
                Err(refusal)
                    if refusal.code() == ErrorCode::PathOutsideWorkspace
                        || (refusal.code() == ErrorCode::PathInvalid
                            && !refusal.is_hardlinked_name()) =>
                {
                    skipped_escaped += 1;
                    continue;
                }
                Err(_) => {
                    skipped_denied += 1;
                    continue;
                }
            }
            let bytes = fs::metadata(&file).map_or(0, |metadata| metadata.len());
            let found = json!({"path": relative, "bytes": bytes});
            if !budget.admit(&found) {
                stopped = Some("result_budget");
                break;
            }
            paths.push(found);
        }

        paths.sort_by(|left, right| {
            left["path"]
                .as_str()
                .unwrap_or_default()
                .cmp(right["path"].as_str().unwrap_or_default())
        });
        Ok(json!({
            "pattern": pattern,
            "path": self.relative(&root),
            "count": paths.len(),
            "truncated": stopped.is_some(),
            "stopped": stopped,
            "files_skipped_denied": skipped_denied,
            "files_skipped_escaped": skipped_escaped,
            "paths": paths,
        }))
    }

    /// The walk both capabilities use: `ignore`'s, configured once.
    ///
    /// Returned as a builder rather than as a walk, because `search.grep` runs
    /// it in parallel and `search.glob` runs it sequentially, and the two must
    /// agree about what is in the tree or they are two answers to one question.
    ///
    /// A `glob` is *not* installed as the walker's override, deliberately. An
    /// override outranks `.gitignore` in `ignore`'s precedence order, so
    /// `--glob '*.rs'` in ripgrep searches a gitignored `.rs` file. Here a
    /// pattern narrows what is searched, it does not un-ignore anything: the
    /// tree's own opinion about what is in the project is not a caller's to
    /// overturn with a pattern. So the matcher is built from the same crate and
    /// applied to each entry the walk yields.
    fn walker(root: &Path) -> WalkBuilder {
        let mut builder = WalkBuilder::new(root);
        builder
            // Hidden files are skipped: `.git`, `.replen` and `.venv` are not what
            // a search means, and `rg` makes the same choice for the same
            // reason.
            .hidden(true)
            .git_ignore(true)
            .git_exclude(true)
            // The global git ignore lives in the user's home directory, so it is
            // host state: honouring it would make two machines search different
            // trees.
            .git_global(false)
            .ignore(true)
            .parents(true)
            // `.gitignore` applies even when the directory is not a checkout: a
            // workspace may search a vendored copy of a tree.
            .require_git(false)
            .follow_links(false)
            .sort_by_file_path(std::cmp::Ord::cmp);
        builder
    }

    /// The sequential walk, for `search.glob`.
    pub(crate) fn walk(root: &Path) -> ignore::Walk {
        Self::walker(root).build()
    }

    /// The parallel walk, for `search.grep`.
    ///
    /// `ignore` hands each directory to a worker and each worker yields files
    /// in whatever order it finishes them, so nothing downstream may depend on
    /// the order. `grep_with` does not: it collects every match and sorts. What
    /// the parallel walk buys is the core count - the same tree is searched by
    /// as many threads as the machine has, which is the "parallel" half of the
    /// item's requirement and the reason a search does not serialise a large
    /// checkout behind one core.
    fn parallel_walk(root: &Path) -> ignore::WalkParallel {
        Self::walker(root).build_parallel()
    }

    /// The matcher a `glob` argument names.
    ///
    /// Gitignore semantics, from the crate ripgrep uses: `*.rs` is every Rust
    /// file at any depth, `src/**` is everything under `src`, and a leading `!`
    /// excludes. A pattern that does not parse is refused by name rather than
    /// treated as a name that matches nothing, because a pattern that silently
    /// matches nothing looks exactly like an empty directory.
    pub(crate) fn glob_matcher(
        root: &Path,
        glob: &str,
    ) -> Result<ignore::overrides::Override, Refusal> {
        let mut overrides = OverrideBuilder::new(root);
        overrides.add(glob).map_err(|error| {
            Refusal::argument("glob", &format!("`{glob}` is not a glob: {error}"))
        })?;
        overrides
            .build()
            .map_err(|error| Refusal::argument("glob", &format!("`{glob}` is not a glob: {error}")))
    }

    /// A file's bytes, or `None` when it is too large or looks binary.
    ///
    /// The size cap and the NUL sniff are done here rather than by the
    /// searcher's own binary detection, because the caller wants to *count* what
    /// was skipped: "twelve binary files were not searched" is a fact a model
    /// can act on, and a searcher that quietly stopped at the first NUL gives it
    /// nothing to act on.
    fn searchable(relative: &str, absolute: &Path) -> Result<Option<Vec<u8>>, Refusal> {
        let metadata =
            fs::metadata(absolute).map_err(|error| Self::refusal_for(relative, &error))?;
        if metadata.len() > MAX_SEARCH_BYTES {
            return Ok(None);
        }
        let bytes = fs::read(absolute).map_err(|error| Self::refusal_for(relative, &error))?;
        if bytes[..bytes.len().min(BINARY_SNIFF_BYTES)].contains(&0) {
            return Ok(None);
        }
        Ok(Some(bytes))
    }

    /// The refusal for a filesystem call a search made.
    fn refusal_for(relative: &str, error: &std::io::Error) -> Refusal {
        if error.kind() == std::io::ErrorKind::NotFound {
            return Refusal::not_found(relative);
        }
        Refusal::failed(
            format!("{relative} failed: {}", error.kind()),
            json!({"resource": relative}),
        )
    }
}

/// `text` clipped to [`LINE_CLIP_CHARS`], on a character boundary.
pub(crate) fn clip(text: &str) -> String {
    if text.chars().count() <= LINE_CLIP_CHARS {
        return text.to_owned();
    }
    text.chars().take(LINE_CLIP_CHARS).collect()
}

/// One match, before it is rendered.
///
/// A struct rather than a `Value` because the sort has to happen on the fields,
/// and sorting a `Value` means re-parsing its own JSON on every comparison.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Found {
    /// The path relative to the workspace root.
    pub(crate) path: String,
    /// The 1-based line.
    pub(crate) line: u64,
    /// The 1-based byte column within the line.
    pub(crate) column: u64,
    /// The matched line, clipped.
    pub(crate) text: String,
    /// The blake3 of the line the match is on.
    pub(crate) hash: String,
}

/// The parallel walk `search.grep` runs: the matchers, the counters and the
/// matches collected so far.
///
/// A struct so the visitor `ignore` hands to its worker threads borrows one
/// value instead of a dozen locals: every counter is shared, and the walker
/// only requires that the value outlives the walk, not that it is moved into
/// each thread's closure.
struct GrepWalk<'a> {
    workspace: &'a Workspace,
    pattern: &'a str,
    matcher: &'a grep_regex::RegexMatcher,
    globs: Option<&'a ignore::overrides::Override>,
    context: Option<&'a CallContext>,
    found: Mutex<Vec<Found>>,
    searched: AtomicUsize,
    skipped_binary: AtomicUsize,
    skipped_denied: AtomicUsize,
    skipped_escaped: AtomicUsize,
    over_bound: AtomicBool,
    cancelled: AtomicBool,
}

impl<'a> GrepWalk<'a> {
    /// A walk with nothing collected yet.
    const fn new(
        workspace: &'a Workspace,
        pattern: &'a str,
        matcher: &'a grep_regex::RegexMatcher,
        globs: Option<&'a ignore::overrides::Override>,
        context: Option<&'a CallContext>,
    ) -> Self {
        Self {
            workspace,
            pattern,
            matcher,
            globs,
            context,
            found: Mutex::new(Vec::new()),
            searched: AtomicUsize::new(0),
            skipped_binary: AtomicUsize::new(0),
            skipped_denied: AtomicUsize::new(0),
            skipped_escaped: AtomicUsize::new(0),
            over_bound: AtomicBool::new(false),
            cancelled: AtomicBool::new(false),
        }
    }

    /// Walk `root` in parallel, collecting every match.
    ///
    /// The walk is parallel, so the order files are visited in is the
    /// schedule's and not the tree's. Nothing here depends on it: every match
    /// is collected and the caller sorts the result.
    fn run(&self, root: &Path) {
        Workspace::parallel_walk(root).run(|| {
            let mut finder = SearcherBuilder::new().line_number(true).build();
            let mut local: Vec<Found> = Vec::new();
            Box::new(move |entry| {
                if let Some(context) = self.context
                    && context.expired()
                {
                    self.cancelled.store(true, Ordering::SeqCst);
                    return WalkState::Quit;
                }
                let file = match entry {
                    Ok(entry) => entry.into_path(),
                    Err(_) => return WalkState::Continue,
                };
                if !file.is_file() {
                    return WalkState::Continue;
                }
                if self.searched.load(Ordering::Relaxed) >= MAX_FILES {
                    self.over_bound.store(true, Ordering::SeqCst);
                    return WalkState::Quit;
                }
                if let Some(globs) = self.globs
                    && !globs.matched(&file, false).is_whitelist()
                {
                    return WalkState::Continue;
                }
                let relative = self.workspace.relative(&file);
                // One check for both questions: containment, then the policy. A
                // symlink inside the tree that points outside is refused here,
                // so the file is never opened.
                match self.workspace.authorize(Action::FsRead, &relative) {
                    Ok(_) => {}
                    Err(refusal)
                        if refusal.code() == ErrorCode::PathOutsideWorkspace
                            || (refusal.code() == ErrorCode::PathInvalid
                                && !refusal.is_hardlinked_name()) =>
                    {
                        self.skipped_escaped.fetch_add(1, Ordering::Relaxed);
                        return WalkState::Continue;
                    }
                    Err(_) => {
                        self.skipped_denied.fetch_add(1, Ordering::Relaxed);
                        return WalkState::Continue;
                    }
                }
                let bytes = match Workspace::searchable(&relative, &file) {
                    Ok(Some(bytes)) => bytes,
                    Ok(None) => {
                        self.skipped_binary.fetch_add(1, Ordering::Relaxed);
                        return WalkState::Continue;
                    }
                    Err(_) => {
                        self.skipped_denied.fetch_add(1, Ordering::Relaxed);
                        return WalkState::Continue;
                    }
                };
                self.searched.fetch_add(1, Ordering::Relaxed);
                local.clear();
                let sink = UTF8(|line_number, line| {
                    let start = self
                        .matcher
                        .find(line.as_bytes())
                        .map_err(std::io::Error::other)?
                        .map_or(0, |found| found.start());
                    let text = line.trim_end_matches(['\n', '\r']);
                    local.push(Found {
                        path: relative.clone(),
                        line: line_number,
                        column: start as u64 + 1,
                        text: clip(text),
                        hash: hash(text.as_bytes()),
                    });
                    Ok(true)
                });
                if finder.search_slice(self.matcher, &bytes, sink).is_ok() {
                    if !local.is_empty()
                        && let Ok(mut shared) = self.found.lock()
                    {
                        shared.append(&mut local);
                    }
                } else {
                    // The searcher refused the file as text: invalid UTF-8 past
                    // the sniffed window. It is counted with the binaries,
                    // because the answer to "why was this file not searched" is
                    // the same one - it is not text this search can read - and
                    // half-collected matches are dropped rather than returned,
                    // since a partial answer that looks complete is worse.
                    local.clear();
                    self.skipped_binary.fetch_add(1, Ordering::Relaxed);
                }
                WalkState::Continue
            })
        });
    }

    /// The matches collected, or the refusal the walk ended on.
    fn take_matches(&self) -> Result<Vec<Found>, Refusal> {
        if self.cancelled.load(Ordering::SeqCst) {
            return Err(Refusal::timeout(self.pattern));
        }
        if self.over_bound.load(Ordering::SeqCst) {
            return Err(Refusal::argument(
                "path",
                &format!(
                    "the tree holds more than {MAX_FILES} files, which is past the search \
                     bound; narrow it with `path` or `glob`"
                ),
            ));
        }
        let mut collected = self
            .found
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Ok(std::mem::take(&mut *collected))
    }
}

/// Compile `pattern` the way `rg` would.
///
/// `grep-regex` is the crate `rg` compiles its patterns with, so this is the
/// same dialect, the same `\b` and `\p{...}` support, and the same error
/// messages. An invalid pattern is `tool.invalid_argument` naming the pattern:
/// a regex that does not compile is an argument the caller got wrong, not a
/// tool failure, and a search for the broken text as a literal would silently
/// answer a question nobody asked.
fn compile(
    pattern: &str,
    sensitivity: CaseSensitivity,
) -> Result<grep_regex::RegexMatcher, Refusal> {
    if pattern.is_empty() {
        return Err(Refusal::argument(
            "pattern",
            "it is empty; every line would match",
        ));
    }
    RegexMatcherBuilder::new()
        .case_insensitive(matches!(sensitivity, CaseSensitivity::Insensitive))
        .build(pattern)
        .map_err(|error| {
            Refusal::argument(
                "pattern",
                &format!("`{pattern}` is not a regular expression: {error}"),
            )
        })
}

/// The hand-written module prompt for the `search` namespace.
///
/// Injected into the compiled request's `--- repl ---` section and exposed as
/// `ai.search.__prompt__`.
const MODULE_PROMPT: &str = "### ai.search
Namespace: ai.search
Available tools: search.grep, search.glob, search.ast_search, search.ast_rewrite

Purpose:
  In-process regex grep, glob listing, AST search and all-or-nothing AST
  rewrite over the workspace; no process is spawned.

When to use / when not to use:
  Use search.grep for text/regex, search.glob to list files, search.ast_search
  for syntax (not comments or strings), and search.ast_rewrite for structural
  rewrites. Use fs.read for whole-file content. Hidden files are skipped;
  symlinks are not followed; .gitignore/.ignore apply, not the global git ignore.

How to use:
  search.grep(pattern, path=\".\", glob=None, case_sensitive=True, max_matches=None)
  search.glob(pattern, path=\".\", max_paths=None)
  search.ast_search(pattern, path=\".\", language=None, glob=None, max_matches=None)
  search.ast_rewrite(pattern, rewrite, dry_run, path=\".\", language=None, glob=None)
  Example: search.grep(pattern=\"needle\", path=\"src\", glob=\"*.rs\") and
  search.ast_rewrite(pattern=\"foo($A)\", rewrite=\"bar($A)\", dry_run=True).
  grep, glob and ast_search return count, truncated, stopped and skip counts.
  grep adds files_searched and matches:[{path,line,column,text,hash}]; glob adds
  paths:[{path,bytes}]; ast_search adds files_searched, files_skipped and
  matches:[{path,line,column,kind,text,hash}]. ast_rewrite returns applied,
  written, files_scanned, files_skipped, files_changed and
  files:[{path,edits,before_hash,after_hash}].
  Matches and paths are sorted (by path, line, column; 1-based). $A captures
  one AST node, $$$B zero or more. language is rust, python, typescript, tsx,
  cpp, bash or json. dry_run is required: true previews (applied: false,
  written: 0), false applies (applied: true).

Good practices:
- Narrow with path, glob or language; glob is gitignore syntax (*.rs, src/**,
  ! excludes) and only narrows, never un-ignoring .gitignore.
- Check truncated/stopped; preview rewrites with dry_run=True, inspect, then
  dry_run=False.

Bad practices:
- Do not use grep for syntax questions or omit dry_run (required, refused).
- Do not assume ignored, hidden or symlinked paths are searched; check skip
  counters when results look empty.

Limits and refusals:
- Defaults: grep max_matches 50 (1..1000), glob max_paths 1000 (1..10000),
  ast_search max_matches 50 (1..1000); result budget may stop early. Match
  text clips at 200 chars; grep skips/counts files over 2 MiB, binary or
  non-UTF-8; ast_search skips/counts files over 8 MiB or unsupported languages.
- Trees past the 50,000-file walk bound: grep/ast_search/ast_rewrite refuse
  (tool.invalid_argument); glob stops with truncated and stopped=max_files.
  Refusals: tool.invalid_argument for bad regex/glob/AST pattern/language/
  argument; path.outside_workspace, path.invalid or permission.denied for
  path/policy; tool.failed for non-UTF-8 or unreadable files in ast_rewrite or
  a failed apply write (names files already written); kernel.timeout when the
  deadline expires in grep/ast_search.
- ast_rewrite is all-or-nothing: writes only after every file is authorized,
  read, decoded, parsed and rendered; preview needs fs.read, apply needs fs.edit.";

/// The `search` schemas: grep, glob, AST search and AST rewrite.
///
/// # Errors
///
/// [`SchemaError`] when one capability's name or parameter declaration is not a
/// shape the bridge accepts: see [`grep_schema`], [`glob_schema`] and
/// [`crate::replen_tools::search_ast::schemas`].
pub fn schemas() -> Result<Vec<CapabilitySchema>, SchemaError> {
    let mut all = vec![grep_schema()?, glob_schema()?];
    all.extend(crate::replen_tools::search_ast::schemas()?);
    Ok(all)
}

/// Declare every `search` capability on `bridge`, answered by `workspace`.
///
/// The same seam `fs::declare` is: a capability arrives by being declared with a
/// handler, and the determinism declaration in its schema is then the registry's
/// to enforce. A caller that wants the whole surface declares `fs` and `search`
/// and has the namespaces a model reads through `help(ai.fs)` and
/// `help(ai.search)`.
///
/// # Errors
///
/// [`DeclareError::Schema`] when a schema is not a capability declaration or a
/// capability has a schema and no handler, and [`DeclareError::Descriptor`]
/// when the bridge already holds a capability with the same name.
pub fn declare(bridge: &mut Bridge, workspace: &Workspace) -> Result<(), DeclareError> {
    for schema in schemas()? {
        let name = schema.name.clone();
        let handler = handler(&name, workspace.clone()).ok_or_else(|| {
            DeclareError::Schema(SchemaError::Parameter {
                name: name.clone(),
                reason: "has a schema and no handler".to_owned(),
            })
        })?;
        bridge.declare(schema, handler)?;
    }
    bridge.declare_namespace_prompt("search", MODULE_PROMPT)?;
    Ok(())
}

/// The handler that answers one `search` capability name.
fn handler(name: &str, workspace: Workspace) -> Option<NativeHandler> {
    let refuse = |refusal: Refusal| refusal.envelope();
    Some(match name {
        "search.grep" => Box::new(move |arguments: &Value, context: &CallContext| {
            let pattern = crate::replen_tools::fs::text(arguments, "pattern").map_err(refuse)?;
            let path = crate::replen_tools::fs::text_opt(arguments, "path")
                .unwrap_or(".")
                .to_owned();
            let glob = crate::replen_tools::fs::text_opt(arguments, "glob").map(str::to_owned);
            let case_sensitive = crate::replen_tools::fs::boolean(arguments, "case_sensitive")
                .map_err(refuse)?
                .unwrap_or(true);
            let sensitivity = if case_sensitive {
                CaseSensitivity::Sensitive
            } else {
                CaseSensitivity::Insensitive
            };
            let max_matches = crate::replen_tools::fs::integer(arguments, "max_matches")
                .map_err(refuse)?
                .map(|value| {
                    usize::try_from(value)
                        .map_err(|_| Refusal::argument("max_matches", "it must not be negative"))
                })
                .transpose()
                .map_err(refuse)?;
            workspace
                .grep_with(
                    pattern,
                    &path,
                    glob.as_deref(),
                    sensitivity,
                    max_matches,
                    Some(context),
                )
                .map_err(refuse)
        }),
        "search.glob" => Box::new(move |arguments: &Value, _context: &CallContext| {
            let pattern = crate::replen_tools::fs::text(arguments, "pattern").map_err(refuse)?;
            let path = crate::replen_tools::fs::text_opt(arguments, "path")
                .unwrap_or(".")
                .to_owned();
            let max_paths = crate::replen_tools::fs::integer(arguments, "max_paths")
                .map_err(refuse)?
                .map(|value| {
                    usize::try_from(value)
                        .map_err(|_| Refusal::argument("max_paths", "it must not be negative"))
                })
                .transpose()
                .map_err(refuse)?;
            workspace.glob(pattern, &path, max_paths).map_err(refuse)
        }),
        "search.ast_search" => Box::new(move |arguments: &Value, context: &CallContext| {
            let pattern = crate::replen_tools::fs::text(arguments, "pattern").map_err(refuse)?;
            let path = crate::replen_tools::fs::text_opt(arguments, "path")
                .unwrap_or(".")
                .to_owned();
            let language = crate::replen_tools::fs::text_opt(arguments, "language");
            let glob = crate::replen_tools::fs::text_opt(arguments, "glob");
            let max_matches = crate::replen_tools::fs::integer(arguments, "max_matches")
                .map_err(refuse)?
                .map(|value| {
                    usize::try_from(value)
                        .map_err(|_| Refusal::argument("max_matches", "it must not be negative"))
                })
                .transpose()
                .map_err(refuse)?;
            workspace
                .ast_search_with(pattern, &path, language, glob, max_matches, Some(context))
                .map_err(refuse)
        }),
        "search.ast_rewrite" => Box::new(move |arguments: &Value, _context: &CallContext| {
            let pattern = crate::replen_tools::fs::text(arguments, "pattern").map_err(refuse)?;
            let rewrite = crate::replen_tools::fs::text(arguments, "rewrite").map_err(refuse)?;
            let path = crate::replen_tools::fs::text_opt(arguments, "path")
                .unwrap_or(".")
                .to_owned();
            let language = crate::replen_tools::fs::text_opt(arguments, "language");
            let glob = crate::replen_tools::fs::text_opt(arguments, "glob");
            let dry_run = crate::replen_tools::fs::boolean(arguments, "dry_run")
                .map_err(refuse)?
                .unwrap_or(true);
            let mode = if dry_run {
                crate::replen_tools::search_ast::RewriteMode::DryRun
            } else {
                crate::replen_tools::search_ast::RewriteMode::Apply
            };
            workspace
                .ast_rewrite(pattern, rewrite, &path, language, glob, mode)
                .map_err(refuse)
        }),
        _ => return None,
    })
}

/// `search.grep`: a regular expression, over a tree.
///
/// # Errors
///
/// [`SchemaError`] when the capability name is not `namespace.member`, or when
/// a parameter is not a Python identifier, is declared twice, or puts a
/// required parameter after an optional one.
pub fn grep_schema() -> Result<CapabilitySchema, SchemaError> {
    Ok(CapabilitySchema::new(
        "search.grep",
        Determinism::Nondeterministic,
        "Search a tree for a regular expression and return the matching lines in a fixed order.",
    )?
    .described(
        "In process, through the crates ripgrep is built from: `grep-regex` compiles the \
         pattern and `grep-searcher` searches with it, over `ignore`'s walk run in \
         parallel. No `rg`, no `find`, no process spawned. `.gitignore` and `.ignore` \
         decide what is searched, hidden files are skipped, and a binary file is \
         skipped and counted rather than read.\n\
         \n\
         `pattern` is a regular expression in the dialect `rg` speaks: `\\bword\\b` for \
         a whole word, `foo|bar` for alternation, `^` and `$` for anchors, `\\d+` and \
         `\\p{Greek}` for classes and properties. A pattern that does not compile is \
         `tool.invalid_argument` naming the pattern, never a literal search that \
         quietly matches nothing.\n\
         \n\
         `case_sensitive` defaults to true. `glob` narrows which files are searched, \
         with gitignore semantics: `*.rs` is every Rust file at any depth, `src/**` is \
         everything under `src`, and a leading `!` excludes. It only narrows: a \
         pattern never un-ignores a file `.gitignore` excluded.\n\
         \n\
         One match per line is reported, at the first position the expression matches \
         on it, which is what `rg` does without `-o`.\n\
         \n\
         The result is `{pattern, path, count, truncated, stopped, files_searched, \
         files_skipped_binary, files_skipped_denied, files_skipped_escaped, \
         matches}`, each match `{path, line, column, text, hash}` with `line` and \
         `column` 1-based and `column` a byte offset within the line. \
         `files_skipped_binary` counts the files that are not text this search can \
         read: past the size cap, holding a NUL, or not valid UTF-8. `files_skipped_denied` \
          counts a candidate the policy refused or the single-name rule refused (a \
          hardlink is a second name for one inode, so the name is inside the tree and \
          its bytes are not); `files_skipped_escaped` counts a candidate containment \
          refused because a link points outside the tree. `text` is \
         clipped to 200 characters. The order is by path, then line, then column, so \
         the same query over the same tree returns the same sequence twice.\n\
         \n\
         `max_matches` defaults to 50, and the result also stops at the frame \
         budget; `stopped` says which bound was hit, so `truncated` is never a \
         mystery. The bound is applied after the sort and not during the walk, \
         because stopping the walk early would make which matches came back depend \
         on the thread schedule.",
    )
    .parameter(
        "pattern",
        ValueKind::String,
        "The regular expression to find, in `rg`'s dialect.",
    )?
    .optional_parameter(
        "path",
        ValueKind::String,
        "The directory to search; the workspace root by default.",
    )?
    .optional_parameter(
        "glob",
        ValueKind::String,
        "A glob narrowing which files are searched, as `rg -g` takes it.",
    )?
    .optional_parameter(
        "case_sensitive",
        ValueKind::Boolean,
        "Match case exactly; true by default.",
    )?
    .optional_parameter(
        "max_matches",
        ValueKind::Integer,
        "How many matches to return; 50 by default.",
    )?
    .returns(
        "dict",
        "The matches in path, line, column order, and what the walk skipped.",
    ))
}

/// `search.glob`: the paths a pattern names.
///
/// # Errors
///
/// [`SchemaError`] when the capability name is not `namespace.member`, or when
/// a parameter is not a Python identifier, is declared twice, or puts a
/// required parameter after an optional one.
pub fn glob_schema() -> Result<CapabilitySchema, SchemaError> {
    Ok(CapabilitySchema::new(
        "search.glob",
        Determinism::Nondeterministic,
        "List the paths in a tree that a glob matches, sorted by path.",
    )?
    .described(
        "The same walker as `search.grep`, with the glob as its override matcher, so \
         the two capabilities agree about what is in the tree. `*.rs` is every Rust \
         file at any depth, `src/**` is everything under `src`, `**/*.gen.rs` crosses \
         directories, and a leading `!` excludes. A malformed glob is refused by name \
         rather than treated as a pattern that matches nothing.\n\
         \n\
         The result is `{pattern, path, count, truncated, stopped, \
         files_skipped_denied, files_skipped_escaped, paths}`, each path \
         `{path, bytes}` with `path` relative to the workspace root. Sorted by path, \
         so the same query over the same tree returns the same sequence twice. \
         `files_skipped_escaped` counts the candidates containment refused - a link \
         inside the tree that points outside it - and `files_skipped_denied` the ones \
         the policy refused or the single-name rule refused because the file has \
         another name; a hardlink is inside the tree, so it is denied here and not \
         escaped, so an empty `paths` says which kind of empty it is.",
    )
    .parameter(
        "pattern",
        ValueKind::String,
        "The glob to match paths against.",
    )?
    .optional_parameter(
        "path",
        ValueKind::String,
        "The directory to walk; the workspace root by default.",
    )?
    .optional_parameter(
        "max_paths",
        ValueKind::Integer,
        "How many paths to return; 1000 by default.",
    )?
    .returns("dict", "The matching paths in sorted order."))
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::os::unix::fs::MetadataExt;

    use crate::replen_bridge::ErrorClass;
    use crate::replen_permissions::{Decision, Pattern, Policy, Rule, Scope};
    use crate::replen_testkit::TempDir;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A workspace whose writes and edits are allowed, so a fixture can be built
    /// through the same gate a cell would use.
    fn workspace(dir: &TempDir) -> Result<Workspace, Box<dyn std::error::Error>> {
        let policy = Policy::build(
            Scope::Workspace,
            vec![
                Rule::new(
                    Action::FsWrite,
                    Pattern::any(),
                    Decision::Allow,
                    Scope::Workspace,
                ),
                Rule::new(
                    Action::FsEdit,
                    Pattern::any(),
                    Decision::Allow,
                    Scope::Workspace,
                ),
            ],
        )?;
        Ok(Workspace::open(dir.path())?.with_policy(policy))
    }

    /// A tree with three files, a hidden file, an ignored file and a nested
    /// directory.
    fn tree(dir: &TempDir) -> Result<(), Box<dyn std::error::Error>> {
        std::fs::create_dir_all(dir.join("src"))?;
        std::fs::create_dir_all(dir.join("docs"))?;
        std::fs::write(
            dir.join("src/main.rs"),
            "fn main() {\n    let needle = 1;\n}\n",
        )?;
        std::fs::write(dir.join("src/lib.rs"), "pub fn needle() {}\n")?;
        std::fs::write(dir.join("docs/notes.md"), "no match here\n")?;
        std::fs::write(dir.join(".hidden.rs"), "needle in a hidden file\n")?;
        std::fs::write(dir.join("generated.rs"), "needle in an ignored file\n")?;
        std::fs::write(dir.join(".gitignore"), "generated.rs\n")?;
        Ok(())
    }

    #[test]
    fn search_grep_finds_the_same_matches_twice_in_the_same_order() -> TestResult {
        let dir = TempDir::new("search-order")?;
        tree(&dir)?;
        let workspace = workspace(&dir)?;

        let first = workspace.grep("needle", ".", None, CaseSensitivity::Sensitive, None)?;
        let second = workspace.grep("needle", ".", None, CaseSensitivity::Sensitive, None)?;
        assert_eq!(
            first, second,
            "the same query over the same tree must agree"
        );
        assert_eq!(
            first["matches"], second["matches"],
            "and the sequence must be the same, not merely the set"
        );

        // The walk is deterministic because it is sorted, not because the
        // filesystem happened to hand the entries back in order: the fixture
        // creates `src/` before `docs/`, and the result is still sorted.
        let paths: Vec<&str> = first["matches"]
            .as_array()
            .ok_or("matches must be a list")?
            .iter()
            .filter_map(|found| found["path"].as_str())
            .collect();
        assert_eq!(paths, vec!["src/lib.rs", "src/main.rs"]);
        assert_eq!(first["count"], 2);
        Ok(())
    }

    #[test]
    fn search_grep_reports_path_line_column_and_hash() -> TestResult {
        let dir = TempDir::new("search-shape")?;
        tree(&dir)?;
        let workspace = workspace(&dir)?;

        let found = workspace.grep(
            "needle",
            "src/main.rs",
            None,
            CaseSensitivity::Sensitive,
            None,
        )?;
        let matches = found["matches"]
            .as_array()
            .ok_or("matches must be a list")?;
        assert_eq!(matches.len(), 1);
        let first = &matches[0];
        assert_eq!(first["path"], "src/main.rs");
        assert_eq!(first["line"], 2, "the second line holds the needle");
        assert_eq!(first["column"], 9, "`needle` starts at byte 9");
        assert_eq!(first["text"], "    let needle = 1;");
        assert_eq!(
            first["hash"],
            hash(b"    let needle = 1;").as_str(),
            "the hash is of the matched line"
        );
        Ok(())
    }

    #[test]
    fn search_grep_honours_gitignore_and_hidden_files() -> TestResult {
        let dir = TempDir::new("search-ignore")?;
        tree(&dir)?;
        let workspace = workspace(&dir)?;

        let found = workspace.grep("needle", ".", None, CaseSensitivity::Sensitive, None)?;
        let paths: Vec<&str> = found["matches"]
            .as_array()
            .ok_or("matches must be a list")?
            .iter()
            .filter_map(|entry| entry["path"].as_str())
            .collect();
        assert!(
            !paths.contains(&".hidden.rs"),
            "a hidden file is not searched: {paths:?}"
        );
        assert!(
            !paths.contains(&"generated.rs"),
            "an ignored file is not searched: {paths:?}"
        );
        Ok(())
    }

    #[test]
    fn search_grep_narrows_by_glob() -> TestResult {
        let dir = TempDir::new("search-glob")?;
        tree(&dir)?;
        let workspace = workspace(&dir)?;

        let narrowed = workspace.grep(
            "needle",
            ".",
            Some("*.md"),
            CaseSensitivity::Sensitive,
            None,
        )?;
        assert_eq!(narrowed["count"], 0, "no Markdown file holds the needle");
        assert_eq!(narrowed["files_searched"], 1);

        let only_src = workspace.grep(
            "needle",
            ".",
            Some("src/**"),
            CaseSensitivity::Sensitive,
            None,
        )?;
        assert_eq!(only_src["count"], 2);
        Ok(())
    }

    #[test]
    fn search_grep_is_case_insensitive_when_asked() -> TestResult {
        let dir = TempDir::new("search-case")?;
        std::fs::write(dir.join("a.txt"), "Needle\nneedle\nNEEDLE\n")?;
        let workspace = workspace(&dir)?;

        let exact = workspace.grep("needle", ".", None, CaseSensitivity::Sensitive, None)?;
        assert_eq!(exact["count"], 1);
        let folded = workspace.grep("needle", ".", None, CaseSensitivity::Insensitive, None)?;
        assert_eq!(folded["count"], 3);
        Ok(())
    }

    #[test]
    fn search_grep_stops_at_its_bound_and_says_which_one() -> TestResult {
        let dir = TempDir::new("search-bound")?;
        let mut body = String::new();
        for _ in 0..100 {
            body.push_str("needle\n");
        }
        std::fs::write(dir.join("a.txt"), body)?;
        let workspace = workspace(&dir)?;

        let bounded = workspace.grep("needle", ".", None, CaseSensitivity::Sensitive, Some(5))?;
        assert_eq!(bounded["count"], 5);
        assert_eq!(bounded["truncated"], true);
        assert_eq!(bounded["stopped"], "max_matches");
        Ok(())
    }

    #[test]
    fn search_grep_does_not_read_outside_the_workspace() -> TestResult {
        let outer = TempDir::new("search-escape")?;
        let root = outer.join("workspace");
        std::fs::create_dir_all(&root)?;
        std::fs::write(outer.join("outside.txt"), "needle outside\n")?;
        // A link inside the tree that points out of it. The walker yields it as
        // a file; containment refuses it, and the file is never opened.
        std::os::unix::fs::symlink(outer.join("outside.txt"), root.join("link.txt"))?;
        std::fs::write(root.join("inside.txt"), "needle inside\n")?;
        let workspace = Workspace::open(&root)?;

        let found = workspace.grep("needle", ".", None, CaseSensitivity::Sensitive, None)?;
        let paths: Vec<&str> = found["matches"]
            .as_array()
            .ok_or("matches must be a list")?
            .iter()
            .filter_map(|entry| entry["path"].as_str())
            .collect();
        assert_eq!(paths, vec!["inside.txt"], "the escape must not be read");
        assert_eq!(found["files_skipped_escaped"], 1);
        Ok(())
    }

    #[test]
    fn search_a_hardlink_is_denied_not_escaped() -> TestResult {
        let dir = TempDir::new("search-hardlink")?;
        std::fs::create_dir_all(dir.join("public"))?;
        std::fs::write(dir.join("secret.txt"), "needle secret\n")?;
        std::fs::write(dir.join("public/plain.txt"), "needle plain\n")?;
        std::fs::hard_link(dir.join("secret.txt"), dir.join("public/hard.txt"))?;

        // The premise: one inode, two names, and the alias reaches the denied
        // bytes through an ordinary open.
        let named = std::fs::metadata(dir.join("secret.txt"))?;
        let aliased = std::fs::metadata(dir.join("public/hard.txt"))?;
        println!(
            "secret.txt: inode {}, nlink {}; public/hard.txt: inode {}, nlink {}",
            named.ino(),
            named.nlink(),
            aliased.ino(),
            aliased.nlink()
        );
        assert_eq!(named.ino(), aliased.ino(), "the fixture is not one inode");
        assert_eq!(named.nlink(), 2, "the fixture has one name");

        // `secret.txt` is denied by the rule; `public/hard.txt` is allowed by
        // the rule and refused by the single-name check after it. Both are
        // denials, and neither is a path outside the tree.
        let policy = Policy::build(
            Scope::Workspace,
            vec![Rule::new(
                Action::FsRead,
                Pattern::glob("secret.txt")?,
                Decision::Deny,
                Scope::Workspace,
            )],
        )?;
        let workspace = Workspace::open(dir.path())?.with_policy(policy);

        let found = workspace.grep("needle", ".", None, CaseSensitivity::Sensitive, None)?;
        let paths: Vec<&str> = found["matches"]
            .as_array()
            .ok_or("matches must be a list")?
            .iter()
            .filter_map(|entry| entry["path"].as_str())
            .collect();
        println!("grep: {found}");
        assert_eq!(
            paths,
            vec!["public/plain.txt"],
            "the hardlink's bytes were searched"
        );
        assert_eq!(
            found["files_skipped_denied"], 2,
            "grep did not count the rule denial and the hardlink denial together: {found}"
        );
        assert_eq!(
            found["files_skipped_escaped"], 0,
            "grep counted the hardlink as an escaped path: {found}"
        );

        let listed = workspace.glob("*.txt", ".", None)?;
        let listed_paths: Vec<&str> = listed["paths"]
            .as_array()
            .ok_or("paths must be a list")?
            .iter()
            .filter_map(|entry| entry["path"].as_str())
            .collect();
        println!("glob: {listed}");
        assert_eq!(
            listed_paths,
            vec!["public/plain.txt"],
            "the hardlink was listed as a readable path"
        );
        assert_eq!(
            listed["files_skipped_denied"], 2,
            "glob did not count the rule denial and the hardlink denial together: {listed}"
        );
        assert_eq!(
            listed["files_skipped_escaped"], 0,
            "glob counted the hardlink as an escaped path: {listed}"
        );
        Ok(())
    }

    #[test]
    fn search_grep_skips_a_binary_file_and_counts_it() -> TestResult {
        let dir = TempDir::new("search-binary")?;
        std::fs::write(
            dir.join("blob.bin"),
            [0u8, 1, 2, b'n', b'e', b'e', b'd', b'l', b'e'],
        )?;
        std::fs::write(dir.join("a.txt"), "needle\n")?;
        let workspace = workspace(&dir)?;

        let found = workspace.grep("needle", ".", None, CaseSensitivity::Sensitive, None)?;
        assert_eq!(found["count"], 1);
        assert_eq!(found["files_skipped_binary"], 1);
        Ok(())
    }

    #[test]
    fn search_glob_lists_the_same_paths_twice_in_the_same_order() -> TestResult {
        let dir = TempDir::new("search-glob-order")?;
        tree(&dir)?;
        let workspace = workspace(&dir)?;

        let first = workspace.glob("**/*.rs", ".", None)?;
        let second = workspace.glob("**/*.rs", ".", None)?;
        assert_eq!(first, second, "a glob must be reproducible");
        let paths: Vec<&str> = first["paths"]
            .as_array()
            .ok_or("paths must be a list")?
            .iter()
            .filter_map(|entry| entry["path"].as_str())
            .collect();
        assert_eq!(paths, vec!["src/lib.rs", "src/main.rs"]);
        Ok(())
    }

    #[test]
    fn no_results_and_a_refusal_are_different_shapes() -> TestResult {
        // The document's rule 6, as a test: `[]` is "no results", a refusal is a
        // different status carrying a code. A tool that answered `[]` for both
        // would teach the model to retry the wrong thing, and the two answers
        // differ in the field the model branches on.
        let dir = TempDir::new("search-empty-vs-refused")?;
        std::fs::write(dir.join("a.txt"), "haystack\n")?;
        let workspace = workspace(&dir)?;

        let found_nothing =
            workspace.grep("needle", ".", None, CaseSensitivity::Sensitive, None)?;
        assert_eq!(found_nothing["count"], 0, "{found_nothing}");
        assert!(
            found_nothing["matches"]
                .as_array()
                .is_some_and(Vec::is_empty),
            "no results is an empty list, not an error: {found_nothing}"
        );
        assert_eq!(found_nothing["files_searched"], 1, "{found_nothing}");
        assert_eq!(found_nothing["files_skipped_escaped"], 0, "{found_nothing}");

        // And the refusal is not an empty list: it is a code, with a class that
        // says the same call cannot succeed.
        let refused = workspace.grep(
            "needle",
            "../outside",
            None,
            CaseSensitivity::Sensitive,
            None,
        );
        let refusal = refused
            .err()
            .ok_or("a path outside the workspace was searched")?;
        assert_eq!(refusal.code(), ErrorCode::PathOutsideWorkspace);
        assert_eq!(refusal.class(), ErrorClass::Terminal);
        assert!(!refusal.code().retryable());
        Ok(())
    }

    #[test]
    fn search_glob_refuses_a_malformed_pattern() -> TestResult {
        let dir = TempDir::new("search-glob-bad")?;
        let workspace = workspace(&dir)?;
        let refused = workspace.glob("[", ".", None);
        let refusal = refused.err().ok_or("a malformed glob was accepted")?;
        assert_eq!(refusal.code(), ErrorCode::ToolInvalidArgument);
        assert_eq!(refusal.class(), ErrorClass::Terminal);
        Ok(())
    }

    #[test]
    fn search_glob_counts_what_it_skipped() -> TestResult {
        // An empty `paths` has two very different causes: a tree that holds
        // nothing, and a tree whose every candidate was refused. `search.grep`
        // reports both counters; `glob` walks the same tree through the same
        // check and must be able to answer the same question.
        let outer = TempDir::new("search-glob-skipped")?;
        let root = outer.join("workspace");
        std::fs::create_dir_all(&root)?;
        std::fs::write(outer.join("outside.txt"), "not ours\n")?;
        std::os::unix::fs::symlink(outer.join("outside.txt"), root.join("escape.txt"))?;
        std::fs::create_dir_all(root.join("closed"))?;
        std::fs::write(root.join("closed/secret.txt"), "hidden\n")?;
        std::fs::write(root.join("open.txt"), "readable\n")?;
        let policy = Policy::build(
            Scope::Workspace,
            vec![
                Rule::new(
                    Action::FsRead,
                    Pattern::any(),
                    Decision::Allow,
                    Scope::Workspace,
                ),
                Rule::new(
                    Action::FsRead,
                    Pattern::prefix("closed"),
                    Decision::Deny,
                    Scope::Workspace,
                ),
            ],
        )?;
        let workspace = Workspace::open(&root)?.with_policy(policy);

        let listed = workspace.glob("*.txt", ".", None)?;
        let paths: Vec<&str> = listed["paths"]
            .as_array()
            .ok_or("paths must be a list")?
            .iter()
            .filter_map(|entry| entry["path"].as_str())
            .collect();
        assert_eq!(paths, vec!["open.txt"], "only the readable path is listed");
        assert_eq!(listed["files_skipped_escaped"], 1, "{listed}");
        assert_eq!(listed["files_skipped_denied"], 1, "{listed}");
        Ok(())
    }

    #[test]
    fn search_grep_regex_understands_words_alternation_and_anchors() -> TestResult {
        // The property that separates this from a literal scan, asserted on
        // text where a literal search gives a different answer: `\bneedle\b`
        // must not match `needles`, `foo|bar` must match both, and `^` must
        // anchor to the start of the line rather than of the file.
        let dir = TempDir::new("search-regex")?;
        std::fs::write(
            dir.join("a.txt"),
            "needle here\nneedles there\nfoo and bar\n  ^ not an anchor\n",
        )?;
        let workspace = workspace(&dir)?;

        let word = workspace.grep(r"\bneedle\b", ".", None, CaseSensitivity::Sensitive, None)?;
        assert_eq!(word["count"], 1, "`\\b` excludes `needles`: {word}");
        assert_eq!(word["matches"][0]["line"], 1);

        let either = workspace.grep("foo|bar", ".", None, CaseSensitivity::Sensitive, None)?;
        assert_eq!(either["count"], 1, "one match per line: {either}");

        let anchored = workspace.grep("^needle", ".", None, CaseSensitivity::Sensitive, None)?;
        assert_eq!(anchored["count"], 2, "`^` anchors to the line: {anchored}");

        // A pattern that is not a regex is an argument error naming it, not a
        // literal search that matches nothing.
        let refused = workspace.grep("a(b", ".", None, CaseSensitivity::Sensitive, None);
        let refusal = refused.err().ok_or("an invalid regex was accepted")?;
        assert_eq!(refusal.code(), ErrorCode::ToolInvalidArgument);
        assert!(
            refusal.message().contains("not a regular expression"),
            "{}",
            refusal.message()
        );
        Ok(())
    }

    #[test]
    fn search_grep_regex_reports_the_column_of_the_match_not_of_the_line() -> TestResult {
        let dir = TempDir::new("search-regex-column")?;
        std::fs::write(dir.join("a.txt"), "xxx foo yyy\n")?;
        let workspace = workspace(&dir)?;
        let found = workspace.grep("fo+", ".", None, CaseSensitivity::Sensitive, None)?;
        assert_eq!(found["matches"][0]["column"], 5, "`foo` starts at byte 5");
        Ok(())
    }

    #[test]
    fn search_every_capability_declares_itself_nondeterministic() -> TestResult {
        let schemas = schemas()?;
        assert_eq!(schemas.len(), 4, "grep, glob, ast_search, ast_rewrite");
        let names: Vec<&str> = schemas.iter().map(|schema| schema.name.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "search.grep",
                "search.glob",
                "search.ast_search",
                "search.ast_rewrite"
            ]
        );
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

    #[test]
    fn search_declares_every_capability_on_a_real_bridge() -> TestResult {
        // The wiring seam, checked rather than described: every schema gets a
        // handler, and a call reaches it through the registry's route.
        let dir = TempDir::new("search-declare")?;
        std::fs::write(dir.join("a.rs"), "fn f() { todo!() }\n")?;
        let workspace = workspace(&dir)?;
        // The built-in count is read from the bridge, not written here: a
        // literal would rot the day another crate declares a default
        // capability, and the four search names are already pinned by the test
        // above.
        let builtins = Bridge::new()?.schemas().count();
        let mut bridge = Bridge::new()?;
        declare(&mut bridge, &workspace)?;
        let search: Vec<&str> = bridge
            .schemas()
            .map(|schema| schema.name.as_str())
            .filter(|name| name.starts_with("search."))
            .collect();
        assert_eq!(
            search,
            [
                "search.ast_rewrite",
                "search.ast_search",
                "search.glob",
                "search.grep"
            ],
            "the four search capabilities joined the built-ins"
        );
        assert_eq!(
            bridge.schemas().count(),
            builtins + search.len(),
            "`declare` added its four and changed nothing else"
        );

        let deadline =
            crate::replen_kernel::deadline::Deadline::after(std::time::Duration::from_secs(5));
        let context = CallContext::new(
            crate::replen_kernel::protocol::CellId::new("cell-1")?,
            deadline,
            std::sync::Arc::new(crate::replen_kernel::capability::CallCancels::new()),
        );
        let call = crate::replen_kernel::protocol::CallEvent {
            id: crate::replen_kernel::protocol::CellId::new("cell-1")?,
            call: crate::replen_kernel::protocol::CallId::new("call-1")?,
            capability: "search.ast_search".to_owned(),
            arguments: json!({"pattern": "todo!()"}),
            background: false,
        };
        let found = bridge.call(&call, &context)?;
        assert_eq!(found["count"], 1, "{found}");
        assert_eq!(found["matches"][0]["path"], "a.rs");
        Ok(())
    }

    #[test]
    fn search_no_process_is_spawned() {
        // The checklist item, as a check rather than a promise: both modules'
        // own source, read at compile time, must not spell the two ways safe
        // Rust starts a process. The needles are assembled from pieces so this
        // test does not match itself.
        let spawn = concat!("process::", "Command");
        let run = concat!("Command::", "new");
        for (name, source) in [
            ("search.rs", include_str!("search.rs")),
            ("search_ast.rs", include_str!("search_ast.rs")),
            ("fs.rs", include_str!("fs.rs")),
        ] {
            assert!(
                !source.contains(spawn),
                "{name} starts a process; search is in process or it is not a search"
            );
            assert!(!source.contains(run), "{name} starts a process");
        }
    }
}
