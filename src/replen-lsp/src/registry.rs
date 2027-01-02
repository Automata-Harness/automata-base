//! The server registry: data, not a match arm.
//!
//! One [`ConfiguredServer`] is a command and its arguments, the language ids it
//! serves, the root markers that identify a workspace for it, an optional
//! `initializationOptions` payload and a priority. The built-in table compiled
//! into this crate is the same shape as the one a user or a workspace writes:
//! [`BUILTINS_TOML`] is parsed by [`parse_file`] exactly as `lsp.toml` under the marker is,
//! which is what makes "adding a server is a config entry" true rather than a
//! property of the code that reads the file.
//!
//! # Layers and provenance
//!
//! The layers are the workspace's `lsp.toml` under the marker, the operator's
//! `~/.config/replen/lsp.toml`, and the built-ins. A name in a higher layer
//! replaces the same name in a lower one; different names for the same language
//! all survive, so one language may have a default and an alternative. Every
//! [`ServerEntry`] carries the layer it came from and the file it was read
//! from, so `server_status` can answer "why this one" without inferring it from
//! the order a vector happened to be built in.
//!
//! A workspace entry is an executable contribution and is not trusted by
//! being in the checkout; [`crate::replen_lsp::selection`] gates it before it is offered.
//! This module parses and orders; it does not decide what may run.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::replen_core::WORKSPACE_MARKER;

use crate::replen_lsp::error::LspError;

/// The workspace's registry file, relative to the workspace root.
///
/// A function rather than a constant because a `const` cannot concatenate
/// [`WORKSPACE_MARKER`] with the rest of the path; this is still the one
/// spelling of the file.
#[must_use]
pub fn workspace_file() -> String {
    format!("{WORKSPACE_MARKER}/lsp.toml")
}

/// The registry file's name inside the global configuration directory.
pub const GLOBAL_FILE: &str = "lsp.toml";

/// The built-in entries, in one TOML document.
///
/// The commands are the ones this tree's acceptance suites use: clangd for
/// C/C++, rust-analyzer for Rust, pyright and a pylance-class server for
/// Python, `luau-lsp` (the direct command; a launcher is a site `[[server]]` entry,
/// see ADR-0016), bash-language-server, the
/// VS Code JSON language server and `glsl-lsp`. A host installs what it has; the
/// probe names the rest as lost.
///
/// An entry with an empty `roots` array is eligible wherever its command is
/// installed, which is the truthful answer for a JSON or shell server: no marker
/// identifies a project of that kind. Every other entry names the files that
/// make a directory a workspace for it.
pub const BUILTINS_TOML: &str = r#"
[[server]]
name = "clangd"
command = "clangd"
args = ["--background-index"]
languages = ["c", "cpp", "objective-c", "objective-cpp"]
roots = ["compile_commands.json", ".clangd", "CMakeLists.txt", "meson.build", "Makefile"]
priority = 100

[server.initialization]
[server.initialization.clangd]
usePlaceholders = false

[[server]]
name = "rust-analyzer"
command = "rust-analyzer"
languages = ["rust"]
roots = ["Cargo.toml", "rust-toolchain.toml", "rust-toolchain"]
priority = 100

[server.initialization]
cargo = { allFeatures = false }

[[server]]
name = "pyright"
command = "pyright-langserver"
args = ["--stdio"]
languages = ["python"]
roots = ["pyproject.toml", "setup.py", "setup.cfg", "requirements.txt", "pyrightconfig.json", "Pipfile"]
priority = 100

[[server]]
name = "pylance"
command = "pylance-langserver"
args = ["--stdio"]
languages = ["python"]
roots = ["pyproject.toml", "setup.py", "requirements.txt", "pyrightconfig.json"]
priority = 90

# The built-in is the direct command. A launcher is a site's configuration:
# a workspace `[[server]]` entry whose `command` is the launcher (ADR-0016).
[[server]]
name = "luau-lsp"
command = "luau-lsp"
args = ["lsp"]
languages = ["luau", "lua"]
roots = [".luaurc", "selene.toml", "wally.toml", "*.project.json"]
priority = 100

[[server]]
name = "bash-language-server"
command = "bash-language-server"
args = ["start"]
languages = ["shellscript", "bash", "sh"]
roots = []
priority = 80

[[server]]
name = "vscode-json-languageserver"
command = "vscode-json-languageserver"
args = ["--stdio"]
languages = ["json", "jsonc"]
roots = []
priority = 80

[[server]]
name = "glsl-lsp"
command = "glsl-lsp"
languages = ["glsl"]
roots = [".glsl-lsp.toml", "glsl_analyzer.toml", "*.glsl"]
priority = 80
"#;

/// Which layer an entry came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Layer {
    /// `lsp.toml` under the marker in the workspace: an executable contribution, gated.
    Workspace,
    /// `~/.config/replen/lsp.toml`: the operator's, trusted by being the operator's.
    Global,
    /// The table compiled into this crate.
    BuiltIn,
}

impl Layer {
    /// The word `server_status` uses.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Workspace => "workspace",
            Self::Global => "global",
            Self::BuiltIn => "builtin",
        }
    }

    /// The layer's precedence: lower wins.
    const fn rank(self) -> u8 {
        match self {
            Self::Workspace => 0,
            Self::Global => 1,
            Self::BuiltIn => 2,
        }
    }
}

impl std::fmt::Display for Layer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One server as a config file or the built-in table declares it.
///
/// The field names are the file's: a registry written by hand, by a person or
/// by the AI's proposal path, uses exactly these five names plus the optional
/// `initialization` table. `deny_unknown_fields` makes a typo a typed refusal
/// instead of an ignored key that silently changed nothing.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfiguredServer {
    /// The name a person types and a client requests.
    pub name: String,
    /// The executable. A bare name is resolved on `PATH`; a path is used as is.
    pub command: String,
    /// Arguments, in order.
    #[serde(default)]
    pub args: Vec<String>,
    /// The LSP language ids this entry serves.
    pub languages: Vec<String>,
    /// Files whose presence identifies a workspace for this server.
    #[serde(default)]
    pub roots: Vec<String>,
    /// The `initializationOptions` payload, passed through untouched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initialization: Option<toml::Value>,
    /// Higher wins inside one layer.
    #[serde(default)]
    pub priority: i32,
}

impl ConfiguredServer {
    /// Validate the shape a registry entry must have.
    ///
    /// Called when a file is parsed and when a proposal is made, so a proposal
    /// can never write an entry the next load refuses.
    ///
    /// # Errors
    ///
    /// [`LspError::Config`] when the name is not an identifier, the command or a
    /// language id is empty, a language id is declared twice, or an argument
    /// carries a NUL byte. The refusal's `path` is the entry's name.
    pub fn validate(&mut self) -> Result<(), LspError> {
        if self.name.is_empty()
            || !self
                .name
                .chars()
                .all(|character| character.is_ascii_alphanumeric() || "-_.".contains(character))
        {
            return Err(invalid(
                &self.name,
                "the name is empty or not an identifier",
            ));
        }
        if self.command.trim().is_empty() {
            return Err(invalid(&self.name, "the command is empty"));
        }
        if self.languages.is_empty() {
            return Err(invalid(
                &self.name,
                "no language id is declared; an entry that serves nothing cannot be selected",
            ));
        }
        let mut seen = BTreeSet::new();
        for language in &mut self.languages {
            *language = language.trim().to_ascii_lowercase();
            if language.is_empty() {
                return Err(invalid(&self.name, "a language id is empty"));
            }
            if !seen.insert(language.clone()) {
                return Err(invalid(
                    &self.name,
                    &format!("the language id `{language}` is declared twice"),
                ));
            }
        }
        for argument in &self.args {
            if argument.contains('\0') {
                return Err(invalid(&self.name, "an argument carries a NUL byte"));
            }
        }
        Ok(())
    }

    /// The command and its arguments, on one line, for a risk sentence.
    #[must_use]
    pub fn command_line(&self) -> String {
        if self.args.is_empty() {
            self.command.clone()
        } else {
            format!("{} {}", self.command, self.args.join(" "))
        }
    }

    /// The `initializationOptions` as JSON, when one is declared.
    #[must_use]
    pub fn initialization_json(&self) -> Option<Value> {
        self.initialization
            .as_ref()
            .and_then(|value| serde_json::to_value(value).ok())
    }

    /// The file's JSON shape, for `server_status`.
    #[must_use]
    pub fn to_json(&self) -> Value {
        json!({
            "name": self.name,
            "command": self.command,
            "args": self.args,
            "languages": self.languages,
            "roots": self.roots,
            "priority": self.priority,
            "initialization": self.initialization_json(),
        })
    }
}

/// One entry with where it came from.
#[derive(Clone, Debug, PartialEq)]
pub struct ServerEntry {
    /// The declaration.
    pub server: ConfiguredServer,
    /// The layer that supplied it.
    pub layer: Layer,
    /// The file it was read from, when it was read from one.
    pub path: Option<PathBuf>,
}

impl ServerEntry {
    /// The name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.server.name
    }

    /// The command.
    #[must_use]
    pub fn command(&self) -> &str {
        &self.server.command
    }

    /// Whether the entry declares this language id.
    #[must_use]
    pub fn serves(&self, language: &str) -> bool {
        self.server
            .languages
            .iter()
            .any(|declared| declared.eq_ignore_ascii_case(language))
    }

    /// The file's JSON shape plus its provenance.
    #[must_use]
    pub fn to_json(&self) -> Value {
        let mut value = self.server.to_json();
        if let Some(object) = value.as_object_mut() {
            object.insert("layer".to_owned(), json!(self.layer.as_str()));
            object.insert(
                "path".to_owned(),
                self.path
                    .as_ref()
                    .map_or(Value::Null, |path| json!(path.display().to_string())),
            );
        }
        value
    }
}

/// What one registry file says.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RegistryFile {
    #[serde(default)]
    server: Vec<ConfiguredServer>,
}

/// Parse one registry document into entries of `layer`.
///
/// # Errors
///
/// [`LspError::Config`] when the document does not parse, an entry does not
/// validate, or one name is declared twice.
pub fn parse_file(path: &Path, text: &str, layer: Layer) -> Result<Vec<ServerEntry>, LspError> {
    let file: RegistryFile = toml::from_str(text).map_err(|error| LspError::Config {
        path: path.to_path_buf(),
        message: error.to_string(),
    })?;
    let mut entries = Vec::with_capacity(file.server.len());
    let mut names = BTreeSet::new();
    for mut server in file.server {
        server.validate()?;
        if !names.insert(server.name.clone()) {
            return Err(LspError::Config {
                path: path.to_path_buf(),
                message: format!("the name `{}` is declared twice", server.name),
            });
        }
        entries.push(ServerEntry {
            server,
            layer,
            path: Some(path.to_path_buf()),
        });
    }
    Ok(entries)
}

/// The registry as the three layers resolved.
#[derive(Clone, Debug)]
pub struct Registry {
    /// `lsp.toml` under the marker, gated before use.
    pub workspace: Vec<ServerEntry>,
    /// The workspace file's bytes, for the trust pin.
    pub workspace_bytes: Option<Vec<u8>>,
    /// `~/.config/replen/lsp.toml`.
    pub global: Vec<ServerEntry>,
    /// The compiled-in table.
    pub builtin: Vec<ServerEntry>,
}

impl Registry {
    /// Load the three layers under `root`.
    ///
    /// A missing file is an empty layer, not an error: the probe is what
    /// answers when nothing is configured. A file that exists and does not parse
    /// is a typed [`LspError::Config`], because a registry nobody can read would
    /// silently select something else.
    ///
    /// # Errors
    ///
    /// [`LspError::Config`] when a file that exists cannot be read or parsed, an
    /// entry does not validate, or one name is declared twice.
    pub fn load(root: &Path, global_dir: Option<&Path>) -> Result<Self, LspError> {
        let builtin = parse_file(Path::new("builtin:lsp"), BUILTINS_TOML, Layer::BuiltIn)?;
        let global = match global_dir.map(|directory| directory.join(GLOBAL_FILE)) {
            Some(path) if path.is_file() => {
                let text = read(&path)?;
                parse_file(&path, &text, Layer::Global)?
            }
            _ => Vec::new(),
        };
        let workspace_path = root.join(workspace_file());
        let (workspace, workspace_bytes) = if workspace_path.is_file() {
            let bytes = std::fs::read(&workspace_path).map_err(|error| LspError::Config {
                path: workspace_path.clone(),
                message: error.to_string(),
            })?;
            let text = std::str::from_utf8(&bytes).map_err(|error| LspError::Config {
                path: workspace_path.clone(),
                message: error.to_string(),
            })?;
            let entries = parse_file(&workspace_path, text, Layer::Workspace)?;
            (entries, Some(bytes))
        } else {
            (Vec::new(), None)
        };
        Ok(Self {
            workspace,
            workspace_bytes,
            global,
            builtin,
        })
    }

    /// Every entry, deduplicated by name, in selection order.
    ///
    /// A workspace entry replaces the global entry of the same name, and a
    /// global entry replaces the built-in one. Inside a layer, higher priority
    /// comes first and the name breaks the tie, so the order is a function of
    /// the data and not of directory iteration.
    #[must_use]
    pub fn all(&self) -> Vec<ServerEntry> {
        let mut seen = BTreeSet::new();
        let mut entries = Vec::new();
        for entry in self
            .workspace
            .iter()
            .chain(&self.global)
            .chain(&self.builtin)
        {
            if seen.insert(entry.name().to_owned()) {
                entries.push(entry.clone());
            }
        }
        sort(&mut entries);
        entries
    }

    /// The entries that serve `language`, in selection order.
    #[must_use]
    pub fn for_language(&self, language: &str) -> Vec<ServerEntry> {
        let language = language.to_ascii_lowercase();
        let mut entries: Vec<ServerEntry> = self
            .all()
            .into_iter()
            .filter(|entry| entry.serves(&language))
            .collect();
        sort(&mut entries);
        entries
    }

    /// Every language id any layer declares, sorted and unique.
    #[must_use]
    pub fn languages(&self) -> Vec<String> {
        let mut languages = BTreeSet::new();
        for entry in self.all() {
            for language in entry.server.languages {
                languages.insert(language);
            }
        }
        languages.into_iter().collect()
    }

    /// The workspace or global entry that already serves `language`.
    ///
    /// Built-ins are defaults, not configuration: a proposal is refused only
    /// when a person or a file already chose a server, never because a default
    /// exists.
    #[must_use]
    pub fn configured_for(&self, language: &str) -> Option<ServerEntry> {
        self.workspace
            .iter()
            .chain(&self.global)
            .find(|entry| entry.serves(language))
            .cloned()
    }

    /// The layer JSON `server_status` reports.
    #[must_use]
    pub fn to_json(&self) -> Value {
        json!({
            "workspace": self.workspace.iter().map(ServerEntry::to_json).collect::<Vec<Value>>(),
            "global": self.global.iter().map(ServerEntry::to_json).collect::<Vec<Value>>(),
            "builtin": self.builtin.iter().map(ServerEntry::to_json).collect::<Vec<Value>>(),
            "effective": self.all().iter().map(ServerEntry::to_json).collect::<Vec<Value>>(),
        })
    }
}

/// Order one layer: priority descending, then name.
fn sort(entries: &mut [ServerEntry]) {
    entries.sort_by(|left, right| {
        left.layer
            .rank()
            .cmp(&right.layer.rank())
            .then_with(|| right.server.priority.cmp(&left.server.priority))
            .then_with(|| left.name().cmp(right.name()))
    });
}

/// Read one registry file as UTF-8.
fn read(path: &Path) -> Result<String, LspError> {
    let bytes = std::fs::read(path).map_err(|error| LspError::Config {
        path: path.to_path_buf(),
        message: error.to_string(),
    })?;
    String::from_utf8(bytes).map_err(|error| LspError::Config {
        path: path.to_path_buf(),
        message: error.to_string(),
    })
}

/// One invalid entry, naming it.
fn invalid(name: &str, reason: &str) -> LspError {
    LspError::Config {
        path: PathBuf::from(name),
        message: reason.to_owned(),
    }
}

/// Whether `command` resolves on `search_path`, or on the process `PATH` when
/// no override is supplied.
///
/// A command with a separator is a path and is checked as one; a bare name is
/// looked for in each directory, in order. `search_path` exists so a test can
/// answer the question without changing the process environment, which would
/// race every other test in the binary.
#[must_use]
pub fn command_on_path(command: &str, search_path: Option<&[PathBuf]>) -> bool {
    if command.contains('/') {
        return is_executable(Path::new(command));
    }
    let directories: Vec<PathBuf> = search_path.map_or_else(
        || std::env::var_os("PATH").map_or_default(|path| std::env::split_paths(&path).collect()),
        <[PathBuf]>::to_vec,
    );
    directories
        .iter()
        .any(|directory| is_executable(&directory.join(command)))
}

/// Whether a path is a file a process may execute.
#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;

    std::fs::metadata(path)
        .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
}

/// Whether a path is a file.
#[cfg(not(unix))]
fn is_executable(path: &Path) -> bool {
    path.is_file()
}

/// Whether any of an entry's root markers is present under `root`.
///
/// A marker without a `*` is a path relative to the root. A marker with one
/// `*` is a file-name pattern in its parent directory: `*.project.json` matches
/// `default.project.json` but not a file in a subdirectory called `src`. The
/// glob is deliberately this small: a root marker is a fact about a directory,
/// not a search, and a caller that wants a search has `fs.glob`.
#[must_use]
pub fn roots_present(root: &Path, markers: &[String]) -> bool {
    markers.iter().any(|marker| marker_present(root, marker))
}

/// Whether one marker is present.
#[must_use]
pub fn marker_present(root: &Path, marker: &str) -> bool {
    let (directory, pattern) = match marker.rsplit_once('/') {
        Some((directory, pattern)) => (root.join(directory), pattern),
        None => (root.to_path_buf(), marker),
    };
    let Some((prefix, suffix)) = pattern.split_once('*') else {
        return root.join(marker).exists();
    };
    let Ok(entries) = std::fs::read_dir(&directory) else {
        return false;
    };
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if name.starts_with(prefix) && name.ends_with(suffix) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::replen_testkit::TempDir;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn the_builtin_table_is_the_same_shape_as_a_workspace_file() -> TestResult {
        let builtins = parse_file(Path::new("builtin"), BUILTINS_TOML, Layer::BuiltIn)?;
        let names: Vec<&str> = builtins.iter().map(ServerEntry::name).collect();
        assert_eq!(
            names,
            vec![
                "clangd",
                "rust-analyzer",
                "pyright",
                "pylance",
                "luau-lsp",
                "bash-language-server",
                "vscode-json-languageserver",
                "glsl-lsp",
            ]
        );
        let clangd = builtins
            .iter()
            .find(|entry| entry.name() == "clangd")
            .ok_or("clangd")?;
        assert_eq!(clangd.layer, Layer::BuiltIn);
        assert!(clangd.serves("cpp"));
        assert!(
            clangd.server.initialization_json().is_some(),
            "clangd's initialization payload survives the TOML round trip"
        );
        Ok(())
    }

    #[test]
    fn a_name_in_a_higher_layer_replaces_the_same_name_below() -> TestResult {
        let root = TempDir::new("lsp-registry-layers")?;
        std::fs::create_dir_all(root.join(crate::replen_core::WORKSPACE_MARKER))?;
        std::fs::write(
            root.path().join(workspace_file()),
            "[[server]]\nname = \"rust-analyzer\"\ncommand = \"rust-analyzer\"\n\
             args = [\"--no-deps\"]\nlanguages = [\"rust\"]\npriority = 5\n",
        )?;
        let registry = Registry::load(root.path(), None)?;
        let rust = registry.for_language("rust");
        assert_eq!(rust.len(), 1, "the workspace entry replaces the built-in");
        assert_eq!(rust[0].layer, Layer::Workspace);
        assert_eq!(rust[0].server.args, vec!["--no-deps".to_owned()]);
        Ok(())
    }

    #[test]
    fn two_servers_for_one_language_survive_and_priority_orders_them() -> TestResult {
        let root = TempDir::new("lsp-registry-two")?;
        std::fs::create_dir_all(root.join(crate::replen_core::WORKSPACE_MARKER))?;
        std::fs::write(
            root.path().join(workspace_file()),
            "[[server]]\nname = \"a\"\ncommand = \"a\"\nlanguages = [\"python\"]\n\
             priority = 10\n\n[[server]]\nname = \"b\"\ncommand = \"b\"\n\
             languages = [\"python\"]\npriority = 20\n",
        )?;
        let registry = Registry::load(root.path(), None)?;
        let python = registry.for_language("python");
        assert_eq!(
            python.iter().map(ServerEntry::name).collect::<Vec<&str>>(),
            vec!["b", "a", "pyright", "pylance"],
            "workspace first, higher priority first, then the built-ins"
        );
        Ok(())
    }

    #[test]
    fn a_duplicate_name_inside_one_file_is_a_typed_config_error() -> TestResult {
        let root = TempDir::new("lsp-registry-duplicate")?;
        std::fs::create_dir_all(root.join(crate::replen_core::WORKSPACE_MARKER))?;
        std::fs::write(
            root.path().join(workspace_file()),
            "[[server]]\nname = \"a\"\ncommand = \"a\"\nlanguages = [\"rust\"]\n\
             \n[[server]]\nname = \"a\"\ncommand = \"b\"\nlanguages = [\"rust\"]\n",
        )?;
        let error = Registry::load(root.path(), None)
            .err()
            .ok_or("expected a refusal")?;
        assert_eq!(error.code(), "lsp-config");
        assert!(error.to_string().contains("declared twice"), "{error}");
        Ok(())
    }

    #[test]
    fn an_unknown_key_is_refused_rather_than_ignored() -> TestResult {
        let root = TempDir::new("lsp-registry-unknown")?;
        std::fs::create_dir_all(root.join(crate::replen_core::WORKSPACE_MARKER))?;
        std::fs::write(
            root.path().join(workspace_file()),
            "[[server]]\nname = \"a\"\ncommand = \"a\"\nlanguages = [\"rust\"]\n\
             language = [\"rust\"]\n",
        )?;
        let error = Registry::load(root.path(), None)
            .err()
            .ok_or("expected a refusal")?;
        assert_eq!(error.code(), "lsp-config");
        Ok(())
    }

    #[test]
    fn a_glob_marker_matches_a_file_in_the_root_only() -> TestResult {
        let root = TempDir::new("lsp-registry-marker")?;
        std::fs::write(root.join("default.project.json"), "{}")?;
        assert!(marker_present(root.path(), "*.project.json"));
        std::fs::create_dir_all(root.join("nested"))?;
        std::fs::write(root.join("nested/other.project.json"), "{}")?;
        std::fs::remove_file(root.join("default.project.json"))?;
        assert!(!marker_present(root.path(), "*.project.json"));
        std::fs::create_dir_all(root.join("src"))?;
        std::fs::write(root.join("src/main.c"), "int main(void) { return 0; }\n")?;
        assert!(
            marker_present(root.path(), "src/*.c"),
            "a glob marker with a directory component matches in that directory"
        );
        Ok(())
    }

    #[test]
    fn the_probe_asks_whether_the_command_is_executable() -> TestResult {
        let root = TempDir::new("lsp-registry-path")?;
        let bin = root.join("bin");
        std::fs::create_dir_all(&bin)?;
        std::fs::write(bin.join("server"), "#!/bin/sh\n")?;
        assert!(
            !command_on_path("server", Some(std::slice::from_ref(&bin))),
            "a non-executable file is not a command"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut permissions = std::fs::metadata(bin.join("server"))?.permissions();
            permissions.set_mode(0o755);
            std::fs::set_permissions(bin.join("server"), permissions)?;
        }
        assert!(command_on_path("server", Some(std::slice::from_ref(&bin))));
        assert!(!command_on_path("absent", Some(std::slice::from_ref(&bin))));
        Ok(())
    }
}
