//! clang-tidy: the second error gate, per translation unit.
//!
//! The language server answers what a file means; clang-tidy answers what the
//! compiler would complain about. Both are diagnostics, and a caller that
//! cannot tell them apart cannot decide which one to believe. Every diagnostic
//! this module returns carries [`Provenance::ClangTidy`], and [`beside`] puts
//! a language server's list and a tidy report in one list with both tags, so
//! the two gates never blur into each other.
//!
//! # The translation unit is the key
//!
//! clang-tidy is not run over a file; it is run over a translation unit, and
//! the compiler arguments are what make one file one unit. This module reads
//! them from `compile_commands.json` - the same database clangd reads - and
//! strips the pieces a tidy run does not want: the compiler executable, `-c`,
//! the `-o` output, the source operand and the dependency-file flags. What
//! remains is passed after `--`.
//!
//! # The cache is keyed on the inputs, not on a clock
//!
//! A result is cached under the source bytes and the argument list. Running
//! the same unit twice runs the tool once; a changed byte or a changed
//! argument is a new key and a new run. There is no time-based expiry: a
//! result cannot go stale while its inputs have not moved, and a clock would
//! make two identical runs disagree. A host that wants to force a run calls
//! [`Tidy::clear_cache`].
//!
//! # A missing tool is a refusal, not an empty list
//!
//! The command is located with the registry's own [`ConfiguredServer`] shape
//! and [`command_on_path`], so a workspace that pinned clang-tidy to a launcher
//! declares exactly what a language server declares. A command that is not
//! there is [`LspError::MissingTool`], and a database that is missing or has
//! no entry for the file is [`LspError::TidyInput`]; neither is silence, and
//! neither is an empty diagnostics list a caller could read as "clean".

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;

use serde::Deserialize;
use serde_json::{Value, json};

use crate::replen_lsp::error::LspError;
use crate::replen_lsp::normalize::path_text;
use crate::replen_lsp::registry::{ConfiguredServer, Registry, command_on_path};

/// The tool's name, the registry entry name, and the command a default entry
/// resolves on `PATH`.
pub const TOOL_NAME: &str = "clang-tidy";

/// The compilation database clangd and clang-tidy both read.
pub const COMPILE_COMMANDS: &str = "compile_commands.json";

/// Which gate produced a diagnostic.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Provenance {
    /// A language server's own publication, read through [`crate::replen_lsp::Lsp`].
    Clangd,
    /// A clang-tidy run over a translation unit.
    ClangTidy,
}

impl Provenance {
    /// The word a diagnostic, a report and `server_status` use.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Clangd => "clangd",
            Self::ClangTidy => "clang-tidy",
        }
    }
}

impl std::fmt::Display for Provenance {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The default tool declaration, in the registry's own [`ConfiguredServer`]
/// shape.
///
/// It is the built-in a workspace gets before it configures anything: the
/// command a host's package manager installs, no arguments, and the languages
/// clang-tidy serves. A host or a workspace that wants a wrapper passes its own
/// declaration to [`Tidy::with_tool`] or declares an entry named
/// [`TOOL_NAME`] and asks [`Tidy::from_registry`] for it.
#[must_use]
pub fn default_tool() -> ConfiguredServer {
    ConfiguredServer {
        name: TOOL_NAME.to_owned(),
        command: TOOL_NAME.to_owned(),
        args: Vec::new(),
        languages: vec![
            "c".to_owned(),
            "cpp".to_owned(),
            "objective-c".to_owned(),
            "objective-cpp".to_owned(),
        ],
        roots: vec![COMPILE_COMMANDS.to_owned()],
        initialization: None,
        priority: 0,
    }
}

/// One translation unit, as the compilation database describes it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TranslationUnit {
    /// The source file, resolved against the database's directory.
    pub file: PathBuf,
    /// The directory the compiler ran in; the tidy run uses it too.
    pub directory: PathBuf,
    /// The compiler arguments with the compiler, `-c`, the output and the
    /// source operand removed.
    pub arguments: Vec<String>,
}

/// One result, with the provenance and the cache flag a caller needs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TidyReport {
    /// The diagnostics, each tagged [`Provenance::ClangTidy`].
    pub diagnostics: Vec<Value>,
    /// The command that produced them.
    pub tool: String,
    /// The compiler arguments the run used, for replay.
    pub arguments: Vec<String>,
    /// Whether the answer came from an earlier run over the same inputs.
    pub cached: bool,
}

impl TidyReport {
    /// The gate these diagnostics came from.
    #[must_use]
    pub const fn provenance(&self) -> Provenance {
        Provenance::ClangTidy
    }

    /// The report as one JSON object.
    #[must_use]
    pub fn to_json(&self) -> Value {
        json!({
            "provenance": self.provenance().as_str(),
            "tool": self.tool,
            "arguments": self.arguments,
            "cached": self.cached,
            "diagnostics": self.diagnostics,
        })
    }
}

/// Put a language server's diagnostics and a tidy report in one list, every
/// item tagged with its own gate.
///
/// The server's items are cloned and tagged [`Provenance::Clangd`]; a tidy
/// item already carries its tag and is copied unchanged. This is the one
/// place the two gates meet, so a reader of the combined list can branch on
/// `provenance` instead of on which call it came from.
#[must_use]
pub fn beside(server_diagnostics: &[Value], tidy: &TidyReport) -> Vec<Value> {
    let mut combined = Vec::with_capacity(server_diagnostics.len() + tidy.diagnostics.len());
    for diagnostic in server_diagnostics {
        let mut tagged = diagnostic.clone();
        if let Some(object) = tagged.as_object_mut() {
            object.insert("provenance".to_owned(), json!(Provenance::Clangd.as_str()));
        }
        combined.push(tagged);
    }
    combined.extend(tidy.diagnostics.iter().cloned());
    combined
}

/// The key a tidy result is cached under: the file, its bytes, and the
/// arguments the run passed after `--`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct CacheKey {
    file: PathBuf,
    source: Vec<u8>,
    arguments: Vec<String>,
}

/// One workspace's clang-tidy gate.
pub struct Tidy {
    root: PathBuf,
    tool: ConfiguredServer,
    search_path: Option<Vec<PathBuf>>,
    cache: Mutex<BTreeMap<CacheKey, Vec<Value>>>,
}

impl std::fmt::Debug for Tidy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tidy")
            .field("root", &self.root)
            .field("tool", &self.tool.command_line())
            .field("cached", &lock(&self.cache).len())
            .finish_non_exhaustive()
    }
}

impl Tidy {
    /// Open the gate for one workspace with the default tool declaration.
    #[must_use]
    pub fn new(root: &Path) -> Self {
        let root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        Self {
            root,
            tool: default_tool(),
            search_path: None,
            cache: Mutex::new(BTreeMap::new()),
        }
    }

    /// Use a registry entry named [`TOOL_NAME`] when one is declared, and the
    /// default declaration otherwise.
    ///
    /// The search is over the loaded registry, so a workspace or global entry
    /// named `clang-tidy` reaches the gate through the same loader and the same
    /// shape as a language server. The entry's `languages` list is the LSP
    /// language ids it serves; a tidy-only entry declares a tool id there so it
    /// is not offered as a language server by the probe.
    #[must_use]
    pub fn from_registry(root: &Path, registry: &Registry) -> Self {
        let tool = registry
            .all()
            .into_iter()
            .find(|entry| entry.name() == TOOL_NAME)
            .map_or_else(default_tool, |entry| entry.server);
        Self::new(root).with_tool(tool)
    }

    /// Replace the tool declaration.
    #[must_use]
    pub fn with_tool(mut self, tool: ConfiguredServer) -> Self {
        self.tool = tool;
        self
    }

    /// Resolve the command on this path list instead of the process `PATH`.
    #[must_use]
    pub fn with_search_path(mut self, directories: Vec<PathBuf>) -> Self {
        self.search_path = Some(directories);
        self
    }

    /// Forget every cached result; the next run invokes the tool again.
    pub fn clear_cache(&self) {
        lock(&self.cache).clear();
    }

    /// Run clang-tidy over one translation unit.
    ///
    /// The tool is located first: a host without clang-tidy gets
    /// [`LspError::MissingTool`] even when the compilation database is also
    /// missing, because the missing tool is the fix a person can act on. The
    /// source bytes and the compiler arguments are the cache key; a hit
    /// returns the earlier diagnostics with `cached: true` and starts no
    /// process.
    ///
    /// # Errors
    ///
    /// [`LspError::MissingTool`] when clang-tidy is not on `PATH`,
    /// [`LspError::Path`] when the source cannot be resolved or read,
    /// [`LspError::TidyInput`] when the compilation database is missing or has
    /// no unit for the file, and [`LspError::TidyFailed`] when the tool exits
    /// without a diagnostic.
    pub fn run(&self, file: &Path) -> Result<TidyReport, LspError> {
        self.require_tool()?;
        let source = self.resolve(file)?;
        let bytes = std::fs::read(&source).map_err(|error| LspError::Path {
            path: source.clone(),
            message: error.to_string(),
        })?;
        let unit = translation_unit(&self.root, &source)?;
        let key = CacheKey {
            file: source.clone(),
            source: bytes,
            arguments: unit.arguments.clone(),
        };
        if let Some(diagnostics) = lock(&self.cache).get(&key) {
            return Ok(TidyReport {
                diagnostics: diagnostics.clone(),
                tool: self.tool.command.clone(),
                arguments: unit.arguments,
                cached: true,
            });
        }
        let diagnostics = self.invoke(&source, &unit)?;
        lock(&self.cache).insert(key, diagnostics.clone());
        Ok(TidyReport {
            diagnostics,
            tool: self.tool.command.clone(),
            arguments: unit.arguments,
            cached: false,
        })
    }

    /// The typed refusal when the tool is not installed.
    fn require_tool(&self) -> Result<(), LspError> {
        if command_on_path(&self.tool.command, self.search_path.as_deref()) {
            return Ok(());
        }
        Err(LspError::MissingTool {
            server: Some(self.tool.name.clone()),
            command: self.tool.command.clone(),
            override_flag: format!("a `[[server]]` entry named `{TOOL_NAME}`"),
        })
    }

    /// The source file as an absolute path inside the workspace.
    fn resolve(&self, file: &Path) -> Result<PathBuf, LspError> {
        let path = if file.is_absolute() {
            file.to_path_buf()
        } else {
            self.root.join(file)
        };
        let path = std::fs::canonicalize(&path).map_err(|error| LspError::Path {
            path: path.clone(),
            message: error.to_string(),
        })?;
        if !path.starts_with(&self.root) {
            return Err(LspError::Path {
                path,
                message: format!("it is outside the workspace {}", self.root.display()),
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

    /// Start one clang-tidy process and parse its diagnostics.
    fn invoke(&self, source: &Path, unit: &TranslationUnit) -> Result<Vec<Value>, LspError> {
        let mut command = Command::new(&self.tool.command);
        command.current_dir(&unit.directory);
        command.args(&self.tool.args);
        command.arg(source);
        command.arg("--");
        command.args(&unit.arguments);
        let output = command.output().map_err(|error| LspError::Spawn {
            server: self.tool.name.clone(),
            command: self.tool.command.clone(),
            message: error.to_string(),
        })?;
        let mut diagnostics = parse_all(&self.root, &output.stdout);
        if diagnostics.is_empty() {
            diagnostics = parse_all(&self.root, &output.stderr);
        }
        if !output.status.success() && diagnostics.is_empty() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let stderr = stderr.trim();
            return Err(LspError::TidyFailed {
                command: self.tool.command_line(),
                status: output.status.to_string(),
                message: if stderr.is_empty() {
                    "the tool exited without a diagnostic".to_owned()
                } else {
                    stderr.to_owned()
                },
            });
        }
        Ok(diagnostics)
    }
}

/// Read a workspace's compilation database and answer the unit for `file`.
///
/// A missing database, invalid JSON, an entry with neither `arguments` nor
/// `command`, and a database with no entry for the file are all
/// [`LspError::TidyInput`]: clang-tidy cannot guess compiler arguments, and a
/// guessed unit is a diagnostic about a file nobody compiled.
///
/// # Errors
///
/// [`LspError::TidyInput`] when the database is missing or unreadable, is not
/// JSON, has an entry with neither `arguments` nor `command`, or has no entry
/// for `file`.
pub fn translation_unit(root: &Path, file: &Path) -> Result<TranslationUnit, LspError> {
    let database = root.join(COMPILE_COMMANDS);
    let bytes = std::fs::read(&database).map_err(|error| LspError::TidyInput {
        path: database.clone(),
        message: format!(
            "{error}; generate a `{COMPILE_COMMANDS}` so clang-tidy reads the compiler \
             arguments clangd would use"
        ),
    })?;
    let entries: Vec<CompileCommand> =
        serde_json::from_slice(&bytes).map_err(|error| LspError::TidyInput {
            path: database.clone(),
            message: format!("it is not a compilation database: {error}"),
        })?;
    let wanted = if file.is_absolute() {
        file.to_path_buf()
    } else {
        root.join(file)
    };
    let Some(entry) = entries
        .iter()
        .find(|entry| same_file(&entry.resolved_file(root), &wanted))
    else {
        return Err(LspError::TidyInput {
            path: database,
            message: format!(
                "it has no entry for {}; clang-tidy needs the unit's compiler arguments",
                wanted.display()
            ),
        });
    };
    let arguments = entry.arguments().map_err(|message| LspError::TidyInput {
        path: database.clone(),
        message,
    })?;
    Ok(TranslationUnit {
        file: entry.resolved_file(root),
        directory: entry.resolved_directory(root),
        arguments,
    })
}

/// One entry of `compile_commands.json`.
#[derive(Clone, Debug, Deserialize)]
struct CompileCommand {
    /// The directory the compile ran in.
    directory: PathBuf,
    /// The source file, relative to `directory` or absolute.
    file: PathBuf,
    /// The argv form, when the database uses it.
    #[serde(default)]
    arguments: Option<Vec<String>>,
    /// The shell form, when the database uses it.
    #[serde(default)]
    command: Option<String>,
}

impl CompileCommand {
    /// The directory, resolved against the workspace when it is relative.
    fn resolved_directory(&self, root: &Path) -> PathBuf {
        if self.directory.is_absolute() {
            self.directory.clone()
        } else {
            root.join(&self.directory)
        }
    }

    /// The source file, resolved against the entry's directory.
    fn resolved_file(&self, root: &Path) -> PathBuf {
        if self.file.is_absolute() {
            self.file.clone()
        } else {
            self.resolved_directory(root).join(&self.file)
        }
    }

    /// The compiler arguments the unit wants, without the compiler or the
    /// pieces that describe the output instead of the source.
    fn arguments(&self) -> Result<Vec<String>, String> {
        let mut argv = match (&self.arguments, &self.command) {
            (Some(arguments), _) if !arguments.is_empty() => arguments.clone(),
            (_, Some(command)) => split_command(command),
            _ => {
                return Err(
                    "the entry has neither `arguments` nor `command`; clang-tidy cannot \
                     guess a unit"
                        .to_owned(),
                );
            }
        };
        if !argv.is_empty() {
            argv.remove(0);
        }
        let mut arguments = Vec::with_capacity(argv.len());
        let mut index = 0;
        while index < argv.len() {
            let argument = &argv[index];
            if matches!(
                argument.as_str(),
                "-c" | "-MD" | "-MMD" | "-MP" | "-M" | "-MG"
            ) {
                index += 1;
                continue;
            }
            if matches!(argument.as_str(), "-o" | "-MF" | "-MT" | "-MQ" | "--output") {
                index += 2;
                continue;
            }
            if (argument.starts_with("-o") && argument.len() > 2)
                || argument.starts_with("--output=")
            {
                index += 1;
                continue;
            }
            let names_the_source = !argument.starts_with('-')
                && Path::new(argument).file_name() == self.file.file_name();
            if names_the_source {
                index += 1;
                continue;
            }
            arguments.push(argument.clone());
            index += 1;
        }
        Ok(arguments)
    }
}

/// Split one shell-style command line the way a compiler driver's argv would
/// arrive: whitespace separates, single and double quotes group, and a
/// backslash escapes the next character.
fn split_command(command: &str) -> Vec<String> {
    let mut arguments = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for character in command.chars() {
        if escaped {
            current.push(character);
            escaped = false;
            continue;
        }
        if let Some(open) = quote {
            if character == open {
                quote = None;
            } else {
                current.push(character);
            }
            continue;
        }
        match character {
            '\'' | '"' => quote = Some(character),
            '\\' => escaped = true,
            character if character.is_whitespace() => {
                if !current.is_empty() {
                    arguments.push(std::mem::take(&mut current));
                }
            }
            character => current.push(character),
        }
    }
    if !current.is_empty() {
        arguments.push(current);
    }
    arguments
}

/// Whether two paths name the same file.
fn same_file(left: &Path, right: &Path) -> bool {
    match (std::fs::canonicalize(left), std::fs::canonicalize(right)) {
        (Ok(left), Ok(right)) => left == right,
        _ => left == right,
    }
}

/// Parse every diagnostic line in one output stream.
fn parse_all(root: &Path, bytes: &[u8]) -> Vec<Value> {
    String::from_utf8_lossy(bytes)
        .lines()
        .filter_map(|line| parse_diagnostic(root, line))
        .collect()
}

/// Parse one clang-tidy diagnostic line:
/// `path:line:column: severity: message [check-name]`.
fn parse_diagnostic(root: &Path, line: &str) -> Option<Value> {
    const SEVERITIES: [(&str, &str); 5] = [
        ("fatal error", "error"),
        ("error", "error"),
        ("warning", "warning"),
        ("note", "information"),
        ("remark", "hint"),
    ];
    for (word, severity) in SEVERITIES {
        let marker = format!(": {word}: ");
        let Some(index) = line.find(&marker) else {
            continue;
        };
        let location = &line[..index];
        let message = &line[index + marker.len()..];
        let mut parts = location.rsplitn(3, ':');
        let character = parts.next()?.parse::<u64>().ok()?;
        let line_number = parts.next()?.parse::<u64>().ok()?;
        let path = parts.next()?;
        if path.is_empty() || line_number == 0 || character == 0 {
            return None;
        }
        let (message, code) = split_code(message);
        return Some(json!({
            "path": path_text(root, Path::new(path)),
            "range": {
                "line": line_number,
                "character": character,
                "end_line": line_number,
                "end_character": character,
            },
            "severity": severity,
            "code": code,
            "source": Provenance::ClangTidy.as_str(),
            "provenance": Provenance::ClangTidy.as_str(),
            "message": message,
        }));
    }
    None
}

/// Split a trailing ` [check-name]` from a diagnostic message.
fn split_code(message: &str) -> (String, Value) {
    if message.ends_with(']')
        && let Some(open) = message.rfind(" [")
    {
        let code = &message[open + 2..message.len() - 1];
        if !code.is_empty() {
            return (message[..open].to_owned(), json!(code));
        }
    }
    (message.to_owned(), Value::Null)
}

/// A poisoned cache still answers: the diagnostics are immutable once parsed,
/// and a panic elsewhere must not turn every later run into a refusal.
fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn tidy_parses_a_diagnostic_with_a_check_name() -> TestResult {
        let diagnostic = parse_diagnostic(
            Path::new("/work"),
            "/work/src/main.c:12:5: warning: narrowing conversion [bugprone-narrowing]",
        )
        .ok_or("the line is a diagnostic")?;
        assert_eq!(diagnostic["path"], "src/main.c");
        assert_eq!(diagnostic["severity"], "warning");
        assert_eq!(diagnostic["code"], "bugprone-narrowing");
        assert_eq!(diagnostic["range"]["line"], 12);
        assert_eq!(diagnostic["range"]["character"], 5);
        assert_eq!(diagnostic["provenance"], "clang-tidy");
        assert_eq!(diagnostic["source"], "clang-tidy");
        assert_eq!(diagnostic["message"], "narrowing conversion");
        Ok(())
    }

    #[test]
    fn tidy_parses_an_error_and_a_note_from_the_same_stream() -> TestResult {
        let error = parse_diagnostic(
            Path::new("/work"),
            "/work/a.c:1:1: error: expected expression",
        )
        .ok_or("the line is a diagnostic")?;
        assert_eq!(error["severity"], "error");
        assert_eq!(error["code"], Value::Null);
        let note = parse_diagnostic(Path::new("/work"), "/work/a.c:2:3: note: declared here")
            .ok_or("the line is a diagnostic")?;
        assert_eq!(note["severity"], "information");
        Ok(())
    }

    #[test]
    fn tidy_ignores_lines_that_are_not_diagnostics() {
        for line in [
            "1 warning generated.",
            "Error while processing /work/a.c.",
            "Found compiler error(s).",
            "a.c:1:1: not a severity",
        ] {
            assert!(
                parse_diagnostic(Path::new("/work"), line).is_none(),
                "`{line}` is not a diagnostic"
            );
        }
    }

    #[test]
    fn tidy_provenance_spellings_are_distinct() {
        assert_eq!(Provenance::Clangd.as_str(), "clangd");
        assert_eq!(Provenance::ClangTidy.as_str(), "clang-tidy");
        assert_ne!(Provenance::Clangd.as_str(), Provenance::ClangTidy.as_str());
    }

    #[test]
    fn tidy_beside_tags_the_language_server_and_leaves_the_tidy_item_alone() {
        let report = TidyReport {
            diagnostics: vec![json!({"provenance": "clang-tidy", "message": "tidy"})],
            tool: TOOL_NAME.to_owned(),
            arguments: Vec::new(),
            cached: false,
        };
        let server = vec![json!({"message": "from the server"})];
        let combined = beside(&server, &report);
        assert_eq!(combined.len(), 2);
        assert_eq!(combined[0]["provenance"], "clangd");
        assert_eq!(combined[1]["provenance"], "clang-tidy");
    }

    #[test]
    fn tidy_splits_a_shell_command_into_the_arguments_a_driver_sees() {
        assert_eq!(
            split_command("clang -c main.c -o main.o '-Iinclude dir' -DNAME=1"),
            vec![
                "clang".to_owned(),
                "-c".to_owned(),
                "main.c".to_owned(),
                "-o".to_owned(),
                "main.o".to_owned(),
                "-Iinclude dir".to_owned(),
                "-DNAME=1".to_owned(),
            ]
        );
    }
}
