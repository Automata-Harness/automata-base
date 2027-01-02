// SPDX-License-Identifier: MIT OR Apache-2.0
//! Scratch directories and stand-in servers for the MCP tests.

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use replen_base::replen_mcp::{ChildSpec, PROTOCOL_VERSION};
use replen_base::replen_sandbox::Launcher;
use serde_json::Value;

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
    pub fn new(label: &str) -> Result<Self, Box<dyn std::error::Error>> {
        let root = std::env::var_os("REPLEN_TEST_TMPDIR")
            .map_or_else(|| PathBuf::from("/tmp/opencode"), PathBuf::from);
        fs::create_dir_all(&root)?;
        let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        let path = root.join(format!(
            "replen-mcp-{label}-{}-{counter}-{nanos}",
            std::process::id()
        ));
        fs::create_dir(&path)?;
        Ok(Self { path })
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

/// A launcher that only honours the argv contract, with no recording.
///
/// Installed for the reason [`recording_launcher`] states, and under the
/// launcher's own name for the reason it gives.
///
/// # Errors
///
/// Returns the operating system's reason when the script cannot be installed.
pub fn launcher(fixture: &Fixture) -> Result<Launcher, Box<dyn std::error::Error>> {
    let path = replen_base::replen_testkit::executable::install(
        fixture.path(),
        replen_base::replen_sandbox::LAUNCHER,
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
/// Returns [`replen_base::replen_mcp::McpError`] when the spec is refused.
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

/// A profile shaped like `replen_base::replen_sandbox::Profile::launcher_args`'s output: opaque to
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
