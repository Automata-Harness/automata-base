//! `ai.fmt`: the project's formatters, as a table.
//!
//! A formatter is a **program with a deadline**: an argv, no shell, its stderr
//! captured, and a bound on how long it may run. It is not a library call and
//! not a string this module assembles - the same discipline `ai.proc` applies to
//! every other process, because a formatter that hangs is a formatter that
//! hangs the turn.
//!
//! # The table is data
//!
//! [`FORMATTERS`] is a `const` slice of [`Formatter`] values: language,
//! extensions, program and argv. Nothing matches on a language in code, so
//! "which formatter runs for a `.tsx` file" is a row a person can read and an
//! item can extend without touching a `match`. R2.5c's write path calls
//! [`for_path_in`] with the table [`Workspace::formatters`] returns, and
//! `ai.fmt` calls [`Workspace::format`], which runs the same lookup over that
//! same table. The `extensions` scan lives in [`for_extension_in`] once, so
//! `ai.fmt` and the write path cannot resolve one row differently.
//!
//! # What a formatter is allowed to be
//!
//! Every entry rewrites its file in place, which is what `rustfmt`,
//! `ruff format`, `prettier --write`, `clang-format -i`, `taplo fmt` and
//! `shfmt -w` all do. None of them is given a glob, a directory or a project:
//! the argument is the one path the caller named, so a formatter cannot reach a
//! file the call did not authorise.
//!
//! # Three outcomes, and none of them is a crash
//!
//! | Outcome | Result |
//! |---|---|
//! | a formatter exists and exits 0 | `formatted: true` |
//! | a formatter exists and fails or times out | `formatted: false`, with its stderr and the reason |
//! | no formatter is declared for the file | `formatted: false`, with the extension named |
//!
//! A missing binary is the second row, not an error: a project that has not
//! installed `prettier` has not broken the harness, and the model needs to be
//! told what happened rather than handed a refusal it cannot act on. A policy
//! refusal is the exception - it is a decision about the call, and it is
//! returned as a refusal so the caller sees the rule that made it.

use std::time::Duration;

use crate::replen_bridge::{
    Bridge, CapabilitySchema, DeclareError, NativeHandler, SchemaError, ValueKind,
};
use crate::replen_kernel::capability::{CallContext, Determinism};
use crate::replen_permissions::Action;
use serde_json::{Value, json};

use crate::replen_tools::ErrorCode;
use crate::replen_tools::fs::{Refusal, Workspace};

/// One formatter: what it formats, what to run, and how.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Formatter {
    /// The language name, as the extractor's table spells it.
    pub language: &'static str,
    /// The file extensions it formats, without the dot, lowercase.
    pub extensions: &'static [&'static str],
    /// The program to run.
    pub program: &'static str,
    /// Its arguments, before the path.
    pub args: &'static [&'static str],
}

impl Formatter {
    /// The argv that formats `path`, the program first.
    #[must_use]
    pub fn argv(&self, path: &str) -> Vec<String> {
        let mut argv = Vec::with_capacity(self.args.len() + 2);
        argv.push(self.program.to_owned());
        argv.extend(self.args.iter().map(|arg| (*arg).to_owned()));
        argv.push(path.to_owned());
        argv
    }
}

/// Every formatter this build knows, by language.
///
/// The order is the order `fmt.list` prints, and it is stable so two runs are
/// comparable. Each entry rewrites its file in place and takes the path as its
/// last argument.
pub const FORMATTERS: &[Formatter] = &[
    Formatter {
        language: "rust",
        extensions: &["rs"],
        program: "rustfmt",
        args: &["--edition", "2024"],
    },
    Formatter {
        language: "python",
        extensions: &["py", "pyi"],
        program: "ruff",
        args: &["format", "--quiet"],
    },
    Formatter {
        language: "typescript",
        extensions: &["ts", "tsx", "js", "jsx", "mjs", "cjs"],
        program: "prettier",
        args: &["--write"],
    },
    Formatter {
        language: "cpp",
        extensions: &["c", "cc", "cpp", "cxx", "h", "hh", "hpp"],
        program: "clang-format",
        args: &["-i"],
    },
    Formatter {
        language: "json",
        extensions: &["json"],
        program: "prettier",
        args: &["--write"],
    },
    Formatter {
        language: "toml",
        extensions: &["toml"],
        program: "taplo",
        args: &["fmt"],
    },
    Formatter {
        language: "markdown",
        extensions: &["md", "markdown"],
        program: "prettier",
        args: &["--write"],
    },
    Formatter {
        language: "shell",
        extensions: &["sh", "bash"],
        program: "shfmt",
        args: &["-w"],
    },
];

/// The extension of `path`, lowercased, without the dot.
#[must_use]
pub fn extension(path: &str) -> Option<String> {
    let name = path.rsplit('/').next().unwrap_or(path);
    let (stem, extension) = name.rsplit_once('.')?;
    if stem.is_empty() {
        return None;
    }
    Some(extension.to_ascii_lowercase())
}

/// The formatter for `extension` in `formatters`, if a row declares it.
///
/// This is the one `extensions.contains` search: [`for_path`] and
/// [`for_path_in`] both delegate here. `ai.fmt` and the write path both use
/// [`for_path_in`] over [`Workspace::formatters`], so the two cannot resolve a
/// row differently.
#[must_use]
pub fn for_extension_in(
    formatters: &'static [Formatter],
    extension: &str,
) -> Option<&'static Formatter> {
    formatters
        .iter()
        .find(|formatter| formatter.extensions.contains(&extension))
}

/// The formatter for a file extension in [`FORMATTERS`], if one is declared.
#[must_use]
pub fn for_extension(extension: &str) -> Option<&'static Formatter> {
    for_extension_in(FORMATTERS, extension)
}

/// The formatter for a path in `formatters`, by its extension.
#[must_use]
pub fn for_path_in(formatters: &'static [Formatter], path: &str) -> Option<&'static Formatter> {
    extension(path).and_then(|extension| for_extension_in(formatters, &extension))
}

/// The formatter for a path in [`FORMATTERS`], by its extension.
#[must_use]
pub fn for_path(path: &str) -> Option<&'static Formatter> {
    for_path_in(FORMATTERS, path)
}

/// The formatter for a language name.
#[must_use]
pub fn for_language(language: &str) -> Option<&'static Formatter> {
    FORMATTERS
        .iter()
        .find(|formatter| formatter.language == language)
}

impl Workspace {
    /// Format one file with the formatter its extension declares.
    ///
    /// The table is [`Workspace::formatters`], the one the write path reads:
    /// this call and `ai.fs`'s post-write pass run [`for_path_in`] over it, so
    /// the capability and the write path cannot disagree about a row. The path
    /// is resolved and proved inside the workspace, then `fs.edit` is asked,
    /// because formatting replaces regions of a file rather than truncating it
    /// and writing new content: a policy that allows an edit allows a format. A
    /// file whose extension has no formatter comes back with `formatted: false`
    /// and the extension named.
    ///
    /// # Errors
    ///
    /// Returns [`Refusal`] only when an extension selects a formatter and
    /// [`Workspace::apply`] then refuses the call: containment
    /// (`path.outside_workspace`, `path.invalid`), a path that is missing or
    /// is not a file (`path.not_found`), the `fs.edit` policy
    /// (`permission.*`), or a formatter argv [`Workspace::run`] refuses
    /// (`path.invalid`, `tool.invalid_argument`, and the `proc.exec` policy's
    /// `permission.*`). A path whose extension selects no formatter is `Ok`
    /// with `formatted: false` before any authorize or existence check, so
    /// `../outside.xyz` and `missing.xyz` are results, not refusals. A
    /// formatter that cannot be started, exits non-zero, or is killed at its
    /// deadline is a `formatted: false` result, not a refusal.
    pub fn format(&self, path: &str, timeout: Duration) -> Result<Value, Refusal> {
        for_path_in(self.formatters(), path).map_or_else(
            || {
                let extension = extension(path).unwrap_or_else(|| "none".to_owned());
                Ok(json!({
                    "path": path,
                    "formatted": false,
                    "language": Value::Null,
                    "program": Value::Null,
                    "argv": Value::Null,
                    "exit_code": Value::Null,
                    "timed_out": false,
                    "stdout": "",
                    "stderr": "",
                    "reason": format!(
                        "no formatter is declared for extension `{extension}`; \
                         `fmt.list` names the ones that are"
                    ),
                }))
            },
            |formatter| self.apply(path, formatter, timeout),
        )
    }

    /// Format one file with `formatter`.
    ///
    /// Public so a caller that has resolved a language itself - R2.5c resolves
    /// it from the extractor's table - runs the same entry this module's table
    /// holds, rather than a second copy of the argv.
    ///
    /// # Errors
    ///
    /// Returns [`Refusal`] when `path` is refused by containment or the
    /// `fs.edit` policy (`path.outside_workspace`, `path.invalid`,
    /// `permission.*`), when it does not exist or is not a file
    /// (`path.not_found`), or when the formatter argv [`Workspace::run`]
    /// refuses (`path.invalid`, `tool.invalid_argument`, and the `proc.exec`
    /// policy's `permission.*`). A formatter that cannot be started, exits
    /// non-zero, or is killed at its deadline is a `formatted: false` result,
    /// not a refusal.
    pub fn apply(
        &self,
        path: &str,
        formatter: &Formatter,
        timeout: Duration,
    ) -> Result<Value, Refusal> {
        let resolved = self.authorize(Action::FsEdit, path)?;
        let relative = resolved.relative().to_owned();
        if !resolved.absolute().is_file() {
            return Err(Refusal::not_found(path));
        }
        let argv = formatter.argv(&relative);
        let run = match self.run(&argv, timeout) {
            Ok(run) => run,
            Err(refusal) if refusal.code() == ErrorCode::ToolFailed => {
                return Ok(json!({
                    "path": path,
                    "formatted": false,
                    "language": formatter.language,
                    "program": formatter.program,
                    "argv": argv,
                    "exit_code": Value::Null,
                    "timed_out": false,
                    "stdout": "",
                    "stderr": "",
                    "reason": refusal.message(),
                }));
            }
            Err(refusal) => return Err(refusal),
        };
        let exit_code = run["exit_code"].clone();
        let timed_out = run["timed_out"].clone();
        let succeeded = exit_code.as_i64() == Some(0);
        let reason = if succeeded {
            Value::Null
        } else if timed_out.as_bool() == Some(true) {
            Value::String(format!(
                "{} did not finish within the deadline and its process group was killed",
                formatter.program
            ))
        } else {
            Value::String(format!(
                "{} exited with {}",
                formatter.program,
                exit_code.as_i64().map_or_else(
                    || "no status, so it was killed by a signal".to_owned(),
                    |code| code.to_string()
                )
            ))
        };
        Ok(json!({
            "path": path,
            "formatted": succeeded,
            "language": formatter.language,
            "program": formatter.program,
            "argv": argv,
            "exit_code": exit_code,
            "timed_out": timed_out,
            "stdout": run["stdout"].clone(),
            "stderr": run["stderr"].clone(),
            "reason": reason,
        }))
    }
}

/// The hand-written prompt for the `ai.fmt` namespace.
const MODULE_PROMPT: &str = r#"### ai.fmt
Namespace: ai.fmt
Available tools: fmt.apply, fmt.list

Purpose:
  List the formatter table and format one file in place with the program and
  argv its extension selects, with a deadline and captured stderr.

When to use / when not to use:
  Use fmt.list to see what formats which extension and what runs; use
  fmt.apply to format one file. Do not use fmt.apply to read content (use
  ai.fs.read), on a directory or glob, or for an undeclared extension. No
  extra formatter flags can be passed.

How to use:
  ai.fmt.list() returns {formatters: [{language, extensions, program, args}]}
  in declared order: rustfmt (rust/.rs), ruff format (python/.py, .pyi),
  prettier --write (typescript, json, markdown), clang-format -i (cpp),
  taplo fmt (toml), shfmt -w (shell); it is the table fmt.apply reads.
  ai.fmt.apply(path="src/lib.rs") formats that workspace file; optional
  timeout_ms defaults to 60000 and must be 1..=600000.
  The result is {path, formatted, language, program, argv, exit_code,
  timed_out, stdout, stderr, reason}; formatted is true only when exit_code
  is 0. Example: r = ai.fmt.apply(path="src/lib.rs"); if not r["formatted"]:
  print(r["reason"], r["stderr"]).

Good practices:
- Call fmt.list first when unsure what formats an extension.
- Check formatted and reason; a missing binary, non-zero exit or timeout is a
  formatted:false result naming the cause in reason, not an error.
- Ensure fs.edit allows the path and proc.exec allows the formatter's
  canonical absolute path, not its bare name.

Bad practices:
- Do not expect contents or a diff back, or selection by language name;
  selection is by extension only.
- Do not pass a directory, several files or an outside path.
- Do not retry a containment or permission refusal unchanged.

Limits and refusals:
- For a declared extension, the path is resolved and proved inside the
  workspace; fs.edit is asked before anything runs, and only the named path is
  passed to the formatter.
- An undeclared extension returns formatted:false naming the extension before
  authorization or existence checks, so missing or outside paths with an
  unknown extension are results, not refusals.
- Declared extension, missing/non-file path -> path.not_found; outside/invalid
  path -> path.outside_workspace or path.invalid; policy -> permission.*;
  bad arguments/timeout_ms -> tool.invalid_argument; expired turn ->
  kernel.timeout."#;

/// Every `fmt` capability.
///
/// # Errors
///
/// [`SchemaError`] when either capability's name or parameter declaration is
/// not a shape the bridge accepts: see [`apply_schema`] and [`list_schema`].
pub fn schemas() -> Result<Vec<CapabilitySchema>, SchemaError> {
    Ok(vec![apply_schema()?, list_schema()?])
}

/// `fmt.apply`: format one file.
///
/// # Errors
///
/// [`SchemaError`] when the capability name is not `namespace.member` or a
/// parameter is not a Python identifier, is declared twice, or puts a required
/// parameter after an optional one.
pub fn apply_schema() -> Result<CapabilitySchema, SchemaError> {
    Ok(CapabilitySchema::new(
        "fmt.apply",
        Determinism::Nondeterministic,
        "Format one file with the project formatter its extension declares.",
    )?
    .described(
        "The formatter is a program run with an argv, a deadline and its stderr \
         captured: `rustfmt` for `.rs`, `ruff format` for `.py`, `prettier --write` \
         for TypeScript, JavaScript, JSON and Markdown, `clang-format -i` for C and \
         C++, `taplo fmt` for TOML, `shfmt -w` for shell. The path is the only \
         argument, so a formatter cannot reach a file the call did not authorise, \
         and `fs.edit` is asked for it before anything runs.\n\
         \n\
         The formatter is checked against `proc.exec` as the absolute path it \
         resolves to, not as the bare name in the table: a rule naming `rustfmt` \
         or `prettier` matches nothing, and the path `which` reports is the one to \
         allow. `docs/permissions.md` says why the name and the file are two \
         different questions.\n\
         \n\
         The result is `{path, formatted, language, program, argv, exit_code, \
         timed_out, stdout, stderr, reason}`. `formatted` is true only when the \
         formatter exited 0. A formatter that refuses, times out or is not \
         installed comes back with `formatted: false` and its own message in \
         `reason`, never as an error: the file is the caller's, and a broken \
         formatter must not be reported as a broken call. A file whose extension \
         has no formatter is the same shape, with the extension named.",
    )
    .parameter(
        "path",
        ValueKind::String,
        "The file, relative to the workspace root.",
    )?
    .optional_parameter(
        "timeout_ms",
        ValueKind::Integer,
        "How long the formatter may run; 60000 by default, at most 600000.",
    )?
    .returns(
        "dict",
        "Whether it formatted, the argv used, and the formatter's own message.",
    ))
}

/// `fmt.list`: the formatter table.
///
/// # Errors
///
/// [`SchemaError`] when the capability name is not `namespace.member`.
pub fn list_schema() -> Result<CapabilitySchema, SchemaError> {
    Ok(CapabilitySchema::new(
        "fmt.list",
        Determinism::Deterministic,
        "List the formatters this build knows, by language and extension.",
    )?
    .described(
        "The result is `{formatters: [{language, extensions, program, args}]}`. It \
         is the table `fmt.apply` reads, so it answers \"what formats what\" \
         without a call that changes a file.",
    )
    .returns("dict", "The formatter table, in the order it is declared."))
}

/// Declare every `fmt` capability on `bridge`, answered by `workspace`.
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
    bridge.declare_namespace_prompt("fmt", MODULE_PROMPT)?;
    Ok(())
}

/// The handler that answers one capability name.
fn handler(name: &str, workspace: Workspace) -> Option<NativeHandler> {
    let refuse = |refusal: Refusal| refusal.envelope();
    Some(match name {
        "fmt.apply" => Box::new(move |arguments: &Value, context: &CallContext| {
            if context.expired() {
                return Err(refuse(Refusal::timeout("fmt.apply")));
            }
            let path = crate::replen_tools::fs::text(arguments, "path").map_err(refuse)?;
            let timeout = crate::replen_tools::proc::timeout_of(arguments).map_err(refuse)?;
            workspace.format(path, timeout).map_err(refuse)
        }),
        "fmt.list" => Box::new(move |_arguments: &Value, _context: &CallContext| {
            let formatters: Vec<Value> = workspace
                .formatters()
                .iter()
                .map(|formatter| {
                    json!({
                        "language": formatter.language,
                        "extensions": formatter.extensions,
                        "program": formatter.program,
                        "args": formatter.args,
                    })
                })
                .collect();
            Ok(json!({"formatters": formatters}))
        }),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::replen_permissions::{Decision, Pattern, Policy, Rule, Scope};
    use crate::replen_testkit::TempDir;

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

    #[test]
    fn fmt_every_entry_names_a_program_and_its_argv() {
        for formatter in FORMATTERS {
            assert!(
                !formatter.program.is_empty(),
                "{} has no program",
                formatter.language
            );
            assert!(
                !formatter.extensions.is_empty(),
                "{} has no extension",
                formatter.language
            );
            for extension in formatter.extensions {
                assert!(
                    !extension.starts_with('.') && extension == &extension.to_lowercase(),
                    "{} carries `{extension}`, which is not a lowercase extension",
                    formatter.language
                );
            }
        }
    }

    #[test]
    fn fmt_no_two_entries_claim_the_same_extension() {
        let mut seen: Vec<&str> = Vec::new();
        for formatter in FORMATTERS {
            for extension in formatter.extensions {
                assert!(
                    !seen.contains(extension),
                    "`{extension}` is claimed twice, so the table disagrees with itself"
                );
                seen.push(extension);
            }
        }
    }

    #[test]
    fn fmt_a_known_extension_resolves_to_its_program() {
        assert_eq!(for_path("src/main.rs").map(|f| f.program), Some("rustfmt"));
        assert_eq!(for_path("a/b/tool.py").map(|f| f.program), Some("ruff"));
        assert_eq!(for_path("ui/App.tsx").map(|f| f.program), Some("prettier"));
        assert_eq!(for_path("Cargo.TOML").map(|f| f.program), Some("taplo"));
        assert_eq!(for_path("README.MD").map(|f| f.program), Some("prettier"));
    }

    #[test]
    fn fmt_an_unknown_extension_has_no_formatter() {
        assert!(for_path("notes.xyz").is_none());
        assert!(for_path("Makefile").is_none());
        assert!(for_path(".gitignore").is_none());
    }

    #[test]
    fn fmt_an_entry_is_argv_only_and_names_the_path_last() -> TestResult {
        let formatter = for_language("rust").ok_or("rust must be in the table")?;
        let argv = formatter.argv("src/lib.rs");
        assert_eq!(argv.first().map(String::as_str), Some("rustfmt"));
        assert_eq!(argv.last().map(String::as_str), Some("src/lib.rs"));
        assert!(argv.iter().all(|word| !word.contains(' ')));
        Ok(())
    }

    #[test]
    fn fmt_a_formatter_that_runs_too_long_is_killed_and_reported() -> TestResult {
        let dir = TempDir::new("fmt-timeout")?;
        let workspace = workspace(&dir)?;
        // `sleep` with two numeric operands sums them, so a fixture file named
        // `1` makes `sleep 30 1` hang for thirty-one seconds - the one way to
        // make a real program hang without a shell.
        std::fs::write(dir.join("1"), b"fn main() {}\n")?;
        let formatter = Formatter {
            language: "rust",
            extensions: &["rs"],
            program: "sleep",
            args: &["30"],
        };
        let result = workspace.apply("1", &formatter, Duration::from_millis(150))?;
        assert_eq!(result["formatted"], false);
        assert_eq!(result["timed_out"], true);
        let reason = result["reason"].as_str().ok_or("a reason is required")?;
        assert!(reason.contains("deadline"), "{reason}");
        Ok(())
    }

    #[test]
    fn fmt_a_missing_formatter_is_a_result_not_a_crash() -> TestResult {
        let dir = TempDir::new("fmt-missing")?;
        let workspace = workspace(&dir)?;
        std::fs::write(dir.join("a.rs"), b"fn main() {}\n")?;
        let formatter = Formatter {
            language: "rust",
            extensions: &["rs"],
            program: "/nonexistent/replen-formatter",
            args: &[],
        };
        let result = workspace.apply("a.rs", &formatter, Duration::from_secs(10))?;
        assert_eq!(result["formatted"], false);
        let reason = result["reason"].as_str().ok_or("a reason is required")?;
        assert!(
            reason.contains("could not be started"),
            "the reason must say the program is not there: {reason}"
        );
        Ok(())
    }

    #[test]
    fn fmt_a_file_with_no_formatter_says_so() -> TestResult {
        let dir = TempDir::new("fmt-none")?;
        let workspace = workspace(&dir)?;
        std::fs::write(dir.join("notes.xyz"), b"hello\n")?;
        let result = workspace.format("notes.xyz", Duration::from_secs(10))?;
        assert_eq!(result["formatted"], false);
        let reason = result["reason"].as_str().ok_or("a reason is required")?;
        assert!(reason.contains("xyz"), "{reason}");

        // The no-formatter arm runs before `apply`, so it never asks the
        // broker and never stats the file: a name outside the root and a name
        // that does not exist are both results, not refusals.
        for name in ["../outside.xyz", "missing.xyz"] {
            let result = workspace.format(name, Duration::from_secs(10))?;
            assert_eq!(result["formatted"], false, "{name}");
            let reason = result["reason"].as_str().ok_or("a reason is required")?;
            assert!(reason.contains("xyz"), "{name}: {reason}");
        }
        Ok(())
    }

    #[test]
    fn fmt_a_path_outside_the_workspace_is_refused() -> TestResult {
        let dir = TempDir::new("fmt-outside")?;
        let workspace = workspace(&dir)?;
        let refusal = workspace
            .format("../outside.rs", Duration::from_secs(10))
            .err()
            .ok_or("a path outside the root is refused")?;
        assert_eq!(refusal.code().as_str(), "path.outside_workspace");
        Ok(())
    }

    #[test]
    fn fmt_a_formatter_the_policy_does_not_allow_is_refused() -> TestResult {
        let dir = TempDir::new("fmt-denied")?;
        let policy = Policy::build(
            Scope::Workspace,
            vec![Rule::new(
                Action::FsEdit,
                Pattern::any(),
                Decision::Deny,
                Scope::Workspace,
            )],
        )?;
        let workspace = Workspace::open(dir.path())?.with_policy(policy);
        std::fs::write(dir.join("a.rs"), b"fn main() {}\n")?;
        let refusal = workspace
            .format("a.rs", Duration::from_secs(10))
            .err()
            .ok_or("fs.edit is denied and no formatter may run")?;
        assert_eq!(refusal.code().as_str(), "permission.denied");
        Ok(())
    }
}
