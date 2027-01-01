//! The typed refusals this crate answers with.
//!
//! An LSP failure is not one thing. "No server is configured for this
//! language", "the configured command is not installed", "the workspace entry
//! is not trusted", "the server answered an error" and "the transport died"
//! need different reactions from a caller, and a model that receives only
//! `tool.failed` has to read English to tell them apart. Each variant below
//! carries its own stable `lsp-*` spelling, so `server_status` and a refusal
//! agree, and the capability surface can put the spelling in `details` beside
//! the candidates that lost.
//!
//! The crate does not add rows to `docs/errors.md`'s closed set. A capability
//! call still crosses the bridge as one of that set's codes - `tool.failed`, or
//! `trust.not_accepted` when the trust record is the thing that refused - and
//! the LSP spelling travels in the structured detail, where a caller branches
//! on it. The closed set belongs to `replen-errors` and an item that does not own
//! that crate must not widen it.

use std::fmt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::replen_lsp::selection::Candidate;

/// A refusal from the registry, the trust gate, the transport or a server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LspError {
    /// No entry serves the language, or every entry that serves it lost.
    NoServer {
        /// The language that was asked about.
        language: String,
        /// Every candidate, with why it was not used.
        candidates: Vec<Candidate>,
    },
    /// A command the configuration or the proposal needs is not on `PATH`.
    MissingTool {
        /// The entry that needs it, when the entry has a name.
        server: Option<String>,
        /// The command that could not be found.
        command: String,
        /// The config entry a person adds, or the command to install.
        override_flag: String,
    },
    /// An explicit request named a server this language does not have.
    UnknownServer {
        /// The name that was requested.
        name: String,
        /// The language that was asked about.
        language: String,
        /// The servers that do serve the language, sorted.
        known: Vec<String>,
    },
    /// `lsp.toml` under the marker or the global layer does not fit the registry schema.
    Config {
        /// The file.
        path: PathBuf,
        /// The parser's message.
        message: String,
    },
    /// A workspace entry is not accepted by the trust record.
    TrustRefused {
        /// The artifact identity, `lsp:<name>@<marker>/lsp.toml`.
        artifact: String,
        /// The refusal's sentence, with the command that fixes it.
        reason: String,
    },
    /// The server process could not be started.
    Spawn {
        /// The entry.
        server: String,
        /// The command.
        command: String,
        /// What the operating system said, and the server's stderr tail.
        message: String,
    },
    /// The transport died while a request was in flight.
    Transport {
        /// The method being answered, or `handshake`.
        method: String,
        /// What the reader saw.
        message: String,
    },
    /// The server did not answer within the request's bound.
    Timeout {
        /// The method.
        method: String,
        /// The bound, in milliseconds.
        ms: u64,
    },
    /// The server is still indexing and did not become ready in time.
    NotReady {
        /// The method that waited for readiness.
        method: String,
        /// How long the wait was bounded, in milliseconds.
        waited_ms: u64,
    },
    /// A deferred request was cancelled before the server answered.
    ///
    /// The server may ignore `$/cancelRequest`; what makes this terminal is the
    /// wait's own cancellation check, which stops a cancelled job from being
    /// restarted and retried as if the server had failed.
    Cancelled {
        /// The method that was being answered.
        method: String,
    },
    /// The server answered the request with a JSON-RPC error.
    ServerError {
        /// The method.
        method: String,
        /// The server's numeric code.
        code: i64,
        /// The server's message.
        message: String,
    },
    /// A server restarted more often than the configured bound allows.
    RestartExhausted {
        /// The entry.
        server: String,
        /// How many restarts were attempted.
        attempts: usize,
    },
    /// The server's frame was not the JSON-RPC shape LSP defines.
    Protocol {
        /// What was wrong.
        message: String,
    },
    /// A path is outside the workspace or is not a file.
    Path {
        /// The path.
        path: PathBuf,
        /// What was wrong.
        message: String,
    },
    /// The named proposal does not exist.
    UnknownProposal {
        /// The name.
        name: String,
    },
    /// The workspace has no language-server client to ask.
    ///
    /// This is the write path's answer when a host detached the client (a
    /// test, or a caller that builds its own `Workspace`) and the client could
    /// not be resolved: the write succeeded, and what it broke is *unknown*
    /// rather than clean.
    NoClient {
        /// The workspace root.
        workspace: PathBuf,
    },
    /// A configured server already serves the proposal's language.
    AlreadyConfigured {
        /// The language.
        language: String,
        /// The entry that already serves it.
        server: String,
    },
    /// clang-tidy's compilation database is missing, invalid, or has no entry
    /// for the file.
    TidyInput {
        /// The database that could not answer.
        path: PathBuf,
        /// What was wrong with it, and the fix when there is one.
        message: String,
    },
    /// clang-tidy ran and failed without producing a diagnostic.
    TidyFailed {
        /// The command that ran.
        command: String,
        /// The exit status.
        status: String,
        /// The tool's own message.
        message: String,
    },
    /// A name is not in the binding relation at all.
    ///
    /// An empty answer is a claim that the relation holds nothing for the
    /// name; this refusal is the truth when the relation does not hold the
    /// name. The two are different answers and a caller branches on them.
    UnknownSymbol {
        /// The name that was asked about.
        name: String,
        /// What kind of name it was: `C++ symbol` or `binding`.
        role: &'static str,
    },
    /// The graph's test selection is not the shape the test map reads.
    ///
    /// The alternative is to read a member this crate cannot find as an empty
    /// list, and an empty list is the claim that no test runs - about an answer
    /// nobody could read. The refusal names the member instead.
    TestMapInput {
        /// The member that was missing or malformed.
        member: String,
        /// What was expected of it.
        message: String,
    },
}

impl LspError {
    /// The stable spelling a caller branches on.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::NoServer { .. } => "lsp-no-server",
            Self::MissingTool { .. } => "lsp-missing-tool",
            Self::UnknownServer { .. } => "lsp-unknown-server",
            Self::Config { .. } => "lsp-config",
            Self::TrustRefused { .. } => "lsp-trust-refused",
            Self::Spawn { .. } => "lsp-spawn",
            Self::Transport { .. } => "lsp-transport",
            Self::Timeout { .. } => "lsp-timeout",
            Self::NotReady { .. } => "lsp-not-ready",
            Self::Cancelled { .. } => "lsp-cancelled",
            Self::ServerError { .. } => "lsp-server-error",
            Self::RestartExhausted { .. } => "lsp-restart-exhausted",
            Self::Protocol { .. } => "lsp-protocol",
            Self::Path { .. } => "lsp-path",
            Self::UnknownProposal { .. } => "lsp-unknown-proposal",
            Self::NoClient { .. } => "lsp-no-client",
            Self::AlreadyConfigured { .. } => "lsp-already-configured",
            Self::TidyInput { .. } => "lsp-tidy-input",
            Self::TidyFailed { .. } => "lsp-tidy-failed",
            Self::UnknownSymbol { .. } => "lsp-unknown-symbol",
            Self::TestMapInput { .. } => "lsp-test-map-input",
        }
    }

    /// Whether the same call may succeed after a restart or a new selection.
    #[must_use]
    pub const fn retryable(&self) -> bool {
        matches!(
            self,
            Self::Transport { .. }
                | Self::Timeout { .. }
                | Self::NotReady { .. }
                | Self::Spawn { .. }
                | Self::RestartExhausted { .. }
        )
    }

    /// The structured detail a refusal carries.
    ///
    /// The candidates are the whole point of `lsp-no-server`: a caller that
    /// reads only one sentence learns what to install or where to configure it,
    /// and a caller that reads the detail learns why every other candidate was
    /// not the one.
    #[must_use]
    pub fn details(&self) -> Value {
        match self {
            Self::NoServer {
                language,
                candidates,
            } => json!({
                "language": language,
                "candidates": candidates,
            }),
            Self::MissingTool {
                server,
                command,
                override_flag,
            } => json!({
                "server": server,
                "command": command,
                "override": override_flag,
            }),
            Self::UnknownServer {
                name,
                language,
                known,
            } => json!({
                "server": name,
                "language": language,
                "known": known,
            }),
            Self::Config { path, message }
            | Self::Path { path, message }
            | Self::TidyInput { path, message } => json!({
                "path": path.display().to_string(),
                "message": message,
            }),
            Self::TrustRefused { artifact, reason } => json!({
                "artifact": artifact,
                "reason": reason,
            }),
            Self::Spawn {
                server,
                command,
                message,
            } => json!({
                "server": server,
                "command": command,
                "message": message,
            }),
            Self::Transport { method, message } => json!({
                "method": method,
                "message": message,
            }),
            Self::Timeout { method, ms } => json!({
                "method": method,
                "timeout_ms": ms,
            }),
            Self::NotReady { method, waited_ms } => json!({
                "method": method,
                "waited_ms": waited_ms,
            }),
            Self::Cancelled { method } => json!({"method": method}),
            Self::ServerError {
                method,
                code,
                message,
            } => json!({
                "method": method,
                "code": code,
                "message": message,
            }),
            Self::RestartExhausted { server, attempts } => json!({
                "server": server,
                "attempts": attempts,
            }),
            Self::Protocol { message } => json!({"message": message}),
            Self::UnknownProposal { name } => json!({"proposal": name}),
            Self::NoClient { workspace } => json!({
                "workspace": workspace.display().to_string(),
            }),
            Self::AlreadyConfigured { language, server } => json!({
                "language": language,
                "server": server,
            }),
            Self::TidyFailed {
                command,
                status,
                message,
            } => json!({
                "command": command,
                "status": status,
                "message": message,
            }),
            Self::UnknownSymbol { name, role } => json!({
                "name": name,
                "role": role,
            }),
            Self::TestMapInput { member, message } => json!({
                "member": member,
                "message": message,
            }),
        }
    }
}

impl fmt::Display for LspError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoServer {
                language,
                candidates,
            } => fmt_no_server(f, language, candidates),
            Self::MissingTool {
                server,
                command,
                override_flag,
            } => fmt_missing_tool(f, server.as_deref(), command, override_flag),
            Self::UnknownServer {
                name,
                language,
                known,
            } => fmt_unknown_server(f, name, language, known),
            Self::Config { path, message } => fmt_config(f, path, message),
            Self::TrustRefused { artifact, reason } => {
                write!(f, "`{artifact}` is refused: {reason}")
            }
            Self::Spawn {
                server,
                command,
                message,
            } => write!(
                f,
                "the server `{server}` (`{command}`) could not be started: {message}"
            ),
            Self::Transport { method, message } => {
                write!(
                    f,
                    "the language server transport died answering `{method}`: {message}"
                )
            }
            Self::Timeout { method, ms } => {
                write!(
                    f,
                    "the language server did not answer `{method}` within {ms} ms"
                )
            }
            Self::NotReady { method, waited_ms } => {
                write!(
                    f,
                    "the language server was still indexing and could not answer `{method}` within \
                     {waited_ms} ms; retry after it settles"
                )
            }
            Self::Cancelled { method } => {
                write!(f, "the `{method}` request was cancelled")
            }
            Self::ServerError {
                method,
                code,
                message,
            } => write!(
                f,
                "the language server refused `{method}` with {code}: {message}"
            ),
            Self::RestartExhausted { server, attempts } => write!(
                f,
                "the server `{server}` restarted {attempts} times without answering; the bound \
                 is spent"
            ),
            Self::Protocol { message } => {
                write!(f, "the language server sent a malformed frame: {message}")
            }
            Self::Path { path, message } => {
                write!(
                    f,
                    "{} is not a usable source file: {message}",
                    path.display()
                )
            }
            Self::UnknownProposal { name } => {
                write!(f, "no LSP proposal named `{name}` is recorded")
            }
            Self::NoClient { workspace } => fmt_no_client(f, workspace),
            Self::AlreadyConfigured { language, server } => write!(
                f,
                "`{language}` already has the configured server `{server}`; change that entry \
                 instead of proposing another"
            ),
            Self::TidyInput { path, message } => {
                write!(
                    f,
                    "clang-tidy cannot read the unit from {}: {message}",
                    path.display()
                )
            }
            Self::TidyFailed {
                command,
                status,
                message,
            } => write!(
                f,
                "clang-tidy (`{command}`) failed with {status} without a diagnostic: {message}"
            ),
            Self::UnknownSymbol { name, role } => fmt_unknown_symbol(f, name, role),
            Self::TestMapInput { member, message } => fmt_test_map_input(f, member, message),
        }
    }
}

impl std::error::Error for LspError {}

/// The invalid-registry refusal, kept out of `Display::fmt`.
fn fmt_config(f: &mut fmt::Formatter<'_>, path: &Path, message: &str) -> fmt::Result {
    write!(
        f,
        "{} is not a valid LSP registry: {message}",
        path.display()
    )
}

/// The `no server` refusal, naming every candidate and why it lost.
fn fmt_no_server(
    f: &mut fmt::Formatter<'_>,
    language: &str,
    candidates: &[Candidate],
) -> fmt::Result {
    write!(f, "no language server for `{language}`")?;
    if candidates.is_empty() {
        return write!(
            f,
            ": no entry serves it; add a `[[server]]` entry to `lsp.toml` under the marker"
        );
    }
    write!(f, ": ")?;
    for (index, candidate) in candidates.iter().enumerate() {
        if index > 0 {
            write!(f, "; ")?;
        }
        write!(
            f,
            "`{}` {} ({})",
            candidate.name, candidate.status, candidate.reason
        )?;
    }
    Ok(())
}

/// The `no client` refusal, saying what its absence means.
fn fmt_no_client(f: &mut fmt::Formatter<'_>, workspace: &Path) -> fmt::Result {
    write!(
        f,
        "no language-server client is attached to {}; what the write broke is unknown, not \
         clean",
        workspace.display()
    )
}

/// The `missing tool` refusal, naming the entry and the fix.
fn fmt_missing_tool(
    f: &mut fmt::Formatter<'_>,
    server: Option<&str>,
    command: &str,
    override_flag: &str,
) -> fmt::Result {
    if let Some(server) = server {
        write!(f, "the server `{server}` needs ")?;
    } else {
        write!(f, "the proposed server needs ")?;
    }
    write!(
        f,
        "`{command}`, which is not on PATH; install it or add {override_flag} to `lsp.toml` under the marker"
    )
}

/// The `unknown server` refusal, naming the servers that do serve the language.
fn fmt_unknown_server(
    f: &mut fmt::Formatter<'_>,
    name: &str,
    language: &str,
    known: &[String],
) -> fmt::Result {
    write!(
        f,
        "no server named `{name}` serves `{language}`; the servers that do are {}",
        if known.is_empty() {
            "none".to_owned()
        } else {
            known
                .iter()
                .map(|name| format!("`{name}`"))
                .collect::<Vec<String>>()
                .join(", ")
        }
    )
}

/// The `unknown symbol` refusal, naming the name and what kind it was.
fn fmt_unknown_symbol(f: &mut fmt::Formatter<'_>, name: &str, role: &str) -> fmt::Result {
    write!(
        f,
        "no {role} named `{name}` is in the binding relation: the scanned sources define \
         no such name and no registration declares it"
    )
}

/// The `test map input` refusal, naming the member that was not the graph's.
fn fmt_test_map_input(f: &mut fmt::Formatter<'_>, member: &str, message: &str) -> fmt::Result {
    write!(
        f,
        "the graph's test selection is not the shape the test map reads: `{member}` {message}"
    )
}

/// A proposal's state, as the proposal file records it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProposalState {
    /// The AI recorded it; a person has not answered.
    Proposed,
    /// A person accepted it and it was written into `lsp.toml` under the marker.
    Accepted,
    /// A person accepted it with a different command.
    Overridden,
    /// The proposed command is not installed.
    MissingTool,
    /// A person declined it.
    Refused,
}

impl ProposalState {
    /// The word the proposal file and `server_status` use.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Proposed => "proposed",
            Self::Accepted => "accepted",
            Self::Overridden => "overridden",
            Self::MissingTool => "missing-tool",
            Self::Refused => "refused",
        }
    }
}

impl fmt::Display for ProposalState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}
