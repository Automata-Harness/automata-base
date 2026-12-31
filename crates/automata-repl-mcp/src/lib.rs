//! REPL-MCP: MCP server configuration for one session REPL.
//!
//! REPL-MCP is independent of Skills and REPL-Tools. A server is declared in
//! the canonical `<layer>/config.toml` under `[mcp.servers.<name>]`, or in the
//! legacy `<layer>/repl-mcp.toml` under `[servers.<name>]`. A layer that
//! defines `[mcp.servers]` in `config.toml` wins strictly: its legacy file is
//! ignored with a warning and the two sources are never merged silently.
//! Only configuration and validation live here; the MCP protocol client and
//! permission gate remain in `automata-mcp`/`automata-tools`.
//!
//! STDIO servers name the environment variables they need (`env = ["HOME"]`),
//! never values. HTTP servers name a broker key (`credential = "mcp.notes"`),
//! never a token, and a credential over cleartext HTTP is refused. Tool
//! allowlists are optional; exposure is always intersected with what the server
//! lists and what the session profile allows.

#![deny(missing_docs)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::Deserialize;

/// The legacy project-relative config path under the workspace marker.
pub const CONFIG_FILE: &str = "repl-mcp.toml";

/// The legacy user config file name under `~/.automata`.
pub const USER_FILE: &str = "repl-mcp.toml";

/// The canonical layer file that carries `[mcp.servers.<name>]`.
pub const CANONICAL_FILE: &str = "config.toml";

/// A REPL-MCP failure.
#[derive(Debug)]
pub enum McpConfigError {
    /// A file could not be read.
    Io {
        /// The path being read.
        path: PathBuf,
        /// The operating system error.
        source: io::Error,
    },
    /// A server declaration is invalid.
    Invalid {
        /// The config file.
        path: PathBuf,
        /// The server the failure belongs to, when it is server-specific.
        server: Option<String>,
        /// Why it is invalid.
        reason: String,
    },
}

impl McpConfigError {
    /// The path the failure names.
    #[must_use]
    pub fn path(&self) -> &Path {
        match self {
            Self::Io { path, .. } | Self::Invalid { path, .. } => path,
        }
    }
}

impl fmt::Display for McpConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => write!(f, "cannot read {}: {source}", path.display()),
            Self::Invalid {
                path,
                server,
                reason,
            } => match server {
                Some(server) => write!(f, "{}: server `{server}`: {reason}", path.display()),
                None => write!(f, "{}: {reason}", path.display()),
            },
        }
    }
}

impl std::error::Error for McpConfigError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Invalid { .. } => None,
        }
    }
}

/// Which scope a config file came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Scope {
    /// `<workspace>/.automata` (`config.toml` or legacy `repl-mcp.toml`).
    Project,
    /// An ancestor directory's `.automata`.
    Ancestor,
    /// `~/.automata`.
    User,
    /// An explicitly supplied file.
    Custom,
}

impl Scope {
    /// The short label listings use.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::Ancestor => "ancestor",
            Self::User => "user",
            Self::Custom => "custom",
        }
    }
}

/// Where a server was declared.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    scope: Scope,
    path: PathBuf,
}

impl Source {
    /// The scope.
    #[must_use]
    pub const fn scope(&self) -> Scope {
        self.scope
    }

    /// The config file the server came from.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// A label for listings.
    #[must_use]
    pub fn label(&self) -> String {
        self.scope.label().to_owned()
    }
}

/// How a server is reached.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transport {
    /// A child process over stdin/stdout, launched under the sandbox.
    Stdio,
    /// A streamable HTTP endpoint reached through the network policy.
    Http,
}

impl Transport {
    /// The manifest spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Stdio => "stdio",
            Self::Http => "http",
        }
    }
}

/// One MCP server declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Server {
    name: String,
    transport: Transport,
    command: Option<String>,
    args: Vec<String>,
    url: Option<String>,
    env: Vec<String>,
    credential: Option<String>,
    tools: Vec<String>,
    source: Source,
}

impl Server {
    /// The server name, used under `ai.mcp.<name>`.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The transport.
    #[must_use]
    pub const fn transport(&self) -> Transport {
        self.transport
    }

    /// The STDIO command.
    #[must_use]
    pub fn command(&self) -> Option<&str> {
        self.command.as_deref()
    }

    /// The STDIO arguments.
    #[must_use]
    pub fn args(&self) -> &[String] {
        &self.args
    }

    /// The HTTP endpoint.
    #[must_use]
    pub fn url(&self) -> Option<&str> {
        self.url.as_deref()
    }

    /// The environment variable names a STDIO server may see.
    #[must_use]
    pub fn env(&self) -> &[String] {
        &self.env
    }

    /// The broker key an HTTP server's credential resolves from.
    #[must_use]
    pub fn credential(&self) -> Option<&str> {
        self.credential.as_deref()
    }

    /// The declared tool allowlist; empty means every listed tool subject to
    /// the session profile.
    #[must_use]
    pub fn tools(&self) -> &[String] {
        &self.tools
    }

    /// The config file that declared the server.
    #[must_use]
    pub const fn source(&self) -> &Source {
        &self.source
    }

    /// The capability a session needs to start this server.
    #[must_use]
    pub const fn capability(&self) -> &'static str {
        match self.transport {
            Transport::Stdio => "subprocess",
            Transport::Http => "network",
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    #[serde(default)]
    servers: BTreeMap<String, RawServer>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawServer {
    transport: String,
    command: Option<String>,
    #[serde(default)]
    args: Vec<String>,
    url: Option<String>,
    #[serde(default)]
    env: Vec<String>,
    credential: Option<String>,
    #[serde(default)]
    tools: Vec<String>,
}

/// Parse one config file.
///
/// # Errors
///
/// Returns a [`McpConfigError`] naming the file and the invalid server/field.
pub fn parse_file(path: &Path, scope: Scope) -> Result<Vec<Server>, McpConfigError> {
    let text = fs::read_to_string(path).map_err(|source| McpConfigError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    parse_text(&text, path, scope)
}

#[derive(Debug, Deserialize)]
struct CanonicalConfig {
    #[serde(default)]
    mcp: Option<CanonicalMcp>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CanonicalMcp {
    #[serde(default)]
    servers: BTreeMap<String, RawServer>,
}

/// Parse the folded `[mcp.servers]` table from a canonical `config.toml`.
///
/// Returns whether the `[mcp]` table was present (which makes this layer the
/// strict canonical source) and the declared servers.
fn parse_canonical_file(path: &Path, scope: Scope) -> Result<(bool, Vec<Server>), McpConfigError> {
    let text = fs::read_to_string(path).map_err(|source| McpConfigError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let raw: CanonicalConfig = toml::from_str(&text).map_err(|error| McpConfigError::Invalid {
        path: path.to_path_buf(),
        server: None,
        reason: format!("invalid TOML: {error}"),
    })?;
    let Some(mcp) = raw.mcp else {
        return Ok((false, Vec::new()));
    };
    let mut servers = Vec::new();
    for (name, raw_server) in mcp.servers {
        servers.push(parse_server(name, raw_server, path, scope)?);
    }
    Ok((true, servers))
}

/// Parse config text against a logical file and scope.
///
/// # Errors
///
/// Returns a [`McpConfigError`] naming the server and the invalid field.
pub fn parse_text(text: &str, path: &Path, scope: Scope) -> Result<Vec<Server>, McpConfigError> {
    let raw: RawConfig = toml::from_str(text).map_err(|error| McpConfigError::Invalid {
        path: path.to_path_buf(),
        server: None,
        reason: format!("invalid TOML: {error}"),
    })?;
    let mut servers = Vec::new();
    for (name, raw_server) in raw.servers {
        servers.push(parse_server(name, raw_server, path, scope)?);
    }
    Ok(servers)
}

fn parse_server(
    name: String,
    raw_server: RawServer,
    path: &Path,
    scope: Scope,
) -> Result<Server, McpConfigError> {
    let invalid = |reason: String| McpConfigError::Invalid {
        path: path.to_path_buf(),
        server: Some(name.clone()),
        reason,
    };
    validate_server_name(&name).map_err(&invalid)?;
    if name.starts_with('.') || name == "server" {
        return Err(invalid(format!("server name `{name}` is reserved")));
    }
    let transport = match raw_server.transport.as_str() {
        "stdio" => Transport::Stdio,
        "http" => Transport::Http,
        other => {
            return Err(invalid(format!(
                "transport `{other}` must be `stdio` or `http`"
            )));
        }
    };
    let source = Source {
        scope,
        path: path.to_path_buf(),
    };
    match transport {
        Transport::Stdio => {
            let Some(command) = raw_server.command else {
                return Err(invalid("a stdio server needs `command`".to_owned()));
            };
            if command.trim().is_empty() || command.contains('\0') {
                return Err(invalid(
                    "`command` must be a non-empty program path".to_owned(),
                ));
            }
            if raw_server.url.is_some() {
                return Err(invalid(
                    "a stdio server takes `command`/`args` and no `url`".to_owned(),
                ));
            }
            if raw_server.credential.is_some() {
                return Err(invalid(
                    "a stdio server names its environment variables in `env`, not a `credential`"
                        .to_owned(),
                ));
            }
            for arg in &raw_server.args {
                if arg.contains('\0') {
                    return Err(invalid("an argument contains a NUL byte".to_owned()));
                }
            }
            validate_env(&raw_server.env).map_err(&invalid)?;
            validate_tools(&raw_server.tools).map_err(&invalid)?;
            Ok(Server {
                name,
                transport,
                command: Some(command),
                args: raw_server.args,
                url: None,
                env: raw_server.env,
                credential: None,
                tools: raw_server.tools,
                source,
            })
        }
        Transport::Http => {
            let Some(url) = raw_server.url else {
                return Err(invalid("an http server needs `url`".to_owned()));
            };
            validate_url(&url).map_err(&invalid)?;
            if raw_server.credential.is_some() {
                validate_credential_url(&url).map_err(&invalid)?;
            }
            if raw_server.command.is_some()
                || !raw_server.args.is_empty()
                || !raw_server.env.is_empty()
            {
                return Err(invalid(
                    "an http server takes `url` and no `command`/`args`/`env`".to_owned(),
                ));
            }
            if let Some(credential) = &raw_server.credential {
                validate_credential_key(credential).map_err(&invalid)?;
            }
            validate_tools(&raw_server.tools).map_err(&invalid)?;
            Ok(Server {
                name,
                transport,
                command: None,
                args: Vec::new(),
                url: Some(url),
                env: Vec::new(),
                credential: raw_server.credential,
                tools: raw_server.tools,
                source,
            })
        }
    }
}

fn validate_server_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name.len() > 64 {
        return Err("server name must be 1-64 characters".to_owned());
    }
    if name.starts_with('-') || name.ends_with('-') || name.contains("--") {
        return Err(format!(
            "server name `{name}` must be kebab-case without repeated hyphens"
        ));
    }
    if let Some(character) = name.chars().find(|character| {
        !(character.is_ascii_lowercase() || character.is_ascii_digit() || *character == '-')
    }) {
        return Err(format!(
            "server name `{name}` contains `{character}`; use lowercase letters, digits and hyphens"
        ));
    }
    Ok(())
}

fn validate_env(env: &[String]) -> Result<(), String> {
    let mut seen = BTreeSet::new();
    for name in env {
        if name == "*" {
            return Err("`env` names variables, never `*`".to_owned());
        }
        if name.contains('=') || name.contains('\0') {
            return Err(format!(
                "`env` entry `{name}` looks like a value; list variable names only"
            ));
        }
        let valid = name.chars().enumerate().all(|(index, character)| {
            if index == 0 {
                character == '_' || character.is_ascii_alphabetic()
            } else {
                character == '_' || character.is_ascii_alphanumeric()
            }
        });
        if !valid || name.is_empty() {
            return Err(format!(
                "`env` entry `{name}` is not a valid environment variable name"
            ));
        }
        if !seen.insert(name.clone()) {
            return Err(format!("`env` lists `{name}` more than once"));
        }
    }
    Ok(())
}

fn validate_credential_key(credential: &str) -> Result<(), String> {
    let segments: Vec<&str> = credential.split('.').collect();
    let valid = segments.len() >= 2
        && segments.iter().all(|segment| {
            let mut characters = segment.chars();
            let Some(first) = characters.next() else {
                return false;
            };
            first.is_ascii_lowercase()
                && characters.all(|character| {
                    character.is_ascii_lowercase()
                        || character.is_ascii_digit()
                        || matches!(character, '_' | '-')
                })
        });
    if !valid {
        return Err(format!(
            "credential `{credential}` must be a lowercase dotted broker key such as `mcp.notes`, never a token"
        ));
    }
    Ok(())
}

fn validate_url(url: &str) -> Result<(), String> {
    let Some((scheme, rest)) = url.split_once("://") else {
        return Err(format!("url `{url}` must start with http:// or https://"));
    };
    if !matches!(scheme, "http" | "https") {
        return Err(format!("url scheme `{scheme}` must be http or https"));
    }
    if rest.is_empty() || rest.starts_with('/') || rest.contains(char::is_whitespace) {
        return Err(format!("url `{url}` has no valid host"));
    }
    let authority = rest.split('/').next().unwrap_or(rest);
    if authority.contains('@') {
        return Err("url must not carry userinfo; use a broker credential key".to_owned());
    }
    if let Some((_, query)) = rest.split_once('?') {
        let query = query.split('#').next().unwrap_or(query);
        for pair in query.split('&') {
            let key = pair.split('=').next().unwrap_or(pair).to_ascii_lowercase();
            if matches!(
                key.as_str(),
                "token"
                    | "access_token"
                    | "api_key"
                    | "api-key"
                    | "apikey"
                    | "key"
                    | "secret"
                    | "password"
            ) {
                return Err(format!(
                    "url query parameter `{key}` looks like a credential; use a broker credential key"
                ));
            }
        }
    }
    Ok(())
}

fn validate_credential_url(url: &str) -> Result<(), String> {
    if url.starts_with("http://") {
        return Err(
            "a credential requires https; refusing to send it over cleartext http".to_owned(),
        );
    }
    Ok(())
}

fn validate_tools(tools: &[String]) -> Result<(), String> {
    let mut seen = BTreeSet::new();
    for tool in tools {
        if tool.is_empty()
            || tool
                .chars()
                .any(|character| character.is_whitespace() || character.is_control())
        {
            return Err(format!(
                "tool name `{tool}` is empty or contains whitespace"
            ));
        }
        if !seen.insert(tool.clone()) {
            return Err(format!("`tools` lists `{tool}` more than once"));
        }
    }
    Ok(())
}

/// The config files one load reads.
#[derive(Debug, Clone)]
pub struct Discovery {
    files: Vec<(Scope, PathBuf)>,
}

impl Discovery {
    /// No files.
    #[must_use]
    pub const fn new() -> Self {
        Self { files: Vec::new() }
    }

    /// Workspace, ancestor and global files, with home/config home explicit.
    #[must_use]
    pub fn for_workspace_in(root: &Path, home: Option<&Path>, xdg_config: Option<&Path>) -> Self {
        let mut discovery = Self::new();
        for layer in automata_core::extension_layers(root, home, xdg_config) {
            let (scope, file) = match layer.kind {
                automata_core::ExtensionLayerKind::Workspace => (Scope::Project, CONFIG_FILE),
                automata_core::ExtensionLayerKind::Ancestor => (Scope::Ancestor, CONFIG_FILE),
                automata_core::ExtensionLayerKind::Global
                | automata_core::ExtensionLayerKind::LegacyGlobal => (Scope::User, USER_FILE),
            };
            let canonical = layer.directory.join(CANONICAL_FILE);
            if canonical.is_file() {
                discovery.files.push((scope, canonical));
            }
            discovery.files.push((scope, layer.directory.join(file)));
        }
        discovery
    }

    /// The standard files using the process environment.
    #[must_use]
    pub fn for_workspace(root: &Path) -> Self {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let xdg = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
        Self::for_workspace_in(root, home.as_deref(), xdg.as_deref())
    }

    /// Add an explicit config file.
    #[must_use]
    pub fn with_file(mut self, scope: Scope, path: impl Into<PathBuf>) -> Self {
        self.files.push((scope, path.into()));
        self
    }

    /// The files in precedence order.
    #[must_use]
    pub fn files(&self) -> Vec<(Scope, &Path)> {
        self.files
            .iter()
            .map(|(scope, path)| (*scope, path.as_path()))
            .collect()
    }
}

impl Default for Discovery {
    fn default() -> Self {
        Self::new()
    }
}

/// A lower-precedence declaration shadowed by a higher one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shadow {
    name: String,
    kept: PathBuf,
    shadowed: PathBuf,
}

impl Shadow {
    /// The server name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The winning config file.
    #[must_use]
    pub fn kept(&self) -> &Path {
        &self.kept
    }

    /// The shadowed config file.
    #[must_use]
    pub fn shadowed(&self) -> &Path {
        &self.shadowed
    }
}

/// The merged REPL-MCP server set.
#[derive(Debug, Default)]
pub struct Config {
    servers: BTreeMap<String, Server>,
    shadowed: Vec<Shadow>,
    rejected: Vec<McpConfigError>,
    warnings: Vec<String>,
    scanned: Vec<PathBuf>,
}

impl Config {
    /// Load and merge the discovery files; project wins over user per server.
    #[must_use]
    pub fn load(discovery: &Discovery) -> Self {
        let mut config = Self::default();
        let mut canonical_layers: BTreeSet<PathBuf> = BTreeSet::new();
        for (scope, path) in &discovery.files {
            if !path.is_file() {
                continue;
            }
            let parent = path
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .to_path_buf();
            if path.file_name().and_then(|name| name.to_str()) == Some(CANONICAL_FILE) {
                match parse_canonical_file(path, *scope) {
                    Ok((has_mcp, servers)) => {
                        if has_mcp {
                            canonical_layers.insert(parent);
                            config.scanned.push(path.clone());
                        }
                        for server in servers {
                            if let Some(kept) = config.servers.get(&server.name) {
                                config.shadowed.push(Shadow {
                                    name: server.name.clone(),
                                    kept: kept.source.path.clone(),
                                    shadowed: path.clone(),
                                });
                            } else {
                                config.servers.insert(server.name.clone(), server);
                            }
                        }
                    }
                    Err(error) => {
                        config.scanned.push(path.clone());
                        config.rejected.push(error);
                    }
                }
                continue;
            }
            if canonical_layers.contains(&parent) {
                config.warnings.push(format!(
                    "{}: legacy repl-mcp.toml ignored because config.toml [mcp.servers] is present in this layer",
                    path.display()
                ));
                continue;
            }
            config.scanned.push(path.clone());
            match parse_file(path, *scope) {
                Ok(servers) => {
                    for server in servers {
                        if let Some(kept) = config.servers.get(&server.name) {
                            config.shadowed.push(Shadow {
                                name: server.name.clone(),
                                kept: kept.source.path.clone(),
                                shadowed: path.clone(),
                            });
                        } else {
                            config.servers.insert(server.name.clone(), server);
                        }
                    }
                }
                Err(error) => config.rejected.push(error),
            }
        }
        config
    }

    /// Non-fatal precedence warnings, such as a legacy file shadowed by the
    /// canonical `[mcp.servers]` table in the same layer.
    #[must_use]
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    /// Every server, sorted by name.
    #[must_use]
    pub fn list(&self) -> Vec<&Server> {
        self.servers.values().collect()
    }

    /// One server by name.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&Server> {
        self.servers.get(name)
    }

    /// Shadowed declarations.
    #[must_use]
    pub fn shadowed(&self) -> &[Shadow] {
        &self.shadowed
    }

    /// Rejected files; one malformed file does not hide the other scope.
    #[must_use]
    pub fn rejected(&self) -> &[McpConfigError] {
        &self.rejected
    }

    /// Files that existed and were read.
    #[must_use]
    pub fn scanned(&self) -> &[PathBuf] {
        &self.scanned
    }

    /// Whether every file parsed.
    ///
    /// # Errors
    ///
    /// Returns the rejections when at least one was recorded.
    pub fn validate(&self) -> Result<(), &[McpConfigError]> {
        if self.rejected.is_empty() {
            Ok(())
        } else {
            Err(&self.rejected)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use automata_testkit::TempDir;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn write(path: &Path, text: &str) -> TestResult {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, text)?;
        Ok(())
    }

    const VALID: &str = r#"[servers.notes]
transport = "stdio"
command = "notes-mcp"
args = ["--vault", "notes"]
env = ["HOME"]
tools = ["search", "read_note"]

[servers.docs]
transport = "http"
url = "https://docs.example/mcp"
credential = "mcp.docs"
tools = ["search"]
"#;

    #[test]
    fn parses_stdio_and_http_servers() -> TestResult {
        let path = Path::new("/tmp/repl-mcp.toml");
        let servers = parse_text(VALID, path, Scope::Project)?;
        assert_eq!(servers.len(), 2);
        let notes = servers
            .iter()
            .find(|server| server.name() == "notes")
            .ok_or("notes missing")?;
        assert_eq!(notes.name(), "notes");
        assert_eq!(notes.transport(), Transport::Stdio);
        assert_eq!(notes.command(), Some("notes-mcp"));
        assert_eq!(notes.args(), ["--vault", "notes"]);
        assert_eq!(notes.env(), ["HOME"]);
        assert_eq!(notes.capability(), "subprocess");
        let docs = servers
            .iter()
            .find(|server| server.name() == "docs")
            .ok_or("docs missing")?;
        assert_eq!(docs.transport(), Transport::Http);
        assert_eq!(docs.credential(), Some("mcp.docs"));
        assert_eq!(docs.capability(), "network");
        Ok(())
    }

    #[test]
    fn rejects_env_values_tokens_and_bad_urls() -> TestResult {
        let path = Path::new("/tmp/repl-mcp.toml");
        let cases = [
            (
                "[servers.notes]\ntransport = \"stdio\"\ncommand = \"x\"\nenv = [\"TOKEN=secret\"]\n",
                "looks like a value",
            ),
            (
                "[servers.notes]\ntransport = \"stdio\"\ncommand = \"x\"\nenv = [\"*\"]\n",
                "never `*`",
            ),
            (
                "[servers.notes]\ntransport = \"http\"\nurl = \"https://u:p@example/mcp\"\n",
                "userinfo",
            ),
            (
                "[servers.notes]\ntransport = \"http\"\nurl = \"https://example/mcp?token=abc\"\n",
                "looks like a credential",
            ),
            (
                "[servers.notes]\ntransport = \"http\"\nurl = \"http://example/mcp\"\ncredential = \"mcp.notes\"\n",
                "requires https",
            ),
            (
                "[servers.notes]\ntransport = \"http\"\nurl = \"https://example/mcp\"\ncredential = \"sk-live-secret\"\n",
                "broker key",
            ),
            (
                "[servers.notes]\ntransport = \"stdio\"\ncommand = \"x\"\nurl = \"https://example/mcp\"\n",
                "no `url`",
            ),
            (
                "[servers.notes]\ntransport = \"stdio\"\ncommand = \"x\"\ntools = [\"a\", \"a\"]\n",
                "more than once",
            ),
            (
                "[servers.Bad]\ntransport = \"stdio\"\ncommand = \"x\"\n",
                "lowercase",
            ),
            (
                "[servers.notes]\ntransport = \"stdio\"\ncommand = \"x\"\nextra = true\n",
                "unknown field",
            ),
        ];
        for (index, (text, needle)) in cases.iter().enumerate() {
            let Some(error) = parse_text(text, path, Scope::Project).err() else {
                return Err(format!("case {index} was accepted").into());
            };
            assert!(error.to_string().contains(needle), "case {index}: {error}");
        }
        Ok(())
    }

    #[test]
    fn project_overrides_user_and_errors_stay_isolated() -> TestResult {
        let dir = TempDir::new("repl-mcp-discovery")?;
        let root = dir.path().join("repo");
        let home = dir.path().join("home");
        let xdg = home.join(".config");
        write(&root.join(".automata/repl-mcp.toml"), VALID)?;
        write(
            &home.join(".automata/repl-mcp.toml"),
            r#"[servers.notes]
transport = "stdio"
command = "user-notes"
"#,
        )?;
        let config = Config::load(&Discovery::for_workspace_in(&root, Some(&home), Some(&xdg)));
        let notes = config.get("notes").ok_or("notes missing")?;
        assert_eq!(notes.source().scope(), Scope::Project);
        assert_eq!(notes.command(), Some("notes-mcp"));
        assert_eq!(config.shadowed().len(), 1);
        assert!(config.get("docs").is_some());
        assert!(config.validate().is_ok());

        let bad_root = dir.path().join("bad-repo");
        write(
            &bad_root.join(".automata/repl-mcp.toml"),
            "[servers.notes]\ntransport = \"nope\"\n",
        )?;
        let bad = Config::load(&Discovery::for_workspace_in(
            &bad_root,
            Some(&home),
            Some(&xdg),
        ));
        assert_eq!(bad.rejected().len(), 1);
        assert!(bad.get("notes").is_some(), "user declaration still loads");
        assert!(bad.validate().is_err());
        Ok(())
    }

    #[test]
    fn canonical_config_mcp_servers_win_and_legacy_is_ignored() -> TestResult {
        let dir = TempDir::new("repl-mcp-canonical")?;
        let root = dir.path().join("repo");
        let home = dir.path().join("home");
        let xdg = home.join(".config");
        write(
            &root.join(".automata/config.toml"),
            "schema_version = 1\n\n[mcp.servers.notes]\ntransport = \"stdio\"\ncommand = \"canonical-notes\"\n",
        )?;
        write(
            &root.join(".automata/repl-mcp.toml"),
            "[servers.docs]\ntransport = \"http\"\nurl = \"https://docs.example/mcp\"\n",
        )?;
        let config = Config::load(&Discovery::for_workspace_in(&root, Some(&home), Some(&xdg)));
        let notes = config.get("notes").ok_or("canonical server missing")?;
        assert_eq!(notes.command(), Some("canonical-notes"));
        assert!(config.get("docs").is_none(), "legacy file must not merge");
        assert_eq!(config.warnings().len(), 1, "{:?}", config.warnings());
        assert!(config.validate().is_ok());

        // A config.toml without [mcp] leaves the legacy file in effect.
        write(&root.join(".automata/config.toml"), "schema_version = 1\n")?;
        let fallback = Config::load(&Discovery::for_workspace_in(&root, Some(&home), Some(&xdg)));
        assert!(fallback.get("docs").is_some());
        assert_eq!(fallback.warnings().len(), 0);
        Ok(())
    }

    #[test]
    fn ancestor_files_shadow_farther_and_global_servers() -> TestResult {
        let dir = TempDir::new("repl-mcp-ancestors")?;
        let outer = dir.path().join("outer");
        let inner = outer.join("inner");
        let root = inner.join("repo");
        let home = dir.path().join("home");
        let xdg = home.join(".config");
        write(
            &root.join(".automata/repl-mcp.toml"),
            "[servers.notes]\ntransport = \"stdio\"\ncommand = \"project\"\n",
        )?;
        write(
            &inner.join(".automata/repl-mcp.toml"),
            "[servers.notes]\ntransport = \"stdio\"\ncommand = \"inner\"\n",
        )?;
        write(
            &outer.join(".automata/repl-mcp.toml"),
            "[servers.notes]\ntransport = \"stdio\"\ncommand = \"outer\"\n",
        )?;
        write(
            &home.join(".automata/repl-mcp.toml"),
            "[servers.notes]\ntransport = \"stdio\"\ncommand = \"global\"\n",
        )?;
        let config = Config::load(&Discovery::for_workspace_in(&root, Some(&home), Some(&xdg)));
        let notes = config.get("notes").ok_or("notes missing")?;
        assert_eq!(notes.command(), Some("project"));
        assert_eq!(config.shadowed().len(), 3);
        let discovery = Discovery::for_workspace_in(&root, Some(&home), Some(&xdg));
        let files = discovery.files();
        assert_eq!(files[0].0, Scope::Project);
        assert_eq!(files[1].0, Scope::Ancestor);
        assert!(files.iter().any(|(scope, _)| *scope == Scope::User));
        Ok(())
    }
}
