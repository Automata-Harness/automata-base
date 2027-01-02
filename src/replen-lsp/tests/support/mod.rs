//! The fixture server and workspace the integration tests share.
//!
//! The server is written to each test's scratch directory under
//! `/tmp/opencode`, never checked in: a fixture inside the checkout would be a
//! file a test run could find while scanning the tree, and the repository's own
//! `.git` would answer questions the fixture is trying to control.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use replen_base::replen_config::{Artifact, TrustStore};
use replen_base::replen_lsp::{Lsp, SessionConfig};

pub type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A small LSP server that answers the requests the crate makes.
///
/// It records every method to `--log` when asked, publishes one diagnostic on
/// `didOpen`, and can exit after a named method to exercise the restart path.
/// Its answers are fixed and its positions are zero-based, as LSP defines them;
/// the tests assert that the crate's surface adds the one.
pub const FIXTURE: &str = r#"import json
import os
import sys

arguments = sys.argv[1:]


def option(name, default=None):
    if name in arguments:
        return arguments[arguments.index(name) + 1]
    return default


COLUMN = int(option("--column", "5"))
SYNC = int(option("--sync", "1"))
LOG = option("--log")
CRASH_ON = option("--crash-on")
CRASH_ALWAYS = option("--crash-always")
CRASH_MARKER = option("--crash-marker")
documents = {}


def log(method):
    if LOG:
        with open(LOG, "a", encoding="utf-8") as handle:
            handle.write(method + "\n")


def read_message():
    headers = {}
    while True:
        line = sys.stdin.buffer.readline()
        if not line:
            return None
        text = line.decode("ascii").strip()
        if not text:
            break
        name, value = text.split(":", 1)
        headers[name.lower()] = value.strip()
    length = int(headers["content-length"])
    return json.loads(sys.stdin.buffer.read(length))


def send(value):
    body = json.dumps(value, separators=(",", ":")).encode("utf-8")
    sys.stdout.buffer.write(b"Content-Length: %d\r\n\r\n" % len(body))
    sys.stdout.buffer.write(body)
    sys.stdout.buffer.flush()


def answer(request, value):
    send({"jsonrpc": "2.0", "id": request.get("id"), "result": value})


def range_at(line, start, end):
    return {
        "start": {"line": line, "character": start},
        "end": {"line": line, "character": end},
    }


def location(uri):
    return {"uri": uri, "range": range_at(0, 0, COLUMN)}


def hierarchy_item(uri, name):
    return {
        "name": name,
        "kind": 12,
        "uri": uri,
        "range": range_at(0, 0, COLUMN),
        "selectionRange": range_at(0, 0, COLUMN),
    }


def apply_change(text, change):
    if "range" not in change:
        return change["text"]
    lines = text.split("\n")

    def offset(position):
        line = position["line"]
        character = position["character"]
        if line >= len(lines):
            return len(text)
        return min(sum(len(part) + 1 for part in lines[:line]) + character, len(text))

    start = offset(change["range"]["start"])
    end = offset(change["range"]["end"])
    return text[:start] + change["text"] + text[end:]


def publish(uri, text):
    send({
        "jsonrpc": "2.0",
        "method": "textDocument/publishDiagnostics",
        "params": {
            "uri": uri,
            "diagnostics": [{
                "range": range_at(0, 2, 5),
                "severity": 1,
                "code": "FIX1",
                "source": "fixture",
                "message": "fixture diagnostic for %d bytes" % len(text),
            }],
        },
    })


def crash(method):
    if CRASH_ON != method or not CRASH_MARKER:
        return
    if os.path.exists(CRASH_MARKER):
        return
    with open(CRASH_MARKER, "w", encoding="utf-8") as handle:
        handle.write(method)
    os._exit(0)


while True:
    message = read_message()
    if message is None:
        break
    method = message.get("method")
    params = message.get("params") or {}
    if method:
        log(method)
    if CRASH_ALWAYS == method:
        os._exit(0)
    if method == "initialize":
        answer(message, {
            "capabilities": {
                "definitionProvider": True,
                "referencesProvider": True,
                "hoverProvider": True,
                "documentSymbolProvider": True,
                "codeActionProvider": True,
                "renameProvider": True,
                "callHierarchyProvider": True,
                "implementationProvider": True,
                "textDocumentSync": SYNC,
            },
        })
        crash("initialize")
    elif method == "initialized":
        pass
    elif method == "textDocument/didOpen":
        document = params["textDocument"]
        documents[document["uri"]] = document["text"]
        publish(document["uri"], document["text"])
    elif method == "textDocument/didChange":
        uri = params["textDocument"]["uri"]
        text = documents.get(uri, "")
        for change in params["contentChanges"]:
            text = apply_change(text, change)
        documents[uri] = text
        publish(uri, text)
    elif method == "textDocument/definition":
        answer(message, location(params["textDocument"]["uri"]))
        crash("textDocument/definition")
    elif method == "textDocument/references":
        uri = params["textDocument"]["uri"]
        answer(message, [
            location(uri),
            {"uri": uri, "range": range_at(1, 0, COLUMN)},
        ])
    elif method == "textDocument/implementation":
        answer(message, [location(params["textDocument"]["uri"])])
    elif method == "textDocument/hover":
        uri = params["textDocument"]["uri"]
        text = documents.get(uri, "")
        answer(message, {
            "contents": {"kind": "markdown", "value": "fixture hover: %d" % len(text)},
            "range": range_at(0, 0, COLUMN),
        })
        crash("textDocument/hover")
    elif method == "textDocument/documentSymbol":
        answer(message, [{
            "name": "fixture_symbol",
            "kind": 12,
            "range": range_at(0, 0, COLUMN),
            "selectionRange": range_at(0, 0, COLUMN),
        }])
    elif method == "textDocument/codeAction":
        uri = params["textDocument"]["uri"]
        if "range" not in params:
            send({
                "jsonrpc": "2.0",
                "id": message.get("id"),
                "error": {"code": -32602, "message": "missing range"},
            })
            continue
        answer(message, [{
            "title": "fixture action",
            "kind": "quickfix",
            "edit": {"changes": {uri: [{
                "range": range_at(0, 0, COLUMN),
                "newText": "fixed",
            }]}},
        }])
    elif method == "textDocument/rename":
        uri = params["textDocument"]["uri"]
        answer(message, {"changes": {uri: [{
            "range": range_at(0, 0, COLUMN),
            "newText": params.get("newName", ""),
        }]}})
    elif method == "textDocument/prepareCallHierarchy":
        answer(message, [hierarchy_item(params["textDocument"]["uri"], "fixture_symbol")])
    elif method == "callHierarchy/incomingCalls":
        answer(message, [{"from": params["item"], "fromRanges": [range_at(0, 0, COLUMN)]}])
    elif method == "callHierarchy/outgoingCalls":
        target = dict(params["item"])
        target["name"] = "fixture_callee"
        answer(message, [{"to": target, "fromRanges": [range_at(0, 0, COLUMN)]}])
    elif method == "shutdown":
        answer(message, None)
    elif method == "exit":
        break
    elif "id" in message:
        answer(message, None)
"#;

/// Write the fixture script under `root` and answer its path.
pub fn install_server(root: &Path) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let path = root.join("fixture_lsp.py");
    std::fs::write(&path, FIXTURE)?;
    Ok(path)
}

/// A workspace with one source file and the `.replen` directory.
pub fn workspace(
    label: &str,
) -> Result<(replen_base::replen_testkit::TempDir, PathBuf), Box<dyn std::error::Error>> {
    let directory = replen_base::replen_testkit::TempDir::new(label)?;
    std::fs::create_dir_all(directory.join(replen_base::replen_core::WORKSPACE_MARKER))?;
    std::fs::write(
        directory.join("hello.fixture"),
        "fixture symbol\nsecond line\n",
    )?;
    Ok((directory, PathBuf::new()))
}

/// One entry a test writes into `lsp.toml` under the marker.
pub type Entry<'a> = (&'a str, &'a str, &'a [String], &'a [&'a str], i32);

/// Write `lsp.toml` under the marker from one or more entries.
pub fn write_config(root: &Path, entries: &[Entry<'_>]) -> Result<(), Box<dyn std::error::Error>> {
    let mut text = String::new();
    for (name, command, args, languages, priority) in entries {
        text.push_str("[[server]]\n");
        let _ = writeln!(text, "name = \"{name}\"");
        let _ = writeln!(text, "command = \"{command}\"");
        let args: Vec<String> = args
            .iter()
            .map(|argument| format!("\"{argument}\""))
            .collect();
        let _ = writeln!(text, "args = [{}]", args.join(", "));
        let languages: Vec<String> = languages
            .iter()
            .map(|language| format!("\"{language}\""))
            .collect();
        let _ = writeln!(text, "languages = [{}]", languages.join(", "));
        text.push_str("roots = []\n");
        let _ = writeln!(text, "priority = {priority}\n");
    }
    std::fs::write(root.join(replen_base::replen_lsp::workspace_file()), text)?;
    Ok(())
}

/// Accept one workspace entry by name, pinning the current file bytes.
pub fn accept(
    root: &Path,
    trust_path: &Path,
    name: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let bytes = std::fs::read(root.join(replen_base::replen_lsp::workspace_file()))?;
    let artifact = Artifact::lsp(name, replen_base::replen_lsp::workspace_file(), &bytes)?;
    let mut store = TrustStore::load(trust_path)?;
    store.accept(root, &artifact, "test")?;
    Ok(())
}

/// The test config: short bounds so a broken server fails the test, not CI.
#[must_use]
pub const fn config() -> SessionConfig {
    SessionConfig {
        request_timeout: std::time::Duration::from_secs(10),
        startup_timeout: std::time::Duration::from_secs(10),
        diagnostics_settle: std::time::Duration::from_secs(2),
        max_restarts: 3,
        idle: std::time::Duration::from_secs(3600),
    }
}

/// A client over `root` with `trust_path`, using the test bounds.
pub fn client(root: &Path, trust_path: &Path) -> Result<Lsp, Box<dyn std::error::Error>> {
    Ok(Lsp::open(root)?
        .with_trust_path(trust_path)
        .with_config(config()))
}

/// The arguments that make a fixture server answer with a distinct column.
#[must_use]
pub fn arguments(script: &Path, column: u64) -> Vec<String> {
    vec![
        script.display().to_string(),
        "--column".to_owned(),
        column.to_string(),
    ]
}
