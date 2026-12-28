//! JSON-RPC over stdio, with LSP's `Content-Length` framing.
//!
//! One reader thread per server turns the child's stdout into responses keyed
//! by id and notifications keyed by method. A request registers a one-shot
//! channel before it writes, so a response that arrives immediately cannot be
//! mistaken for a later one, and waits on that channel with the caller's bound
//! rather than on a clock poll. A notification is never answered with an error:
//! LSP servers push diagnostics, logs and progress, and a client that treated
//! an unknown notification as a failure would break on the first `$/progress`.
//!
//! The reader also answers the handful of requests a server may make of a
//! client. `workspace/configuration`, `client/registerCapability` and
//! `window/workDoneProgress/create` get the empty answer the protocol allows;
//! no client request in this crate asks a server to edit a file, so
//! `workspace/applyEdit` is answered `applied: false` rather than performed.
//!
//! # Bounds
//!
//! A frame is capped at [`MAX_FRAME`] bytes so a server cannot make the client
//! allocate without limit. A request waits at most the duration its caller
//! names, and the wait is a channel receive - not a sleep, and not a poll. The
//! reader exits on EOF or a malformed frame, marks the transport dead, and
//! drains every waiting request with the same typed refusal, which is what lets
//! [`crate::client::Lsp`] restart the session instead of hanging.

use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::error::LspError;

/// The largest frame this client will read from a server.
pub const MAX_FRAME: usize = 64 * 1024 * 1024;

/// How many stderr lines a failed spawn reports.
const STDERR_TAIL: usize = 20;

/// One answer a request is waiting for.
type Answer = Result<Value, LspError>;

/// A one-shot answer sender.
type AnswerSender = Sender<Answer>;

/// A one-shot answer receiver.
type AnswerReceiver = Receiver<Answer>;

/// The requests a reader has not answered yet.
type Pending = HashMap<i64, (String, AnswerSender)>;

/// A handle that cancels the one request a deferred `ai.lsp` call has in
/// flight.
///
/// LSP cancels a request with a `$/cancelRequest` notification naming its id.
/// The id is the client's, generated inside [`Rpc::request`], so the handle is
/// published there once the frame is on the wire: a cancel that arrives before
/// that sets the flag, and the publish sends the notification as soon as the id
/// exists. A cancel that arrives with no request in flight does nothing, which
/// is correct: the next request is refused before it starts.
#[derive(Debug, Default)]
pub(crate) struct RequestCancel {
    /// The pipe and id of the request in flight, when there is one.
    bound: Mutex<Option<(Arc<Mutex<ChildStdin>>, i64)>>,
    cancelled: AtomicBool,
}

impl RequestCancel {
    /// A handle nobody has cancelled.
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Whether a cancel was asked for.
    pub(crate) fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    /// Ask the server to cancel the request in flight.
    pub(crate) fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        let bound = lock(&self.bound).clone();
        if let Some((stdin, id)) = bound {
            let _ = write_frame(&stdin, &cancel_frame(id));
        }
    }

    /// Publish the id of the request that just went out.
    pub(crate) fn publish(&self, stdin: &Arc<Mutex<ChildStdin>>, id: i64) {
        let send = {
            let mut bound = lock(&self.bound);
            *bound = Some((Arc::clone(stdin), id));
            drop(bound);
            self.cancelled()
        };
        if send {
            let _ = write_frame(stdin, &cancel_frame(id));
        }
    }

    /// Forget the request: it has an answer, a timeout or a dead pipe.
    pub(crate) fn release(&self) {
        *lock(&self.bound) = None;
    }
}

/// The `$/cancelRequest` notification for one id.
fn cancel_frame(id: i64) -> Value {
    json!({
        "jsonrpc": "2.0",
        "method": "$/cancelRequest",
        "params": {"id": id},
    })
}

/// What a language server has said about its readiness to answer requests.
///
/// Servers such as rust-analyzer answer `initialize` before their project
/// index is built, then publish `$/progress` work and an
/// `experimental/serverStatus` notification whose `quiescent` flag turns true
/// when indexing finishes. A request sent before that either answers `null`
/// (which looks like "no token") or fails with JSON-RPC `-32801` content
/// modified. This records the signals so a session can wait rather than guess,
/// and returns immediately for servers that advertise none.
#[derive(Debug, Default)]
pub(crate) struct Readiness {
    inner: Mutex<ReadinessInner>,
    signal: Condvar,
}

#[derive(Debug, Default)]
struct ReadinessInner {
    active: std::collections::BTreeSet<String>,
    quiescent: Option<bool>,
    observed: bool,
    dead: bool,
}

impl Readiness {
    /// Record one `$/progress` notification.
    pub(crate) fn progress(&self, params: &Value) {
        let token = params.get("token").and_then(|value| match value {
            Value::String(text) => Some(text.clone()),
            Value::Number(number) => Some(number.to_string()),
            _ => None,
        });
        let kind = params
            .get("value")
            .and_then(|value| value.get("kind"))
            .and_then(Value::as_str);
        let (Some(token), Some(kind)) = (token, kind) else {
            return;
        };
        let mut inner = lock(&self.inner);
        inner.observed = true;
        match kind {
            "begin" => {
                inner.active.insert(token);
            }
            "end" => {
                inner.active.remove(&token);
            }
            _ => {}
        }
        drop(inner);
        self.signal.notify_all();
    }

    /// Record one `experimental/serverStatus` notification.
    pub(crate) fn status(&self, params: &Value) {
        let mut inner = lock(&self.inner);
        inner.observed = true;
        inner.quiescent = params.get("quiescent").and_then(Value::as_bool);
        drop(inner);
        self.signal.notify_all();
    }

    /// Mark the transport dead and wake every waiter.
    fn mark_dead(&self) {
        let mut inner = lock(&self.inner);
        inner.dead = true;
        drop(inner);
        self.signal.notify_all();
    }

    /// Wait until the server reports that it is ready to answer `method`.
    ///
    /// A server that sends neither progress nor a status report is not made to
    /// wait more than the short first-signal grace: many LSP servers have no
    /// readiness signal, and an empty project should not pay a timeout for
    /// that. Once a signal is seen, wait for active progress to end and for
    /// `quiescent` (when reported) to be true, bounded by `timeout`.
    pub(crate) fn wait_ready(
        &self,
        method: &str,
        timeout: Duration,
        cancel: Option<&RequestCancel>,
    ) -> Result<(), LspError> {
        let deadline = Instant::now() + timeout;
        let mut inner = lock(&self.inner);
        if !inner.observed {
            let grace_deadline = Instant::now() + Duration::from_millis(100).min(timeout);
            while !inner.observed && !inner.dead {
                if cancel.is_some_and(RequestCancel::cancelled) {
                    return Err(LspError::Cancelled {
                        method: method.to_owned(),
                    });
                }
                let remaining = grace_deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    break;
                }
                let wait = remaining.min(Duration::from_millis(20));
                let (next, _) = self
                    .signal
                    .wait_timeout(inner, wait)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                inner = next;
            }
            if !inner.observed {
                return Ok(());
            }
        }
        loop {
            if cancel.is_some_and(RequestCancel::cancelled) {
                return Err(LspError::Cancelled {
                    method: method.to_owned(),
                });
            }
            if inner.dead {
                return Err(LspError::Transport {
                    method: method.to_owned(),
                    message: "the server stopped before it finished indexing".to_owned(),
                });
            }
            let ready = match inner.quiescent {
                Some(true) => inner.active.is_empty(),
                Some(false) => false,
                None => inner.active.is_empty(),
            };
            if ready {
                return Ok(());
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(LspError::NotReady {
                    method: method.to_owned(),
                    waited_ms: u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX),
                });
            }
            let wait = remaining.min(Duration::from_millis(25));
            let (next, _) = self
                .signal
                .wait_timeout(inner, wait)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            inner = next;
        }
    }
}

/// The live diagnostics a server has published.
#[derive(Debug, Default)]
pub(crate) struct Diagnostics {
    inner: Mutex<DiagnosticsInner>,
    signal: Condvar,
}

#[derive(Debug, Default)]
struct DiagnosticsInner {
    sequence: u64,
    by_uri: std::collections::BTreeMap<String, StoredDiagnostics>,
    dead: bool,
}

#[derive(Clone, Debug, Default)]
struct StoredDiagnostics {
    sequence: u64,
    items: Vec<Value>,
}

impl Diagnostics {
    /// Record one `textDocument/publishDiagnostics` notification.
    pub(crate) fn publish(&self, uri: &str, items: Vec<Value>) {
        let mut inner = lock(&self.inner);
        inner.sequence = inner.sequence.saturating_add(1);
        let sequence = inner.sequence;
        inner
            .by_uri
            .insert(uri.to_owned(), StoredDiagnostics { sequence, items });
        drop(inner);
        self.signal.notify_all();
    }

    /// The current sequence number, captured before a document is opened so a
    /// publication that follows can be told from one that was already there.
    pub(crate) fn sequence(&self) -> u64 {
        lock(&self.inner).sequence
    }

    /// The diagnostics for one URI, however old.
    pub(crate) fn latest(&self, uri: &str) -> Option<Vec<Value>> {
        lock(&self.inner)
            .by_uri
            .get(uri)
            .map(|stored| stored.items.clone())
    }

    /// How many error-severity diagnostics the server has published for files
    /// other than `uri`.
    ///
    /// A write-time check reports the file the call wrote and nothing else: a
    /// whole-project dump buries the one diagnostic that matters. The count is
    /// what tells a model that the project is not clean without handing it the
    /// list, and it is read from the publications the server already made - no
    /// extra request, no second source of truth.
    pub(crate) fn errors_elsewhere(&self, uri: &str) -> usize {
        lock(&self.inner)
            .by_uri
            .iter()
            .filter(|(published, _)| published.as_str() != uri)
            .map(|(_, stored)| {
                stored
                    .items
                    .iter()
                    .filter(|item| item.get("severity").and_then(Value::as_u64) == Some(1))
                    .count()
            })
            .sum()
    }

    /// Wait up to `timeout` for a publication newer than `after`.
    ///
    /// `Ok` is the new diagnostics; `Err` is the settle window closing or the
    /// transport dying. The caller reports the difference; this method never
    /// turns a missing publication into an empty successful answer.
    pub(crate) fn wait_after(
        &self,
        uri: &str,
        after: u64,
        timeout: Duration,
    ) -> Result<(u64, Vec<Value>), ()> {
        let mut inner = lock(&self.inner);
        loop {
            if let Some(stored) = inner.by_uri.get(uri)
                && stored.sequence > after
            {
                return Ok((stored.sequence, stored.items.clone()));
            }
            if inner.dead {
                return Err(());
            }
            let (guard, wait) = self
                .signal
                .wait_timeout(inner, timeout)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            inner = guard;
            if wait.timed_out() {
                // One last look, because a publication may have landed between
                // the timeout and this read.
                if let Some(stored) = inner.by_uri.get(uri)
                    && stored.sequence > after
                {
                    return Ok((stored.sequence, stored.items.clone()));
                }
                drop(inner);
                return Err(());
            }
        }
    }

    /// Mark the transport dead and wake every waiter.
    fn mark_dead(&self) {
        let mut inner = lock(&self.inner);
        inner.dead = true;
        drop(inner);
        self.signal.notify_all();
    }
}

/// One server child and the pipes around it.
pub(crate) struct Rpc {
    pub(crate) child: Child,
    stdin: Arc<Mutex<ChildStdin>>,
    pending: Arc<Mutex<Pending>>,
    diagnostics: Arc<Diagnostics>,
    readiness: Arc<Readiness>,
    next_id: AtomicI64,
    dead: Arc<AtomicBool>,
    stderr: Arc<Mutex<VecDeque<String>>>,
}

impl Rpc {
    /// Spawn one server and start its reader.
    pub(crate) fn spawn(
        command: &str,
        args: &[String],
        root: &std::path::Path,
        server: &str,
    ) -> Result<Self, LspError> {
        let mut child = Command::new(command)
            .args(args)
            .current_dir(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| LspError::Spawn {
                server: server.to_owned(),
                command: command.to_owned(),
                message: error.to_string(),
            })?;
        let stdin = child.stdin.take().ok_or_else(|| LspError::Spawn {
            server: server.to_owned(),
            command: command.to_owned(),
            message: "the child has no stdin pipe".to_owned(),
        })?;
        let stdout = child.stdout.take().ok_or_else(|| LspError::Spawn {
            server: server.to_owned(),
            command: command.to_owned(),
            message: "the child has no stdout pipe".to_owned(),
        })?;
        let stderr = child.stderr.take();
        let stdin = Arc::new(Mutex::new(stdin));
        let pending: Arc<Mutex<Pending>> = Arc::new(Mutex::new(HashMap::new()));
        let diagnostics = Arc::new(Diagnostics::default());
        let readiness = Arc::new(Readiness::default());
        let dead = Arc::new(AtomicBool::new(false));
        let stderr_lines = Arc::new(Mutex::new(VecDeque::new()));
        if let Err(error) = spawn_reader(
            stdout,
            Arc::clone(&stdin),
            Arc::clone(&pending),
            Arc::clone(&diagnostics),
            Arc::clone(&readiness),
            Arc::clone(&dead),
        ) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(LspError::Spawn {
                server: server.to_owned(),
                command: command.to_owned(),
                message: format!("the reader thread could not be started: {error}"),
            });
        }
        if let Some(stderr) = stderr {
            spawn_stderr(stderr, Arc::clone(&stderr_lines));
        }
        Ok(Self {
            child,
            stdin,
            pending,
            diagnostics,
            readiness,
            next_id: AtomicI64::new(1),
            dead,
            stderr: stderr_lines,
        })
    }

    /// The diagnostics store, for a session's settle window.
    pub(crate) fn diagnostics(&self) -> &Arc<Diagnostics> {
        &self.diagnostics
    }

    /// Wait for the server to finish indexing before a request is sent.
    pub(crate) fn wait_ready(
        &self,
        method: &str,
        timeout: Duration,
        cancel: Option<&RequestCancel>,
    ) -> Result<(), LspError> {
        self.readiness.wait_ready(method, timeout, cancel)
    }

    /// Whether the reader has seen EOF or a malformed frame.
    pub(crate) fn is_dead(&self) -> bool {
        self.dead.load(Ordering::SeqCst)
    }

    /// The last stderr lines, joined, for a failed start's detail.
    pub(crate) fn stderr_tail(&self) -> String {
        lock(&self.stderr)
            .iter()
            .cloned()
            .collect::<Vec<String>>()
            .join("\n")
    }

    /// Send one request and wait for its answer.
    pub(crate) fn request(
        &self,
        method: &str,
        params: &Value,
        timeout: Duration,
    ) -> Result<Value, LspError> {
        self.request_with_cancel(method, params, timeout, None)
    }

    /// `request`, with a handle that can cancel it.
    ///
    /// The cancel is best-effort by design: LSP says a server may ignore
    /// `$/cancelRequest`, so the bounded request timeout remains the backstop.
    /// What the handle guarantees is that a deferred call's session end asks
    /// the server to stop instead of waiting the whole bound out.
    pub(crate) fn request_with_cancel(
        &self,
        method: &str,
        params: &Value,
        timeout: Duration,
        cancel: Option<&RequestCancel>,
    ) -> Result<Value, LspError> {
        if cancel.is_some_and(RequestCancel::cancelled) {
            return Err(LspError::Cancelled {
                method: method.to_owned(),
            });
        }
        if self.is_dead() {
            return Err(LspError::Transport {
                method: method.to_owned(),
                message: "the server had already closed its output".to_owned(),
            });
        }
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (sender, receiver): (AnswerSender, AnswerReceiver) = channel();
        lock(&self.pending).insert(id, (method.to_owned(), sender));
        let frame = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        if let Err(error) = write_frame(&self.stdin, &frame) {
            lock(&self.pending).remove(&id);
            return Err(LspError::Transport {
                method: method.to_owned(),
                message: error,
            });
        }
        if let Some(cancel) = cancel {
            cancel.publish(&self.stdin, id);
        }
        let answer = match receiver.recv_timeout(timeout) {
            Ok(answer) => answer,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                lock(&self.pending).remove(&id);
                if cancel.is_some_and(RequestCancel::cancelled) {
                    Err(LspError::Cancelled {
                        method: method.to_owned(),
                    })
                } else {
                    Err(LspError::Timeout {
                        method: method.to_owned(),
                        ms: u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX),
                    })
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Err(LspError::Transport {
                method: method.to_owned(),
                message: "the reader stopped before the answer arrived".to_owned(),
            }),
        };
        if let Some(cancel) = cancel {
            cancel.release();
        }
        answer
    }

    /// Send one notification. There is no answer, so there is no channel.
    pub(crate) fn notify(&self, method: &str, params: &Value) -> Result<(), LspError> {
        if self.is_dead() {
            return Err(LspError::Transport {
                method: method.to_owned(),
                message: "the server had already closed its output".to_owned(),
            });
        }
        let frame = json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        });
        write_frame(&self.stdin, &frame).map_err(|message| LspError::Transport {
            method: method.to_owned(),
            message,
        })
    }

    /// Ask the server to shut down, tell it to exit, then make sure it has.
    ///
    /// The shutdown request has a short bound of its own: a server that does
    /// not answer it is exactly the case `kill` exists for, and waiting the
    /// request timeout here would make tearing down an idle session as slow as
    /// the failure it is recovering from.
    pub(crate) fn stop(&mut self) {
        let _ = self.request("shutdown", &Value::Null, Duration::from_millis(500));
        let _ = self.notify("exit", &Value::Null);
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for Rpc {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The reader loop: frames in, responses and notifications out.
fn spawn_reader(
    stdout: ChildStdout,
    stdin: Arc<Mutex<ChildStdin>>,
    pending: Arc<Mutex<Pending>>,
    diagnostics: Arc<Diagnostics>,
    readiness: Arc<Readiness>,
    dead: Arc<AtomicBool>,
) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name("automata-lsp-reader".to_owned())
        .spawn(move || {
            let mut reader = BufReader::new(stdout);
            while let Ok(value) = read_frame(&mut reader) {
                if !dispatch(&value, &stdin, &pending, &diagnostics, &readiness) {
                    break;
                }
            }
            dead.store(true, Ordering::SeqCst);
            diagnostics.mark_dead();
            readiness.mark_dead();
            let waiting = std::mem::take(&mut *lock(&pending));
            for (method, sender) in waiting.into_values() {
                let _ = sender.send(Err(LspError::Transport {
                    method,
                    message: "the server closed its output".to_owned(),
                }));
            }
        })
        .map(|_| ())
}

/// Drain stderr so a chatty server cannot fill its pipe and block.
fn spawn_stderr(stderr: std::process::ChildStderr, lines: Arc<Mutex<VecDeque<String>>>) {
    let _ = std::thread::Builder::new()
        .name("automata-lsp-stderr".to_owned())
        .spawn(move || {
            let reader = BufReader::new(stderr);
            for line in reader.lines().map_while(Result::ok) {
                let mut lines = lock(&lines);
                if lines.len() == STDERR_TAIL {
                    lines.pop_front();
                }
                lines.push_back(line);
            }
        });
}

/// Route one decoded message. `false` means the loop should stop.
fn dispatch(
    value: &Value,
    stdin: &Arc<Mutex<ChildStdin>>,
    pending: &Arc<Mutex<Pending>>,
    diagnostics: &Arc<Diagnostics>,
    readiness: &Arc<Readiness>,
) -> bool {
    let id = value.get("id").cloned();
    let method = value
        .get("method")
        .and_then(Value::as_str)
        .map(str::to_owned);
    match (id, method) {
        (Some(id), Some(method)) => {
            // A server request. No client capability this crate declares asks
            // the server to edit a file, so `workspace/applyEdit` is answered
            // with `applied: false` rather than performed.
            let answer = match method.as_str() {
                "workspace/configuration" => {
                    let count = value
                        .get("params")
                        .and_then(|params| params.get("items"))
                        .and_then(Value::as_array)
                        .map_or(0, Vec::len);
                    Value::Array(vec![Value::Null; count])
                }
                "workspace/applyEdit" => json!({"applied": false}),
                "workspace/workspaceFolders" => Value::Array(Vec::new()),
                _ => Value::Null,
            };
            let frame = json!({"jsonrpc": "2.0", "id": id, "result": answer});
            let _ = write_frame(stdin, &frame);
        }
        (Some(id), None) => {
            let Some(id) = id.as_i64() else {
                return true;
            };
            let Some((method, sender)) = lock(pending).remove(&id) else {
                return true;
            };
            if let Some(error) = value.get("error") {
                let code = error.get("code").and_then(Value::as_i64).unwrap_or(0);
                let message = error
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("no message")
                    .to_owned();
                let _ = sender.send(Err(LspError::ServerError {
                    method,
                    code,
                    message,
                }));
            } else {
                let _ = sender.send(Ok(value.get("result").cloned().unwrap_or(Value::Null)));
            }
        }
        (None, Some(method)) => {
            if let Some(params) = value.get("params") {
                match method.as_str() {
                    "textDocument/publishDiagnostics" => {
                        if let Some(uri) = params.get("uri").and_then(Value::as_str) {
                            let items = params
                                .get("diagnostics")
                                .and_then(Value::as_array)
                                .cloned()
                                .unwrap_or_default();
                            diagnostics.publish(uri, items);
                        }
                    }
                    "$/progress" => readiness.progress(params),
                    "experimental/serverStatus" => readiness.status(params),
                    _ => {}
                }
            }
        }
        (None, None) => {}
    }
    true
}

/// Read one `Content-Length` frame.
fn read_frame(reader: &mut impl BufRead) -> Result<Value, String> {
    let mut length: Option<usize> = None;
    loop {
        let mut line = String::new();
        let read = reader
            .read_line(&mut line)
            .map_err(|error| error.to_string())?;
        if read == 0 {
            return Err("the server closed its output".to_owned());
        }
        let line = line.trim_end_matches(['\r', '\n']);
        if line.is_empty() {
            break;
        }
        let Some((name, value)) = line.split_once(':') else {
            return Err(format!("a header line is not `Name: value`: `{line}`"));
        };
        if name.eq_ignore_ascii_case("content-length") {
            length = Some(
                value
                    .trim()
                    .parse::<usize>()
                    .map_err(|error| format!("Content-Length is not a number: {error}"))?,
            );
        }
    }
    let length = length.ok_or_else(|| "a frame has no Content-Length".to_owned())?;
    if length > MAX_FRAME {
        return Err(format!(
            "a frame of {length} bytes is over the {MAX_FRAME} bound"
        ));
    }
    let mut body = vec![0_u8; length];
    reader
        .read_exact(&mut body)
        .map_err(|error| error.to_string())?;
    serde_json::from_slice(&body).map_err(|error| format!("the body is not JSON: {error}"))
}

/// Write one frame.
fn write_frame(stdin: &Arc<Mutex<ChildStdin>>, value: &Value) -> Result<(), String> {
    let body = serde_json::to_vec(value).map_err(|error| error.to_string())?;
    let mut stdin = lock(stdin);
    write!(stdin, "Content-Length: {}\r\n\r\n", body.len()).map_err(|error| error.to_string())?;
    stdin.write_all(&body).map_err(|error| error.to_string())?;
    stdin.flush().map_err(|error| error.to_string())
}

/// Lock a mutex, recovering a poisoned guard.
///
/// A panic in a handler while the lock was held should not turn every later
/// call into a second panic; the invariant the lock protects is the data's, and
/// the poisoned data is still readable.
fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_round_trips_through_content_length() -> Result<(), Box<dyn std::error::Error>> {
        let value = json!({"jsonrpc": "2.0", "id": 7, "result": {"ok": true}});
        let body = serde_json::to_vec(&value)?;
        let text = format!(
            "Content-Length: {}\r\n\r\n{}",
            body.len(),
            String::from_utf8(body)?
        );
        let mut reader = BufReader::new(std::io::Cursor::new(text.into_bytes()));
        assert_eq!(read_frame(&mut reader)?, value);
        Ok(())
    }

    #[test]
    fn diagnostics_wait_returns_the_publication_it_was_waiting_for() {
        let diagnostics = Diagnostics::default();
        let after = diagnostics.sequence();
        diagnostics.publish("file:///a.rs", vec![json!({"message": "one"})]);
        let (_, items) = diagnostics
            .wait_after("file:///a.rs", after, Duration::from_millis(10))
            .unwrap_or_else(|()| (0, Vec::new()));
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["message"], "one");
    }

    #[test]
    fn the_error_count_elsewhere_names_no_file_and_counts_only_errors() {
        let diagnostics = Diagnostics::default();
        diagnostics.publish(
            "file:///written.rs",
            vec![json!({"severity": 1, "message": "this file's own error"})],
        );
        diagnostics.publish(
            "file:///other.rs",
            vec![
                json!({"severity": 1, "message": "an error"}),
                json!({"severity": 2, "message": "a warning is not an error"}),
                json!({"severity": 1, "message": "another error"}),
            ],
        );
        assert_eq!(
            diagnostics.errors_elsewhere("file:///written.rs"),
            2,
            "the written file's own diagnostic is not counted elsewhere"
        );
        assert_eq!(
            diagnostics.errors_elsewhere("file:///other.rs"),
            1,
            "and the count follows the file the caller names"
        );
    }

    #[test]
    fn readiness_waits_for_progress_to_end_and_quiescence() {
        let readiness = Readiness::default();
        readiness.progress(&json!({"token": "index", "value": {"kind": "begin"}}));
        readiness.status(&json!({"quiescent": false, "health": "ok"}));
        assert!(matches!(
            readiness.wait_ready("textDocument/hover", Duration::from_millis(20), None),
            Err(LspError::NotReady { .. })
        ));
        readiness.status(&json!({"quiescent": true, "health": "ok"}));
        assert!(
            readiness
                .wait_ready("textDocument/hover", Duration::from_millis(20), None)
                .is_err(),
            "active progress keeps the session not ready even when quiescent"
        );
        readiness.progress(&json!({"token": "index", "value": {"kind": "end"}}));
        assert!(
            readiness
                .wait_ready("textDocument/hover", Duration::from_millis(100), None)
                .is_ok()
        );
    }

    #[test]
    fn readiness_does_not_stall_a_server_that_signals_nothing() {
        let readiness = Readiness::default();
        let started = std::time::Instant::now();
        assert!(
            readiness
                .wait_ready("textDocument/hover", Duration::from_secs(5), None)
                .is_ok()
        );
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "a server without readiness signals must not wait the request timeout"
        );
    }

    #[test]
    fn diagnostics_wait_closes_its_window_instead_of_sleeping_forever() {
        let diagnostics = Diagnostics::default();
        let after = diagnostics.sequence();
        let started = std::time::Instant::now();
        assert!(
            diagnostics
                .wait_after("file:///missing.rs", after, Duration::from_millis(20))
                .is_err()
        );
        assert!(started.elapsed() < Duration::from_secs(2), "the bound held");
    }
}
