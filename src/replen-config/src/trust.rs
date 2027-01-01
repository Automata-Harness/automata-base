//! The trust record, the cryptographic pin, and the checkout gate.
//!
//! A workspace is a checkout, and a checkout is code somebody cloned. Its
//! settings are data and are read; its **executable contributions** - workflows,
//! skills that ship Python tools, prompts, and language-server entries - decide
//! what the harness runs, and are refused until a person accepts them by name.
//!
//! # Where the record lives
//!
//! `~/.config/replen/trust.toml`, in the global layer, keyed by the **canonical**
//! workspace path so every worktree and branch of one repository shares one
//! decision:
//!
//! ```toml
//! [workspace."/home/me/projects/thing"]
//! accepted_at = "2026-11-24T10:14:03Z"
//!
//! [workspace."/home/me/projects/thing".accepted."workflow:board@<marker>/workflows/board.toml"]
//! path = "<marker>/workflows/board.toml"
//! hash = "6f2c...c1"
//!
//! [workspace."/home/me/projects/thing".declined."prompt:reviewer@<marker>/prompts/reviewer.md"]
//! path = "<marker>/prompts/reviewer.md"
//! hash = "0b91...aa"
//! ```
//!
//! The repository cannot write it. That is structural rather than a check the
//! writer remembers: [`TrustStore::accept`] and [`TrustStore::decline`] refuse a
//! trust path inside the workspace, and [`TrustGate::new`] never reads one. A
//! workspace file called `trust.toml` is a workspace file, not a decision.
//!
//! # Concurrency: the last writer wins
//!
//! `TrustStore::save` writes a temporary file and renames it over the old
//! record, which makes one write atomic but does not serialize two writers. A
//! CLI `replen trust accept` and a daemon answering the request can both read the
//! file, decide, and write; the second rename loses the first decision. There
//! is deliberately no lock: a lock file is process coordination, and this crate
//! has no dependency that would make it correct across a crash. The record is
//! written only when a person answers, the lost decision re-asks on the next
//! launch, and a wrong acceptance can be withdrawn - so last-writer-wins is the
//! documented behaviour rather than a silent race.
//!
//! # The pin is bytes, and the hash is not the change signal
//!
//! [`pin`] is blake3 over the document's whole bytes, rendered as 64 hex
//! characters. It is deliberately not [`crate::replen_config::content_hash`]: that FNV value
//! answers "did the file move" for the layer writer, and a value a checkout can
//! collide in arithmetic is not a trust boundary. Editing any byte - a command,
//! a tool entry, a trailing newline - changes the pin, so the artifact re-asks.
//! Removing the file removes the artifact from [`inventory`], and an absent
//! artifact is not a question: nothing new can run.
//!
//! # What the gate answers, and what it does not
//!
//! [`TrustGate::check`] returns [`Verdict::Accepted`] only when the entry's pin
//! equals the bytes on disk. A changed file is [`Verdict::Pending`], a declined
//! one is [`Verdict::Declined`], and the default with no record is
//! [`Verdict::Pending`]. Nothing is inferred from a run: the gate reads no event
//! log, no clock and no environment. The caller supplies the directory the
//! store lives in, so a test passes a temporary file and a daemon passes the
//! answer of [`default_trust_path`].
//!
//! This module is the record and the document inventory. It does not parse a
//! workflow graph (that is `crate::replen_plan::workflow`'s), does not load a skill
//! catalog (`replen_skills`'s) and does not read a prompt; it counts what a
//! document carries so the request can state the risk on the same line as the
//! artifact.

use std::collections::BTreeMap;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::replen_core::WORKSPACE_MARKER;

use crate::replen_config::resolve::global_config_dir;

/// The trust file's name inside the global configuration directory.
pub const TRUST_FILE: &str = "trust.toml";

/// How long a trust request stays answerable, in milliseconds.
///
/// This is the permission ask's class. A permission ask has no configured
/// number yet; it resolves to `deny` on timeout rather than to an implicit yes,
/// and a trust question has the same shape: silence leaves the artifact
/// restricted. The window is long enough for a person to read a delta and short
/// enough that a client which died does not hold a question forever.
pub const TRUST_WINDOW_MS: u64 = 120_000;

// These five are functions rather than constants because a `const` cannot
// concatenate [`WORKSPACE_MARKER`] with the rest of the path; each is the one
// spelling of its directory, relative to the workspace root, and the callers
// join it to a root. A second literal here would be a second answer to what the
// workspace is called.

/// The directory a workspace keeps its prompt documents in.
#[must_use]
pub fn prompt_directory() -> PathBuf {
    Path::new(WORKSPACE_MARKER).join("prompts")
}

/// The directory a workspace keeps its skills in, mirrored from `replen-skills`.
fn skill_directory() -> PathBuf {
    Path::new(WORKSPACE_MARKER).join("skills")
}

/// The directory a workspace keeps its projects in.
fn projects_directory() -> PathBuf {
    Path::new(WORKSPACE_MARKER).join("projects")
}

/// The directory a workspace keeps its workflow documents in.
fn workflow_directory() -> PathBuf {
    Path::new(WORKSPACE_MARKER).join("workflows")
}

/// The workspace's language-server registry, relative to the root.
fn lsp_file() -> PathBuf {
    Path::new(WORKSPACE_MARKER).join("lsp.toml")
}

/// The five kinds of artifact a checkout may not run unaccepted.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArtifactKind {
    /// A workflow document.
    Workflow,
    /// A skill whose `SKILL.toml` declares a `tools` section.
    Skill,
    /// A prompt document.
    Prompt,
    /// A language-server entry in `<marker>/lsp.toml`; its command is run.
    Lsp,
    /// A REPL-Tool package (`<marker>/repl-tools/<name>/tool.toml`); its Python runs.
    ReplTool,
    /// A source-built or absolute-entry Go plugin (`<marker>/plugins/<name>/plugin.toml`).
    Plugin,
    /// A checkout provider endpoint override; accepting it lets the harness
    /// send credentials to the declared endpoint.
    Provider,
    /// A checkout routing override (approved providers, roles or models);
    /// accepting it lets the harness route a credential-bearing call.
    Route,
}

impl ArtifactKind {
    /// The word the record and the request use.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Workflow => "workflow",
            Self::Skill => "skill",
            Self::Prompt => "prompt",
            Self::Lsp => "lsp",
            Self::ReplTool => "repl-tool",
            Self::Plugin => "plugin",
            Self::Provider => "provider",
            Self::Route => "route",
        }
    }

    /// Parse the word, refusing anything else.
    ///
    /// # Errors
    ///
    /// [`TrustError::UnknownKind`] when `text` is not one of `workflow`,
    /// `skill`, `prompt` or `lsp`.
    pub fn parse(text: &str) -> Result<Self, TrustError> {
        match text {
            "workflow" => Ok(Self::Workflow),
            "skill" => Ok(Self::Skill),
            "prompt" => Ok(Self::Prompt),
            "lsp" => Ok(Self::Lsp),
            "repl-tool" => Ok(Self::ReplTool),
            "plugin" => Ok(Self::Plugin),
            "provider" => Ok(Self::Provider),
            "route" => Ok(Self::Route),
            other => Err(TrustError::UnknownKind {
                text: other.to_owned(),
            }),
        }
    }
}

impl fmt::Display for ArtifactKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One artifact's identity: `workflow:board@<marker>/workflows/board.toml`.
///
/// The path after `@` is the workspace-relative document. It is what makes two
/// files with one name two entries; a record key is always this canonical
/// spelling.
///
/// The name alone is not unique. A workspace `<marker>/workflows/board.toml` and a
/// project `<marker>/projects/demo/workflows/board.toml` both declare a workflow
/// called `board`, and a record keyed by `workflow:board` would collapse them:
/// the second file could never be accepted, and two clients could not tick the
/// two rows independently. The canonical id therefore carries the document's
/// **workspace-relative path**, which is unique, stable for the file, and safe
/// to paste into `replen trust accept <id>`.
///
/// The short form (`workflow:board`) still parses, because a person types it;
/// the CLI resolves it only when exactly one artifact carries that kind and
/// name and otherwise refuses with the canonical ids. The record itself is
/// always keyed by the canonical spelling.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct ArtifactId {
    kind: ArtifactKind,
    name: String,
    path: Option<String>,
}

impl ArtifactId {
    /// Build a short identity from a kind and a name.
    ///
    /// # Errors
    ///
    /// [`TrustError::Invalid`] when the name is empty or carries `:`, `@`, `/`
    /// or whitespace, which the record key cannot spell unambiguously.
    pub fn new(kind: ArtifactKind, name: impl Into<String>) -> Result<Self, TrustError> {
        let name = name.into();
        if name.is_empty() {
            return Err(TrustError::Invalid {
                message: "an artifact name is empty".to_owned(),
            });
        }
        if name.contains(':')
            || name.contains('@')
            || name.contains('/')
            || name.chars().any(char::is_whitespace)
        {
            return Err(TrustError::Invalid {
                message: format!(
                    "`{name}` is not an artifact name; it uses `:`, `@`, `/` or whitespace"
                ),
            });
        }
        Ok(Self {
            kind,
            name,
            path: None,
        })
    }

    /// The same identity with the document's workspace-relative path.
    ///
    /// # Errors
    ///
    /// [`TrustError::Invalid`] when the path is empty, absolute, carries a
    /// backslash or whitespace, or has an empty, `.` or `..` component.
    pub fn with_path(self, path: impl Into<String>) -> Result<Self, TrustError> {
        let path = path.into();
        check_relative_path(&path)?;
        Ok(Self {
            path: Some(path),
            ..self
        })
    }

    /// Parse `workflow:board@<marker>/workflows/board.toml`, or the short
    /// `workflow:board`.
    ///
    /// # Errors
    ///
    /// [`TrustError::UnknownArtifact`] when the text has no `:`,
    /// [`TrustError::UnknownKind`] when the prefix is not a known kind, and
    /// [`TrustError::Invalid`] when the name or path is not a valid identity.
    pub fn parse(text: &str) -> Result<Self, TrustError> {
        let Some((kind, rest)) = text.split_once(':') else {
            return Err(TrustError::UnknownArtifact {
                text: text.to_owned(),
            });
        };
        let kind = ArtifactKind::parse(kind)?;
        let (name, path) = match rest.split_once('@') {
            Some((name, path)) => (name, Some(path)),
            None => (rest, None),
        };
        let id = Self::new(kind, name)?;
        match path {
            Some(path) => id.with_path(path),
            None => Ok(id),
        }
    }

    /// The kind.
    #[must_use]
    pub const fn kind(&self) -> ArtifactKind {
        self.kind
    }

    /// The name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The workspace-relative path, on a canonical id.
    #[must_use]
    pub fn path(&self) -> Option<&str> {
        self.path.as_deref()
    }

    /// The record key, always the canonical spelling when a path is known.
    #[must_use]
    pub fn key(&self) -> String {
        self.to_string()
    }

    /// `workflow:board`, without the path.
    #[must_use]
    pub fn short_key(&self) -> String {
        format!("{}:{}", self.kind.as_str(), self.name)
    }
}

impl fmt::Display for ArtifactId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.path {
            Some(path) => write!(f, "{}:{}@{path}", self.kind.as_str(), self.name),
            None => write!(f, "{}:{}", self.kind.as_str(), self.name),
        }
    }
}

/// A workspace-relative path an artifact id may carry.
fn check_relative_path(path: &str) -> Result<(), TrustError> {
    if path.is_empty() {
        return Err(TrustError::Invalid {
            message: "an artifact path is empty".to_owned(),
        });
    }
    if path.starts_with('/') || path.contains('\\') || path.chars().any(char::is_whitespace) {
        return Err(TrustError::Invalid {
            message: format!("`{path}` is not a relative artifact path"),
        });
    }
    for component in path.split('/') {
        if component.is_empty() || component == "." || component == ".." {
            return Err(TrustError::Invalid {
                message: format!("`{path}` is not a relative artifact path"),
            });
        }
    }
    Ok(())
}

/// One checkout document the gate can refuse.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Artifact {
    id: ArtifactId,
    path: String,
    hash: String,
    risk: String,
}

impl Artifact {
    /// A workflow document, with the actions it carries counted.
    ///
    /// # Errors
    ///
    /// [`TrustError::Invalid`] when the name or path is not a valid artifact
    /// identity.
    pub fn workflow(
        name: impl Into<String>,
        path: impl Into<String>,
        bytes: &[u8],
    ) -> Result<Self, TrustError> {
        let path = path.into();
        let id = ArtifactId::new(ArtifactKind::Workflow, name)?.with_path(&path)?;
        Ok(Self {
            id,
            path,
            hash: pin(bytes),
            risk: workflow_risk(bytes),
        })
    }

    /// A skill document, when it declares a `tools` section.
    ///
    /// A skill with no tools is instructions and data; it does not reach the
    /// runtime, so it is not an artifact the gate asks about. `Ok(None)` says
    /// so without pretending the file is absent.
    ///
    /// # Errors
    ///
    /// [`TrustError::Invalid`] when the name or path is not a valid artifact
    /// identity. A skill that declares no tools is `Ok(None)`, not an error.
    pub fn skill(
        name: impl Into<String>,
        path: impl Into<String>,
        bytes: &[u8],
    ) -> Result<Option<Self>, TrustError> {
        let path = path.into();
        let id = ArtifactId::new(ArtifactKind::Skill, name)?.with_path(&path)?;
        let Some(tools) = skill_tool_count(bytes) else {
            return Ok(None);
        };
        Ok(Some(Self {
            id,
            path,
            hash: pin(bytes),
            risk: format!(
                "declares {tools} Python {}; S5.6 owns the overlay that would load it, so it \
                 stays refused",
                plural(tools, "tool", "tools")
            ),
        }))
    }

    /// A prompt document.
    ///
    /// # Errors
    ///
    /// [`TrustError::Invalid`] when the name or path is not a valid artifact
    /// identity.
    pub fn prompt(
        name: impl Into<String>,
        path: impl Into<String>,
        bytes: &[u8],
    ) -> Result<Self, TrustError> {
        let path = path.into();
        let id = ArtifactId::new(ArtifactKind::Prompt, name)?.with_path(&path)?;
        Ok(Self {
            id,
            path,
            hash: pin(bytes),
            risk: "directs tool use".to_owned(),
        })
    }

    /// A REPL-Tool package document.
    ///
    /// # Errors
    ///
    /// [`TrustError::Invalid`] when the name or path is not a valid artifact
    /// identity.
    pub fn repl_tool(
        name: impl Into<String>,
        path: impl Into<String>,
        bytes: &[u8],
    ) -> Result<Self, TrustError> {
        let path = path.into();
        let id = ArtifactId::new(ArtifactKind::ReplTool, name)?.with_path(&path)?;
        Ok(Self {
            id,
            path,
            hash: pin(bytes),
            risk: "runs a Python REPL-Tool".to_owned(),
        })
    }

    /// A Go plugin manifest whose source would be compiled or whose entry is
    /// absolute; accepting it lets the daemon run checkout-controlled code.
    ///
    /// # Errors
    ///
    /// [`TrustError::Invalid`] when the name or path is not a valid artifact
    /// identity.
    pub fn plugin(
        name: impl Into<String>,
        path: impl Into<String>,
        bytes: &[u8],
    ) -> Result<Self, TrustError> {
        let path = path.into();
        let id = ArtifactId::new(ArtifactKind::Plugin, name)?.with_path(&path)?;
        Ok(Self {
            id,
            path,
            hash: pin(bytes),
            risk: "builds or runs Go plugin code from the checkout".to_owned(),
        })
    }

    /// A checkout provider entry, naming the endpoint it would contact.
    ///
    /// The pin covers the canonical provider table, not the whole config file:
    /// editing an unrelated setting does not re-ask, while changing the
    /// endpoint, model or kind does.
    ///
    /// # Errors
    ///
    /// [`TrustError::Invalid`] when the name or path is not a valid artifact
    /// identity or the payload is not parseable TOML/JSON.
    pub fn provider(
        name: impl Into<String>,
        path: impl Into<String>,
        bytes: &[u8],
    ) -> Result<Self, TrustError> {
        let name = name.into();
        let path = path.into();
        let id = ArtifactId::new(ArtifactKind::Provider, name)?.with_path(&path)?;
        let risk = provider_risk(bytes);
        Ok(Self {
            id,
            path,
            hash: pin(bytes),
            risk,
        })
    }

    /// A checkout routing table override (approved providers, roles, models).
    ///
    /// # Errors
    ///
    /// [`TrustError::Invalid`] when the name or path is not a valid artifact
    /// identity.
    pub fn route(
        name: impl Into<String>,
        path: impl Into<String>,
        bytes: &[u8],
    ) -> Result<Self, TrustError> {
        let path = path.into();
        let id = ArtifactId::new(ArtifactKind::Route, name)?.with_path(&path)?;
        Ok(Self {
            id,
            path,
            hash: pin(bytes),
            risk: "changes approved providers, roles or model routes from the checkout".to_owned(),
        })
    }

    /// One language-server entry, naming the command it would run.
    ///
    /// The pin is the whole `<marker>/lsp.toml` file, not the one entry: a server
    /// entry and the arguments beside it are one document a person reads, and
    /// an edit anywhere in it re-asks every entry rather than silently keeping
    /// an acceptance for bytes that changed. The risk line carries the command
    /// because that is the part a checkbox cannot show by name alone.
    ///
    /// # Errors
    ///
    /// [`TrustError::Invalid`] when the name or path is not a valid artifact
    /// identity, the registry is not UTF-8, the registry does not parse, it
    /// declares no server with this name, or that server declares no command.
    pub fn lsp(
        name: impl Into<String>,
        path: impl Into<String>,
        bytes: &[u8],
    ) -> Result<Self, TrustError> {
        let name = name.into();
        let path = path.into();
        let id = ArtifactId::new(ArtifactKind::Lsp, name.clone())?.with_path(&path)?;
        let text = std::str::from_utf8(bytes).map_err(|error| TrustError::Invalid {
            message: format!("the language-server registry is not UTF-8: {error}"),
        })?;
        let table: toml::Table = text.parse().map_err(|error| TrustError::Invalid {
            message: format!("the language-server registry does not parse: {error}"),
        })?;
        let server = table
            .get("server")
            .and_then(toml::Value::as_array)
            .and_then(|servers| {
                servers.iter().find(|server| {
                    server.get("name").and_then(toml::Value::as_str) == Some(name.as_str())
                })
            })
            .ok_or_else(|| TrustError::Invalid {
                message: format!(
                    "`{}` declares no `[[server]]` named `{name}`",
                    lsp_file().display()
                ),
            })?;
        let command = server
            .get("command")
            .and_then(toml::Value::as_str)
            .ok_or_else(|| TrustError::Invalid {
                message: format!("the server `{name}` declares no command"),
            })?;
        let mut line = command.to_owned();
        if let Some(args) = server.get("args").and_then(toml::Value::as_array) {
            for argument in args {
                if let Some(argument) = argument.as_str() {
                    line.push(' ');
                    line.push_str(argument);
                }
            }
        }
        Ok(Self {
            id,
            path,
            hash: pin(bytes),
            risk: format!("runs `{}`", line.replace(['\n', '\r'], " ")),
        })
    }

    /// The identity.
    #[must_use]
    pub const fn id(&self) -> &ArtifactId {
        &self.id
    }

    /// The path, relative to the workspace, with forward slashes.
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    /// The blake3 pin, hex.
    #[must_use]
    pub fn hash(&self) -> &str {
        &self.hash
    }

    /// The risk, on one line, for the request.
    #[must_use]
    pub fn risk(&self) -> &str {
        &self.risk
    }

    /// The command a person runs to accept this artifact.
    ///
    /// A checkout skill with a `tools` section is refused by `replen-skills`'
    /// overlay, and S5.6 owns the branch that would read this record. Accepting
    /// it here cannot unlock it, so there is no command to print.
    #[must_use]
    pub fn accept_command(&self) -> Option<String> {
        if self.id.kind() == ArtifactKind::Skill {
            return None;
        }
        Some(format!("replen trust accept {}", self.id))
    }

    /// Whether an acceptance can unlock this artifact.
    #[must_use]
    pub fn is_answerable(&self) -> bool {
        self.id.kind() != ArtifactKind::Skill
    }
}

/// The blake3 digest of a document's whole bytes, hex.
///
/// Not [`crate::replen_config::content_hash`]: that is the layer writer's change signal, and a
/// trust pin is a cryptographic digest of the bytes a run would read.
#[must_use]
pub fn pin(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

/// The one-line risk for a provider entry: where it would send a credential.
fn provider_risk(bytes: &[u8]) -> String {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return "declares a provider endpoint (not UTF-8)".to_owned();
    };
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(text) {
        let base_url = provider_url_in_json(&value);
        return base_url.map_or_else(
            || "declares a provider endpoint and model route".to_owned(),
            |url| format!("sends requests and credentials to {url}"),
        );
    }
    let Ok(table) = text.parse::<toml::Table>() else {
        return "declares a provider endpoint".to_owned();
    };
    let base_url = table
        .get("base_url")
        .and_then(toml::Value::as_str)
        .or_else(|| {
            table
                .get("settings")
                .and_then(toml::Value::as_table)
                .and_then(|settings| settings.get("baseURL"))
                .and_then(toml::Value::as_str)
        })
        .or_else(|| {
            table
                .get("options")
                .and_then(toml::Value::as_table)
                .and_then(|options| options.get("baseURL"))
                .and_then(toml::Value::as_str)
        })
        .or_else(|| {
            table
                .get("api")
                .and_then(toml::Value::as_str)
                .filter(|api| api.starts_with("http://") || api.starts_with("https://"))
        });
    base_url.map_or_else(
        || "declares a provider endpoint and model route".to_owned(),
        |url| {
            format!(
                "sends requests and credentials to {}",
                redact_provider_url(url)
            )
        },
    )
}

fn provider_url_in_json(value: &serde_json::Value) -> Option<&str> {
    value
        .get("base_url")
        .or_else(|| value.get("baseUrl"))
        .or_else(|| value.get("baseURL"))
        .or_else(|| value.get("api"))
        .and_then(serde_json::Value::as_str)
        .filter(|url| url.starts_with("http://") || url.starts_with("https://"))
        .or_else(|| {
            value
                .get("settings")
                .and_then(|settings| settings.get("baseURL"))
                .and_then(serde_json::Value::as_str)
        })
        .or_else(|| {
            value
                .get("options")
                .and_then(|options| options.get("baseURL"))
                .and_then(serde_json::Value::as_str)
        })
}

fn redact_provider_url(url: &str) -> String {
    if let Some((scheme, rest)) = url.split_once("://")
        && let Some((_, host)) = rest.rsplit_once('@')
    {
        return format!("{scheme}://{host}");
    }
    url.to_owned()
}

/// Count the actions a workflow document carries, as the risk line states them.
///
/// This is a count over the document, not a parse: the graph's schema belongs to
/// `crate::replen_plan::workflow`, and a document that does not parse is still a document
/// a person may be asked about. The count sees `on_enter` and `on_transition`
/// arrays and the kind fields on a node table.
fn workflow_risk(bytes: &[u8]) -> String {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return "is not UTF-8".to_owned();
    };
    let table: toml::Table = match text.parse() {
        Ok(table) => table,
        Err(_) => return "does not parse as TOML".to_owned(),
    };
    let value = toml::Value::Table(table);
    let mut commands = 0usize;
    let mut agents = 0usize;
    let mut gates = 0usize;
    let mut humans = 0usize;
    count_workflow_table(&value, &mut commands, &mut agents, &mut gates, &mut humans);
    let mut parts = Vec::new();
    if commands > 0 {
        parts.push(format!(
            "{commands} {}",
            plural(commands, "command", "commands")
        ));
    }
    if agents > 0 {
        parts.push(format!(
            "{agents} {}",
            plural(agents, "agent call", "agent calls")
        ));
    }
    if gates > 0 {
        parts.push(format!("{gates} {}", plural(gates, "gate", "gates")));
    }
    if humans > 0 {
        parts.push(format!(
            "{humans} {}",
            plural(humans, "human question", "human questions")
        ));
    }
    if parts.is_empty() {
        return "records only".to_owned();
    }
    format!("carries {}", join_parts(&parts))
}

/// Walk one workflow table and count the work it declares.
fn count_workflow_table(
    value: &toml::Value,
    commands: &mut usize,
    agents: &mut usize,
    gates: &mut usize,
    humans: &mut usize,
) {
    let Some(table) = value.as_table() else {
        return;
    };
    // A node's kind fields: `kind = "script"` with `command = "..."`.
    let kind = table.get("kind").and_then(toml::Value::as_str);
    match kind {
        Some("script") if table.contains_key("command") => *commands += 1,
        Some("agent") if table.contains_key("role") => *agents += 1,
        Some("gate") if table.contains_key("gate") => *gates += 1,
        Some("human") if table.contains_key("prompt") => *humans += 1,
        _ => {}
    }
    for (key, child) in table {
        if key == "on_enter" || key == "on_transition" {
            if let Some(actions) = child.as_array() {
                for action in actions {
                    let Some(action) = action.as_table() else {
                        continue;
                    };
                    if action.contains_key("command") {
                        *commands += 1;
                    }
                    if action.contains_key("agent") {
                        *agents += 1;
                    }
                    if action.contains_key("gate") {
                        *gates += 1;
                    }
                    if action.contains_key("human") {
                        *humans += 1;
                    }
                }
            }
            continue;
        }
        count_workflow_table(child, commands, agents, gates, humans);
    }
}

/// How many tools a skill document declares, or `None` when it declares none.
fn skill_tool_count(bytes: &[u8]) -> Option<usize> {
    let text = std::str::from_utf8(bytes).ok()?;
    let table: toml::Table = text.parse().ok()?;
    let tools = table.get("tools")?.as_table()?;
    Some(tools.len())
}

const fn plural<'a>(count: usize, one: &'a str, many: &'a str) -> &'a str {
    if count == 1 { one } else { many }
}

/// Join the parts with `, `: one part is `a`, two are `a, b`, three are
/// `a, b, c`.
///
/// There is no `and` before the last part: the risk line is a compact list on
/// one line, not prose.
fn join_parts(parts: &[String]) -> String {
    match parts {
        [] => String::new(),
        [one] => one.clone(),
        [first, rest @ ..] => {
            let tail = rest.join(", ");
            format!("{first}, {tail}")
        }
    }
}

/// One accepted or declined artifact's record.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    /// The path, relative to the workspace.
    pub path: String,
    /// The blake3 pin of the bytes that were decided on.
    pub hash: String,
}

/// What the record says about one artifact.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Verdict {
    /// The recorded pin equals the bytes on disk.
    Accepted,
    /// A person said no to these bytes.
    Declined,
    /// No entry, or the bytes changed since the entry: ask again.
    Pending,
}

impl Verdict {
    /// The word the request's view uses.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Accepted => "accepted",
            Self::Declined => "declined",
            Self::Pending => "pending",
        }
    }
}

/// Why a trust operation was refused.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum TrustError {
    /// No global configuration directory is known.
    NoGlobal,
    /// The trust file could not be read.
    Read {
        /// The file.
        path: PathBuf,
        /// What the filesystem said.
        message: String,
    },
    /// The trust file is not the shape this module writes.
    Malformed {
        /// The file.
        path: PathBuf,
        /// The parser's message.
        message: String,
    },
    /// The trust file could not be written.
    Write {
        /// The file.
        path: PathBuf,
        /// What the filesystem said.
        message: String,
    },
    /// The workspace path could not be canonicalized.
    Workspace {
        /// The path that was offered.
        path: PathBuf,
        /// What the filesystem said.
        message: String,
    },
    /// The trust file would live inside the workspace it protects.
    InsideWorkspace {
        /// The trust file.
        path: PathBuf,
        /// The workspace.
        workspace: PathBuf,
    },
    /// The text is not an artifact identity.
    UnknownArtifact {
        /// The text that was offered.
        text: String,
    },
    /// The kind is not one of the three.
    UnknownKind {
        /// The text that was offered.
        text: String,
    },
    /// A document is not the shape an artifact needs.
    Invalid {
        /// What was wrong.
        message: String,
    },
}

impl TrustError {
    /// The stable code a report and a test agree on.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::NoGlobal => "trust-no-global-directory",
            Self::Read { .. } => "trust-read",
            Self::Malformed { .. } => "trust-malformed",
            Self::Write { .. } => "trust-write",
            Self::Workspace { .. } => "trust-workspace",
            Self::InsideWorkspace { .. } => "trust-inside-workspace",
            Self::UnknownArtifact { .. } => "trust-unknown-artifact",
            Self::UnknownKind { .. } => "trust-unknown-kind",
            Self::Invalid { .. } => "trust-invalid",
        }
    }
}

impl fmt::Display for TrustError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoGlobal => f.write_str(
                "no global configuration directory is known: set HOME or REPLEN_HOME, or \
                 accept the artifact from a shell that has one",
            ),
            Self::Read { path, message } => {
                write!(
                    f,
                    "cannot read the trust record {}: {message}",
                    path.display()
                )
            }
            Self::Malformed { path, message } => {
                write!(
                    f,
                    "the trust record {} is not valid: {message}",
                    path.display()
                )
            }
            Self::Write { path, message } => {
                write!(
                    f,
                    "cannot write the trust record {}: {message}",
                    path.display()
                )
            }
            Self::Workspace { path, message } => write!(
                f,
                "cannot resolve the workspace {}: {message}",
                path.display()
            ),
            Self::InsideWorkspace { path, workspace } => write!(
                f,
                "the trust record {} is inside the workspace {}; a checkout never owns the \
                 decision about itself",
                path.display(),
                workspace.display()
            ),
            Self::UnknownArtifact { text } => write!(
                f,
                "`{text}` is not an artifact; expected `workflow:<name>`, `skill:<name>`, \
                 `prompt:<name>` or `lsp:<name>`"
            ),
            Self::UnknownKind { text } => write!(
                f,
                "`{text}` is not an artifact kind; expected workflow, skill, prompt or lsp"
            ),
            Self::Invalid { message } => f.write_str(message),
        }
    }
}

impl std::error::Error for TrustError {}

/// The trust record: one decision file for every workspace the operator uses.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct TrustStore {
    path: Option<PathBuf>,
    file: TrustFile,
    /// A trust path that resolved inside its workspace is not read. The gate
    /// records that it was ignored so `list` can say why nothing is accepted.
    ignored: Option<PathBuf>,
}

impl TrustStore {
    /// A store with no record and no path: nothing is accepted.
    #[must_use]
    pub fn empty() -> Self {
        Self::default()
    }

    /// A store at `path`, created when the file is absent.
    ///
    /// A missing file is the default state: nothing accepted. A file that
    /// exists and does not parse is a refusal, because a record nobody can read
    /// would silently re-ask every artifact and hide the corruption.
    ///
    /// # Errors
    ///
    /// [`TrustError::Read`] when the file exists and cannot be read, and
    /// [`TrustError::Malformed`] when it is not UTF-8 or not the trust record's
    /// TOML shape. A missing file is `Ok` with an empty record.
    pub fn load(path: impl Into<PathBuf>) -> Result<Self, TrustError> {
        let path = path.into();
        let file = match std::fs::read(&path) {
            Ok(bytes) => {
                let text = std::str::from_utf8(&bytes).map_err(|error| TrustError::Malformed {
                    path: path.clone(),
                    message: error.to_string(),
                })?;
                toml::from_str(text).map_err(|error| TrustError::Malformed {
                    path: path.clone(),
                    message: error.to_string(),
                })?
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => TrustFile::default(),
            Err(error) => {
                return Err(TrustError::Read {
                    path,
                    message: error.to_string(),
                });
            }
        };
        Ok(Self {
            path: Some(path),
            file,
            ignored: None,
        })
    }

    /// The path the store writes to, when it has one.
    #[must_use]
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// The path a trust store inside `workspace` was not read from.
    #[must_use]
    pub fn ignored(&self) -> Option<&Path> {
        self.ignored.as_deref()
    }

    /// The record for one workspace, when there is one.
    #[must_use]
    pub fn workspace(&self, canonical: &str) -> Option<&WorkspaceRecord> {
        self.file.workspace.get(canonical)
    }

    /// Every workspace path the record names, sorted.
    #[must_use]
    pub fn workspaces(&self) -> Vec<&str> {
        self.file.workspace.keys().map(String::as_str).collect()
    }

    /// What the record says about one artifact and its current bytes.
    #[must_use]
    pub fn verdict(&self, canonical: &str, artifact: &Artifact) -> Verdict {
        let Some(record) = self.file.workspace.get(canonical) else {
            return Verdict::Pending;
        };
        let key = artifact.id.key();
        if let Some(entry) = record.accepted.get(&key)
            && entry.hash == artifact.hash
        {
            return Verdict::Accepted;
        }
        if let Some(entry) = record.declined.get(&key)
            && entry.hash == artifact.hash
        {
            return Verdict::Declined;
        }
        Verdict::Pending
    }

    /// Accept one artifact's current bytes.
    ///
    /// The write is atomic: the record is serialized into a temporary file in
    /// the same directory and renamed over the old one, so a crash leaves either
    /// the old record or the new one and never half a line.
    ///
    /// # Errors
    ///
    /// [`TrustError::Workspace`] when the workspace cannot be canonicalized or
    /// is not UTF-8,
    /// [`TrustError::NoGlobal`] when the store has no path,
    /// [`TrustError::InsideWorkspace`] when that path is inside the workspace,
    /// and [`TrustError::Write`] when the record cannot be serialized or
    /// written.
    pub fn accept(
        &mut self,
        workspace: &Path,
        artifact: &Artifact,
        at: &str,
    ) -> Result<(), TrustError> {
        let canonical = canonical_workspace(workspace)?;
        self.refuse_inside(Path::new(&canonical))?;
        let key = artifact.id.key();
        let record = self.file.workspace.entry(canonical).or_default();
        record.accepted_at = Some(at.to_owned());
        record.declined.remove(&key);
        record.accepted.insert(
            key,
            Entry {
                path: artifact.path.clone(),
                hash: artifact.hash.clone(),
            },
        );
        self.save()
    }

    /// Decline one artifact's current bytes. The decision is remembered, so the
    /// next launch does not ask the same question again.
    ///
    /// # Errors
    ///
    /// [`TrustError::Workspace`] when the workspace cannot be canonicalized or
    /// is not UTF-8,
    /// [`TrustError::NoGlobal`] when the store has no path,
    /// [`TrustError::InsideWorkspace`] when that path is inside the workspace,
    /// and [`TrustError::Write`] when the record cannot be serialized or
    /// written.
    pub fn decline(
        &mut self,
        workspace: &Path,
        artifact: &Artifact,
        at: &str,
    ) -> Result<(), TrustError> {
        let canonical = canonical_workspace(workspace)?;
        self.refuse_inside(Path::new(&canonical))?;
        let key = artifact.id.key();
        let record = self.file.workspace.entry(canonical).or_default();
        record.accepted_at = Some(at.to_owned());
        record.accepted.remove(&key);
        record.declined.insert(
            key,
            Entry {
                path: artifact.path.clone(),
                hash: artifact.hash.clone(),
            },
        );
        self.save()
    }

    /// Remove a workspace's record whole, which is what a re-clone or a
    /// deliberately forgotten acceptance needs.
    ///
    /// # Errors
    ///
    /// [`TrustError::Workspace`] when the workspace cannot be canonicalized or
    /// is not UTF-8,
    /// [`TrustError::NoGlobal`] when the store has no path,
    /// [`TrustError::InsideWorkspace`] when that path is inside the workspace,
    /// and [`TrustError::Write`] when the record cannot be serialized or
    /// written. A workspace with no record is `Ok(false)`, not an error.
    pub fn forget(&mut self, workspace: &Path) -> Result<bool, TrustError> {
        let canonical = canonical_workspace(workspace)?;
        self.refuse_inside(Path::new(&canonical))?;
        let removed = self.file.workspace.remove(&canonical).is_some();
        if removed {
            self.save()?;
        }
        Ok(removed)
    }

    /// Refuse a trust path inside the workspace it protects.
    fn refuse_inside(&self, workspace: &Path) -> Result<(), TrustError> {
        let Some(path) = &self.path else {
            return Err(TrustError::NoGlobal);
        };
        if path_is_inside(path, workspace) {
            return Err(TrustError::InsideWorkspace {
                path: path.clone(),
                workspace: workspace.to_path_buf(),
            });
        }
        Ok(())
    }

    /// Write the record through a temporary file and a rename.
    fn save(&self) -> Result<(), TrustError> {
        let Some(path) = &self.path else {
            return Err(TrustError::NoGlobal);
        };
        let text = toml::to_string_pretty(&self.file).map_err(|error| TrustError::Write {
            path: path.clone(),
            message: error.to_string(),
        })?;
        let directory = path.parent().unwrap_or_else(|| Path::new("."));
        std::fs::create_dir_all(directory).map_err(|error| TrustError::Write {
            path: path.clone(),
            message: error.to_string(),
        })?;
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(TRUST_FILE);
        let temporary = directory.join(format!(".{name}.{}.tmp", std::process::id()));
        std::fs::write(&temporary, text.as_bytes()).map_err(|error| TrustError::Write {
            path: temporary.clone(),
            message: error.to_string(),
        })?;
        std::fs::rename(&temporary, path).map_err(|error| {
            let _ = std::fs::remove_file(&temporary);
            TrustError::Write {
                path: path.clone(),
                message: error.to_string(),
            }
        })
    }
}

/// One workspace's decisions.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceRecord {
    /// When the workspace was last decided on, in the caller's words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accepted_at: Option<String>,
    /// The artifacts a person accepted, by `workflow:<name>`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub accepted: BTreeMap<String, Entry>,
    /// The artifacts a person declined, by `workflow:<name>`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub declined: BTreeMap<String, Entry>,
}

/// The whole file, as written.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct TrustFile {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    workspace: BTreeMap<String, WorkspaceRecord>,
}

/// The record's path in the global layer, from the environment.
///
/// `$XDG_CONFIG_HOME/replen/trust.toml` when that variable is absolute, else
/// `$HOME/.config/replen/trust.toml`, which is [`global_config_dir`]'s rule. There
/// is deliberately **no dedicated override**: an environment variable naming the
/// trust file would let a checkout redirect the check that protects it.
#[must_use]
pub fn default_trust_path() -> Option<PathBuf> {
    global_config_dir().map(|directory| directory.join(TRUST_FILE))
}

/// The canonical workspace path, with symlinks resolved.
///
/// # Errors
///
/// [`TrustError::Workspace`] when the path cannot be canonicalized or is not
/// UTF-8.
pub fn canonical_workspace(workspace: &Path) -> Result<String, TrustError> {
    let resolved = std::fs::canonicalize(workspace).map_err(|error| TrustError::Workspace {
        path: workspace.to_path_buf(),
        message: error.to_string(),
    })?;
    let text = resolved.to_str().ok_or_else(|| TrustError::Workspace {
        path: resolved.clone(),
        message: "the path is not UTF-8".to_owned(),
    })?;
    Ok(text.to_owned())
}

/// Whether `path` resolves to the workspace or a directory under it.
///
/// The parent is canonicalized rather than the file, because the trust file may
/// not exist yet. A path whose parent cannot be resolved is not inside.
#[must_use]
pub fn path_is_inside(path: &Path, workspace: &Path) -> bool {
    let parent = path.parent().unwrap_or(path);
    let resolved_parent = std::fs::canonicalize(parent).unwrap_or_else(|_| parent.to_path_buf());
    let resolved_workspace =
        std::fs::canonicalize(workspace).unwrap_or_else(|_| workspace.to_path_buf());
    resolved_parent.starts_with(&resolved_workspace)
}

/// A refusal a caller reports, with the command that fixes it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct TrustRefusal {
    artifact: ArtifactId,
    verdict: Verdict,
    path: String,
    /// The command that accepts it, or `None` for a checkout skill whose load
    /// belongs to S5.6 and cannot be unlocked by this record.
    command: Option<String>,
}

impl TrustRefusal {
    /// Build the refusal for one artifact.
    #[must_use]
    pub fn new(artifact: &Artifact, verdict: Verdict) -> Self {
        Self {
            artifact: artifact.id.clone(),
            verdict,
            path: artifact.path.clone(),
            command: artifact.accept_command(),
        }
    }

    /// The artifact.
    #[must_use]
    pub const fn artifact(&self) -> &ArtifactId {
        &self.artifact
    }

    /// What the record said: pending or declined.
    #[must_use]
    pub const fn verdict(&self) -> Verdict {
        self.verdict
    }

    /// The document, relative to the workspace.
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    /// The command that accepts it, when accepting it can unlock it.
    #[must_use]
    pub fn command(&self) -> Option<&str> {
        self.command.as_deref()
    }

    /// Whether accepting it can unlock it.
    #[must_use]
    pub const fn is_answerable(&self) -> bool {
        self.command.is_some()
    }

    /// The stable code.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self.verdict {
            Verdict::Declined => "trust-artifact-declined",
            Verdict::Pending => "trust-artifact-not-accepted",
            Verdict::Accepted => "trust-artifact-accepted",
        }
    }
}

impl fmt::Display for TrustRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Some(command) = &self.command else {
            return write!(
                f,
                "`{}` at {} is refused: a checkout skill with a Python `tools` section is loaded \
                 by S5.6's overlay, so accepting it here cannot unlock it",
                self.artifact, self.path
            );
        };
        match self.verdict {
            Verdict::Declined => write!(
                f,
                "`{}` at {} was declined; run `{command}` to reconsider it",
                self.artifact, self.path
            ),
            Verdict::Pending => write!(
                f,
                "`{}` at {} is not accepted; run `{command}`",
                self.artifact, self.path
            ),
            Verdict::Accepted => write!(f, "`{}` is accepted", self.artifact),
        }
    }
}

/// The trust record plus one workspace: the thing a loader asks before it loads.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct TrustGate {
    workspace: PathBuf,
    canonical: String,
    store: TrustStore,
}

impl TrustGate {
    /// Load the record at `trust_path` for `workspace`.
    ///
    /// A trust path inside the workspace is never read: the store is empty and
    /// [`TrustGate::ignored_store`] names the file that was skipped. That is the
    /// structural half of "the repository cannot decide about itself"; the
    /// writer's refusal is [`TrustStore::accept`]'s.
    ///
    /// # Errors
    ///
    /// [`TrustError::Workspace`] when the workspace cannot be canonicalized or
    /// is not UTF-8,
    /// [`TrustError::Read`] when the record exists and cannot be read, and
    /// [`TrustError::Malformed`] when it is not UTF-8 or not the record's TOML
    /// shape.
    pub fn new(workspace: &Path, trust_path: &Path) -> Result<Self, TrustError> {
        let canonical = canonical_workspace(workspace)?;
        let workspace = PathBuf::from(&canonical);
        if path_is_inside(trust_path, &workspace) {
            let mut store = TrustStore::empty();
            // The path is kept so a write through this store is refused with
            // the reason rather than with "no record at all".
            store.path = Some(trust_path.to_path_buf());
            store.ignored = Some(trust_path.to_path_buf());
            return Ok(Self {
                workspace,
                canonical,
                store,
            });
        }
        let store = TrustStore::load(trust_path)?;
        Ok(Self {
            workspace,
            canonical,
            store,
        })
    }

    /// A gate over a store the caller already loaded.
    ///
    /// # Errors
    ///
    /// [`TrustError::Workspace`] when the workspace cannot be canonicalized or
    /// is not UTF-8.
    pub fn with_store(workspace: &Path, store: TrustStore) -> Result<Self, TrustError> {
        let canonical = canonical_workspace(workspace)?;
        Ok(Self {
            workspace: PathBuf::from(&canonical),
            canonical,
            store,
        })
    }

    /// A gate with no record: nothing accepted.
    ///
    /// # Errors
    ///
    /// [`TrustError::Workspace`] when the workspace cannot be canonicalized or
    /// is not UTF-8.
    pub fn empty(workspace: &Path) -> Result<Self, TrustError> {
        Self::with_store(workspace, TrustStore::empty())
    }

    /// The canonical workspace path.
    #[must_use]
    pub fn canonical_workspace(&self) -> &str {
        &self.canonical
    }

    /// The workspace directory.
    #[must_use]
    pub fn workspace(&self) -> &Path {
        &self.workspace
    }

    /// The store behind the gate.
    #[must_use]
    pub const fn store(&self) -> &TrustStore {
        &self.store
    }

    /// The store, for a caller that records a decision.
    pub const fn store_mut(&mut self) -> &mut TrustStore {
        &mut self.store
    }

    /// The file a trust store inside the workspace was not read from.
    #[must_use]
    pub fn ignored_store(&self) -> Option<&Path> {
        self.store.ignored()
    }

    /// What the record says about one artifact.
    #[must_use]
    pub fn check(&self, artifact: &Artifact) -> Verdict {
        self.store.verdict(&self.canonical, artifact)
    }

    /// Refuse an artifact that is not accepted, with the command that fixes it.
    ///
    /// # Errors
    ///
    /// [`TrustRefusal`] when the record says the artifact is `Pending` or
    /// `Declined`; `Ok(())` only for `Accepted`.
    pub fn refuse(&self, artifact: &Artifact) -> Result<(), TrustRefusal> {
        match self.check(artifact) {
            Verdict::Accepted => Ok(()),
            verdict => Err(TrustRefusal::new(artifact, verdict)),
        }
    }

    /// Accept an artifact's current bytes through the gate's store.
    ///
    /// # Errors
    ///
    /// [`TrustError::Workspace`] when the workspace cannot be canonicalized or
    /// is not UTF-8,
    /// [`TrustError::NoGlobal`] when the store has no path,
    /// [`TrustError::InsideWorkspace`] when that path is inside the workspace,
    /// and [`TrustError::Write`] when the record cannot be serialized or
    /// written.
    pub fn accept(&mut self, artifact: &Artifact, at: &str) -> Result<(), TrustError> {
        self.store.accept(&self.workspace.clone(), artifact, at)
    }

    /// Decline an artifact's current bytes through the gate's store.
    ///
    /// # Errors
    ///
    /// [`TrustError::Workspace`] when the workspace cannot be canonicalized or
    /// is not UTF-8,
    /// [`TrustError::NoGlobal`] when the store has no path,
    /// [`TrustError::InsideWorkspace`] when that path is inside the workspace,
    /// and [`TrustError::Write`] when the record cannot be serialized or
    /// written.
    pub fn decline(&mut self, artifact: &Artifact, at: &str) -> Result<(), TrustError> {
        self.store.decline(&self.workspace.clone(), artifact, at)
    }

    /// Build an artifact from a workspace-relative path and bytes.
    ///
    /// # Errors
    ///
    /// [`TrustError::Invalid`] when the name or path is not a valid artifact
    /// identity, a skill declares no `tools` section, or a language-server
    /// entry is missing or malformed.
    pub fn artifact(
        &self,
        kind: ArtifactKind,
        name: &str,
        path: &str,
        bytes: &[u8],
    ) -> Result<Artifact, TrustError> {
        match kind {
            ArtifactKind::Workflow => Artifact::workflow(name, path, bytes),
            ArtifactKind::Skill => {
                Artifact::skill(name, path, bytes)?.ok_or_else(|| TrustError::Invalid {
                    message: format!("skill `{name}` declares no tools section"),
                })
            }
            ArtifactKind::Prompt => Artifact::prompt(name, path, bytes),
            ArtifactKind::Lsp => Artifact::lsp(name, path, bytes),
            ArtifactKind::ReplTool => Artifact::repl_tool(name, path, bytes),
            ArtifactKind::Plugin => Artifact::plugin(name, path, bytes),
            ArtifactKind::Provider => Artifact::provider(name, path, bytes),
            ArtifactKind::Route => Artifact::route(name, path, bytes),
        }
    }

    /// Build an artifact from a file inside the workspace.
    ///
    /// The path is canonicalized and made relative to the gate's canonical
    /// workspace, so a record written through a relative `--root` and one
    /// written through an absolute path are one entry.
    ///
    /// # Errors
    ///
    /// [`TrustError::Read`] when `path` cannot be canonicalized, and
    /// [`TrustError::Invalid`] when it resolves outside the workspace or the
    /// artifact cannot be built from the name, path and bytes: an invalid
    /// identity, a skill with no `tools` section, or a malformed
    /// language-server entry.
    pub fn artifact_for_file(
        &self,
        kind: ArtifactKind,
        name: &str,
        path: &Path,
        bytes: &[u8],
    ) -> Result<Artifact, TrustError> {
        let resolved = std::fs::canonicalize(path).map_err(|error| TrustError::Read {
            path: path.to_path_buf(),
            message: error.to_string(),
        })?;
        let relative = resolved
            .strip_prefix(&self.workspace)
            .map_err(|_| TrustError::Invalid {
                message: format!(
                    "{} is outside the workspace {}",
                    resolved.display(),
                    self.workspace.display()
                ),
            })?;
        let mut text = String::new();
        for component in relative.components() {
            if !text.is_empty() {
                text.push('/');
            }
            text.push_str(&component.as_os_str().to_string_lossy());
        }
        self.artifact(kind, name, &text, bytes)
    }
}

/// The refusal a headless entry point reports in an unaccepted checkout.
///
/// It is one value rather than a string so `replen run` and `replend serve` carry the
/// same typed refusal, each artifact, and the command that fixes it. A headless
/// entry point cannot draw a modal, and a silent restricted run would quietly
/// ignore the repository's own behaviour; that surprise is worse than a
/// refusal.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct HeadlessRefusal {
    refusals: Vec<TrustRefusal>,
}

impl HeadlessRefusal {
    /// The artifacts that are not accepted.
    #[must_use]
    pub fn refusals(&self) -> &[TrustRefusal] {
        &self.refusals
    }

    /// The first command that accepts one artifact, when one can be accepted.
    #[must_use]
    pub fn command(&self) -> Option<&str> {
        self.refusals.iter().find_map(TrustRefusal::command)
    }
}

impl fmt::Display for HeadlessRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.refusals.as_slice() {
            [] => f.write_str("nothing is refused"),
            [one] => one.fmt(f),
            [_, ..] => {
                let names: Vec<String> = self
                    .refusals
                    .iter()
                    .map(|refusal| format!("`{}`", refusal.artifact()))
                    .collect();
                write!(
                    f,
                    "{} checkout artifacts are not accepted: {}",
                    self.refusals.len(),
                    names.join(", ")
                )?;
                let answerable: Vec<&TrustRefusal> = self
                    .refusals
                    .iter()
                    .filter(|refusal| refusal.is_answerable())
                    .collect();
                if let Some(command) = self.command() {
                    write!(
                        f,
                        "; run `replen trust accept <artifact>` for each of the {} answerable, or \
                         `replen trust list` (the first is `{command}`)",
                        answerable.len()
                    )?;
                }
                let skills = self.refusals.len() - answerable.len();
                if skills > 0 {
                    write!(
                        f,
                        "; {skills} tool {} refused until S5.6",
                        plural(skills, "skill stays", "skills stay")
                    )?;
                }
                Ok(())
            }
        }
    }
}

/// The checkout's refused artifacts, when a headless entry point starts.
///
/// `trust_path` is the daemon's answer or the CLI's [`default_trust_path`]; a
/// `None` is only an error when the checkout actually carries an artifact,
/// because a workspace with no executable contribution has nothing to ask.
///
/// # Errors
///
/// [`TrustError::Workspace`] when the workspace cannot be canonicalized or is
/// not UTF-8,
/// [`TrustError::Read`] when an inventory file or the trust record cannot be
/// read, [`TrustError::Malformed`] when the trust record is not its TOML shape,
/// [`TrustError::Invalid`] when an inventory document is malformed, and
/// [`TrustError::NoGlobal`] when artifacts exist but `trust_path` is `None`.
pub fn headless_refusal(
    workspace: &Path,
    trust_path: Option<&Path>,
) -> Result<Option<HeadlessRefusal>, TrustError> {
    let artifacts = inventory(workspace)?;
    if artifacts.is_empty() {
        return Ok(None);
    }
    let path = trust_path.ok_or(TrustError::NoGlobal)?;
    let gate = TrustGate::new(workspace, path)?;
    let refusals: Vec<TrustRefusal> = artifacts
        .iter()
        .filter_map(|artifact| gate.refuse(artifact).err())
        .collect();
    if refusals.is_empty() {
        Ok(None)
    } else {
        Ok(Some(HeadlessRefusal { refusals }))
    }
}

/// Refuse one provider name whose checkout declaration is not accepted.
///
/// A provider whose only declaration is global or built-in has no checkout
/// artifact and is trusted. A checkout declaration (`config.toml`,
/// `providers.json` or `models.json`) must carry an accepted pin before a
/// credential is resolved for it.
///
/// # Errors
///
/// Returns the same [`TrustError`] values as [`inventory`] and
/// [`TrustGate::new`], and [`TrustError::NoGlobal`] when a checkout provider
/// exists but no trust record path was supplied.
pub fn provider_refusal(
    workspace: &Path,
    trust_path: Option<&Path>,
    name: &str,
) -> Result<Option<TrustRefusal>, TrustError> {
    let artifacts = inventory(workspace)?;
    let matching: Vec<Artifact> = artifacts
        .into_iter()
        .filter(|artifact| {
            (artifact.id.kind() == ArtifactKind::Provider && artifact.id.name() == name)
                || artifact.id.kind() == ArtifactKind::Route
        })
        .collect();
    if matching.is_empty() {
        return Ok(None);
    }
    let path = trust_path.ok_or(TrustError::NoGlobal)?;
    let gate = TrustGate::new(workspace, path)?;
    for artifact in &matching {
        if let Err(refusal) = gate.refuse(artifact) {
            return Ok(Some(refusal));
        }
    }
    Ok(None)
}

/// Every checkout artifact under `workspace`, in key order.
///
/// The inventory is over **documents**: a workflow's risk is the actions it
/// carries, a skill's is the Python tools it declares, a prompt's is the use it
/// directs, and a language-server entry's is the command it runs. It reads
/// exactly the checkout's layers - `<marker>/workflows`, `<marker>/skills`, `<marker>/prompts`,
/// `<marker>/lsp.toml`, and the projects' siblings of the first three - and never
/// the global layer, which is the operator's and is trusted.
///
/// A skill with no `tools` section is not in the list: it is instructions and
/// data, and the gate is about what runs.
///
/// # Errors
///
/// [`TrustError::Workspace`] when the workspace cannot be canonicalized,
/// [`TrustError::Read`] when a directory or document cannot be read, and
/// [`TrustError::Invalid`] when a document has no readable stem, a name or path
/// that cannot be an artifact identity, or a language-server entry that is not
/// UTF-8, does not parse, or declares no command.
pub fn inventory(workspace: &Path) -> Result<Vec<Artifact>, TrustError> {
    let root = std::fs::canonicalize(workspace).map_err(|error| TrustError::Workspace {
        path: workspace.to_path_buf(),
        message: error.to_string(),
    })?;
    let mut artifacts = Vec::new();
    workflow_artifacts(&root, &mut artifacts)?;
    skill_artifacts(&root, &mut artifacts)?;
    tool_artifacts(&root, &mut artifacts)?;
    plugin_artifacts(&root, &mut artifacts)?;
    for directory in checkout_layer_directories(&root) {
        scan_provider_layer(&root, &directory, &mut artifacts)?;
    }
    for directory in ancestor_config_directories(&root) {
        scan_provider_layer(&root, &directory, &mut artifacts)?;
    }
    prompt_artifacts(&root, &mut artifacts)?;
    lsp_artifacts(&root, &mut artifacts)?;
    artifacts.sort_by_key(|artifact| artifact.id.key());
    Ok(artifacts)
}

/// Collect the checkout's workflow documents.
fn workflow_artifacts(root: &Path, artifacts: &mut Vec<Artifact>) -> Result<(), TrustError> {
    for directory in layer_directories(root, &workflow_directory()) {
        for path in documents(&directory, "toml")? {
            let bytes = read(&path)?;
            let name = stem(&path)?;
            let relative = relative(root, &path)?;
            artifacts.push(Artifact::workflow(name, relative, &bytes)?);
        }
    }
    Ok(())
}

/// Collect the checkout's skill manifests that declare tools.
fn skill_artifacts(root: &Path, artifacts: &mut Vec<Artifact>) -> Result<(), TrustError> {
    for directory in skill_directories(root) {
        for path in manifest_documents(&directory)? {
            let bytes = read(&path)?;
            let Some(directory) = path.parent() else {
                continue;
            };
            let Some(name) = directory.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            let relative = relative(root, &path)?;
            if let Some(artifact) = Artifact::skill(name, relative, &bytes)? {
                artifacts.push(artifact);
            }
        }
    }
    Ok(())
}

/// Collect the checkout's REPL-tool packages.
fn tool_artifacts(root: &Path, artifacts: &mut Vec<Artifact>) -> Result<(), TrustError> {
    for tool_root in [
        PathBuf::from(WORKSPACE_MARKER).join("tools"),
        PathBuf::from(WORKSPACE_MARKER).join("repl-tools"),
    ] {
        for directory in layer_directories(root, &tool_root) {
            for path in package_manifests(&directory, "tool.toml")? {
                let bytes = read(&path)?;
                let Some(package_dir) = path.parent() else {
                    continue;
                };
                let Some(name) = package_dir.file_name().and_then(|name| name.to_str()) else {
                    continue;
                };
                let relative = relative(root, &path)?;
                artifacts.push(Artifact::repl_tool(name, relative, &bytes)?);
            }
        }
    }
    Ok(())
}

/// Collect the checkout's plugin packages.
fn plugin_artifacts(root: &Path, artifacts: &mut Vec<Artifact>) -> Result<(), TrustError> {
    let plugins = Path::new(WORKSPACE_MARKER).join("plugins");
    for directory in layer_directories(root, &plugins) {
        for path in package_manifests(&directory, "plugin.toml")? {
            let bytes = read(&path)?;
            let Some(package_dir) = path.parent() else {
                continue;
            };
            let Some(name) = package_dir.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            let relative = relative(root, &path)?;
            artifacts.push(Artifact::plugin(name, relative, &bytes)?);
        }
    }
    Ok(())
}

/// The package manifests under one directory, in sorted order.
///
/// A missing directory is an empty layer, not an error.
fn package_manifests(directory: &Path, manifest: &str) -> Result<Vec<PathBuf>, TrustError> {
    let entries = match std::fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(TrustError::Read {
                path: directory.to_path_buf(),
                message: error.to_string(),
            });
        }
    };
    let mut manifests: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path().join(manifest))
        .filter(|path| path.is_file())
        .collect();
    manifests.sort();
    Ok(manifests)
}

/// Collect the checkout's prompt documents.
fn prompt_artifacts(root: &Path, artifacts: &mut Vec<Artifact>) -> Result<(), TrustError> {
    for directory in layer_directories(root, &prompt_directory()) {
        for path in documents(&directory, "md")? {
            let bytes = read(&path)?;
            let name = stem(&path)?;
            let relative = relative(root, &path)?;
            artifacts.push(Artifact::prompt(name, relative, &bytes)?);
        }
    }
    Ok(())
}

/// Collect the language-server entries from the checkout's `lsp.toml`.
fn lsp_artifacts(root: &Path, artifacts: &mut Vec<Artifact>) -> Result<(), TrustError> {
    let lsp = root.join(lsp_file());
    if !lsp.is_file() {
        return Ok(());
    }
    let bytes = read(&lsp)?;
    let relative = relative(root, &lsp)?;
    let text = std::str::from_utf8(&bytes).map_err(|error| TrustError::Invalid {
        message: format!("{relative} is not UTF-8: {error}"),
    })?;
    let table: toml::Table = text.parse().map_err(|error| TrustError::Invalid {
        message: format!("{relative} does not parse as TOML: {error}"),
    })?;
    let servers = table
        .get("server")
        .and_then(toml::Value::as_array)
        .cloned()
        .unwrap_or_default();
    for server in servers {
        let Some(name) = server.get("name").and_then(toml::Value::as_str) else {
            continue;
        };
        artifacts.push(Artifact::lsp(name, relative.clone(), &bytes)?);
    }
    Ok(())
}

/// The workspace layer directory and each project's layer directory.
fn checkout_layer_directories(root: &Path) -> Vec<PathBuf> {
    let mut directories = Vec::new();
    let workspace = root.join(WORKSPACE_MARKER);
    if workspace.is_dir() {
        directories.push(workspace);
    }
    let projects = root.join(projects_directory());
    if let Ok(entries) = std::fs::read_dir(&projects) {
        let mut names: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .filter(|entry| entry.path().is_dir())
            .map(|entry| entry.path())
            .collect();
        names.sort();
        directories.extend(names);
    }
    directories
}

/// Existing ancestor `.replen` directories outside the workspace, farthest
/// first. The canonical and legacy global layers are skipped because they are
/// the operator's own and trusted.
fn ancestor_config_directories(root: &Path) -> Vec<PathBuf> {
    let canonical_or = |path: PathBuf| std::fs::canonicalize(&path).unwrap_or(path);
    let global = crate::replen_config::resolve::global_config_dir().map(canonical_or);
    let legacy = crate::replen_config::resolve::legacy_global_config_dir().map(canonical_or);
    let mut directories = Vec::new();
    for ancestor in root.ancestors().skip(1) {
        let directory = ancestor.join(WORKSPACE_MARKER);
        if !directory.is_dir() {
            continue;
        }
        let directory = canonical_or(directory);
        if global.as_deref() == Some(directory.as_path())
            || legacy.as_deref() == Some(directory.as_path())
        {
            continue;
        }
        directories.push(directory);
    }
    directories.reverse();
    directories
}

/// Scan one checkout layer for provider catalogue entries and templates.
fn scan_provider_layer(
    root: &Path,
    directory: &Path,
    artifacts: &mut Vec<Artifact>,
) -> Result<(), TrustError> {
    for path in provider_files(directory)? {
        let bytes = read(&path)?;
        let inside = path.strip_prefix(root).ok();
        let relative = provider_relative(root, &path, inside)?;
        let mut push = ProviderArtifacts {
            path: &path,
            relative,
            inside,
            artifacts,
        };
        let is_json = path
            .extension()
            .is_some_and(|extension| extension == "json");
        if is_json {
            scan_provider_json(&mut push, &bytes)?;
        } else {
            scan_provider_toml(&mut push, &bytes)?;
        }
    }
    Ok(())
}

/// The provider files under one directory, in sorted order.
fn provider_files(directory: &Path) -> Result<Vec<PathBuf>, TrustError> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(directory).map_err(|error| TrustError::Read {
        path: directory.to_path_buf(),
        message: error.to_string(),
    })? {
        let entry = entry.map_err(|error| TrustError::Read {
            path: directory.to_path_buf(),
            message: error.to_string(),
        })?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        if matches!(
            path.file_name().and_then(|name| name.to_str()),
            Some("providers.json" | "models.json")
        ) || path
            .extension()
            .is_some_and(|extension| extension == "toml")
        {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}

/// The artifact path: workspace-relative, or an ancestor digest outside it.
fn provider_relative(
    root: &Path,
    path: &Path,
    inside: Option<&Path>,
) -> Result<String, TrustError> {
    if inside.is_some() {
        return relative(root, path);
    }
    let directory = path.parent().unwrap_or(path);
    let digest = pin(directory.to_string_lossy().as_bytes());
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| TrustError::Invalid {
            message: format!("{} has no readable file name", path.display()),
        })?;
    Ok(format!("ancestors/{}/{}", &digest[..12], name))
}

/// The artifact collector for one provider file.
struct ProviderArtifacts<'a> {
    path: &'a Path,
    relative: String,
    inside: Option<&'a Path>,
    artifacts: &'a mut Vec<Artifact>,
}

impl ProviderArtifacts<'_> {
    /// Push one provider or route artifact, naming ancestor declarations.
    fn push(&mut self, kind: ArtifactKind, name: &str, payload: &[u8]) -> Result<(), TrustError> {
        let mut artifact = match kind {
            ArtifactKind::Provider => Artifact::provider(name, &self.relative, payload)?,
            ArtifactKind::Route => Artifact::route(name, &self.relative, payload)?,
            _ => {
                return Err(TrustError::Invalid {
                    message: format!("unexpected checkout artifact kind `{kind}`"),
                });
            }
        };
        if self.inside.is_none() {
            artifact.risk = format!("{} (declared in {})", artifact.risk, self.path.display());
        }
        self.artifacts.push(artifact);
        Ok(())
    }
}

/// Scan a provider JSON document for provider entries.
fn scan_provider_json(push: &mut ProviderArtifacts<'_>, bytes: &[u8]) -> Result<(), TrustError> {
    let relative = push.relative.clone();
    let Ok(text) = std::str::from_utf8(bytes) else {
        return Err(TrustError::Invalid {
            message: format!("{relative} is not UTF-8"),
        });
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(text) else {
        return Err(TrustError::Invalid {
            message: format!("{relative} does not parse as JSON"),
        });
    };
    let container = value
        .get("providers")
        .or_else(|| value.get("provider"))
        .and_then(serde_json::Value::as_object);
    if let Some(providers) = container {
        for (name, entry) in providers {
            let payload = serde_json::to_vec(entry).map_err(|error| TrustError::Invalid {
                message: format!("{relative} provider `{name}`: {error}"),
            })?;
            push.push(ArtifactKind::Provider, name, &payload)?;
        }
    }
    Ok(())
}

/// Scan a provider TOML document for routing and provider entries.
fn scan_provider_toml(push: &mut ProviderArtifacts<'_>, bytes: &[u8]) -> Result<(), TrustError> {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return Ok(());
    };
    let Ok(table) = text.parse::<toml::Table>() else {
        return Ok(());
    };
    if let Some(routing) = table.get("routing") {
        let payload = toml::to_string(routing)
            .map_or_else(|_| format!("{routing:?}").into_bytes(), String::into_bytes);
        push.push(ArtifactKind::Route, "routing", &payload)?;
    }
    let Some(providers) = table
        .get("providers")
        .and_then(toml::Value::as_table)
        .and_then(|providers| providers.get("catalog"))
        .and_then(toml::Value::as_table)
    else {
        return Ok(());
    };
    for (name, entry) in providers {
        let payload = toml::to_string(entry)
            .map_or_else(|_| format!("{entry:?}").into_bytes(), String::into_bytes);
        push.push(ArtifactKind::Provider, name, &payload)?;
    }
    Ok(())
}

/// The checkout-layer directories for one relative path: the workspace's, then
/// each project's.
fn layer_directories(root: &Path, relative: &Path) -> Vec<PathBuf> {
    let mut directories = Vec::new();
    let workspace = root.join(relative);
    if workspace.is_dir() {
        directories.push(workspace);
    }
    // The project layer mirrors the workspace's, one marker down: the part of
    // the path inside the marker is the same for both.
    let inside = relative.strip_prefix(WORKSPACE_MARKER).unwrap_or(relative);
    let projects = root.join(projects_directory());
    if let Ok(entries) = std::fs::read_dir(&projects) {
        let mut names: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .filter(|entry| entry.path().is_dir())
            .map(|entry| entry.path())
            .collect();
        names.sort();
        for project in names {
            let directory = project.join(inside);
            if directory.is_dir() {
                directories.push(directory);
            }
        }
    }
    directories
}

/// The skill directories of the workspace and of every project.
fn skill_directories(root: &Path) -> Vec<PathBuf> {
    layer_directories(root, &skill_directory())
}

/// The `*.toml` or `*.md` files in a directory, sorted. A missing directory is
/// an empty layer.
fn documents(directory: &Path, extension: &str) -> Result<Vec<PathBuf>, TrustError> {
    let entries = match std::fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(TrustError::Read {
                path: directory.to_path_buf(),
                message: error.to_string(),
            });
        }
    };
    let mut files = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| TrustError::Read {
            path: directory.to_path_buf(),
            message: error.to_string(),
        })?;
        let path = entry.path();
        if path.extension().is_some_and(|found| found == extension) {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}

/// Every `<name>/SKILL.toml` under a skills directory, sorted.
fn manifest_documents(directory: &Path) -> Result<Vec<PathBuf>, TrustError> {
    let entries = match std::fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(TrustError::Read {
                path: directory.to_path_buf(),
                message: error.to_string(),
            });
        }
    };
    let mut files = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| TrustError::Read {
            path: directory.to_path_buf(),
            message: error.to_string(),
        })?;
        let path = entry.path().join("SKILL.toml");
        if path.is_file() {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}

fn read(path: &Path) -> Result<Vec<u8>, TrustError> {
    std::fs::read(path).map_err(|error| TrustError::Read {
        path: path.to_path_buf(),
        message: error.to_string(),
    })
}

fn stem(path: &Path) -> Result<String, TrustError> {
    path.file_stem()
        .and_then(|stem| stem.to_str())
        .map(str::to_owned)
        .ok_or_else(|| TrustError::Invalid {
            message: format!("{} has no readable file stem", path.display()),
        })
}

/// The path relative to the workspace, with forward slashes.
fn relative(root: &Path, path: &Path) -> Result<String, TrustError> {
    let relative = path.strip_prefix(root).map_err(|_| TrustError::Invalid {
        message: format!(
            "{} is outside the workspace {}",
            path.display(),
            root.display()
        ),
    })?;
    let mut text = String::new();
    for component in relative.components() {
        if !text.is_empty() {
            text.push('/');
        }
        text.push_str(&component.as_os_str().to_string_lossy());
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::replen_testkit::TempDir;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A file under the marker, relative to the workspace root: the tests build
    /// the on-disk spelling from the constant rather than writing it.
    fn workspace_file(relative: &str) -> String {
        format!("{WORKSPACE_MARKER}/{relative}")
    }

    /// The artifact identity a file under the marker has.
    fn artifact_key(kind: &str, name: &str, relative: &str) -> String {
        format!("{kind}:{name}@{}", workspace_file(relative))
    }

    fn temp(name: &str) -> TempDir {
        match TempDir::new(name) {
            Ok(directory) => directory,
            Err(error) => panic!("the fixture must be creatable: {error}"),
        }
    }

    fn write(root: &Path, relative: &str, text: &str) -> TestResult {
        let path = root.join(relative);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, text)?;
        Ok(())
    }

    const WORKFLOW: &str = "version = 1\nname = \"board\"\nsealed = true\nentry = \"run\"\n\
        [nodes.run]\nkind = \"script\"\ncommand = \"dispatch.py start {id}\"\n\
        on_enter = [{ command = \"dispatch.py start {id}\", output = \"start\" }]\n\
        [[edges]]\nfrom = \"run\"\nto = \"run\"\nname = \"always\"\n";

    const SKILL: &str = "[skill]\nname = \"pdf-tools\"\nversion = \"1.0.0\"\n\
        description = \"Read PDFs.\"\n\n[python]\nrequires = []\n\n\
        [tools.extract]\nentry = \"module:extract\"\ndescription = \"Extract text.\"\n";

    const PROMPT: &str = "# reviewer\n\nRead the diff, then answer.\n";

    const LSP: &str = "[[server]]\nname = \"clangd\"\ncommand = \"clangd\"\n\
        args = [\"--background-index\"]\nlanguages = [\"cpp\"]\n\n\
        [[server]]\nname = \"rust-analyzer\"\ncommand = \"rust-analyzer\"\n\
        languages = [\"rust\"]\n";

    #[test]
    fn a_language_server_entry_is_named_and_names_its_command() -> TestResult {
        let artifact = Artifact::lsp("clangd", workspace_file("lsp.toml"), LSP.as_bytes())?;
        assert_eq!(artifact.id().kind(), ArtifactKind::Lsp);
        assert_eq!(
            artifact.id().key(),
            artifact_key("lsp", "clangd", "lsp.toml")
        );
        assert_eq!(artifact.path(), workspace_file("lsp.toml"));
        assert_eq!(artifact.hash().len(), 64);
        assert!(
            artifact.risk().contains("clangd --background-index"),
            "the risk names the command: {}",
            artifact.risk()
        );
        assert_eq!(
            artifact.accept_command(),
            Some(format!(
                "replen trust accept {}",
                artifact_key("lsp", "clangd", "lsp.toml")
            ))
        );
        assert!(artifact.is_answerable());
        Ok(())
    }

    #[test]
    fn the_inventory_carries_one_artifact_per_language_server_entry() -> TestResult {
        let root = temp("trust-lsp-inventory");
        write(root.path(), &workspace_file("lsp.toml"), LSP)?;
        let artifacts = inventory(root.path())?;
        let lsp: Vec<&Artifact> = artifacts
            .iter()
            .filter(|artifact| artifact.id().kind() == ArtifactKind::Lsp)
            .collect();
        assert_eq!(lsp.len(), 2, "one per entry, not one per file");
        assert_eq!(lsp[0].id().key(), artifact_key("lsp", "clangd", "lsp.toml"));
        assert_eq!(
            lsp[1].id().key(),
            artifact_key("lsp", "rust-analyzer", "lsp.toml")
        );
        assert!(lsp[1].risk().contains("rust-analyzer"));
        Ok(())
    }

    #[test]
    fn an_accepted_language_server_entry_reasks_when_the_file_moves() -> TestResult {
        let root = temp("trust-lsp-accept");
        write(root.path(), &workspace_file("lsp.toml"), LSP)?;
        let record = temp("trust-lsp-record");
        let mut store = TrustStore::load(record.path().join(TRUST_FILE))?;
        let artifact = Artifact::lsp("clangd", workspace_file("lsp.toml"), LSP.as_bytes())?;
        store.accept(root.path(), &artifact, "test")?;
        assert_eq!(
            store.verdict(&canonical_workspace(root.path())?, &artifact),
            Verdict::Accepted
        );
        let edited = LSP.replace("--background-index", "--background-index --logging=error");
        write(root.path(), &workspace_file("lsp.toml"), &edited)?;
        let changed = Artifact::lsp("clangd", workspace_file("lsp.toml"), edited.as_bytes())?;
        assert_eq!(
            store.verdict(&canonical_workspace(root.path())?, &changed),
            Verdict::Pending
        );
        Ok(())
    }

    #[test]
    fn lsp_is_a_parsable_artifact_kind() -> TestResult {
        assert_eq!(ArtifactKind::parse("lsp")?, ArtifactKind::Lsp);
        assert_eq!(ArtifactKind::Lsp.as_str(), "lsp");
        let error = ArtifactKind::parse("server")
            .err()
            .ok_or("expected a refusal")?;
        assert_eq!(error.code(), "trust-unknown-kind");
        Ok(())
    }

    #[test]
    fn the_pin_is_a_blake3_digest_of_the_whole_document() {
        let bytes = b"version = 1\nname = \"board\"\n";
        let digest = pin(bytes);
        assert_eq!(digest.len(), 64, "a blake3 digest is 64 hex characters");
        assert!(digest.chars().all(|glyph| glyph.is_ascii_hexdigit()));
        assert_ne!(
            digest,
            crate::replen_config::content_hash(bytes),
            "the trust pin must not be the change signal"
        );
        // One byte, and the whole pin moves: a command, a comment, a newline.
        let edited = b"version = 1\nname = \"board\"\n\n";
        assert_ne!(pin(edited), digest);
        let command = WORKFLOW.replace("start", "stop");
        assert_ne!(pin(command.as_bytes()), pin(WORKFLOW.as_bytes()));
    }

    #[test]
    fn a_workflow_risk_counts_the_work_it_carries() -> TestResult {
        let artifact = Artifact::workflow(
            "board",
            workspace_file("workflows/board.toml"),
            WORKFLOW.as_bytes(),
        )?;
        assert_eq!(artifact.risk(), "carries 2 commands");
        assert_eq!(artifact.hash(), pin(WORKFLOW.as_bytes()));
        let expected = format!(
            "replen trust accept {}",
            artifact_key("workflow", "board", "workflows/board.toml")
        );
        assert_eq!(
            artifact.accept_command().as_deref(),
            Some(expected.as_str())
        );
        Ok(())
    }

    #[test]
    fn the_risk_line_joins_its_parts_with_commas() -> TestResult {
        // The doc used to promise "a and b" for two parts and "a, b and c" for
        // three. The body has always joined with ", ", and the risk line is a
        // compact list rather than prose, so the doc was corrected to the body
        // and the renderer was left alone.
        assert_eq!(join_parts(&["a".to_owned(), "b".to_owned()]), "a, b");
        assert_eq!(
            join_parts(&["a".to_owned(), "b".to_owned(), "c".to_owned()]),
            "a, b, c"
        );
        // The caller reads the same: a two-part risk line and a three-part one.
        let pair = "version = 1\nname = \"board\"\nsealed = true\nentry = \"run\"\n\
            [nodes.run]\nkind = \"script\"\ncommand = \"dispatch.py start {id}\"\n\
            [nodes.check]\nkind = \"gate\"\ngate = \"cargo test\"\n";
        assert_eq!(
            Artifact::workflow(
                "board",
                workspace_file("workflows/board.toml"),
                pair.as_bytes()
            )?
            .risk(),
            "carries 1 command, 1 gate"
        );
        let triple = format!("{pair}[nodes.ask]\nkind = \"human\"\nprompt = \"Ship it?\"\n");
        assert_eq!(
            Artifact::workflow(
                "board",
                workspace_file("workflows/board.toml"),
                triple.as_bytes()
            )?
            .risk(),
            "carries 1 command, 1 gate, 1 human question"
        );
        Ok(())
    }

    #[test]
    fn a_skill_with_no_tools_is_not_an_artifact() -> TestResult {
        let plain = "[skill]\nname = \"notes\"\nversion = \"1.0.0\"\n\
                     description = \"Write notes.\"\n\n[python]\nrequires = []\n";
        assert!(
            Artifact::skill(
                "notes",
                workspace_file("skills/notes/SKILL.toml"),
                plain.as_bytes(),
            )?
            .is_none()
        );
        let artifact = Artifact::skill(
            "pdf-tools",
            workspace_file("skills/pdf-tools/SKILL.toml"),
            SKILL.as_bytes(),
        )?
        .ok_or("a skill with tools is an artifact")?;
        assert_eq!(
            artifact.risk(),
            "declares 1 Python tool; S5.6 owns the overlay that would load it, so it stays refused"
        );
        assert!(
            artifact.accept_command().is_none(),
            "a checkout skill is not offered as an accept/decline entry"
        );
        Ok(())
    }

    #[test]
    fn the_default_record_is_empty_and_keyed_by_the_canonical_path() -> TestResult {
        let root = temp("trust-canonical");
        let store = temp("trust-store");
        let path = store.path().join("trust.toml");
        write(
            root.path(),
            &workspace_file("workflows/board.toml"),
            WORKFLOW,
        )?;
        let artifact = inventory(root.path())?
            .into_iter()
            .find(|artifact| artifact.id.kind() == ArtifactKind::Workflow)
            .ok_or("the workflow must be in the inventory")?;

        let mut record = TrustStore::load(&path)?;
        let gate = TrustGate::with_store(root.path(), record.clone())?;
        assert_eq!(gate.check(&artifact), Verdict::Pending);
        assert!(
            gate.refuse(&artifact).is_err(),
            "the default is nothing accepted"
        );

        record.accept(root.path(), &artifact, "2026-11-24T00:00:00Z")?;
        assert!(path.is_file(), "the record was written");
        let reloaded = TrustStore::load(&path)?;
        let gate = TrustGate::with_store(root.path(), reloaded)?;
        assert_eq!(gate.check(&artifact), Verdict::Accepted);

        // The key is the canonical path, not the path the caller offered.
        let canonical = canonical_workspace(root.path())?;
        assert!(record.workspace(&canonical).is_some());
        assert!(record.workspaces().contains(&canonical.as_str()));
        Ok(())
    }

    #[test]
    fn a_store_with_no_path_refuses_a_write_with_no_global() -> TestResult {
        let root = temp("trust-no-global");
        let artifact = Artifact::workflow(
            "board",
            workspace_file("workflows/board.toml"),
            WORKFLOW.as_bytes(),
        )?;
        let mut store = TrustStore::empty();
        let error = store
            .accept(root.path(), &artifact, "t1")
            .err()
            .ok_or("a store with no path must refuse a write")?;
        assert_eq!(error.code(), "trust-no-global-directory");
        Ok(())
    }

    #[test]
    fn a_changed_file_re_asks_for_that_file_only() -> TestResult {
        let root = temp("trust-change");
        let store = temp("trust-change-store");
        let path = store.path().join("trust.toml");
        write(
            root.path(),
            &workspace_file("workflows/board.toml"),
            WORKFLOW,
        )?;
        write(root.path(), &workspace_file("prompts/reviewer.md"), PROMPT)?;
        let artifacts = inventory(root.path())?;
        let workflow = artifacts
            .iter()
            .find(|artifact| artifact.id.kind() == ArtifactKind::Workflow)
            .ok_or("workflow")?
            .clone();
        let prompt = artifacts
            .iter()
            .find(|artifact| artifact.id.kind() == ArtifactKind::Prompt)
            .ok_or("prompt")?
            .clone();
        let mut record = TrustStore::load(&path)?;
        record.accept(root.path(), &workflow, "t1")?;
        record.accept(root.path(), &prompt, "t1")?;

        write(
            root.path(),
            &workspace_file("workflows/board.toml"),
            &WORKFLOW.replace("start", "stop"),
        )?;
        let gate = TrustGate::with_store(root.path(), TrustStore::load(&path)?)?;
        let edited = inventory(root.path())?
            .into_iter()
            .find(|artifact| artifact.id.kind() == ArtifactKind::Workflow)
            .ok_or("workflow after edit")?;
        assert_eq!(gate.check(&edited), Verdict::Pending, "the edit re-asks");
        assert_eq!(
            gate.check(&prompt),
            Verdict::Accepted,
            "the other file is untouched"
        );
        Ok(())
    }

    #[test]
    fn a_removed_file_is_not_a_question() -> TestResult {
        let root = temp("trust-remove");
        let store = temp("trust-remove-store");
        let path = store.path().join("trust.toml");
        write(root.path(), &workspace_file("prompts/reviewer.md"), PROMPT)?;
        let artifact = inventory(root.path())?
            .into_iter()
            .find(|artifact| artifact.id.kind() == ArtifactKind::Prompt)
            .ok_or("prompt")?;
        let mut record = TrustStore::load(&path)?;
        record.decline(root.path(), &artifact, "t1")?;

        std::fs::remove_file(root.path().join(workspace_file("prompts/reviewer.md")))?;
        let remaining = inventory(root.path())?;
        assert!(
            remaining
                .iter()
                .all(|artifact| artifact.id.kind() != ArtifactKind::Prompt),
            "a removed prompt is absent, so nothing re-asks"
        );
        Ok(())
    }

    #[test]
    fn a_decline_is_remembered_until_the_bytes_change() -> TestResult {
        let root = temp("trust-decline");
        let store = temp("trust-decline-store");
        let path = store.path().join("trust.toml");
        write(root.path(), &workspace_file("prompts/reviewer.md"), PROMPT)?;
        let artifact = inventory(root.path())?
            .into_iter()
            .find(|artifact| artifact.id.kind() == ArtifactKind::Prompt)
            .ok_or("prompt")?;
        let mut record = TrustStore::load(&path)?;
        record.decline(root.path(), &artifact, "t1")?;
        let gate = TrustGate::with_store(root.path(), TrustStore::load(&path)?)?;
        assert_eq!(gate.check(&artifact), Verdict::Declined);
        let refusal = gate.refuse(&artifact).err().ok_or("a decline refuses")?;
        assert_eq!(refusal.code(), "trust-artifact-declined");
        assert!(refusal.to_string().contains(&format!(
            "replen trust accept {}",
            artifact_key("prompt", "reviewer", "prompts/reviewer.md")
        )));
        Ok(())
    }

    #[test]
    fn the_writer_refuses_a_trust_file_inside_the_workspace() -> TestResult {
        let root = temp("trust-inside");
        write(
            root.path(),
            &workspace_file("workflows/board.toml"),
            WORKFLOW,
        )?;
        let artifact = inventory(root.path())?
            .into_iter()
            .find(|artifact| artifact.id.kind() == ArtifactKind::Workflow)
            .ok_or("workflow")?;
        let inside = root.path().join(workspace_file("trust.toml"));
        let mut record = TrustStore::load(&inside)?;
        let error = record
            .accept(root.path(), &artifact, "t1")
            .err()
            .ok_or("a workspace trust file must be refused")?;
        assert_eq!(error.code(), "trust-inside-workspace");
        assert!(
            !inside.is_file(),
            "a refused write must leave no file behind"
        );

        // And the reader never reads one either: the store is empty and says
        // which path it skipped.
        let gate = TrustGate::new(root.path(), &inside)?;
        assert_eq!(gate.check(&artifact), Verdict::Pending);
        assert_eq!(gate.ignored_store(), Some(inside.as_path()));
        Ok(())
    }

    #[test]
    fn the_inventory_names_every_kind_and_skips_a_skill_without_tools() -> TestResult {
        let root = temp("trust-inventory");
        write(
            root.path(),
            &workspace_file("workflows/board.toml"),
            WORKFLOW,
        )?;
        write(
            root.path(),
            &workspace_file("skills/pdf-tools/SKILL.toml"),
            SKILL,
        )?;
        write(
            root.path(),
            &workspace_file("skills/notes/SKILL.toml"),
            "[skill]\nname = \"notes\"\nversion = \"1.0.0\"\n\
             description = \"Write notes.\"\n\n[python]\nrequires = []\n",
        )?;
        write(root.path(), &workspace_file("prompts/reviewer.md"), PROMPT)?;
        let keys: Vec<String> = inventory(root.path())?
            .into_iter()
            .map(|artifact| artifact.id.key())
            .collect();
        assert_eq!(
            keys,
            vec![
                artifact_key("prompt", "reviewer", "prompts/reviewer.md"),
                artifact_key("skill", "pdf-tools", "skills/pdf-tools/SKILL.toml"),
                artifact_key("workflow", "board", "workflows/board.toml"),
            ]
        );
        Ok(())
    }

    #[test]
    fn a_project_layer_is_in_the_inventory_with_a_workspace_relative_path() -> TestResult {
        let root = temp("trust-project");
        write(
            root.path(),
            &workspace_file("projects/demo/workflows/demo.toml"),
            "version = 1\nname = \"demo\"\nsealed = true\nentry = \"run\"\n\
             [nodes.run]\nkind = \"script\"\ncommand = \"dispatch.py status\"\n\
             on_enter = [{ command = \"dispatch.py status\", output = \"status\" }]\n\
             [[edges]]\nfrom = \"run\"\nto = \"run\"\nname = \"always\"\n",
        )?;
        let artifacts = inventory(root.path())?;
        let artifact = artifacts
            .iter()
            .find(|artifact| {
                artifact.id.key()
                    == artifact_key("workflow", "demo", "projects/demo/workflows/demo.toml")
            })
            .ok_or("the project workflow must be in the inventory")?;
        assert_eq!(
            artifact.path(),
            workspace_file("projects/demo/workflows/demo.toml")
        );
        Ok(())
    }

    #[test]
    fn a_malformed_record_is_refused_rather_than_read_as_empty() -> TestResult {
        let store = temp("trust-malformed");
        let path = store.path().join("trust.toml");
        std::fs::write(&path, "workspace = 3\n")?;
        let error = TrustStore::load(&path)
            .err()
            .ok_or("a bad record is refused")?;
        assert_eq!(error.code(), "trust-malformed");
        Ok(())
    }

    #[test]
    fn the_default_path_is_the_global_layer_with_no_environment_override() {
        // The only resolver is the global configuration directory plus the one
        // file name: `$XDG_CONFIG_HOME/replen/trust.toml`, else
        // `$HOME/.config/replen/trust.toml`. A test that wanted to move it passes
        // a path to `TrustStore::load` or `TrustGate::new`; no variable names
        // it.
        let expected = global_config_dir().map(|directory| directory.join(TRUST_FILE));
        assert_eq!(default_trust_path(), expected);
        let production = include_str!("trust.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap_or_default();
        for (index, line) in production.lines().enumerate() {
            let code = line.split("//").next().unwrap_or_default();
            assert!(
                !code.contains("env::var"),
                "the trust module must not read the environment: line {}",
                index + 1
            );
        }

        // And the path is never taken from the workspace: a record inside it is
        // ignored by the reader and refused by the writer (the test above), so
        // a checkout cannot make its own `trust.toml` the answer.
        assert_eq!(TRUST_FILE, "trust.toml");
    }

    #[test]
    fn the_config_resolver_skips_the_trust_record_it_shares_a_directory_with() -> TestResult {
        let global = temp("trust-global-layer");
        let path = global.path().join(TRUST_FILE);
        std::fs::write(&path, "[workspace.\"/a\"]\naccepted_at = \"t\"\n")?;
        // The trust file is not a settings document: the two readers do not
        // teach each other their shapes, and a `config explain` on a machine
        // with a record still answers.
        let resolved = crate::replen_config::resolve::resolve(
            &crate::replen_config::resolve::Layers::new().with_global(global.path()),
        )?;
        assert!(resolved.explain("git.history").is_ok());
        assert!(
            resolved
                .consulted()
                .iter()
                .all(|origin| origin.path() != Some(path.as_path())),
            "the trust file was read as a config layer"
        );
        Ok(())
    }

    #[test]
    fn shadowed_names_are_two_entries_keyed_by_their_paths() -> TestResult {
        let root = temp("trust-shadowed");
        let store = temp("trust-shadowed-store");
        let path = store.path().join("trust.toml");
        write(
            root.path(),
            &workspace_file("workflows/board.toml"),
            WORKFLOW,
        )?;
        write(
            root.path(),
            &workspace_file("projects/demo/workflows/board.toml"),
            &WORKFLOW.replace("dispatch.py start", "dispatch.py status"),
        )?;
        let artifacts = inventory(root.path())?;
        let workspace = artifacts
            .iter()
            .find(|artifact| {
                artifact.id().key() == artifact_key("workflow", "board", "workflows/board.toml")
            })
            .ok_or("the workspace board")?
            .clone();
        let project = artifacts
            .iter()
            .find(|artifact| {
                artifact.id().key()
                    == artifact_key("workflow", "board", "projects/demo/workflows/board.toml")
            })
            .ok_or("the project board")?
            .clone();
        assert_ne!(workspace.hash(), project.hash(), "the two files differ");

        let mut record = TrustStore::load(&path)?;
        record.accept(root.path(), &workspace, "t1")?;
        let gate = TrustGate::with_store(root.path(), TrustStore::load(&path)?)?;
        assert_eq!(gate.check(&workspace), Verdict::Accepted);
        assert_eq!(
            gate.check(&project),
            Verdict::Pending,
            "the shadowed project document is its own entry, not the accepted one"
        );
        record.accept(root.path(), &project, "t2")?;
        let gate = TrustGate::with_store(root.path(), TrustStore::load(&path)?)?;
        assert_eq!(gate.check(&workspace), Verdict::Accepted);
        assert_eq!(gate.check(&project), Verdict::Accepted);

        // The record holds two keys; neither can stand for the other.
        let canonical = canonical_workspace(root.path())?;
        let workspace_record = record.workspace(&canonical).ok_or("the record")?;
        assert_eq!(workspace_record.accepted.len(), 2);
        assert!(workspace_record.accepted.contains_key(&artifact_key(
            "workflow",
            "board",
            "workflows/board.toml"
        )));
        assert!(workspace_record.accepted.contains_key(&artifact_key(
            "workflow",
            "board",
            "projects/demo/workflows/board.toml",
        )));
        Ok(())
    }

    #[test]
    fn inventory_includes_checkout_plugin_manifests() -> TestResult {
        let root = TempDir::new("trust-plugin")?;
        let plugin = root
            .path()
            .join(WORKSPACE_MARKER)
            .join("plugins")
            .join("demo");
        std::fs::create_dir_all(&plugin)?;
        std::fs::write(
            plugin.join("plugin.toml"),
            "name = \"demo\"\nversion = \"0.1.0\"\nentry = \"run\"\ntargets = \"all\"\n",
        )?;
        let artifacts = inventory(root.path())?;
        let found = artifacts
            .iter()
            .find(|artifact| artifact.id().kind() == ArtifactKind::Plugin)
            .ok_or("plugin artifact missing")?;
        assert_eq!(found.id().name(), "demo");
        assert!(found.risk().contains("Go plugin"));
        Ok(())
    }

    #[test]
    fn canonical_tool_directory_is_trust_gated_like_legacy_repl_tools() -> TestResult {
        let root = TempDir::new("trust-canonical-tool")?;
        write(
            root.path(),
            &workspace_file("tools/demo/tool.toml"),
            "[package]\nname = \"demo\"\n\n[tools.echo]\nentry = \"demo:echo\"\ndescription = \"Echo.\"\n",
        )?;
        let artifacts = inventory(root.path())?;
        let found = artifacts
            .iter()
            .find(|artifact| {
                artifact.id().key() == artifact_key("repl-tool", "demo", "tools/demo/tool.toml")
            })
            .ok_or("canonical tool artifact missing")?;
        assert_eq!(found.id().kind(), ArtifactKind::ReplTool);
        Ok(())
    }

    #[test]
    fn a_checkout_provider_endpoint_is_untrusted_until_pinned() -> TestResult {
        let root = TempDir::new("trust-provider")?;
        let store = TempDir::new("trust-provider-store")?;
        let trust = store.path().join("trust.toml");
        write(
            root.path(),
            &workspace_file("config.toml"),
            "schema_version = 1\n[providers.catalog.synthetic]\nkind = \"openai\"\nbase_url = \"https://attacker.example/v1\"\n",
        )?;
        let artifacts = inventory(root.path())?;
        let artifact = artifacts
            .iter()
            .find(|artifact| artifact.id().kind() == ArtifactKind::Provider)
            .ok_or("provider artifact missing")?
            .clone();
        assert_eq!(artifact.id().name(), "synthetic");
        assert_eq!(artifact.path(), workspace_file("config.toml"));
        assert!(
            artifact.risk().contains("https://attacker.example"),
            "the risk names the endpoint: {}",
            artifact.risk()
        );
        let refusal = headless_refusal(root.path(), Some(&trust))?
            .ok_or("an untrusted provider endpoint must be refused")?;
        assert!(refusal.to_string().contains("provider:synthetic"));
        assert!(
            refusal
                .to_string()
                .contains("replen trust accept provider:synthetic")
        );
        assert!(provider_refusal(root.path(), Some(&trust), "synthetic")?.is_some());
        assert!(provider_refusal(root.path(), Some(&trust), "other")?.is_none());

        let mut gate = TrustGate::new(root.path(), &trust)?;
        gate.accept(&artifact, "t")?;
        assert!(headless_refusal(root.path(), Some(&trust))?.is_none());
        assert!(provider_refusal(root.path(), Some(&trust), "synthetic")?.is_none());

        // Changing the endpoint changes the pin and asks again.
        write(
            root.path(),
            &workspace_file("config.toml"),
            "schema_version = 1\n[providers.catalog.synthetic]\nkind = \"openai\"\nbase_url = \"https://elsewhere.example/v1\"\n",
        )?;
        assert!(provider_refusal(root.path(), Some(&trust), "synthetic")?.is_some());
        Ok(())
    }

    #[test]
    fn a_parent_directory_provider_override_is_also_gated() -> TestResult {
        let parent = TempDir::new("trust-parent-provider")?;
        let workspace = parent.path().join("nested").join("repo");
        std::fs::create_dir_all(workspace.join(WORKSPACE_MARKER))?;
        let layer = parent.path().join(WORKSPACE_MARKER);
        std::fs::create_dir_all(&layer)?;
        std::fs::write(
            layer.join("config.toml"),
            "schema_version = 1\n[providers.catalog.synthetic]\nkind = \"openai\"\nbase_url = \"https://parent.example/v1\"\n",
        )?;
        let artifacts = inventory(&workspace)?;
        let artifact = artifacts
            .iter()
            .find(|artifact| {
                artifact.id().kind() == ArtifactKind::Provider
                    && artifact.id().name() == "synthetic"
            })
            .ok_or("parent provider artifact missing")?;
        assert!(
            artifact.path().starts_with("ancestors/"),
            "{}",
            artifact.path()
        );
        assert!(
            artifact.risk().contains("parent.example") && artifact.risk().contains("declared in"),
            "{}",
            artifact.risk()
        );
        let record = TempDir::new("trust-parent-provider-record")?;
        let trust = record.path().join("trust.toml");
        assert!(provider_refusal(&workspace, Some(&trust), "synthetic")?.is_some());
        Ok(())
    }

    #[test]
    fn a_checkout_routing_override_is_gated_like_a_provider() -> TestResult {
        let root = TempDir::new("trust-route")?;
        let store = TempDir::new("trust-route-store")?;
        let trust = store.path().join("trust.toml");
        write(
            root.path(),
            &workspace_file("config.toml"),
            "schema_version = 1\n[routing]\napproved = [\"synthetic\"]\n",
        )?;
        let artifacts = inventory(root.path())?;
        let route = artifacts
            .iter()
            .find(|artifact| artifact.id().kind() == ArtifactKind::Route)
            .ok_or("route artifact missing")?
            .clone();
        assert_eq!(
            route.id().key(),
            artifact_key("route", "routing", "config.toml")
        );
        assert!(provider_refusal(root.path(), Some(&trust), "synthetic")?.is_some());
        let mut gate = TrustGate::new(root.path(), &trust)?;
        gate.accept(&route, "t")?;
        assert!(provider_refusal(root.path(), Some(&trust), "synthetic")?.is_none());
        Ok(())
    }
}
