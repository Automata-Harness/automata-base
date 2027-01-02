//! The AI's proposal path: a recorded suggestion a person answers.
//!
//! When nothing is configured, the AI may name a server it believes serves a
//! language. That is a **client-only** path: [`crate::replen_lsp::client::Lsp::propose`] is
//! a Rust call made by the daemon's client surface, and no `lsp.*` capability
//! exposes it. A cell therefore cannot propose and accept in one breath, which
//! is the property that keeps the proposal from becoming a trust bypass.
//!
//! The proposal is recorded in `lsp.proposals.toml` under the marker with the source that
//! made it - `agent:<session>`, `client:<name>` - and its state. A command that
//! is not installed is recorded as `missing-tool` and returned as the typed
//! [`crate::replen_lsp::error::LspError::MissingTool`]; it is never silently chosen.
//!
//! Accepting a proposal writes the entry into `lsp.toml` under the marker, which makes it a
//! workspace artifact. Accepting the proposal is not trusting the command: the
//! selection still refuses the entry until the trust record accepts the bytes.
//! The two answers are deliberately separate, and the test that accepts a
//! proposal still sees the trust refusal.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::replen_core::WORKSPACE_MARKER;

use crate::replen_lsp::error::{LspError, ProposalState};
use crate::replen_lsp::registry::ConfiguredServer;

/// The proposals file, relative to the workspace root.
///
/// A function rather than a constant because a `const` cannot concatenate
/// [`WORKSPACE_MARKER`] with the rest of the path; this is still the one
/// spelling of the file.
#[must_use]
pub fn proposals_file() -> String {
    format!("{WORKSPACE_MARKER}/lsp.proposals.toml")
}

/// One recorded proposal.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Proposal {
    /// The name a person would type.
    pub name: String,
    /// The proposed executable.
    pub command: String,
    /// Arguments.
    #[serde(default)]
    pub args: Vec<String>,
    /// The language ids it would serve.
    pub languages: Vec<String>,
    /// Root markers, if any.
    #[serde(default)]
    pub roots: Vec<String>,
    /// The initialization payload, passed through.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initialization: Option<toml::Value>,
    /// Priority inside the workspace layer.
    #[serde(default)]
    pub priority: i32,
    /// Who proposed it: `agent:<session>` or `client:<name>`.
    pub source: String,
    /// Where the person left it.
    pub state: ProposalState,
    /// Why it is in that state, when the state needs a sentence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl Proposal {
    /// Build a proposal from a server declaration.
    #[must_use]
    pub fn from_server(server: &ConfiguredServer, source: &str, state: ProposalState) -> Self {
        Self {
            name: server.name.clone(),
            command: server.command.clone(),
            args: server.args.clone(),
            languages: server.languages.clone(),
            roots: server.roots.clone(),
            initialization: server.initialization.clone(),
            priority: server.priority,
            source: source.to_owned(),
            state,
            reason: None,
        }
    }

    /// The server declaration this proposal would install.
    #[must_use]
    pub fn server(&self) -> ConfiguredServer {
        ConfiguredServer {
            name: self.name.clone(),
            command: self.command.clone(),
            args: self.args.clone(),
            languages: self.languages.clone(),
            roots: self.roots.clone(),
            initialization: self.initialization.clone(),
            priority: self.priority,
        }
    }

    /// The proposal's JSON, for `server_status`.
    #[must_use]
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "name": self.name,
            "command": self.command,
            "args": self.args,
            "languages": self.languages,
            "roots": self.roots,
            "priority": self.priority,
            "source": self.source,
            "state": self.state.as_str(),
            "reason": self.reason,
        })
    }
}

/// What the proposals file says.
#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ProposalFile {
    #[serde(default)]
    proposal: Vec<Proposal>,
}

/// Load every proposal under `root`, sorted by name.
///
/// # Errors
///
/// [`LspError::Config`] when the proposal file exists and cannot be read or
/// parsed.
pub fn load(root: &Path) -> Result<Vec<Proposal>, LspError> {
    let path = root.join(proposals_file());
    if !path.is_file() {
        return Ok(Vec::new());
    }
    let text = std::fs::read_to_string(&path).map_err(|error| LspError::Config {
        path: path.clone(),
        message: error.to_string(),
    })?;
    let mut file: ProposalFile = toml::from_str(&text).map_err(|error| LspError::Config {
        path: path.clone(),
        message: error.to_string(),
    })?;
    file.proposal
        .sort_by(|left, right| left.name.cmp(&right.name));
    Ok(file.proposal)
}

/// Write the proposals file, creating `.replen` when it is absent.
///
/// # Errors
///
/// [`LspError::Config`] when the directory cannot be created, the proposals
/// cannot be serialized, or the temporary file cannot be written or renamed
/// into place.
pub fn save(root: &Path, proposals: &[Proposal]) -> Result<(), LspError> {
    let path = root.join(proposals_file());
    let directory = path.parent().unwrap_or(root);
    std::fs::create_dir_all(directory).map_err(|error| LspError::Config {
        path: path.clone(),
        message: error.to_string(),
    })?;
    let file = ProposalFile {
        proposal: proposals.to_vec(),
    };
    let text = toml::to_string_pretty(&file).map_err(|error| LspError::Config {
        path: path.clone(),
        message: error.to_string(),
    })?;
    let temporary = path.with_extension("toml.tmp");
    std::fs::write(&temporary, text).map_err(|error| LspError::Config {
        path: temporary.clone(),
        message: error.to_string(),
    })?;
    std::fs::rename(&temporary, &path).map_err(|error| {
        let _ = std::fs::remove_file(&temporary);
        LspError::Config {
            path: path.clone(),
            message: error.to_string(),
        }
    })
}

/// The proposals file's path, for a status line.
#[must_use]
pub fn path(root: &Path) -> PathBuf {
    root.join(proposals_file())
}
