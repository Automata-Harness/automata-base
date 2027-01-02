//! One language-server session: the child, the handshake and the open files.
//!
//! A session is keyed by `(workspace, language, server)` by the client that
//! owns it; this type is the thing behind one key. It opens a document before a
//! position-bearing request, sends a full-text `didChange` when the bytes moved,
//! and waits for the server's own `publishDiagnostics` rather than inventing a
//! diagnostics request LSP does not define.
//!
//! # Restart keeps the session
//!
//! When the transport dies, `Session::restart` starts the same entry again,
//! performs the handshake, and replays every document that was open with its
//! last known text. The caller's request is then retried once, so a server that
//! crashed does not turn into a caller's error. Restarts are bounded by
//! [`SessionConfig::max_restarts`]; a server that crashes on every handshake is
//! a candidate that failed, not an infinite loop.
//!
//! # The settle window
//!
//! Diagnostics are notifications. A file that was just opened has no answer to
//! wait on, so `Session::diagnostics` waits on a condition the reader signals
//! when the server publishes, bounded by
//! [`SessionConfig::diagnostics_settle`]. A server that publishes nothing
//! returns `settled: false` with whatever it last said; it is never reported as
//! a clean file. The wait is a `Condvar`, not a sleep that hopes.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::replen_lsp::error::LspError;
use crate::replen_lsp::normalize::file_uri;
use crate::replen_lsp::registry::ServerEntry;
use crate::replen_lsp::rpc::Rpc;

/// The bounds a session runs under.
#[derive(Clone, Debug)]
pub struct SessionConfig {
    /// How long one request waits for its response.
    pub request_timeout: Duration,
    /// How long the handshake and one restart get.
    pub startup_timeout: Duration,
    /// How long a diagnostics request waits for a publication.
    pub diagnostics_settle: Duration,
    /// How many times one session may restart before it is a failed candidate.
    pub max_restarts: usize,
    /// How long a session may sit unused before the client reaps it.
    pub idle: Duration,
}

impl Default for SessionConfig {
    fn default() -> Self {
        Self {
            request_timeout: Duration::from_secs(30),
            startup_timeout: Duration::from_secs(20),
            diagnostics_settle: Duration::from_secs(2),
            max_restarts: 3,
            idle: Duration::from_mins(15),
        }
    }
}

/// How the server wants document changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SyncKind {
    /// Replace the whole text; the change carries `text` only.
    Full,
    /// Send a range and the replacement; a whole-file edit is a range over it.
    Incremental,
}

impl SyncKind {
    /// Read the server's `textDocumentSync` capability.
    fn of(capabilities: &Value) -> Self {
        let value = capabilities.get("textDocumentSync");
        let change = match value {
            Some(Value::Number(number)) => number.as_u64(),
            Some(Value::Object(options)) => options.get("change").and_then(Value::as_u64),
            _ => None,
        };
        if change == Some(2) {
            Self::Incremental
        } else {
            Self::Full
        }
    }
}

/// One open document's last known bytes.
#[derive(Clone, Debug)]
struct Document {
    uri: String,
    path: String,
    language_id: String,
    text: String,
    version: i64,
}

/// A live session with one server.
/// A 1-based LSP position.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Position {
    /// The 1-based line.
    pub(crate) line: u64,
    /// The 1-based character.
    pub(crate) character: u64,
}

pub(crate) struct Session {
    entry: ServerEntry,
    root: PathBuf,
    config: SessionConfig,
    rpc: Rpc,
    documents: BTreeMap<String, Document>,
    capabilities: Value,
    sync: SyncKind,
    restarts: usize,
    /// When the client last used this session. The client's lazy reaper reads
    /// it; nothing inside the session schedules anything.
    pub(crate) last_used: Instant,
}

impl Session {
    /// Spawn the entry and complete the LSP handshake.
    pub(crate) fn start(
        entry: &ServerEntry,
        root: &Path,
        config: &SessionConfig,
    ) -> Result<Self, LspError> {
        let rpc = Rpc::spawn(entry.command(), &entry.server.args, root, entry.name())?;
        let mut params = json!({
            "processId": std::process::id(),
            "clientInfo": {
                "name": "replen-lsp",
                "version": env!("CARGO_PKG_VERSION"),
            },
            "rootUri": file_uri(root),
            "workspaceFolders": [{
                "uri": file_uri(root),
                "name": root.file_name().and_then(|name| name.to_str()).unwrap_or("workspace"),
            }],
            "capabilities": {
                "window": {"workDoneProgress": true},
                "experimental": {"serverStatusNotification": true},
                "workspace": {
                    "workspaceFolders": true,
                    "configuration": true,
                    "didChangeWatchedFiles": {"dynamicRegistration": false},
                },
                "textDocument": {
                    "synchronization": {
                        "dynamicRegistration": false,
                        "willSave": false,
                        "didSave": false,
                    },
                    "definition": {"linkSupport": true},
                    "references": {},
                    "hover": {"contentFormat": ["markdown", "plaintext"]},
                    "documentSymbol": {"hierarchicalDocumentSymbolSupport": true},
                    "codeAction": {
                        "codeActionLiteralSupport": {
                            "codeActionKind": {"valueSet": ["quickfix", "refactor", "source"]},
                        },
                    },
                    "rename": {"prepareSupport": true},
                    "callHierarchy": {},
                    "implementation": {"linkSupport": true},
                    "publishDiagnostics": {
                        "relatedInformation": true,
                        "versionSupport": true,
                    },
                },
            },
        });
        if let Some(initialization) = entry.server.initialization_json()
            && let Some(object) = params.as_object_mut()
        {
            object.insert("initializationOptions".to_owned(), initialization);
        }
        let answer = rpc
            .request("initialize", &params, config.startup_timeout)
            .map_err(|error| with_stderr(error, &rpc))?;
        rpc.notify("initialized", &json!({}))?;
        let capabilities = answer
            .get("capabilities")
            .cloned()
            .unwrap_or_else(|| json!({}));
        let sync = SyncKind::of(&capabilities);
        Ok(Self {
            entry: entry.clone(),
            root: root.to_path_buf(),
            config: config.clone(),
            rpc,
            documents: BTreeMap::new(),
            capabilities,
            sync,
            restarts: 0,
            last_used: Instant::now(),
        })
    }

    /// Wait for the server to settle, then send one request, retrying a
    /// `-32801` content-modified refusal once the server reports quiescent.
    fn request_ready(
        &self,
        method: &str,
        params: &Value,
        cancel: Option<&crate::replen_lsp::rpc::RequestCancel>,
    ) -> Result<Value, LspError> {
        self.rpc
            .wait_ready(method, self.config.startup_timeout, cancel)?;
        let mut retries = 0_u8;
        loop {
            match self
                .rpc
                .request_with_cancel(method, params, self.config.request_timeout, cancel)
            {
                Err(LspError::ServerError { code: -32801, .. })
                    if retries < 2
                        && !cancel
                            .is_some_and(crate::replen_lsp::rpc::RequestCancel::cancelled) =>
                {
                    retries += 1;
                    self.rpc
                        .wait_ready(method, self.config.startup_timeout, cancel)?;
                }
                other => return other,
            }
        }
    }

    /// A document-bearing request at a 1-based position.
    pub(crate) fn request_at(
        &mut self,
        method: &str,
        path: &Path,
        language: &str,
        position: Position,
        extra: Option<Value>,
        cancel: Option<&crate::replen_lsp::rpc::RequestCancel>,
    ) -> Result<Value, LspError> {
        let (uri, _) = self.ensure_document(path, language)?;
        let mut params = json!({
            "textDocument": {"uri": uri},
            "position": {
                "line": position.line.saturating_sub(1),
                "character": position.character.saturating_sub(1),
            },
        });
        if let Some(extra) = extra
            && let Some(object) = params.as_object_mut()
            && let Some(extra) = extra.as_object()
        {
            for (key, value) in extra {
                object.insert(key.clone(), value.clone());
            }
        }
        self.request_ready(method, &params, cancel)
    }

    /// A range request: code actions send a range rather than a position.
    ///
    /// LSP defines textDocument/codeAction as textDocument, range and context;
    /// using the position helper sent a position and no range, which clangd
    /// refused with JSON-RPC -32602.
    pub(crate) fn request_range(
        &mut self,
        method: &str,
        path: &Path,
        language: &str,
        position: Position,
        extra: Option<Value>,
        cancel: Option<&crate::replen_lsp::rpc::RequestCancel>,
    ) -> Result<Value, LspError> {
        let (uri, _) = self.ensure_document(path, language)?;
        let point = json!({
            "line": position.line.saturating_sub(1),
            "character": position.character.saturating_sub(1),
        });
        let mut params = json!({
            "textDocument": {"uri": uri},
            "range": {"start": point, "end": point},
        });
        if let Some(extra) = extra
            && let Some(object) = params.as_object_mut()
            && let Some(extra) = extra.as_object()
        {
            for (key, value) in extra {
                object.insert(key.clone(), value.clone());
            }
        }
        self.request_ready(method, &params, cancel)
    }

    /// A document-only request: symbols, diagnostics, code actions.
    pub(crate) fn request_document(
        &mut self,
        method: &str,
        path: &Path,
        language: &str,
        extra: Option<Value>,
        cancel: Option<&crate::replen_lsp::rpc::RequestCancel>,
    ) -> Result<Value, LspError> {
        let (uri, _) = self.ensure_document(path, language)?;
        let mut params = json!({"textDocument": {"uri": uri}});
        if let Some(extra) = extra
            && let Some(object) = params.as_object_mut()
            && let Some(extra) = extra.as_object()
        {
            for (key, value) in extra {
                object.insert(key.clone(), value.clone());
            }
        }
        self.request_ready(method, &params, cancel)
    }

    /// A request whose params are already built: call-hierarchy edges and any
    /// method that does not take a position or a document.
    pub(crate) fn request_plain(
        &self,
        method: &str,
        params: &Value,
        cancel: Option<&crate::replen_lsp::rpc::RequestCancel>,
    ) -> Result<Value, LspError> {
        self.request_ready(method, params, cancel)
    }

    /// Wait for the server's diagnostics for one file, bounded by the settle
    /// window.
    ///
    /// `elsewhere` is how many error-severity diagnostics the server has
    /// published for other files: a write-time check reports the file the call
    /// wrote and a count of the rest, never a whole-project dump. The count is
    /// read **after** the wait, from the same store the wait reads: a server
    /// publishes for the whole project while this file settles, so a count
    /// sampled before the window would be zero exactly when it has something
    /// to say.
    pub(crate) fn diagnostics(&mut self, path: &Path, language: &str) -> Result<Value, LspError> {
        self.rpc.wait_ready(
            "textDocument/publishDiagnostics",
            self.config.startup_timeout,
            None,
        )?;
        let after = self.rpc.diagnostics().sequence();
        let (uri, changed) = self.ensure_document(path, language)?;
        if !changed && let Some(items) = self.rpc.diagnostics().latest(&uri) {
            let elsewhere = self.rpc.diagnostics().errors_elsewhere(&uri);
            return Ok(json!({
                "uri": uri,
                "items": items,
                "settled": true,
                "cached": true,
                "elsewhere": elsewhere,
            }));
        }
        let waited = self
            .rpc
            .diagnostics()
            .wait_after(&uri, after, self.config.diagnostics_settle);
        let elsewhere = self.rpc.diagnostics().errors_elsewhere(&uri);
        if let Ok((_, items)) = waited {
            Ok(json!({
                "uri": uri,
                "items": items,
                "settled": true,
                "cached": false,
                "elsewhere": elsewhere,
            }))
        } else {
            let items = self.rpc.diagnostics().latest(&uri).unwrap_or_default();
            Ok(json!({
                "uri": uri,
                "items": items,
                "settled": false,
                "cached": false,
                "elsewhere": elsewhere,
            }))
        }
    }

    /// Restart the same entry, replay the open documents, and keep the rest.
    pub(crate) fn restart(&mut self) -> Result<(), LspError> {
        if self.restarts >= self.config.max_restarts {
            return Err(LspError::RestartExhausted {
                server: self.entry.name().to_owned(),
                attempts: self.restarts,
            });
        }
        self.restarts += 1;
        let restarts = self.restarts;
        let documents: Vec<Document> = std::mem::take(&mut self.documents).into_values().collect();
        self.rpc.stop();
        let mut fresh = Self::start(&self.entry, &self.root, &self.config)?;
        fresh.restarts = restarts;
        for document in documents {
            fresh.replay(&document)?;
        }
        *self = fresh;
        Ok(())
    }

    /// How many restarts this session has spent, for the client that carries
    /// the count across a session it had to drop.
    pub(crate) const fn restarts(&self) -> usize {
        self.restarts
    }

    /// Carry a restart count into a session recreated under the same key.
    pub(crate) const fn set_restarts(&mut self, restarts: usize) {
        self.restarts = restarts;
    }

    /// Ask the server to shut down and wait for the child to leave.
    pub(crate) fn stop(&mut self) {
        self.rpc.stop();
    }

    /// The session's JSON, for `server_status`.
    pub(crate) fn to_json(&self) -> Value {
        json!({
            "server": self.entry.name(),
            "pid": self.rpc.child.id(),
            "restarts": self.restarts,
            "capabilities": self.capabilities,
            "document_sync": match self.sync {
                SyncKind::Full => "full",
                SyncKind::Incremental => "incremental",
            },
            "open_documents": self
                .documents
                .values()
                .map(|document| json!({
                    "path": document.path,
                    "language": document.language_id,
                    "version": document.version,
                }))
                .collect::<Vec<Value>>(),
        })
    }

    /// Open or update one document, answering `(uri, whether it changed)`.
    fn ensure_document(&mut self, path: &Path, language: &str) -> Result<(String, bool), LspError> {
        let text = std::fs::read_to_string(path).map_err(|error| LspError::Path {
            path: path.to_path_buf(),
            message: error.to_string(),
        })?;
        let uri = file_uri(path);
        let relative = crate::replen_lsp::normalize::path_text(&self.root, path);
        if let Some(document) = self.documents.get_mut(&uri) {
            if document.text == text {
                return Ok((uri, false));
            }
            document.version = document.version.saturating_add(1);
            let version = document.version;
            let change = match self.sync {
                SyncKind::Full => json!({"text": text}),
                SyncKind::Incremental => {
                    let (line, character) = end_position(&document.text);
                    json!({
                        "range": {
                            "start": {"line": 0, "character": 0},
                            "end": {"line": line, "character": character},
                        },
                        "text": text,
                    })
                }
            };
            document.text = text;
            self.rpc.notify(
                "textDocument/didChange",
                &json!({
                    "textDocument": {"uri": document.uri, "version": version},
                    "contentChanges": [change],
                }),
            )?;
            return Ok((uri, true));
        }
        let document = Document {
            uri: uri.clone(),
            path: relative,
            language_id: language.to_owned(),
            text,
            version: 1,
        };
        self.open(&document)?;
        self.documents.insert(uri.clone(), document);
        Ok((uri, true))
    }

    /// Send `didOpen` for one document.
    fn open(&self, document: &Document) -> Result<(), LspError> {
        self.rpc.notify(
            "textDocument/didOpen",
            &json!({
                "textDocument": {
                    "uri": document.uri,
                    "languageId": document.language_id,
                    "version": document.version,
                    "text": document.text,
                },
            }),
        )
    }

    /// Replay a document after a restart.
    fn replay(&mut self, document: &Document) -> Result<(), LspError> {
        self.open(document)?;
        self.documents
            .insert(document.uri.clone(), document.clone());
        Ok(())
    }
}

/// The 1-based LSP end position of a text: line and UTF-16 character offset.
fn end_position(text: &str) -> (u64, u64) {
    let mut line = 0_u64;
    let mut character = 0_u64;
    for glyph in text.chars() {
        if glyph == '\n' {
            line = line.saturating_add(1);
            character = 0;
        } else {
            character = character.saturating_add(u64::try_from(glyph.len_utf16()).unwrap_or(1));
        }
    }
    (line, character)
}

/// Append the server's last stderr lines to a transport refusal.
///
/// A server that exits during the handshake often says why on stderr; the
/// reader captured it, and a refusal without it would send a caller looking for
/// a bug in the client when the server had named the missing library.
fn with_stderr(error: LspError, rpc: &Rpc) -> LspError {
    let tail = rpc.stderr_tail();
    if tail.is_empty() {
        return error;
    }
    match error {
        LspError::Transport { method, message } => LspError::Transport {
            method,
            message: format!("{message}; server stderr: {tail}"),
        },
        other => other,
    }
}
