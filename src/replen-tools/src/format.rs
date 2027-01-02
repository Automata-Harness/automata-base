//! `format::after_write`: format what a write just put on disk.
//!
//! `fs.write`, `fs.edit` and `fs.multi_edit` call
//! [`after_write`](crate::replen_tools::format::after_write) once their
//! bytes are on disk. The formatter is the one R2.6's [`fmt`] module
//! declares: this module reads that table and never keeps a second copy, so
//! `ai.fmt` and the write path cannot disagree about what formats what.
//!
//! # The formatter must never lose the write
//!
//! A formatter is a program that rewrites a file, and every one of them can
//! refuse (a half-written function is exactly what a model produces), time out,
//! exit 0 with empty output, or drop content it could not parse. The caller did
//! not ask for the format and cannot be told to call again, so the write path
//! is more careful than `ai.fmt`:
//!
//! - the formatted bytes must contain every token the write contains, in the
//!   same order, and must not be empty - an exit status of 0 is not enough;
//! - a refusal, a timeout, empty output or dropped content **writes the bytes
//!   the call wrote back**, and reports `formatted: false` with the formatter's
//!   own message;
//! - a missing formatter is the same shape, not an error: the write succeeded
//!   and the result says so.
//!
//! The bytes are formatted only after the write was authorised and is on disk.
//! A read never calls this module, and a file the call did not name is never
//! touched.
//!
//! # What the model is told
//!
//! [`FormatOutcome::merge_into`](crate::replen_tools::format::FormatOutcome::merge_into) adds
//! `formatted` to the write's result, and
//! `reason` when it did not run; when it did, `changed`, `language`, `program`,
//! the formatter's `diff` in `fs.edit`'s hunk shape, and `lines` when the line
//! count moved. The diff is enough for the model to know its remembered line
//! numbers are stale, and it is also a `display.diff` fact (`ADR-0009`), which
//! `crate::replen_kernel::display::facts_for_call` derives from the same result.
//!
//! # Language resolution
//!
//! The extractor's extension table answers per file; the workspace registry
//! answers per project. [`language_of`](crate::replen_tools::format::language_of) says which
//! wins where they disagree:
//! the per-file answer wins wherever the extractor has one, and where it
//! abstains - `tsx` is the known case (K3.4's follow-up) - the formatter table's
//! row stands if the project declares that language.

use std::path::Path;

use crate::replen_extract::Language as ExtractorLanguage;
use crate::replen_permissions::Action;
use serde_json::{Value, json};

use crate::replen_tools::fmt::{FORMATTERS, Formatter, extension, for_extension_in, for_path_in};
use crate::replen_tools::fs::{DIFF_LINES, Refusal, Workspace, hash};

/// How long the write path lets a formatter run.
///
/// The same default `ai.proc.run` gives a command: a formatter is a program on
/// the turn's critical path, and a program with no deadline is a turn that can
/// hang. A workspace may lower it for a test through
/// [`Workspace::with_format_timeout`](crate::replen_tools::fs::Workspace::with_format_timeout).
pub const WRITE_FORMAT_TIMEOUT_MS: u64 = crate::replen_tools::proc::DEFAULT_TIMEOUT_MS;

/// How many characters of a formatter's stderr a refusal message quotes.
///
/// The whole stream is captured and already clipped by `ai.proc`; a reason
/// travels in the write result, which is the frame's payload, so it quotes the
/// part a person reads and says that it stopped.
const STDERR_IN_REASON: usize = 2_000;

/// The formatter this workspace's table declares for `path`.
///
/// The table is [`Workspace::formatters`], and the search is `fmt`'s
/// [`for_path_in`](crate::replen_tools::fmt::for_path_in) - the same function `ai.fmt` runs -
/// so the write path cannot resolve a row differently from the capability.
fn formatter_for_path(workspace: &Workspace, path: &str) -> Option<&'static Formatter> {
    for_path_in(workspace.formatters(), path)
}

/// The language of `path` for the write path.
///
/// Two tables answer "what language is this file", and they are not the same
/// table. The extractor's extension table
/// ([`Language::from_path`](crate::replen_extract::Language::from_path)) is the per-file
/// answer: the language the file is written in, as the code graph parses it.
/// The workspace registry is the per-project answer: `projects.toml` under the marker
/// declares the languages a project contains, and `replen-workspace` attributes
/// the path to the project that owns it.
///
/// **The per-file answer wins wherever the extractor has one**, because a
/// project declares a *set* of languages and cannot say that a particular file
/// is one of them. Where the extractor abstains, the formatter table's row for
/// the extension is the per-file evidence, and the project's declaration
/// decides whether that row names the project's language: a `.md` or `.tsx`
/// file in a project that declares neither is not project source, and
/// formatting it would be a guess. `None` means "no language this build can
/// name", and the write path reports no formatter for it.
///
/// # `tsx`, the known disagreement
///
/// [`Language::from_extension`](crate::replen_extract::Language::from_extension)
/// deliberately omits `tsx` (K3.4's follow-up): the extractor compiles no TSX
/// grammar, so it cannot parse the file for the graph. [`FORMATTERS`] maps
/// `tsx` to the TypeScript row, because `prettier` formats TSX with its
/// TypeScript parser, and formatting a file is not parsing it for symbols. The
/// formatter table wins here, and the registry is what keeps that from being a
/// guess: a project that declares `typescript` owns the file, so `tsx` resolves
/// to `typescript`; a project that does not declare it gets `formatted: false`
/// with that reason. The extractor's abstention is about the code graph, not
/// about what a formatter can read.
#[must_use]
pub fn language_of(path: &str, declared: Option<&[String]>) -> Option<String> {
    language_from(path, declared, FORMATTERS)
}

/// [`language_of`] against one table, so the write path asks the table in
/// force and not a second copy of it.
fn language_from(
    path: &str,
    declared: Option<&[String]>,
    formatters: &'static [Formatter],
) -> Option<String> {
    if let Some(language) = ExtractorLanguage::from_path(path) {
        return Some(language.name().to_owned());
    }
    let extension = extension(path)?;
    let formatter = for_extension_in(formatters, &extension)?;
    match declared {
        Some(declared)
            if !declared.is_empty()
                && !declared
                    .iter()
                    .any(|language| language == formatter.language) =>
        {
            None
        }
        _ => Some(formatter.language.to_owned()),
    }
}

/// The languages the project that owns `path` declares, when a registry is
/// readable.
///
/// `None` covers both "this workspace has no `projects.toml` under the marker" (a bare
/// directory, a test fixture) and "the path belongs to no project": in either
/// case there is no project declaration to consult, and the per-file table is
/// all the write path has. A registry that does not load is also `None` - the
/// write succeeded, and a broken manifest must not turn it into a refusal.
fn declared_languages(root: &Path, path: &str) -> Option<Vec<String>> {
    let registry = crate::replen_workspace::Registry::load(root).ok()?;
    let project = registry.by_path(Path::new(path))?;
    Some(
        project
            .languages()
            .iter()
            .map(|language| language.as_str().to_owned())
            .collect(),
    )
}

/// The diff a format pass applied, in the shape `fs.edit` reports.
///
/// A formatter may change hundreds of lines, so this is one hunk covering the
/// region between the longest identical prefix and suffix, clipped to
/// [`DIFF_LINES`] lines each side with `clipped: true`.
/// That is enough to tell a model its line numbers moved and a client what to
/// draw; a minimal line diff over two large texts would cost more than it says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormatDiff {
    /// The file the formatter rewrote, relative to the workspace root.
    pub path: String,
    /// The 1-based line where the changed region begins in the pre-format file.
    pub line: usize,
    /// The 1-based column where it begins; always 1, because this diff is
    /// line-based and the shape is `fs.edit`'s.
    pub column: usize,
    /// How many lines the formatter removed, before clipping.
    pub removed_count: usize,
    /// How many lines it added, before clipping.
    pub added_count: usize,
    /// The removed lines, at most [`DIFF_LINES`].
    pub removed: Vec<String>,
    /// The added lines, at most [`DIFF_LINES`].
    pub added: Vec<String>,
    /// Whether either list stopped at the line cap.
    pub clipped: bool,
}

impl FormatDiff {
    /// The diff as the JSON object a result carries.
    #[must_use]
    pub fn as_value(&self) -> Value {
        json!({
            "path": self.path.clone(),
            "line": self.line,
            "column": self.column,
            "removed_count": self.removed_count,
            "added_count": self.added_count,
            "removed": self.removed.clone(),
            "added": self.added.clone(),
            "clipped": self.clipped,
        })
    }
}

/// What the write path's format pass did, or why it did nothing.
///
/// The write succeeded before this value exists: every field describes a
/// degradation or a change, never a failed call. [`merge_into`](Self::merge_into)
/// adds these members to the result `fs.write`, `fs.edit` or `fs.multi_edit`
/// already returned, and updates `bytes` and `hash` to describe the file as the
/// call left it - after the formatter, or after the restore.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormatOutcome {
    /// Whether a formatter ran to completion and its output passed the check.
    pub formatted: bool,
    /// Whether the formatter changed the bytes. False for a no-op run.
    pub changed: bool,
    /// The file's language, when one was resolved.
    pub language: Option<String>,
    /// The formatter's program, when one was selected.
    pub program: Option<&'static str>,
    /// Why nothing was formatted, in the formatter's own words when it spoke.
    pub reason: Option<String>,
    /// The change the formatter applied; empty when it was a no-op, `None`
    /// when no formatter ran.
    pub diff: Option<FormatDiff>,
    /// The file's line count before formatting.
    pub lines_before: usize,
    /// The file's line count after the call.
    pub lines_after: usize,
    /// The file's size in bytes after the call.
    pub bytes: usize,
    /// The blake3 hash of the bytes after the call.
    pub hash: String,
    /// Whether the call's write survived: true on success and after a restore,
    /// false only when a failed formatter's damage could not be undone.
    pub write_intact: bool,
}

impl FormatOutcome {
    /// The outcome of a call that never ran a formatter on the file.
    fn refused(
        language: Option<String>,
        program: Option<&'static str>,
        reason: String,
        written: &[u8],
    ) -> Self {
        let lines = std::str::from_utf8(written).map_or(0, line_count);
        Self {
            formatted: false,
            changed: false,
            language,
            program,
            reason: Some(reason),
            diff: None,
            lines_before: lines,
            lines_after: lines,
            bytes: written.len(),
            hash: hash(written),
            write_intact: true,
        }
    }

    /// The outcome of a formatter run that must not be allowed to keep its
    /// bytes: restore the write, then report what is actually on disk.
    fn refused_after_run(
        language: Option<String>,
        program: Option<&'static str>,
        reason: String,
        written: &[u8],
        absolute: &Path,
    ) -> Self {
        let (reason, write_intact) = match std::fs::write(absolute, written) {
            Ok(()) => (reason, true),
            Err(error) => (
                format!(
                    "{reason}; and the bytes this call wrote could not be restored: {}",
                    error.kind()
                ),
                false,
            ),
        };
        let on_disk = std::fs::read(absolute).unwrap_or_else(|_| written.to_vec());
        let lines = std::str::from_utf8(&on_disk).map_or(0, line_count);
        Self {
            formatted: false,
            changed: false,
            language,
            program,
            reason: Some(reason),
            diff: None,
            lines_before: lines,
            lines_after: lines,
            bytes: on_disk.len(),
            hash: hash(&on_disk),
            write_intact,
        }
    }

    /// Add these members to a write-path result and bring its `bytes` and
    /// `hash` up to what is on disk.
    ///
    /// Members that say nothing are absent rather than null: `reason` only when
    /// something went wrong, and `changed`, `language`, `program` and `diff`
    /// only when a formatter ran. That keeps a plain write's result close to
    /// its old shape - and a bounded one-line summary of it still reaches the
    /// path, which sorts after most of these names. `write_intact` is written
    /// only when it is false: its presence is the warning. `lines` is written
    /// only when the formatter moved the line count, which is the fact the
    /// model needs before it patches line numbers it remembers.
    pub fn merge_into(&self, result: &mut Value) {
        let Some(fields) = result.as_object_mut() else {
            return;
        };
        fields.insert("formatted".to_owned(), Value::Bool(self.formatted));
        if let Some(reason) = &self.reason {
            fields.insert("reason".to_owned(), Value::String(reason.clone()));
        }
        if self.formatted {
            fields.insert("changed".to_owned(), Value::Bool(self.changed));
            if let Some(language) = &self.language {
                fields.insert("language".to_owned(), Value::String(language.clone()));
            }
            if let Some(program) = self.program {
                fields.insert("program".to_owned(), Value::String(program.to_owned()));
            }
            if let Some(diff) = &self.diff {
                fields.insert("diff".to_owned(), diff.as_value());
            }
            if self.changed && self.lines_before != self.lines_after {
                fields.insert(
                    "lines".to_owned(),
                    json!({"before": self.lines_before, "after": self.lines_after}),
                );
            }
        }
        fields.insert("bytes".to_owned(), Value::from(self.bytes));
        fields.insert("hash".to_owned(), Value::String(self.hash.clone()));
        if !self.write_intact {
            fields.insert("write_intact".to_owned(), Value::Bool(false));
        }
    }
}

/// `format::after_write(path, language, bytes)`: format a file the call just
/// wrote, and never lose the write.
///
/// `fs.write`, `fs.edit` and `fs.multi_edit` call this after the bytes are on
/// disk; a read never does. `language` is the file's language when the caller
/// already resolved it (`None` asks this function to resolve it from the
/// extractor's extension table and the workspace registry), and `written` is
/// the exact bytes the call put there.
///
/// # The property
///
/// The formatted bytes must contain every token the write contains, in order,
/// and must not be empty. A formatter may move, indent, wrap and regroup; it
/// may not delete a name. When that check fails - or the formatter refuses,
/// times out or writes something that is not UTF-8 - the bytes the call wrote
/// are **written back** and the result says `formatted: false` with the
/// formatter's own message. The only case where `write_intact` is false is a
/// restore that itself failed, and the reason names it.
///
/// The formatter runs through [`Workspace::run`](crate::replen_tools::fs::Workspace::run),
/// which is the `ai.proc` discipline: an argv and no shell, the program
/// resolved and authorised once, a wall-clock deadline, and stderr captured.
/// The file is authorised for `fs.edit` before the program starts - formatting
/// rewrites the file - so a policy that allows the write but not the edit
/// reports `formatted: false` with the rule, and the write stays. Teardown
/// signals the formatter's process group, which is what `ai.proc` guarantees; a
/// formatter that leaves its group - and any write it makes after the signal -
/// is the sandbox's boundary (R2.8), not this check's.
///
/// The argv names **one** path and no glob or directory, so a formatter cannot
/// be told to reach another file. What it does on its own is the program's
/// choice, and the sandbox is that boundary; what this function proves is that
/// the file the call named still holds the write.
///
/// # Why a missing formatter is not an error
///
/// The write already succeeded. A missing row, a missing binary or a policy
/// that does not allow the program are reported as a degradation - the file is
/// there and the model is told what did not happen - because turning a
/// completed write into a refusal would make the model retry a write that
/// already landed.
pub fn after_write(
    workspace: &Workspace,
    path: &str,
    language: Option<&str>,
    written: &[u8],
) -> FormatOutcome {
    let Some(before) = std::str::from_utf8(written).ok() else {
        return FormatOutcome::refused(
            language.map(str::to_owned),
            None,
            "the bytes this call wrote are not UTF-8, so no text formatter can read them"
                .to_owned(),
            written,
        );
    };
    if !before.chars().any(|character| !character.is_whitespace()) {
        // A formatter has no name to preserve here, and running one would only
        // give an empty-output refusal for a file that is already empty.
        return FormatOutcome::refused(
            language.map(str::to_owned),
            None,
            "the write holds no non-whitespace token, so there is nothing to preserve".to_owned(),
            written,
        );
    }
    let Some(formatter) = formatter_for_path(workspace, path) else {
        let named = language.map(str::to_owned).or_else(|| {
            ExtractorLanguage::from_path(path).map(|language| language.name().to_owned())
        });
        let reason = match (&named, extension(path)) {
            (Some(language), _) => format!("no formatter for {language}"),
            (None, Some(extension)) => format!(
                "no formatter is declared for extension `{extension}`; \
                 `fmt.list` names the ones that are"
            ),
            (None, None) => "no formatter is declared for a name with no extension".to_owned(),
        };
        return FormatOutcome::refused(named, None, reason, written);
    };
    let declared = declared_languages(workspace.root(), path);
    let Some(language) = language
        .map(str::to_owned)
        .or_else(|| language_from(path, declared.as_deref(), workspace.formatters()))
    else {
        return FormatOutcome::refused(
            None,
            Some(formatter.program),
            format!(
                "no formatter for {}: the owning project does not declare it",
                formatter.language
            ),
            written,
        );
    };
    let resolved = match workspace.authorize(Action::FsEdit, path) {
        Ok(resolved) => resolved,
        Err(refusal) => {
            return FormatOutcome::refused(
                Some(language),
                Some(formatter.program),
                refusal.message().to_owned(),
                written,
            );
        }
    };
    let relative = resolved.relative().to_owned();
    let absolute = resolved.absolute().to_path_buf();
    if !absolute.is_file() {
        return FormatOutcome::refused(
            Some(language),
            Some(formatter.program),
            format!("{relative} is not a file a formatter can rewrite"),
            written,
        );
    }
    let (after_bytes, after) = match run_formatter(
        workspace, &language, formatter, &relative, &absolute, before, written,
    ) {
        Ok(checked) => checked,
        Err(outcome) => return *outcome,
    };
    let changed = after != before;
    FormatOutcome {
        formatted: true,
        changed,
        language: Some(language),
        program: Some(formatter.program),
        reason: None,
        // Present even for a no-op: an empty diff is the visible witness that
        // formatting formatted bytes changed nothing. The resolved path is the
        // one the result reports, not the caller's spelling.
        diff: Some(diff_of(&relative, before, &after)),
        lines_before: line_count(before),
        lines_after: line_count(&after),
        bytes: after_bytes.len(),
        hash: hash(&after_bytes),
        write_intact: true,
    }
}

/// Run the formatter and check what it left on disk.
///
/// `Ok` carries the bytes and text the formatter wrote. `Err` is the outcome
/// that restores the write: a refusal, a timeout, a non-zero exit, output that
/// cannot be read back, output that is not UTF-8, or output that drops a token
/// the write contains. Every `Err` names the formatter's own message when it
/// gave one, and the returned outcome writes `written` back to `absolute`.
fn run_formatter(
    workspace: &Workspace,
    language: &str,
    formatter: &Formatter,
    relative: &str,
    absolute: &Path,
    before: &str,
    written: &[u8],
) -> Result<(Vec<u8>, String), Box<FormatOutcome>> {
    let argv = formatter.argv(relative);
    let run = match workspace.run(&argv, workspace.format_timeout()) {
        Ok(run) => run,
        Err(refusal) => {
            return Err(Box::new(FormatOutcome::refused_after_run(
                Some(language.to_owned()),
                Some(formatter.program),
                formatter_refusal_reason(&refusal),
                written,
                absolute,
            )));
        }
    };
    let stderr = run.get("stderr").and_then(Value::as_str).unwrap_or("");
    if run["timed_out"].as_bool() == Some(true) {
        let reason = with_stderr(
            &format!(
                "{} did not finish within the {} ms format deadline and its process group \
                 was killed",
                formatter.program,
                workspace.format_timeout().as_millis()
            ),
            stderr,
        );
        return Err(Box::new(FormatOutcome::refused_after_run(
            Some(language.to_owned()),
            Some(formatter.program),
            reason,
            written,
            absolute,
        )));
    }
    let exit = run["exit_code"].as_i64();
    if exit != Some(0) {
        let reason = with_stderr(
            &format!(
                "{} exited with {}",
                formatter.program,
                exit.map_or_else(
                    || "no status, so it was killed by a signal".to_owned(),
                    |code| code.to_string()
                )
            ),
            stderr,
        );
        return Err(Box::new(FormatOutcome::refused_after_run(
            Some(language.to_owned()),
            Some(formatter.program),
            reason,
            written,
            absolute,
        )));
    }
    let after_bytes = match std::fs::read(absolute) {
        Ok(bytes) => bytes,
        Err(error) => {
            return Err(Box::new(FormatOutcome::refused_after_run(
                Some(language.to_owned()),
                Some(formatter.program),
                format!(
                    "{relative} could not be read back after {}: {}",
                    formatter.program,
                    error.kind()
                ),
                written,
                absolute,
            )));
        }
    };
    let Some(after) = std::str::from_utf8(&after_bytes).ok() else {
        return Err(Box::new(FormatOutcome::refused_after_run(
            Some(language.to_owned()),
            Some(formatter.program),
            format!(
                "{} exited 0 but wrote bytes that are not UTF-8",
                formatter.program
            ),
            written,
            absolute,
        )));
    };
    if let Err(why) = preserves(before, after) {
        return Err(Box::new(FormatOutcome::refused_after_run(
            Some(language.to_owned()),
            Some(formatter.program),
            format!("{} exited 0, but {why}", formatter.program),
            written,
            absolute,
        )));
    }
    let after = after.to_owned();
    Ok((after_bytes, after))
}

/// The refusal a formatter run produced, with the grant that would release it.
fn formatter_refusal_reason(refusal: &Refusal) -> String {
    let mut reason = refusal.message().to_owned();
    if matches!(
        refusal.code(),
        crate::replen_bridge::ErrorCode::PermissionAskTimeout
            | crate::replen_bridge::ErrorCode::PermissionDenied
    ) {
        reason.push_str(
            "; the write is on disk unformatted - grant `proc.exec` for this program \
             to let the formatter run, or leave it unformatted",
        );
    }
    reason
}

/// How many lines `text` has, as `str::lines` counts them.
fn line_count(text: &str) -> usize {
    text.lines().count()
}

/// `message`, with the formatter's stderr quoted when it said anything.
fn with_stderr(message: &str, stderr: &str) -> String {
    let stderr = stderr.trim();
    if stderr.is_empty() {
        return message.to_owned();
    }
    let clipped: String = stderr.chars().take(STDERR_IN_REASON).collect();
    if stderr.chars().count() > STDERR_IN_REASON {
        format!("{message}: {clipped}...")
    } else {
        format!("{message}: {clipped}")
    }
}

/// Whether the formatter's output keeps every token the write contains, in the
/// same order, and is not empty.
///
/// A token here is a run of identifier characters - a name, a keyword or a
/// number - not a whitespace-delimited word. That is the reading of the
/// contract's "it may not delete a name" that survives what a formatter is
/// allowed to do: wrapping splits `foo(bar)` across lines, and a string quote
/// may change, so neither may be what the check treats as content. What cannot
/// change is the sequence of names, and a formatter that removes one is
/// refused.
fn preserves(written: &str, formatted: &str) -> Result<(), String> {
    if formatted.trim().is_empty() {
        return Err("its output is empty, so it would erase the write".to_owned());
    }
    let after: Vec<&str> = tokens(formatted).collect();
    let mut next = 0usize;
    for token in tokens(written) {
        match after[next..]
            .iter()
            .position(|candidate| *candidate == token)
        {
            Some(offset) => next += offset + 1,
            None => {
                return Err(format!(
                    "its output drops `{token}`, which the write contains"
                ));
            }
        }
    }
    Ok(())
}

/// The identifier-character runs of `text`, in order.
fn tokens(text: &str) -> impl Iterator<Item = &str> {
    text.split(|character: char| !(character.is_alphanumeric() || character == '_'))
        .filter(|token| !token.is_empty())
}

/// The one hunk a format pass applied: the region between the longest identical
/// prefix and suffix, clipped to [`DIFF_LINES`](crate::replen_tools::fs::DIFF_LINES).
fn diff_of(path: &str, before: &str, after: &str) -> FormatDiff {
    let before_lines: Vec<&str> = before.lines().collect();
    let after_lines: Vec<&str> = after.lines().collect();
    let mut prefix = 0usize;
    while prefix < before_lines.len()
        && prefix < after_lines.len()
        && before_lines[prefix] == after_lines[prefix]
    {
        prefix += 1;
    }
    let mut suffix = 0usize;
    while suffix < before_lines.len().saturating_sub(prefix)
        && suffix < after_lines.len().saturating_sub(prefix)
        && before_lines[before_lines.len() - 1 - suffix]
            == after_lines[after_lines.len() - 1 - suffix]
    {
        suffix += 1;
    }
    let removed_lines = &before_lines[prefix..before_lines.len() - suffix];
    let added_lines = &after_lines[prefix..after_lines.len() - suffix];
    FormatDiff {
        path: path.to_owned(),
        line: prefix + 1,
        column: 1,
        removed_count: removed_lines.len(),
        added_count: added_lines.len(),
        removed: removed_lines
            .iter()
            .take(DIFF_LINES)
            .map(|line| (*line).to_owned())
            .collect(),
        added: added_lines
            .iter()
            .take(DIFF_LINES)
            .map(|line| (*line).to_owned())
            .collect(),
        clipped: removed_lines.len() > DIFF_LINES || added_lines.len() > DIFF_LINES,
    }
}

#[cfg(test)]
pub(crate) mod fixture {
    use std::os::unix::fs::PermissionsExt;

    use crate::replen_testkit::TempDir;

    use super::Formatter;

    /// A test result with whatever error the fixture hit.
    pub type Fixture<T> = Result<T, Box<dyn std::error::Error>>;

    /// An executable `/bin/sh` script at `dir/name`, ready to be a formatter.
    pub fn script(dir: &TempDir, name: &str, body: &str) -> Fixture<&'static str> {
        let path = dir.join(name);
        std::fs::write(&path, body)?;
        let mut permissions = std::fs::metadata(&path)?.permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&path, permissions)?;
        Ok(Box::leak(
            path.to_string_lossy().into_owned().into_boxed_str(),
        ))
    }

    /// A table with one row that runs the script at `dir/name`.
    ///
    /// The program is `/bin/sh` and the script is its first argument, not the
    /// executed file. A script written moments ago and then exec'd from a test
    /// binary whose other threads fork can hit `ETXTBSY`: a concurrent `fork`
    /// duplicates this process's descriptors, and one of those children may
    /// still hold the script's write descriptor when the exec happens. Passing
    /// the script to a stable interpreter removes that race without weakening
    /// what the test proves - the write path still runs a program with an argv,
    /// a deadline and captured stderr.
    pub fn table(
        dir: &TempDir,
        name: &str,
        body: &str,
        language: &'static str,
        extensions: &'static [&'static str],
    ) -> Fixture<&'static [Formatter]> {
        let script = script(dir, name, body)?;
        let args: &'static [&'static str] = Box::leak(vec![script].into_boxed_slice());
        let rows: Vec<Formatter> = vec![Formatter {
            language,
            extensions,
            program: "/bin/sh",
            args,
        }];
        Ok(Box::leak(rows.into_boxed_slice()))
    }

    /// Normalise leading four-space indentation to two spaces, in place.
    pub const INDENT: &str = "#!/bin/sh\nsed -i 's/^    /  /' \"$1\"\n";

    /// Clobber the file, say why on stderr, then refuse.
    pub const CLOBBER_AND_FAIL: &str = "#!/bin/sh\nprintf 'clobbered\\n' > \"$1\"\nprintf 'refused: not valid rust\\n' >&2\nexit 3\n";

    /// Exit 0 after truncating the file, which the content check must refuse.
    pub const TRUNCATE: &str = "#!/bin/sh\n: > \"$1\"\n";

    /// Exit 0 after replacing the file with unrelated content.
    pub const DROP_CONTENT: &str = "#!/bin/sh\nprintf 'nothing here\\n' > \"$1\"\n";

    /// Hang until the deadline kills the process group.
    pub const HANG: &str = "#!/bin/sh\nsleep 30\n";

    /// Delete blank lines, which moves the line count.
    pub const SQUEEZE_BLANKS: &str = "#!/bin/sh\nsed -i '/^$/d' \"$1\"\n";
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::time::Duration;

    use crate::replen_bridge::Bridge;
    use crate::replen_kernel::capability::{CallCancels, CallContext};
    use crate::replen_kernel::deadline::Deadline;
    use crate::replen_kernel::protocol::{CallEvent, CallId, CellId};
    use crate::replen_permissions::{Decision, Pattern, Policy, Rule, Scope};
    use crate::replen_testkit::TempDir;

    use crate::replen_tools::format::fixture::{self, Fixture};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn workspace(dir: &TempDir) -> Result<Workspace, Box<dyn std::error::Error>> {
        let policy = Policy::build(
            Scope::Workspace,
            vec![
                Rule::new(
                    Action::FsEdit,
                    Pattern::any(),
                    Decision::Allow,
                    Scope::Workspace,
                ),
                Rule::new(
                    Action::ProcExec,
                    Pattern::any(),
                    Decision::Allow,
                    Scope::Workspace,
                ),
            ],
        )?;
        Ok(Workspace::open(dir.path())?.with_policy(policy))
    }

    // ------------------------------------------------- the write path (R2.5c)

    const WRITTEN: &str = "fn main() {\n    let answer = 42;\n}\n";
    const FORMATTED: &str = "fn main() {\n  let answer = 42;\n}\n";

    /// A workspace whose formatter is `table`, with the file already written.
    fn written_workspace(
        dir: &TempDir,
        table: &'static [Formatter],
        name: &str,
        body: &str,
    ) -> Fixture<Workspace> {
        std::fs::write(dir.join(name), body)?;
        Ok(workspace(dir)?.with_formatters(table))
    }

    #[test]
    fn format_ai_fmt_and_the_write_path_resolve_a_small_table_alike() -> TestResult {
        // A table that is not the default one: no language and no extension
        // here appears in `FORMATTERS`, so a caller that ignored the table
        // would resolve nothing and this test would say so. Two rows and three
        // extensions exercise the row scan rather than a single lookup.
        let dir = TempDir::new("format-one-lookup")?;
        let script = fixture::script(&dir, "noop.sh", fixture::INDENT)?;
        let args: &'static [&'static str] = Box::leak(vec![script].into_boxed_slice());
        let table: &'static [Formatter] = Box::leak(
            vec![
                Formatter {
                    language: "alpha",
                    extensions: &["alpha", "al"],
                    program: "/bin/sh",
                    args,
                },
                Formatter {
                    language: "beta",
                    extensions: &["beta"],
                    program: "/bin/sh",
                    args,
                },
            ]
            .into_boxed_slice(),
        );
        let workspace = workspace(&dir)?.with_formatters(table);
        let body = "fixture\n";
        for row in table {
            for extension in row.extensions {
                let path = format!("fixture.{extension}");
                std::fs::write(dir.join(&path), body)?;

                // `ai.fmt` resolves the row this workspace's table declares.
                let applied = workspace.format(&path, Duration::from_secs(10))?;
                assert_eq!(applied["formatted"], true, "{row:?}: {applied}");
                assert_eq!(applied["language"], row.language, "{row:?}: {applied}");
                assert_eq!(applied["program"], row.program, "{row:?}: {applied}");

                // The write path resolves the same row and reports it.
                let outcome = after_write(&workspace, &path, None, body.as_bytes());
                assert!(outcome.formatted, "{row:?}: {outcome:?}");
                assert_eq!(outcome.language.as_deref(), Some(row.language));
                assert_eq!(outcome.program, Some(row.program));
                let mut merged = json!({"path": path});
                outcome.merge_into(&mut merged);
                assert_eq!(merged["language"], row.language, "{row:?}: {merged}");
                assert_eq!(merged["program"], row.program, "{row:?}: {merged}");
            }
        }

        // `fmt.list` prints the same table `fmt.apply` reads, not the global
        // one: the listing and the lookup are one table.
        let mut bridge = Bridge::new()?;
        crate::replen_tools::fmt::declare(&mut bridge, &workspace)?;
        let cell = CellId::new("cell-1")?;
        let context = CallContext::new(
            cell.clone(),
            Deadline::after(Duration::from_secs(5)),
            std::sync::Arc::new(CallCancels::new()),
        );
        let call_event = CallEvent {
            id: cell,
            call: CallId::new("call-1")?,
            capability: "fmt.list".to_owned(),
            arguments: json!({}),
            background: false,
        };
        let listed = bridge.call(&call_event, &context)?;
        let languages: Vec<&str> = listed["formatters"]
            .as_array()
            .ok_or("fmt.list returns a formatters array")?
            .iter()
            .filter_map(|row| row["language"].as_str())
            .collect();
        assert_eq!(
            languages,
            vec!["alpha", "beta"],
            "the listing names the workspace table, not the global one"
        );
        assert_eq!(
            listed["formatters"][0]["extensions"],
            json!(["alpha", "al"]),
            "the listing carries the row's extensions"
        );
        Ok(())
    }

    #[test]
    fn format_a_pass_reports_the_diff_and_the_final_bytes() -> TestResult {
        let dir = TempDir::new("format-success")?;
        let table = fixture::table(&dir, "indent.sh", fixture::INDENT, "rust", &["rs"])?;
        let workspace = written_workspace(&dir, table, "main.rs", WRITTEN)?;
        let outcome = after_write(&workspace, "main.rs", None, WRITTEN.as_bytes());
        assert!(outcome.formatted, "{outcome:?}");
        assert!(outcome.changed, "{outcome:?}");
        assert_eq!(outcome.language.as_deref(), Some("rust"));
        assert_eq!(
            outcome.program,
            Some("/bin/sh"),
            "the table's program is the one that ran: {outcome:?}"
        );
        let diff = outcome.diff.as_ref().ok_or("a change carries a diff")?;
        assert_eq!(diff.line, 2);
        assert_eq!(diff.column, 1);
        assert_eq!(diff.removed, vec![String::from("    let answer = 42;")]);
        assert_eq!(diff.added, vec![String::from("  let answer = 42;")]);
        assert!(!diff.clipped);
        assert_eq!(std::fs::read_to_string(dir.join("main.rs"))?, FORMATTED);
        assert_eq!(outcome.bytes, FORMATTED.len());
        assert_eq!(
            outcome.hash,
            crate::replen_tools::fs::hash(FORMATTED.as_bytes())
        );

        let mut result = json!({"path": "main.rs"});
        outcome.merge_into(&mut result);
        assert_eq!(result["formatted"], true);
        assert_eq!(result["changed"], true);
        assert_eq!(result["program"], "/bin/sh");
        assert_eq!(result["diff"]["removed"][0], "    let answer = 42;");
        assert_eq!(result["bytes"], FORMATTED.len());
        // The line count did not move, so the member is absent rather than
        // false: a reader never has to interpret a "nothing to say".
        assert!(result.get("lines").is_none());
        Ok(())
    }

    #[test]
    fn format_a_second_pass_over_formatted_bytes_is_a_no_op() -> TestResult {
        let dir = TempDir::new("format-idempotent")?;
        let table = fixture::table(&dir, "indent.sh", fixture::INDENT, "rust", &["rs"])?;
        let workspace = written_workspace(&dir, table, "main.rs", WRITTEN)?;
        let first = after_write(&workspace, "main.rs", None, WRITTEN.as_bytes());
        assert!(first.changed);
        let formatted = std::fs::read_to_string(dir.join("main.rs"))?;
        assert_eq!(formatted, FORMATTED);
        let second = after_write(&workspace, "main.rs", None, formatted.as_bytes());
        assert!(second.formatted, "{second:?}");
        assert!(
            !second.changed,
            "formatting formatted bytes changes nothing"
        );
        let diff = second
            .diff
            .as_ref()
            .ok_or("a successful pass carries a diff")?;
        assert!(diff.removed.is_empty(), "the second diff is empty");
        assert!(diff.added.is_empty(), "the second diff is empty");
        assert_eq!(second.lines_before, second.lines_after);
        Ok(())
    }

    #[test]
    fn format_empty_output_is_refused_and_the_write_is_restored() -> TestResult {
        let dir = TempDir::new("format-empty")?;
        let table = fixture::table(&dir, "truncate.sh", fixture::TRUNCATE, "rust", &["rs"])?;
        let workspace = written_workspace(&dir, table, "main.rs", WRITTEN)?;
        let outcome = after_write(&workspace, "main.rs", None, WRITTEN.as_bytes());
        assert!(!outcome.formatted, "{outcome:?}");
        assert_eq!(outcome.language.as_deref(), Some("rust"));
        assert_eq!(
            outcome.program,
            Some("/bin/sh"),
            "a refusal names the selected program in `program`"
        );
        let reason = outcome.reason.as_deref().ok_or("a refusal has a reason")?;
        assert!(reason.contains("empty"), "{reason}");
        assert!(outcome.write_intact);
        assert_eq!(
            std::fs::read_to_string(dir.join("main.rs"))?,
            WRITTEN,
            "the formatter's empty output never reaches disk"
        );
        Ok(())
    }

    #[test]
    fn format_a_refusal_names_the_program_it_selected() -> TestResult {
        // The reviewer's probe: a formatter that writes then refuses. The
        // language and the program are two members, and the refusal must not
        // put one in the other's place.
        let dir = TempDir::new("format-refusal-program")?;
        let table = fixture::table(
            &dir,
            "clobber.sh",
            fixture::CLOBBER_AND_FAIL,
            "rust",
            &["rs"],
        )?;
        let workspace = written_workspace(&dir, table, "main.rs", WRITTEN)?;
        let outcome = after_write(&workspace, "main.rs", None, WRITTEN.as_bytes());
        assert!(!outcome.formatted, "{outcome:?}");
        assert_eq!(outcome.language.as_deref(), Some("rust"));
        assert_eq!(
            outcome.program,
            Some("/bin/sh"),
            "a refusal names the program it selected, not its language"
        );
        Ok(())
    }

    #[test]
    fn format_output_that_drops_content_is_refused_and_restored() -> TestResult {
        let dir = TempDir::new("format-drop")?;
        let table = fixture::table(&dir, "drop.sh", fixture::DROP_CONTENT, "rust", &["rs"])?;
        let workspace = written_workspace(&dir, table, "main.rs", WRITTEN)?;
        let outcome = after_write(&workspace, "main.rs", None, WRITTEN.as_bytes());
        assert!(!outcome.formatted, "{outcome:?}");
        let reason = outcome.reason.as_deref().ok_or("a refusal has a reason")?;
        assert!(reason.contains("drops"), "{reason}");
        assert_eq!(std::fs::read_to_string(dir.join("main.rs"))?, WRITTEN);
        Ok(())
    }

    #[test]
    fn format_a_timeout_is_reported_and_the_write_is_restored() -> TestResult {
        let dir = TempDir::new("format-timeout-write")?;
        let table = fixture::table(&dir, "hang.sh", fixture::HANG, "rust", &["rs"])?;
        let workspace = written_workspace(&dir, table, "main.rs", WRITTEN)?
            .with_format_timeout(Duration::from_millis(150));
        let outcome = after_write(&workspace, "main.rs", None, WRITTEN.as_bytes());
        assert!(!outcome.formatted, "{outcome:?}");
        let reason = outcome.reason.as_deref().ok_or("a refusal has a reason")?;
        assert!(reason.contains("deadline"), "{reason}");
        assert!(outcome.write_intact);
        assert_eq!(std::fs::read_to_string(dir.join("main.rs"))?, WRITTEN);
        Ok(())
    }

    #[test]
    fn format_a_missing_formatter_is_an_outcome_not_an_error() -> TestResult {
        let dir = TempDir::new("format-no-row")?;
        let empty: &'static [Formatter] = Box::leak(Vec::new().into_boxed_slice());
        let workspace = written_workspace(&dir, empty, "tool.py", "print('hi')\n")?;
        let outcome = after_write(&workspace, "tool.py", None, b"print('hi')\n");
        assert!(!outcome.formatted);
        assert_eq!(outcome.reason.as_deref(), Some("no formatter for python"));
        assert!(outcome.write_intact);
        assert_eq!(outcome.language.as_deref(), Some("python"));
        assert!(outcome.diff.is_none());
        assert_eq!(
            std::fs::read_to_string(dir.join("tool.py"))?,
            "print('hi')\n"
        );
        Ok(())
    }

    #[test]
    fn format_an_unknown_extension_names_the_extension() -> TestResult {
        let dir = TempDir::new("format-unknown-ext")?;
        let empty: &'static [Formatter] = Box::leak(Vec::new().into_boxed_slice());
        let workspace = written_workspace(&dir, empty, "notes.xyz", "hello\n")?;
        let outcome = after_write(&workspace, "notes.xyz", None, b"hello\n");
        assert!(!outcome.formatted);
        let reason = outcome.reason.as_deref().ok_or("a reason is required")?;
        assert!(reason.contains("xyz"), "{reason}");
        Ok(())
    }

    #[test]
    fn format_tsx_resolves_to_typescript_over_the_extractors_silence() {
        assert!(
            crate::replen_extract::Language::from_path("ui/App.tsx").is_none(),
            "the extractor's table abstains on tsx; the disagreement is real"
        );
        assert_eq!(
            language_of("ui/App.tsx", None).as_deref(),
            Some("typescript"),
            "the formatter table names tsx when the extractor cannot"
        );
        assert_eq!(
            language_of("ui/App.tsx", Some(&[String::from("typescript")])).as_deref(),
            Some("typescript"),
            "a project that declares typescript owns the file"
        );
        assert_eq!(
            language_of("ui/App.tsx", Some(&[String::from("rust")])),
            None,
            "a project that does not declare it gets no formatter"
        );
        assert_eq!(
            language_of("ui/App.ts", Some(&[String::from("rust")])).as_deref(),
            Some("typescript"),
            "a per-file extractor answer beats the project's set"
        );
    }

    #[test]
    fn format_an_undeclared_language_is_reported_rather_than_formatted() -> TestResult {
        let dir = TempDir::new("format-undeclared")?;
        std::fs::create_dir_all(dir.join(crate::replen_core::WORKSPACE_MARKER))?;
        std::fs::write(
            dir.join(crate::replen_core::WORKSPACE_MARKER)
                .join("projects.toml"),
            "version = \"1.0\"\n\n[[project]]\nid = \"demo\"\nname = \"demo\"\nroot = \".\"\n\
             languages = [\"rust\"]\n",
        )?;
        let table = fixture::table(&dir, "indent.sh", fixture::INDENT, "typescript", &["tsx"])?;
        let workspace = written_workspace(&dir, table, "App.tsx", "<App />\n")?;
        let outcome = after_write(&workspace, "App.tsx", None, b"<App />\n");
        assert!(!outcome.formatted, "{outcome:?}");
        let reason = outcome.reason.as_deref().ok_or("a reason is required")?;
        assert!(reason.contains("does not declare"), "{reason}");
        assert_eq!(std::fs::read_to_string(dir.join("App.tsx"))?, "<App />\n");

        // A caller that already resolved the language is trusted over the
        // registry: it knows which file it is holding.
        let trusted = after_write(&workspace, "App.tsx", Some("typescript"), b"<App />\n");
        assert!(trusted.formatted, "{trusted:?}");
        assert_eq!(trusted.language.as_deref(), Some("typescript"));
        Ok(())
    }

    #[test]
    fn format_a_line_count_that_moves_is_reported() -> TestResult {
        let dir = TempDir::new("format-lines")?;
        let table = fixture::table(&dir, "squeeze.sh", fixture::SQUEEZE_BLANKS, "rust", &["rs"])?;
        let written = "fn main() {\n\n    let answer = 42;\n}\n";
        let workspace = written_workspace(&dir, table, "main.rs", written)?;
        let outcome = after_write(&workspace, "main.rs", None, written.as_bytes());
        assert!(outcome.formatted, "{outcome:?}");
        assert_eq!(outcome.lines_before, 4);
        assert_eq!(outcome.lines_after, 3);
        let mut result = json!({"path": "main.rs"});
        outcome.merge_into(&mut result);
        assert_eq!(result["lines"], json!({"before": 4, "after": 3}));
        Ok(())
    }
}
