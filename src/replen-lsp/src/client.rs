//! The LSP client: selection, sessions, the request surface and proposals.
//!
//! [`Lsp`] owns one workspace's sessions. A session is keyed by
//! `(language, server)` and reused until it is idle or dead; the workspace is
//! fixed when the client is built, so the same type cannot accidentally answer
//! for a second checkout. A request goes through `Lsp::perform`, which is the
//! one place a selection becomes a process, a transport death becomes a restart
//! and a failed candidate becomes a reported fallback.
//!
//! # No backend is guessed from a path
//!
//! Every method takes the language id explicitly. The registry maps that id to
//! the servers that declare it; nothing looks at a file's extension. A caller
//! that does not know the language gets a typed refusal rather than a plausible
//! wrong server, and a path with an extension the registry never named is not
//! evidence of anything.
//!
//! # Positions
//!
//! The public requests take 1-based `line` and `character`. [`crate::replen_lsp::session`]
//! writes the zero-based position LSP expects, and [`crate::replen_lsp::normalize`] turns
//! every answer back. The conversion is in those two modules and nowhere else.
//!
//! # Proposals are not capabilities
//!
//! [`Lsp::propose`], [`Lsp::accept_proposal`] and their siblings are Rust calls
//! for a client surface. No `lsp.*` capability exposes them, so a cell cannot
//! record a proposal and accept it in the same breath. An accepted proposal is
//! written into `lsp.toml` under the marker and still refused by the trust gate until a
//! person accepts those bytes; accepting the idea and trusting the command are
//! two answers.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::replen_config::{Artifact, TrustGate};
use crate::replen_kernel::capability::JobBackend;

use crate::replen_lsp::error::{LspError, ProposalState};
use crate::replen_lsp::normalize;
use crate::replen_lsp::proposal::{self, Proposal};
use crate::replen_lsp::registry::{
    ConfiguredServer, Layer, Registry, command_on_path, workspace_file,
};
use crate::replen_lsp::rpc::RequestCancel;
use crate::replen_lsp::selection::{self, Selection};
use crate::replen_lsp::session::{Session, SessionConfig};

/// The process-wide cache behind [`Lsp::shared`].
static SHARED: OnceLock<Mutex<BTreeMap<PathBuf, Arc<Lsp>>>> = OnceLock::new();

/// The cancellation handle a deferred `ai.lsp` call registers with its job.
///
/// A server may ignore `$/cancelRequest`, so this is the request's early stop,
/// not a guarantee: the request timeout remains the backstop. What it buys is
/// that a session end during a slow definition, reference or hierarchy walk
/// asks the server to stop instead of waiting the whole bound out and joining
/// an abandoned worker.
pub struct Deferred {
    cancel: Arc<RequestCancel>,
}

impl Deferred {
    /// A handle nobody has cancelled.
    #[must_use]
    pub fn new() -> Self {
        Self {
            cancel: Arc::new(RequestCancel::new()),
        }
    }

    /// The backend a deferred handler attaches to its job.
    #[must_use]
    pub fn backend(&self) -> Arc<dyn JobBackend> {
        Arc::new(DeferredBackend {
            cancel: Arc::clone(&self.cancel),
        })
    }

    /// The cancel slot the request path publishes its id to.
    fn cancel(&self) -> &RequestCancel {
        &self.cancel
    }
}

impl Default for Deferred {
    fn default() -> Self {
        Self::new()
    }
}

/// The `JobBackend` view of one [`Deferred`].
#[derive(Debug)]
struct DeferredBackend {
    cancel: Arc<RequestCancel>,
}

impl JobBackend for DeferredBackend {
    fn cancel(&self) {
        self.cancel.cancel();
    }

    fn describe(&self) -> String {
        "an lsp request".to_owned()
    }
}

/// A 1-based position request.
#[derive(Clone, Copy, Debug)]
pub struct PositionRequest<'a> {
    /// The source file.
    pub file: &'a Path,
    /// The language id, named by the caller and never inferred from `file`.
    pub language: &'a str,
    /// The 1-based line.
    pub line: u64,
    /// The 1-based character.
    pub character: u64,
    /// An explicit server name, when the caller wants the alternative.
    pub server: Option<&'a str>,
}

/// A document request: symbols, diagnostics.
#[derive(Clone, Copy, Debug)]
pub struct DocumentRequest<'a> {
    /// The source file.
    pub file: &'a Path,
    /// The language id.
    pub language: &'a str,
    /// An explicit server name.
    pub server: Option<&'a str>,
}

/// A rename request.
#[derive(Clone, Copy, Debug)]
pub struct RenameRequest<'a> {
    /// The 1-based position.
    pub position: PositionRequest<'a>,
    /// The new identifier.
    pub new_name: &'a str,
}

/// A call-hierarchy request.
#[derive(Clone, Copy, Debug)]
pub struct HierarchyRequest<'a> {
    /// The 1-based position.
    pub position: PositionRequest<'a>,
    /// `incoming` or `outgoing`.
    pub direction: &'a str,
}

/// One successful call: the value, the server and any fallback.
#[derive(Clone, Debug)]
pub struct CallOutcome {
    /// The payload.
    pub value: Value,
    /// The server that answered.
    pub server: String,
    /// The language it answered for.
    pub language: String,
    /// The candidates that failed before this one, in order.
    pub fallbacks: Vec<String>,
}

impl CallOutcome {
    /// The payload with the provenance fields added.
    #[must_use]
    pub fn combine(self) -> Value {
        let mut object = match self.value {
            Value::Object(object) => object,
            other => {
                let mut object = serde_json::Map::new();
                object.insert("value".to_owned(), other);
                object
            }
        };
        object.insert("server".to_owned(), json!(self.server));
        object.insert("language".to_owned(), json!(self.language));
        object.insert("fallbacks".to_owned(), json!(self.fallbacks));
        Value::Object(object)
    }
}

/// One workspace's language-server client.
pub struct Lsp {
    root: PathBuf,
    trust: Option<PathBuf>,
    global_dir: Option<PathBuf>,
    search_path: Option<Vec<PathBuf>>,
    config: SessionConfig,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    sessions: BTreeMap<SessionKey, Session>,
    /// Restart attempts that have not yet produced an answer. A session that
    /// crashes hard is dropped; the next call that recreates it carries this
    /// count, so a crash loop stays bounded instead of resetting at zero every
    /// time the old session's struct goes away.
    restart_counts: BTreeMap<SessionKey, usize>,
    fallbacks: BTreeMap<String, Vec<String>>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct SessionKey {
    language: String,
    server: String,
}

impl std::fmt::Debug for Lsp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Lsp")
            .field("root", &self.root)
            .field("trust", &self.trust)
            .field("sessions", &lock(&self.state).sessions.len())
            .finish_non_exhaustive()
    }
}

impl Lsp {
    /// Open the client for one workspace.
    ///
    /// # Errors
    ///
    /// [`LspError::Path`] when `root` cannot be canonicalized.
    pub fn open(root: &Path) -> Result<Self, LspError> {
        Ok(Self::at(canonical(root)?))
    }

    /// The process-wide client for a workspace, when a host wants one.
    ///
    /// The daemon calls this so two runs over one checkout share the sessions
    /// the registry calls reusable. The cache holds the client for the life of
    /// the process: a daemon owns one workspace, and the idle reaper - not the
    /// drop of a run's bridge - is what stops a server. A caller in a test that
    /// wants a private trust record uses [`Lsp::open`] and the builder methods
    /// instead: the cache key is the workspace path, not the trust path, exactly
    /// as the trust record itself is keyed.
    ///
    /// # Errors
    ///
    /// [`LspError::Path`] when `root` cannot be canonicalized.
    pub fn shared(root: &Path) -> Result<Arc<Self>, LspError> {
        let canonical = canonical(root)?;
        let cache = SHARED.get_or_init(|| Mutex::new(BTreeMap::new()));
        let mut cache = lock(cache);
        if let Some(existing) = cache.get(&canonical) {
            return Ok(Arc::clone(existing));
        }
        let client = Arc::new(Self::at(canonical.clone()));
        cache.insert(canonical, Arc::clone(&client));
        drop(cache);
        Ok(client)
    }

    fn at(root: PathBuf) -> Self {
        Self {
            root,
            trust: crate::replen_config::default_trust_path(),
            global_dir: crate::replen_config::global_config_dir(),
            search_path: None,
            config: SessionConfig::default(),
            state: Mutex::new(State::default()),
        }
    }

    /// Use one trust record instead of `default_trust_path()`.
    #[must_use]
    pub fn with_trust_path(mut self, path: impl Into<PathBuf>) -> Self {
        self.trust = Some(path.into());
        self
    }

    /// Read the global layer from `directory` instead of the host's.
    #[must_use]
    pub fn with_global_dir(mut self, directory: impl Into<PathBuf>) -> Self {
        self.global_dir = Some(directory.into());
        self
    }

    /// Resolve commands on this path list instead of the process `PATH`.
    #[must_use]
    pub fn with_search_path(mut self, directories: Vec<PathBuf>) -> Self {
        self.search_path = Some(directories);
        self
    }

    /// Replace the session bounds.
    #[must_use]
    pub const fn with_config(mut self, config: SessionConfig) -> Self {
        self.config = config;
        self
    }

    /// The workspace root.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The registry and the trust record, as one evaluation.
    ///
    /// # Errors
    ///
    /// [`LspError::Config`] when the registry or the trust record cannot be
    /// read, and [`LspError::UnknownServer`] when `server` names an entry this
    /// language does not have.
    pub fn select(&self, language: &str, server: Option<&str>) -> Result<Selection, LspError> {
        let registry = self.registry()?;
        let gate = self.gate()?;
        selection::evaluate(
            &registry,
            &gate,
            &self.root,
            language,
            server,
            self.search_path.as_deref(),
        )
    }

    /// The registry, chosen servers and every candidate that lost.
    ///
    /// It starts nothing: a status call on an idle workspace reports the
    /// sessions that are already open and no new process. That is what lets a
    /// caller ask "why is nothing working" without paying to find out.
    ///
    /// # Errors
    ///
    /// [`LspError::Config`] when the registry, the trust record or the proposal
    /// file cannot be read.
    pub fn server_status(&self, language: Option<&str>) -> Result<Value, LspError> {
        let registry = self.registry()?;
        let proposals = proposal::load(&self.root)?;
        let language = language
            .map(str::trim)
            .filter(|language| !language.is_empty());
        let languages: Vec<String> = language.map_or_else(
            || {
                let mut languages: BTreeSet<String> = registry.languages().into_iter().collect();
                for proposal in &proposals {
                    for language in &proposal.languages {
                        languages.insert(language.clone());
                    }
                }
                languages.into_iter().collect()
            },
            |language| vec![language.to_ascii_lowercase()],
        );
        let mut selections = Vec::new();
        for language in &languages {
            selections.push(self.select(language, None)?.to_json());
        }
        let sessions: Vec<Value> = lock(&self.state)
            .sessions
            .values()
            .map(Session::to_json)
            .collect();
        let fallbacks = lock(&self.state).fallbacks.clone();
        Ok(json!({
            "workspace": self.root.display().to_string(),
            "registry": registry.to_json(),
            "languages": selections,
            "proposals": proposals.iter().map(Proposal::to_json).collect::<Vec<Value>>(),
            "sessions": sessions,
            "fallbacks": fallbacks,
        }))
    }

    /// The definition of the symbol at a 1-based position.
    ///
    /// # Errors
    ///
    /// [`LspError::Path`] when the file is not under the workspace, is not a
    /// file, or the position is not 1-based; [`LspError::Config`] when the
    /// registry or the trust record cannot be read; [`LspError::UnknownServer`]
    /// when `server` names an entry this language does not have; a selection
    /// refusal ([`LspError::NoServer`], [`LspError::MissingTool`],
    /// [`LspError::TrustRefused`]); or [`LspError::ServerError`] or
    /// [`LspError::Protocol`] when the chosen server refused the request or
    /// answered a malformed frame.
    pub fn definition(&self, request: &PositionRequest<'_>) -> Result<Value, LspError> {
        self.definition_with(request, None)
    }

    /// [`Lsp::definition`] with a deferred call's cancel handle.
    ///
    /// # Errors
    ///
    /// The same refusals as [`Lsp::definition`].
    pub fn definition_with(
        &self,
        request: &PositionRequest<'_>,
        deferred: Option<&Deferred>,
    ) -> Result<Value, LspError> {
        let cancel = deferred.map(Deferred::cancel);
        let path = self.source(request.file)?;
        let (line, character) = position(request.line, request.character, &path)?;
        let language = request.language.to_ascii_lowercase();
        let outcome = self.perform(&language, request.server, cancel, |session, cancel| {
            let result = session.request_at(
                "textDocument/definition",
                &path,
                &language,
                crate::replen_lsp::session::Position { line, character },
                None,
                cancel,
            )?;
            Ok(json!({"locations": normalize::locations_json(&self.root, &result)}))
        })?;
        Ok(outcome.combine())
    }

    /// The references to the symbol at a 1-based position.
    ///
    /// # Errors
    ///
    /// [`LspError::Path`] when the file is not under the workspace, is not a
    /// file, or the position is not 1-based; [`LspError::Config`] when the
    /// registry or the trust record cannot be read; [`LspError::UnknownServer`]
    /// when `server` names an entry this language does not have; a selection
    /// refusal ([`LspError::NoServer`], [`LspError::MissingTool`],
    /// [`LspError::TrustRefused`]); or [`LspError::ServerError`] or
    /// [`LspError::Protocol`] when the chosen server refused the request or
    /// answered a malformed frame.
    pub fn references(&self, request: &PositionRequest<'_>) -> Result<Value, LspError> {
        self.references_with(request, None)
    }

    /// [`Lsp::references`] with a deferred call's cancel handle.
    ///
    /// # Errors
    ///
    /// The same refusals as [`Lsp::references`].
    pub fn references_with(
        &self,
        request: &PositionRequest<'_>,
        deferred: Option<&Deferred>,
    ) -> Result<Value, LspError> {
        let cancel = deferred.map(Deferred::cancel);
        let path = self.source(request.file)?;
        let (line, character) = position(request.line, request.character, &path)?;
        let language = request.language.to_ascii_lowercase();
        let outcome = self.perform(&language, request.server, cancel, |session, cancel| {
            let result = session.request_at(
                "textDocument/references",
                &path,
                &language,
                crate::replen_lsp::session::Position { line, character },
                Some(json!({"context": {"includeDeclaration": true}})),
                cancel,
            )?;
            Ok(json!({"locations": normalize::locations_json(&self.root, &result)}))
        })?;
        Ok(outcome.combine())
    }

    /// The implementation locations of the symbol at a 1-based position.
    ///
    /// # Errors
    ///
    /// [`LspError::Path`] when the file is not under the workspace, is not a
    /// file, or the position is not 1-based; [`LspError::Config`] when the
    /// registry or the trust record cannot be read; [`LspError::UnknownServer`]
    /// when `server` names an entry this language does not have; a selection
    /// refusal ([`LspError::NoServer`], [`LspError::MissingTool`],
    /// [`LspError::TrustRefused`]); or [`LspError::ServerError`] or
    /// [`LspError::Protocol`] when the chosen server refused the request or
    /// answered a malformed frame.
    pub fn implementation(&self, request: &PositionRequest<'_>) -> Result<Value, LspError> {
        self.implementation_with(request, None)
    }

    /// [`Lsp::implementation`] with a deferred call's cancel handle.
    ///
    /// # Errors
    ///
    /// The same refusals as [`Lsp::implementation`].
    pub fn implementation_with(
        &self,
        request: &PositionRequest<'_>,
        deferred: Option<&Deferred>,
    ) -> Result<Value, LspError> {
        let cancel = deferred.map(Deferred::cancel);
        let path = self.source(request.file)?;
        let (line, character) = position(request.line, request.character, &path)?;
        let language = request.language.to_ascii_lowercase();
        let outcome = self.perform(&language, request.server, cancel, |session, cancel| {
            let result = session.request_at(
                "textDocument/implementation",
                &path,
                &language,
                crate::replen_lsp::session::Position { line, character },
                None,
                cancel,
            )?;
            Ok(json!({"locations": normalize::locations_json(&self.root, &result)}))
        })?;
        Ok(outcome.combine())
    }

    /// The hover text at a 1-based position.
    ///
    /// # Errors
    ///
    /// [`LspError::Path`] when the file is not under the workspace, is not a
    /// file, or the position is not 1-based; [`LspError::Config`] when the
    /// registry or the trust record cannot be read; [`LspError::UnknownServer`]
    /// when `server` names an entry this language does not have; a selection
    /// refusal ([`LspError::NoServer`], [`LspError::MissingTool`],
    /// [`LspError::TrustRefused`]); or [`LspError::ServerError`] or
    /// [`LspError::Protocol`] when the chosen server refused the request or
    /// answered a malformed frame.
    pub fn hover(&self, request: &PositionRequest<'_>) -> Result<Value, LspError> {
        self.hover_with(request, None)
    }

    /// [`Lsp::hover`] with a deferred call's cancel handle.
    ///
    /// # Errors
    ///
    /// The same refusals as [`Lsp::hover`].
    pub fn hover_with(
        &self,
        request: &PositionRequest<'_>,
        deferred: Option<&Deferred>,
    ) -> Result<Value, LspError> {
        let cancel = deferred.map(Deferred::cancel);
        let path = self.source(request.file)?;
        let (line, character) = position(request.line, request.character, &path)?;
        let language = request.language.to_ascii_lowercase();
        let outcome = self.perform(&language, request.server, cancel, |session, cancel| {
            let result = session.request_at(
                "textDocument/hover",
                &path,
                &language,
                crate::replen_lsp::session::Position { line, character },
                None,
                cancel,
            )?;
            Ok(normalize::hover_json(&self.root, &result))
        })?;
        Ok(outcome.combine())
    }

    /// A file's symbols.
    ///
    /// # Errors
    ///
    /// [`LspError::Path`] when the file is not under the workspace or is not a
    /// file; [`LspError::Config`] when the registry or the trust record cannot
    /// be read; [`LspError::UnknownServer`] when `server` names an entry this
    /// language does not have; a selection refusal ([`LspError::NoServer`],
    /// [`LspError::MissingTool`], [`LspError::TrustRefused`]); or
    /// [`LspError::ServerError`] or [`LspError::Protocol`] when the chosen
    /// server refused the request or answered a malformed frame.
    pub fn symbols(&self, request: &DocumentRequest<'_>) -> Result<Value, LspError> {
        self.symbols_with(request, None)
    }

    /// [`Lsp::symbols`] with a deferred call's cancel handle.
    ///
    /// # Errors
    ///
    /// The same refusals as [`Lsp::symbols`].
    pub fn symbols_with(
        &self,
        request: &DocumentRequest<'_>,
        deferred: Option<&Deferred>,
    ) -> Result<Value, LspError> {
        let cancel = deferred.map(Deferred::cancel);
        let path = self.source(request.file)?;
        let language = request.language.to_ascii_lowercase();
        let outcome = self.perform(&language, request.server, cancel, |session, cancel| {
            let result = session.request_document(
                "textDocument/documentSymbol",
                &path,
                &language,
                None,
                cancel,
            )?;
            let symbols: Vec<Value> = result.as_array().map_or_default(|symbols| {
                symbols
                    .iter()
                    .map(|symbol| normalize::symbol_json(&self.root, &path, symbol))
                    .collect()
            });
            Ok(json!({"symbols": symbols}))
        })?;
        Ok(outcome.combine())
    }

    /// The diagnostics a server has published for a file.
    ///
    /// `settled` is false when the settle window closed without a publication;
    /// the diagnostics that were already known are still returned, and a caller
    /// must not read an unsettled empty list as "clean". `bound_ms` is the
    /// settle window that was waited, so an unsettled answer carries the fact
    /// it waited rather than a bare "nothing". `elsewhere` is how many
    /// error-severity diagnostics the server published for other files.
    ///
    /// # Errors
    ///
    /// [`LspError::Path`] when the file is not under the workspace or is not a
    /// file; [`LspError::Config`] when the registry or the trust record cannot
    /// be read; [`LspError::UnknownServer`] when `server` names an entry this
    /// language does not have; a selection refusal ([`LspError::NoServer`],
    /// [`LspError::MissingTool`], [`LspError::TrustRefused`]); or
    /// [`LspError::ServerError`] or [`LspError::Protocol`] when the chosen
    /// server refused the request or answered a malformed frame.
    pub fn diagnostics(&self, request: &DocumentRequest<'_>) -> Result<Value, LspError> {
        self.diagnostics_with(request, None)
    }

    /// [`Lsp::diagnostics`] with a deferred call's cancel handle.
    ///
    /// Diagnostics arrive as notifications, so there is no request id to cancel;
    /// the handle is checked before the settle window and the wait itself is
    /// bounded by the session's settle time. A cancel during the wait therefore
    /// ends the call at the settle deadline, not at the request bound.
    ///
    /// # Errors
    ///
    /// The same refusals as [`Lsp::diagnostics`].
    pub fn diagnostics_with(
        &self,
        request: &DocumentRequest<'_>,
        deferred: Option<&Deferred>,
    ) -> Result<Value, LspError> {
        let cancel = deferred.map(Deferred::cancel);
        let path = self.source(request.file)?;
        let language = request.language.to_ascii_lowercase();
        let outcome = self.perform(&language, request.server, cancel, |session, cancel| {
            if cancel.is_some_and(RequestCancel::cancelled) {
                return Err(LspError::Cancelled {
                    method: "textDocument/publishDiagnostics".to_owned(),
                });
            }
            let answer = session.diagnostics(&path, &language)?;
            let uri = answer
                .get("uri")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let diagnostics: Vec<Value> = answer
                .get("items")
                .and_then(Value::as_array)
                .map_or_default(|items| {
                    items
                        .iter()
                        .map(|item| normalize::diagnostic_json(&self.root, &uri, item))
                        .collect()
                });
            Ok(json!({
                "diagnostics": diagnostics,
                "settled": answer.get("settled").cloned().unwrap_or(Value::Bool(false)),
                "cached": answer.get("cached").cloned().unwrap_or(Value::Bool(false)),
                "elsewhere": answer
                    .get("elsewhere")
                    .cloned()
                    .unwrap_or_else(|| Value::from(0_u64)),
                "bound_ms": u64::try_from(self.config.diagnostics_settle.as_millis())
                    .unwrap_or(u64::MAX),
            }))
        })?;
        Ok(outcome.combine())
    }

    /// The code actions a server offers at a position.
    ///
    /// # Errors
    ///
    /// [`LspError::Path`] when the file is not under the workspace, is not a
    /// file, or the position is not 1-based; [`LspError::Config`] when the
    /// registry or the trust record cannot be read; [`LspError::UnknownServer`]
    /// when `server` names an entry this language does not have; a selection
    /// refusal ([`LspError::NoServer`], [`LspError::MissingTool`],
    /// [`LspError::TrustRefused`]); or [`LspError::ServerError`] or
    /// [`LspError::Protocol`] when the chosen server refused the request or
    /// answered a malformed frame.
    pub fn code_actions(&self, request: &PositionRequest<'_>) -> Result<Value, LspError> {
        self.code_actions_with(request, None)
    }

    /// [`Lsp::code_actions`] with a deferred call's cancel handle.
    ///
    /// # Errors
    ///
    /// The same refusals as [`Lsp::code_actions`].
    pub fn code_actions_with(
        &self,
        request: &PositionRequest<'_>,
        deferred: Option<&Deferred>,
    ) -> Result<Value, LspError> {
        let cancel = deferred.map(Deferred::cancel);
        let path = self.source(request.file)?;
        let (line, character) = position(request.line, request.character, &path)?;
        let language = request.language.to_ascii_lowercase();
        let outcome = self.perform(&language, request.server, cancel, |session, cancel| {
            let result = session.request_range(
                "textDocument/codeAction",
                &path,
                &language,
                crate::replen_lsp::session::Position { line, character },
                Some(json!({"context": {"diagnostics": []}})),
                cancel,
            )?;
            let actions: Vec<Value> = result.as_array().map_or_default(|actions| {
                actions
                    .iter()
                    .map(|action| normalize::code_action_json(&self.root, action))
                    .collect()
            });
            Ok(json!({"actions": actions}))
        })?;
        Ok(outcome.combine())
    }

    /// The edit a rename at a position would make. Nothing is written.
    ///
    /// # Errors
    ///
    /// [`LspError::Path`] when the file is not under the workspace, is not a
    /// file, or the position is not 1-based; [`LspError::Config`] when the
    /// registry or the trust record cannot be read; [`LspError::UnknownServer`]
    /// when `server` names an entry this language does not have; a selection
    /// refusal ([`LspError::NoServer`], [`LspError::MissingTool`],
    /// [`LspError::TrustRefused`]); or [`LspError::ServerError`] or
    /// [`LspError::Protocol`] when the chosen server refused the request or
    /// answered a malformed frame.
    pub fn rename(&self, request: &RenameRequest<'_>) -> Result<Value, LspError> {
        self.rename_with(request, None)
    }

    /// [`Lsp::rename`] with a deferred call's cancel handle.
    ///
    /// # Errors
    ///
    /// The same refusals as [`Lsp::rename`].
    pub fn rename_with(
        &self,
        request: &RenameRequest<'_>,
        deferred: Option<&Deferred>,
    ) -> Result<Value, LspError> {
        let cancel = deferred.map(Deferred::cancel);
        let path = self.source(request.position.file)?;
        let (line, character) = position(request.position.line, request.position.character, &path)?;
        let language = request.position.language.to_ascii_lowercase();
        let outcome = self.perform(
            &language,
            request.position.server,
            cancel,
            |session, cancel| {
                let result = session.request_at(
                    "textDocument/rename",
                    &path,
                    &language,
                    crate::replen_lsp::session::Position { line, character },
                    Some(json!({"newName": request.new_name})),
                    cancel,
                )?;
                Ok(json!({"edit": normalize::workspace_edit_json(&self.root, &result)}))
            },
        )?;
        Ok(outcome.combine())
    }

    /// Incoming or outgoing calls at a position.
    ///
    /// # Errors
    ///
    /// [`LspError::Path`] when `direction` is not `incoming` or `outgoing`, or
    /// when the file is not under the workspace, is not a file, or the position
    /// is not 1-based; [`LspError::Config`] when the registry or the trust
    /// record cannot be read; [`LspError::UnknownServer`] when `server` names
    /// an entry this language does not have; a selection refusal
    /// ([`LspError::NoServer`], [`LspError::MissingTool`],
    /// [`LspError::TrustRefused`]); or [`LspError::ServerError`] or
    /// [`LspError::Protocol`] when the chosen server refused the request or
    /// answered a malformed frame.
    pub fn call_hierarchy(&self, request: &HierarchyRequest<'_>) -> Result<Value, LspError> {
        self.call_hierarchy_with(request, None)
    }

    /// [`Lsp::call_hierarchy`] with a deferred call's cancel handle.
    ///
    /// # Errors
    ///
    /// The same refusals as [`Lsp::call_hierarchy`].
    pub fn call_hierarchy_with(
        &self,
        request: &HierarchyRequest<'_>,
        deferred: Option<&Deferred>,
    ) -> Result<Value, LspError> {
        let cancel = deferred.map(Deferred::cancel);
        let direction = request.direction.to_ascii_lowercase();
        if !matches!(direction.as_str(), "incoming" | "outgoing") {
            return Err(LspError::Path {
                path: request.position.file.to_path_buf(),
                message: format!(
                    "`{}` is not a call-hierarchy direction; expected `incoming` or `outgoing`",
                    request.direction
                ),
            });
        }
        let path = self.source(request.position.file)?;
        let (line, character) = position(request.position.line, request.position.character, &path)?;
        let language = request.position.language.to_ascii_lowercase();
        let outcome = self.perform(
            &language,
            request.position.server,
            cancel,
            |session, cancel| {
                let prepared = session.request_at(
                    "textDocument/prepareCallHierarchy",
                    &path,
                    &language,
                    crate::replen_lsp::session::Position { line, character },
                    None,
                    cancel,
                )?;
                let items: Vec<Value> = prepared.as_array().cloned().unwrap_or_default();
                let mut calls = Vec::new();
                for item in items {
                    let method = if direction == "incoming" {
                        "callHierarchy/incomingCalls"
                    } else {
                        "callHierarchy/outgoingCalls"
                    };
                    let edges = session.request_plain(method, &json!({"item": item}), cancel)?;
                    for edge in edges.as_array().cloned().unwrap_or_default() {
                        let (relation, endpoint) = if direction == "incoming" {
                            ("from", edge.get("from"))
                        } else {
                            ("to", edge.get("to"))
                        };
                        let Some(endpoint) = endpoint else {
                            continue;
                        };
                        let mut call = normalize::call_item_json(&self.root, endpoint, relation);
                        if let Some(object) = call.as_object_mut() {
                            object.insert(
                                "from_ranges".to_owned(),
                                Value::Array(normalize::call_ranges_json(&edge)),
                            );
                        }
                        calls.push(call);
                    }
                }
                Ok(json!({"direction": direction, "items": calls}))
            },
        )?;
        Ok(outcome.combine())
    }

    /// Record a proposal. A command that is not installed is recorded as
    /// `missing-tool` and returned as the typed refusal.
    ///
    /// # Errors
    ///
    /// [`LspError::Config`] when the source is empty, the server declaration is
    /// invalid, or the registry or proposal file cannot be read or written;
    /// [`LspError::AlreadyConfigured`] when a language already has a configured
    /// server; and [`LspError::MissingTool`] when the command is not on `PATH`,
    /// in which case the proposal is still recorded.
    pub fn propose(
        &self,
        source: &str,
        mut server: ConfiguredServer,
    ) -> Result<Proposal, LspError> {
        if source.trim().is_empty() {
            return Err(LspError::Config {
                path: proposal::path(&self.root),
                message: "a proposal names its source: `agent:<session>` or `client:<name>`"
                    .to_owned(),
            });
        }
        server.validate()?;
        let registry = self.registry()?;
        for language in &server.languages {
            if let Some(existing) = registry.configured_for(language) {
                return Err(LspError::AlreadyConfigured {
                    language: language.clone(),
                    server: existing.name().to_owned(),
                });
            }
        }
        let installed = command_on_path(&server.command, self.search_path.as_deref());
        let state = if installed {
            ProposalState::Proposed
        } else {
            ProposalState::MissingTool
        };
        let mut proposal = Proposal::from_server(&server, source, state);
        if !installed {
            proposal.reason = Some(format!("`{}` is not on PATH", server.command));
        }
        let mut proposals = proposal::load(&self.root)?;
        proposals.retain(|existing| existing.name != proposal.name);
        proposals.push(proposal.clone());
        proposals.sort_by(|left, right| left.name.cmp(&right.name));
        proposal::save(&self.root, &proposals)?;
        if !installed {
            let language = server.languages.first().cloned().unwrap_or_default();
            return Err(LspError::MissingTool {
                server: Some(server.name),
                command: server.command,
                override_flag: format!("a `[[server]]` entry for `{language}`"),
            });
        }
        Ok(proposal)
    }

    /// Accept a proposal and write its entry into `lsp.toml` under the marker.
    ///
    /// The entry is a workspace artifact the moment it is written, so the
    /// selection refuses it until the trust record accepts the new bytes. The
    /// proposal's state says `accepted`; the trust gate is a different answer.
    ///
    /// # Errors
    ///
    /// [`LspError::Config`] when the proposal file or the workspace registry
    /// cannot be read or written, or the proposal's declaration is invalid;
    /// [`LspError::UnknownProposal`] when no proposal has that name; and
    /// [`LspError::MissingTool`] when the proposal recorded that its command is
    /// not installed.
    pub fn accept_proposal(&self, name: &str) -> Result<Proposal, LspError> {
        let mut proposals = proposal::load(&self.root)?;
        let index = proposals
            .iter()
            .position(|proposal| proposal.name == name)
            .ok_or_else(|| LspError::UnknownProposal {
                name: name.to_owned(),
            })?;
        if proposals[index].state == ProposalState::MissingTool {
            let proposal = &proposals[index];
            return Err(LspError::MissingTool {
                server: Some(proposal.name.clone()),
                command: proposal.command.clone(),
                override_flag: format!(
                    "a `[[server]]` entry for `{}`",
                    proposal.languages.first().cloned().unwrap_or_default()
                ),
            });
        }
        if proposals[index].state == ProposalState::Accepted {
            return Ok(proposals[index].clone());
        }
        let mut server = proposals[index].server();
        server.validate()?;
        write_workspace_entry(&self.root, &server)?;
        let mut proposal = proposals[index].clone();
        proposal.state = ProposalState::Accepted;
        proposal.reason = Some(
            "accepted; the entry is in `lsp.toml` under the marker and still needs the trust record".to_owned(),
        );
        proposals[index] = proposal.clone();
        proposal::save(&self.root, &proposals)?;
        Ok(proposal)
    }

    /// Accept a proposal with a different declaration than it proposed.
    ///
    /// # Errors
    ///
    /// [`LspError::Config`] when the proposal file or the workspace registry
    /// cannot be read or written, or the declaration is invalid; and
    /// [`LspError::UnknownProposal`] when no proposal has that name.
    pub fn override_proposal(
        &self,
        name: &str,
        mut server: ConfiguredServer,
    ) -> Result<Proposal, LspError> {
        // The proposal's identity is its name: an override changes what the
        // command is, not which proposal was answered.
        name.clone_into(&mut server.name);
        server.validate()?;
        let mut proposals = proposal::load(&self.root)?;
        let index = proposals
            .iter()
            .position(|proposal| proposal.name == name)
            .ok_or_else(|| LspError::UnknownProposal {
                name: name.to_owned(),
            })?;
        write_workspace_entry(&self.root, &server)?;
        let mut proposal = proposals[index].clone();
        proposal.command = server.command;
        proposal.args = server.args;
        proposal.languages = server.languages;
        proposal.roots = server.roots;
        proposal.initialization = server.initialization;
        proposal.priority = server.priority;
        proposal.state = ProposalState::Overridden;
        proposal.reason = Some(
            "overridden by a person; the entry is in `lsp.toml` under the marker and still needs the trust \
             record"
                .to_owned(),
        );
        proposals[index] = proposal.clone();
        proposal::save(&self.root, &proposals)?;
        Ok(proposal)
    }

    /// Decline a proposal. Nothing is written into the registry.
    ///
    /// # Errors
    ///
    /// [`LspError::Config`] when the proposal file cannot be read or written,
    /// and [`LspError::UnknownProposal`] when no proposal has that name.
    pub fn refuse_proposal(&self, name: &str) -> Result<Proposal, LspError> {
        let mut proposals = proposal::load(&self.root)?;
        let index = proposals
            .iter()
            .position(|proposal| proposal.name == name)
            .ok_or_else(|| LspError::UnknownProposal {
                name: name.to_owned(),
            })?;
        let mut proposal = proposals[index].clone();
        proposal.state = ProposalState::Refused;
        proposal.reason = Some("declined by a person".to_owned());
        proposals[index] = proposal.clone();
        proposal::save(&self.root, &proposals)?;
        Ok(proposal)
    }

    /// Every recorded proposal.
    ///
    /// # Errors
    ///
    /// [`LspError::Config`] when the proposal file cannot be read or parsed.
    pub fn proposals(&self) -> Result<Vec<Proposal>, LspError> {
        proposal::load(&self.root)
    }

    /// Stop every session that has been unused for at least `idle`.
    ///
    /// A session is reaped on its next use: the client runs this before an
    /// acquisition, and a host may also run it from its own timer. It is a
    /// method rather than a background thread because a thread would need a
    /// sleep, and a sleep is not how this tree synchronises anything. An idle
    /// session therefore lives until the next acquisition or the host's tick,
    /// which is the claim this method and the docs make - not "idle shutdown"
    /// by a timer the crate does not own.
    pub fn reap_idle(&self, idle: Duration) {
        reap(&mut lock(&self.state), idle, Instant::now());
    }

    /// Stop every session.
    pub fn shutdown(&self) {
        reap(&mut lock(&self.state), Duration::ZERO, Instant::now());
    }

    /// The registry for this workspace.
    fn registry(&self) -> Result<Registry, LspError> {
        Registry::load(&self.root, self.global_dir.as_deref())
    }

    /// The trust gate for this workspace.
    fn gate(&self) -> Result<TrustGate, LspError> {
        self.trust.as_ref().map_or_else(
            || {
                TrustGate::empty(&self.root).map_err(|error| LspError::Config {
                    path: self.root.clone(),
                    message: error.to_string(),
                })
            },
            |path| {
                TrustGate::new(&self.root, path).map_err(|error| LspError::Config {
                    path: path.clone(),
                    message: error.to_string(),
                })
            },
        )
    }

    /// Resolve a workspace-relative or absolute source path.
    fn source(&self, file: &Path) -> Result<PathBuf, LspError> {
        let joined = if file.is_absolute() {
            file.to_path_buf()
        } else {
            self.root.join(file)
        };
        let canonical = std::fs::canonicalize(&joined).map_err(|error| LspError::Path {
            path: joined.clone(),
            message: error.to_string(),
        })?;
        if !canonical.starts_with(&self.root) {
            return Err(LspError::Path {
                path: canonical,
                message: format!("it is outside the workspace {}", self.root.display()),
            });
        }
        if !canonical.is_file() {
            return Err(LspError::Path {
                path: canonical,
                message: "it is not a file".to_owned(),
            });
        }
        Ok(canonical)
    }

    /// The one place a selection becomes a process and a failure becomes a
    /// reported fallback.
    fn perform<F>(
        &self,
        language: &str,
        explicit: Option<&str>,
        cancel: Option<&RequestCancel>,
        mut run: F,
    ) -> Result<CallOutcome, LspError>
    where
        F: FnMut(&mut Session, Option<&RequestCancel>) -> Result<Value, LspError>,
    {
        let selection = self.select(language, explicit)?;
        if selection.offered.is_empty() {
            if let Some(error) = selection.trust_refused() {
                return Err(error);
            }
            if let Some(error) = selection.missing_tool() {
                return Err(error);
            }
            return Err(LspError::NoServer {
                language: selection.language,
                candidates: selection.candidates,
            });
        }
        let language = selection.language.clone();
        let mut fallbacks = selection.notes.clone();
        let mut candidates = selection.candidates.clone();
        let mut state = lock(&self.state);
        reap(&mut state, self.config.idle, Instant::now());
        for entry in &selection.offered {
            let key = SessionKey {
                language: language.clone(),
                server: entry.name().to_owned(),
            };
            let carried = state.restart_counts.get(&key).copied().unwrap_or(0);
            let mut session = match state.sessions.remove(&key) {
                Some(session) => session,
                None => match Session::start(entry, &self.root, &self.config) {
                    Ok(mut session) => {
                        session.set_restarts(carried);
                        session
                    }
                    Err(error) => {
                        let reason = format!("could not start: {error}");
                        note_failure(&mut candidates, entry.name(), &reason);
                        fallbacks.push(format!("`{}` {reason}", entry.name()));
                        continue;
                    }
                },
            };
            let mut result = run(&mut session, cancel);
            if matches!(
                result,
                Err(LspError::Transport { .. } | LspError::Timeout { .. })
            ) {
                match session.restart() {
                    Ok(()) => {
                        fallbacks.push(format!(
                            "`{}` died answering the request; it was restarted and the request \
                             retried",
                            entry.name()
                        ));
                        result = run(&mut session, cancel);
                    }
                    Err(error) => {
                        fallbacks.push(format!("`{}` could not restart: {error}", entry.name()));
                        note_failure(&mut candidates, entry.name(), &error.to_string());
                        result = Err(error);
                    }
                }
            }
            match result {
                Ok(value) => {
                    session.last_used = Instant::now();
                    let server = entry.name().to_owned();
                    state.restart_counts.remove(&key);
                    state.sessions.insert(key, session);
                    state.fallbacks.insert(language.clone(), fallbacks.clone());
                    return Ok(CallOutcome {
                        value,
                        server,
                        language,
                        fallbacks,
                    });
                }
                Err(error)
                    if matches!(
                        error,
                        LspError::Transport { .. }
                            | LspError::Timeout { .. }
                            | LspError::RestartExhausted { .. }
                            | LspError::Spawn { .. }
                    ) =>
                {
                    note_failure(&mut candidates, entry.name(), &error.to_string());
                    fallbacks.push(format!("`{}` failed: {error}", entry.name()));
                    state.restart_counts.insert(key, session.restarts());
                    drop(session);
                }
                Err(error) => {
                    state.sessions.insert(key, session);
                    return Err(error);
                }
            }
        }
        state.fallbacks.insert(language.clone(), fallbacks);
        drop(state);
        Err(LspError::NoServer {
            language,
            candidates,
        })
    }
}

/// The canonical workspace path.
fn canonical(root: &Path) -> Result<PathBuf, LspError> {
    std::fs::canonicalize(root).map_err(|error| LspError::Path {
        path: root.to_path_buf(),
        message: error.to_string(),
    })
}

/// Validate a 1-based position and answer the pair the session writes.
fn position(line: u64, character: u64, path: &Path) -> Result<(u64, u64), LspError> {
    if line == 0 || character == 0 {
        return Err(LspError::Path {
            path: path.to_path_buf(),
            message: format!(
                "line and character are 1-based; `{line}:{character}` is not a position"
            ),
        });
    }
    Ok((line, character))
}

/// Mark one candidate as the thing that failed.
fn note_failure(candidates: &mut [selection::Candidate], server: &str, reason: &str) {
    if let Some(candidate) = candidates
        .iter_mut()
        .find(|candidate| candidate.name == server)
    {
        selection::LOST.clone_into(&mut candidate.status);
        reason.clone_into(&mut candidate.reason);
    }
}

/// Stop every session idle for at least `idle`.
fn reap(state: &mut State, idle: Duration, now: Instant) {
    let expired: Vec<SessionKey> = state
        .sessions
        .iter()
        .filter(|(_, session)| now.saturating_duration_since(session.last_used) >= idle)
        .map(|(key, _)| key.clone())
        .collect();
    for key in expired {
        if let Some(mut session) = state.sessions.remove(&key) {
            session.stop();
        }
    }
}

/// Write or replace one entry in `lsp.toml` under the marker, preserving the other entries.
fn write_workspace_entry(root: &Path, server: &ConfiguredServer) -> Result<(), LspError> {
    let path = root.join(workspace_file());
    let mut table: toml::Table = if path.is_file() {
        let text = std::fs::read_to_string(&path).map_err(|error| LspError::Config {
            path: path.clone(),
            message: error.to_string(),
        })?;
        toml::from_str(&text).map_err(|error| LspError::Config {
            path: path.clone(),
            message: error.to_string(),
        })?
    } else {
        toml::Table::new()
    };
    let value = toml::Value::try_from(server).map_err(|error| LspError::Config {
        path: path.clone(),
        message: error.to_string(),
    })?;
    if !table.contains_key("server") {
        table.insert("server".to_owned(), toml::Value::Array(Vec::new()));
    }
    let Some(servers) = table.get_mut("server").and_then(toml::Value::as_array_mut) else {
        return Err(LspError::Config {
            path,
            message: "`server` is not an array of tables".to_owned(),
        });
    };
    servers.retain(|entry| {
        entry.get("name").and_then(toml::Value::as_str) != Some(server.name.as_str())
    });
    servers.push(value);
    let text = toml::to_string_pretty(&table).map_err(|error| LspError::Config {
        path: path.clone(),
        message: error.to_string(),
    })?;
    if let Some(directory) = path.parent() {
        std::fs::create_dir_all(directory).map_err(|error| LspError::Config {
            path: path.clone(),
            message: error.to_string(),
        })?;
    }
    let temporary = path.with_extension("toml.tmp");
    std::fs::write(&temporary, text).map_err(|error| LspError::Config {
        path: temporary.clone(),
        message: error.to_string(),
    })?;
    std::fs::rename(&temporary, &path).map_err(|error| {
        let _ = std::fs::remove_file(&temporary);
        LspError::Config {
            path,
            message: error.to_string(),
        }
    })
}

/// Lock a mutex, recovering a poisoned guard.
fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The `lsp:` artifact identity for one workspace entry.
///
/// Exposed for a client that wants to print the accept command before it asks;
/// the selection builds the same artifact from the same bytes.
///
/// # Errors
///
/// [`LspError::Config`] when the workspace registry cannot be read or its bytes
/// are not a valid artifact.
pub fn workspace_artifact(root: &Path, name: &str) -> Result<Artifact, LspError> {
    let path = root.join(workspace_file());
    let bytes = std::fs::read(&path).map_err(|error| LspError::Config {
        path: path.clone(),
        message: error.to_string(),
    })?;
    Artifact::lsp(name, workspace_file(), &bytes).map_err(|error| LspError::Config {
        path,
        message: error.to_string(),
    })
}

/// Whether an entry came from the workspace layer; a small convenience for a
/// caller that has only a name.
#[must_use]
pub const fn layer_name(layer: Layer) -> &'static str {
    layer.as_str()
}
