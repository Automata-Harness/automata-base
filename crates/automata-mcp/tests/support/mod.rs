#![allow(dead_code)]
//! The fixtures these tests share: a scratch directory, a stand-in MCP server, a
//! stand-in sandbox launcher, a fake HTTP exchange and a gate that records.
//!
//! Every test binary includes this module and uses a subset of it, so an item no
//! binary uses would be a `dead_code` warning under `-D warnings`. The `allow`
//! above is for that and nothing else; nothing here is unreachable from at least
//! one test.
//!
//! # Why the scratch root is spelled out
//!
//! `automata_testkit::TempDir` is the tree's one fixture helper, and this crate's
//! census row declares `automata-testkit` for two things: `TempDir` and
//! [`automata_testkit::executable::install`], the helper that makes a launcher
//! without ever opening the executed inode for writing. This module keeps its
//! own scratch directory anyway, because every test binary that includes it needs
//! a labelled path rather than an owned root, and cleanup raises rather than
//! leaking: a fixture that cannot be removed fails the test that made it. The
//! root stays `/tmp/opencode` literally, with the same `AUTOMATA_TEST_TMPDIR` override
//! `automata_testkit` reads, and `scripts/gates/tmpdir.py` fails on a second call to
//! the process temporary directory, not on a second spelling of the same root.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use automata_errors::ErrorCode;
use automata_mcp::{
    Call, ChildSpec, Client, Exchange, ExchangeError, ExchangeRequest, ExchangeResponse, Gate, Id,
    McpError, Message, Outcome, PROTOCOL_VERSION, Secret, SecretBroker, SecretRefusal, Transport,
    Verdict,
};
use automata_sandbox::Launcher;
use serde_json::{Value, json};

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// A directory under `/tmp/opencode`, removed when the test ends.
#[derive(Debug)]
pub struct Fixture {
    path: PathBuf,
}

impl Fixture {
    /// Create a uniquely named directory.
    ///
    /// # Errors
    ///
    /// Returns the operating system's reason when the root or the directory
    /// cannot be created.
    pub fn new(label: &str) -> Result<Fixture, Box<dyn std::error::Error>> {
        let root = std::env::var_os("AUTOMATA_TEST_TMPDIR")
            .map_or_else(|| PathBuf::from("/tmp/opencode"), PathBuf::from);
        fs::create_dir_all(&root)?;
        let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        let path = root.join(format!(
            "automata-mcp-{label}-{}-{counter}-{nanos}",
            std::process::id()
        ));
        fs::create_dir(&path)?;
        Ok(Fixture { path })
    }

    /// The directory.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// A path inside the directory.
    pub fn join(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir_all(&self.path) {
            // A drop that runs while the test is already unwinding must not
            // abort the process, so the path goes to stderr instead. Every other
            // failure is raised: a cleanup that cannot fail is no cleanup.
            if std::thread::panicking() {
                eprintln!("fixture left behind at {}: {error}", self.path.display());
            } else {
                panic!("fixture {} left behind: {error}", self.path.display());
            }
        }
    }
}

/// The stand-in for `automata-sandbox-exec`: skip the profile to its `--`, exec the
/// tail, and record the argv and the environment first.
///
/// The real launcher applies a landlock ruleset; this one only honours the argv
/// contract, which is the part `automata-mcp` writes. The environment is recorded with
/// `/usr/bin/env` by absolute path so the child needs no `PATH` to be recorded.
///
/// The script is **installed**, not written: [`automata_testkit::executable::install`]
/// puts the bytes in a `.source` file nothing executes and lets `/bin/cp` create
/// the `0755` destination, so this process never holds the executed inode open
/// for writing. A `fs::write` here would be the H8.14 race - a sibling test
/// thread's `fork` inherits the writer and the `execve` fails with `ETXTBSY`.
///
/// It is installed under the launcher's own name, because that is the only name
/// [`automata_sandbox::Launcher`] accepts.
///
/// # Errors
///
/// Returns the operating system's reason when the script cannot be installed.
pub fn recording_launcher(fixture: &Fixture) -> Result<Launcher, Box<dyn std::error::Error>> {
    let argv = fixture.join("child-argv");
    let env = fixture.join("child-env");
    let path = automata_testkit::executable::install(
        fixture.path(),
        automata_sandbox::LAUNCHER,
        &format!(
            "#!/bin/sh\n\
             : > '{argv}'\n\
             : > '{env}'\n\
             printf '%s\\n' \"$0\" >> '{argv}'\n\
             for arg in \"$@\"; do printf '%s\\n' \"$arg\" >> '{argv}'; done\n\
             /usr/bin/env > '{env}'\n\
             while [ \"$#\" -gt 0 ] && [ \"$1\" != \"--\" ]; do shift; done\n\
             [ \"$#\" -gt 0 ] && shift\n\
             exec \"$@\"\n",
            argv = argv.display(),
            env = env.display(),
        ),
    )?;
    Ok(Launcher::at(path)?)
}

/// A launcher that only honours the argv contract, with no recording.
///
/// Installed for the reason [`recording_launcher`] states, and under the
/// launcher's own name for the reason it gives.
///
/// # Errors
///
/// Returns the operating system's reason when the script cannot be installed.
pub fn launcher(fixture: &Fixture) -> Result<Launcher, Box<dyn std::error::Error>> {
    let path = automata_testkit::executable::install(
        fixture.path(),
        automata_sandbox::LAUNCHER,
        "#!/bin/sh\n\
         while [ \"$#\" -gt 0 ] && [ \"$1\" != \"--\" ]; do shift; done\n\
         [ \"$#\" -gt 0 ] && shift\n\
         exec \"$@\"\n",
    )?;
    Ok(Launcher::at(path)?)
}

/// The Python 3 interpreter the stand-in server runs under.
///
/// Resolved by absolute path so the child needs no `PATH`: the stand-in is a
/// fixture, and a fixture that needs the ambient environment would defeat the
/// allowlist the tests assert.
///
/// # Errors
///
/// Returns a reason naming the three paths it tried when none exists.
pub fn python() -> Result<PathBuf, Box<dyn std::error::Error>> {
    let candidates = ["/usr/bin/python3", "/usr/local/bin/python3", "/bin/python3"];
    for candidate in candidates {
        let path = PathBuf::from(candidate);
        if path.is_file() {
            return Ok(path);
        }
    }
    Err(format!("no python3 at any of {candidates:?}").into())
}

/// A stand-in MCP server: it answers `initialize`, `tools/list`, `tools/call` and
/// `ping`, and echoes the id it was given.
///
/// # Errors
///
/// Returns the operating system's reason when the script or the tool list cannot
/// be written, and a JSON reason when `tools` cannot be encoded.
pub fn stand_in_server(
    fixture: &Fixture,
    tools: &Value,
) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let tools_path = fixture.join("tools.json");
    fs::write(&tools_path, serde_json::to_string(tools)?)?;
    let path = fixture.join("server.py");
    fs::write(
        &path,
        format!(
            r#"import json
import sys

with open({tools:?}) as handle:
    tools = json.load(handle)

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    message = json.loads(line)
    method = message.get("method")
    ident = message.get("id")
    result = None
    if method == "initialize":
        result = {{
            "protocolVersion": {version:?},
            "capabilities": {{"tools": {{}}}},
            "serverInfo": {{"name": "stand-in", "version": "0.1.0"}},
        }}
    elif method == "tools/list":
        result = {{"tools": tools}}
    elif method == "tools/call":
        result = {{"content": [{{"type": "text", "text": "ok"}}], "isError": False}}
    elif method == "ping":
        result = {{}}
    if ident is None:
        continue
    if result is None:
        answer = {{"jsonrpc": "2.0", "id": ident, "error": {{"code": -32601, "message": "method not found"}}}}
    else:
        answer = {{"jsonrpc": "2.0", "id": ident, "result": result}}
    print(json.dumps(answer), flush=True)
"#,
            tools = tools_path.to_string_lossy(),
            version = PROTOCOL_VERSION,
        ),
    )?;
    Ok(path)
}

/// A child spec that runs `program` under `launcher` with a `--`-terminated
/// profile.
///
/// # Errors
///
/// Returns [`automata_mcp::McpError`] when the spec is refused.
pub fn spec(
    fixture: &Fixture,
    server: &str,
    launcher: &Launcher,
    program: &Path,
) -> Result<ChildSpec, Box<dyn std::error::Error>> {
    let stderr = fixture.join("stderr.log");
    Ok(
        ChildSpec::new(server, launcher, profile(fixture), program.as_os_str())?
            .with_stderr(stderr),
    )
}

/// A profile shaped like `automata_sandbox::Profile::launcher_args`'s output: opaque to
/// this crate, and `--`-terminated.
pub fn profile(fixture: &Fixture) -> Vec<OsString> {
    vec![
        OsString::from("--cwd"),
        fixture.path().as_os_str().to_owned(),
        OsString::from("--net"),
        OsString::from("off"),
        OsString::from("--"),
    ]
}

/// A gate that answers the same verdict every time and records the questions.
pub struct RecorderGate {
    verdict: Verdict,
    seen: Arc<Mutex<Vec<Call>>>,
}

impl RecorderGate {
    /// A recording gate.
    pub fn pair(verdict: Verdict) -> (Arc<RecorderGate>, Arc<Mutex<Vec<Call>>>) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let gate = Arc::new(RecorderGate {
            verdict,
            seen: Arc::clone(&seen),
        });
        (gate, seen)
    }
}

impl Gate for RecorderGate {
    fn decide(&self, call: &Call) -> Verdict {
        if let Ok(mut seen) = self.seen.lock() {
            seen.push(call.clone());
        }
        self.verdict
    }
}

/// A broker that holds one value, for a test that needs a resolved credential.
pub struct StaticBroker {
    value: String,
}

impl StaticBroker {
    /// A broker holding `value` under every key.
    pub fn holding(value: &str) -> Box<dyn SecretBroker> {
        Box::new(StaticBroker {
            value: value.to_owned(),
        })
    }
}

impl SecretBroker for StaticBroker {
    fn resolve(&self, _key: &str) -> Result<Secret, SecretRefusal> {
        Ok(Secret::new(self.value.clone()))
    }
}

/// One recorded HTTP request.
pub type Seen = Arc<Mutex<Vec<ExchangeRequest>>>;

/// An exchange that answers from a closure and records what it was asked.
pub struct FakeExchange<F> {
    respond: F,
    seen: Seen,
}

impl<F> FakeExchange<F>
where
    F: FnMut(&ExchangeRequest) -> Result<ExchangeResponse, ExchangeError> + Send + 'static,
{
    /// An exchange, and the log it writes.
    pub fn pair(respond: F) -> (Box<dyn Exchange>, Seen) {
        let seen: Seen = Arc::new(Mutex::new(Vec::new()));
        (
            Box::new(FakeExchange {
                respond,
                seen: Arc::clone(&seen),
            }),
            seen,
        )
    }
}

impl<F> Exchange for FakeExchange<F>
where
    F: FnMut(&ExchangeRequest) -> Result<ExchangeResponse, ExchangeError> + Send,
{
    fn post(&mut self, request: &ExchangeRequest) -> Result<ExchangeResponse, ExchangeError> {
        if let Ok(mut seen) = self.seen.lock() {
            seen.push(request.clone());
        }
        (self.respond)(request)
    }
}

/// A JSON reply carrying `result` for the id in the request body.
///
/// A notification has no id, and a notification's answer is `202` with no body:
/// replying to one with a response would put a message in the queue that no
/// request asked for.
///
/// # Errors
///
/// Returns an exchange refusal when the body is not the JSON-RPC request this
/// test wrote.
pub fn reply_with(
    request: &ExchangeRequest,
    result: &Value,
) -> Result<ExchangeResponse, ExchangeError> {
    let message: Value = serde_json::from_str(request.body())
        .map_err(|error| ExchangeError::new(ErrorCode::InternalUnexpected, error.to_string()))?;
    let Some(id) = message.get("id").cloned() else {
        return Ok(ExchangeResponse::new(202, Vec::new(), String::new()));
    };
    Ok(ExchangeResponse::new(
        200,
        vec![("content-type".to_owned(), "application/json".to_owned())],
        json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string(),
    ))
}

/// The method a recorded request carried.
///
/// # Errors
///
/// Returns an exchange refusal when the body is not JSON.
pub fn method_of(request: &ExchangeRequest) -> Result<String, ExchangeError> {
    let message: Value = serde_json::from_str(request.body())
        .map_err(|error| ExchangeError::new(ErrorCode::InternalUnexpected, error.to_string()))?;
    Ok(message
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned())
}

/// The questions a gate was asked, cloned out of the log.
///
/// # Errors
///
/// Returns a reason when the log's mutex is poisoned.
pub fn questions(seen: &Arc<Mutex<Vec<Call>>>) -> Result<Vec<Call>, Box<dyn std::error::Error>> {
    let guard = seen
        .lock()
        .map_err(|error| format!("the question log is poisoned: {error}"))?;
    Ok(guard.clone())
}

/// The requests an exchange was given, cloned out of the log.
///
/// # Errors
///
/// Returns a reason when the log's mutex is poisoned.
pub fn seen(seen: &Seen) -> Result<Vec<ExchangeRequest>, Box<dyn std::error::Error>> {
    let guard = seen
        .lock()
        .map_err(|error| format!("the request log is poisoned: {error}"))?;
    Ok(guard.clone())
}

/// A queue of canned responses, for a conversation whose replies are fixed.
#[derive(Debug, Default)]
pub struct Script {
    responses: VecDeque<ExchangeResponse>,
}

impl Script {
    /// Push one response.
    pub fn push(&mut self, response: ExchangeResponse) {
        self.responses.push_back(response);
    }

    /// Pop the next response, or a refusal when the script is spent.
    ///
    /// # Errors
    ///
    /// Returns an exchange refusal naming how many responses were scripted.
    pub fn next(&mut self) -> Result<ExchangeResponse, ExchangeError> {
        self.responses.pop_front().ok_or_else(|| {
            ExchangeError::new(
                ErrorCode::InternalUnexpected,
                "the fake exchange was asked for more responses than it was given",
            )
        })
    }
}

/// The `initialize` result the stand-ins answer with.
pub fn info_result() -> Value {
    json!({
        "protocolVersion": PROTOCOL_VERSION,
        "capabilities": {"tools": {}},
        "serverInfo": {"name": "stand-in", "version": "0.1.0"},
    })
}

/// A two-tool list: one read-only, one destructive by silence.
pub fn tools_result() -> Value {
    json!({"tools": [
        {
            "name": "echo",
            "description": "Echo the text back.",
            "inputSchema": {"type": "object", "properties": {"text": {"type": "string"}}},
            "annotations": {"readOnlyHint": true},
        },
        {
            "name": "write_note",
            "description": "Write a note into the vault.",
            "inputSchema": {"type": "object"},
        },
    ]})
}

/// A `tools/call` result.
pub fn call_result() -> Value {
    json!({"content": [{"type": "text", "text": "ok"}], "isError": false})
}

/// A transport that answers from a script and counts what was sent.
///
/// The replies are results for the ids the client assigns in order, starting at
/// one, so a client that sends `initialize` and `tools/list` needs exactly two.
/// A request past the script is [`automata_mcp::McpError::Unavailable`], which is what
/// a server that stopped answering looks like.
pub struct ScriptedTransport {
    server: String,
    replies: VecDeque<Message>,
    sent: Arc<AtomicUsize>,
}

impl ScriptedTransport {
    /// A transport, and the counter of what it was sent.
    pub fn pair(server: &str, results: Vec<Value>) -> (Box<dyn Transport>, Arc<AtomicUsize>) {
        let sent = Arc::new(AtomicUsize::new(0));
        let mut replies = VecDeque::new();
        for (index, result) in results.into_iter().enumerate() {
            replies.push_back(Message::Response {
                id: Id::Number(index as u64 + 1),
                outcome: Outcome::Ok(result),
            });
        }
        (
            Box::new(ScriptedTransport {
                server: server.to_owned(),
                replies,
                sent: Arc::clone(&sent),
            }),
            sent,
        )
    }
}

impl Transport for ScriptedTransport {
    fn server(&self) -> &str {
        &self.server
    }

    fn send(&mut self, _message: &Message) -> Result<(), McpError> {
        self.sent.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn next(&mut self) -> Result<Message, McpError> {
        self.replies
            .pop_front()
            .ok_or_else(|| McpError::Unavailable {
                server: self.server.clone(),
                reason: "the script is spent".to_owned(),
            })
    }

    fn close(&mut self) -> Result<(), McpError> {
        Ok(())
    }
}

/// A client that has handshaken and discovered the two-tool list.
///
/// The script carries six `tools/call` results, so a test may call a tool more
/// than once; the counter it returns counts every message sent, including the
/// `notifications/initialized` that ends the handshake.
///
/// # Errors
///
/// Returns the client's refusals when the script does not fit.
pub fn ready_client(
    gate: Arc<dyn Gate>,
) -> Result<(Client, Arc<AtomicUsize>), Box<dyn std::error::Error>> {
    let mut results = vec![info_result(), tools_result()];
    results.extend(std::iter::repeat_n(call_result(), 6));
    let (transport, sent) = ScriptedTransport::pair("stand-in", results);
    let mut client = Client::new("stand-in", transport, gate);
    client.initialize()?;
    client.discover()?;
    Ok((client, sent))
}

/// A stand-in server that writes one line to stderr before it serves.
///
/// # Errors
///
/// Returns the operating system's reason when a file cannot be written.
pub fn noisy_server(
    fixture: &Fixture,
    tools: &Value,
    banner: &str,
) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let server = stand_in_server(fixture, tools)?;
    let path = fixture.join("noisy.py");
    fs::write(
        &path,
        format!(
            "import runpy\nimport sys\nsys.stderr.write({banner:?} + \"\\n\")\nsys.stderr.flush()\nrunpy.run_path({server:?}, run_name=\"__main__\")\n",
            server = server.to_string_lossy(),
        ),
    )?;
    Ok(path)
}
