//! `diagnose::after_write`: ask the server once, at the write, and shape it.
//!
//! A model writes code, and the first thing that knows whether it is correct is
//! a language server. This module is that answer, asked **once**, after the
//! bytes and the formatter are on disk, and shaped so the write's own result
//! can carry it: the model learns what it broke in the same turn, not one turn
//! later when a test fails.
//!
//! # What the answer carries
//!
//! Not a count. A diagnostic is only useful with the facts needed to act on it,
//! and every one of them comes from the server:
//!
//! - [`severity`](Diagnostics::to_json) is the server's own `error` / `warning`
//!   / `information` / `hint`. A hint is never shown as an error, because a
//!   model that spends a turn on a style nit while a type error stands has been
//!   told the wrong thing.
//! - the **range**, both ends, 1-based, converted once by
//!   [`crate::replen_lsp::normalize`]. It is measured on the file as the write left it:
//!   the caller runs this *after* the formatter, so the lines have already
//!   moved (R2.5c).
//! - the **message and the code** (`E0308`, `reportMissingImports`).
//! - only the diagnostics for the file that was written, plus `elsewhere`, the
//!   count of error-severity diagnostics the server published for other files.
//!   A whole-project dump is hundreds of entries and buries the one that
//!   matters.
//!
//! # Three states, and none of them is "clean by accident"
//!
//! | state | meaning |
//! |---|---|
//! | [`SETTLED`] | the server published for this file inside the settle window |
//! | [`PENDING`] | the window closed without a publication; `bound_ms` says what was waited, and any `items` are what was known before |
//! | [`UNAVAILABLE`] | there is no server for the language, and `code`/`reason` say why |
//!
//! A timeout is a fact, not a failure: the write succeeded, and "unknown" is
//! not "clean". A missing backend is a typed refusal from
//! [`crate::replen_lsp::error::LspError`] - `lsp-missing-tool` names the `[[server]]` entry
//! that would fix it - and it is reported as a degradation of the write, never
//! as a failed write.
//!
//! # One wait, one condition
//!
//! The wait is the session's own `diagnostics`: a `Condvar` the reader signals
//! when the server publishes, bounded by
//! [`crate::replen_lsp::session::SessionConfig::diagnostics_settle`]. There is no sleep
//! here and none below: a large project settles slower than a small one, and a
//! fixed pause is both the house rule's forbidden thing and simply wrong.

use std::path::Path;
use std::time::Duration;

use serde_json::{Value, json};

use crate::replen_lsp::client::{DocumentRequest, Lsp};
use crate::replen_lsp::error::LspError;
use crate::replen_lsp::normalize;

/// The server published for the file inside the settle window.
pub const SETTLED: &str = "settled";
/// The settle window closed without a publication for the file.
pub const PENDING: &str = "pending";
/// No server answers for the language, or it could not be asked.
pub const UNAVAILABLE: &str = "unavailable";

/// What a language server said about one written file.
///
/// Every field describes the check, never a failed call: the write that
/// produced the file already succeeded, and
/// [`merge_into`](Diagnostics::merge_into) adds this value to its result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostics {
    /// [`SETTLED`], [`PENDING`] or [`UNAVAILABLE`].
    pub state: &'static str,
    /// The file, relative to the workspace when it is under it.
    pub path: String,
    /// The language the caller named.
    pub language: String,
    /// The server that answered, when one did.
    pub server: Option<String>,
    /// The diagnostics for this file, in the server's order.
    pub items: Vec<Value>,
    /// How many error-severity diagnostics the server published for other
    /// files. The list is not carried: this is the summary that says the
    /// project is not clean without burying the file that was written.
    pub elsewhere: u64,
    /// The settle window that was waited, when one was.
    pub bound: Option<Duration>,
    /// The typed refusal, when there was no answer to wait for.
    pub error: Option<LspError>,
}

impl Diagnostics {
    /// Whether the server published for the file.
    #[must_use]
    pub fn settled(&self) -> bool {
        self.state == SETTLED
    }

    /// The answer as the JSON the write's result carries.
    ///
    /// Members that say nothing are absent rather than null: `server` only when
    /// one answered, `items` only when there is a list to read (a `pending`
    /// answer's items are the stale ones and are counted, not listed), and
    /// `code`/`reason`/`details` only when a refusal is the answer.
    #[must_use]
    pub fn to_json(&self) -> Value {
        let mut value = json!({
            "state": self.state,
            "path": self.path,
            "language": self.language,
            "elsewhere": self.elsewhere,
        });
        let Some(object) = value.as_object_mut() else {
            return value;
        };
        if let Some(server) = &self.server {
            object.insert("server".to_owned(), Value::String(server.clone()));
        }
        match self.state {
            PENDING => {
                if let Some(bound) = self.bound {
                    object.insert(
                        "bound_ms".to_owned(),
                        Value::from(u64::try_from(bound.as_millis()).unwrap_or(u64::MAX)),
                    );
                }
                if !self.items.is_empty() {
                    object.insert("stale".to_owned(), Value::from(self.items.len() as u64));
                }
            }
            SETTLED => {
                if let Some(bound) = self.bound {
                    object.insert(
                        "bound_ms".to_owned(),
                        Value::from(u64::try_from(bound.as_millis()).unwrap_or(u64::MAX)),
                    );
                }
                object.insert("items".to_owned(), Value::Array(self.items.clone()));
                object.insert("counts".to_owned(), counts(&self.items));
            }
            _ => {
                if let Some(error) = &self.error {
                    object.insert("code".to_owned(), Value::String(error.code().to_owned()));
                    object.insert("reason".to_owned(), Value::String(error.to_string()));
                    object.insert("details".to_owned(), error.details());
                }
            }
        }
        value
    }

    /// Add the check to a write's result.
    ///
    /// The write's own members are untouched: its `bytes`, `hash` and
    /// `formatted` describe the file, and this member describes what the
    /// language server said about it. A file with errors is still a file that
    /// was written, which is why this is a member and not a refusal.
    pub fn merge_into(&self, result: &mut Value) {
        if let Some(fields) = result.as_object_mut() {
            fields.insert("diagnostics".to_owned(), self.to_json());
        }
    }
}

/// Ask the server about one written file, once.
///
/// The caller runs this **after** the bytes and the formatter are on disk, so
/// the positions the server answers are measured on the file as the write left
/// it. `language` is the language the caller resolved; it is never inferred
/// here from the path.
///
/// A refusal is not an error of this function: it becomes an [`UNAVAILABLE`]
/// answer that names its code and the fix, because the write already landed.
#[must_use]
pub fn after_write(client: &Lsp, file: &Path, language: &str) -> Diagnostics {
    let language = language.to_ascii_lowercase();
    let path = normalize::path_text(client.root(), &canonical_or(file));
    let request = DocumentRequest {
        file,
        language: &language,
        server: None,
    };
    match client.diagnostics(&request) {
        Ok(answer) => {
            let settled = answer.get("settled").and_then(Value::as_bool) == Some(true);
            let items: Vec<Value> = answer
                .get("diagnostics")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            Diagnostics {
                state: if settled { SETTLED } else { PENDING },
                path,
                language,
                server: answer
                    .get("server")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                items,
                elsewhere: answer.get("elsewhere").and_then(Value::as_u64).unwrap_or(0),
                bound: answer
                    .get("bound_ms")
                    .and_then(Value::as_u64)
                    .map(Duration::from_millis),
                error: None,
            }
        }
        Err(error) => Diagnostics {
            state: UNAVAILABLE,
            path,
            language,
            server: None,
            items: Vec::new(),
            elsewhere: 0,
            bound: None,
            error: Some(error),
        },
    }
}

/// The absolute path of `file` when it resolves, so `path_text` can measure it
/// against the root. A path that does not resolve is reported as the caller
/// spelled it; the refusal that follows names the real problem.
fn canonical_or(file: &Path) -> std::path::PathBuf {
    std::fs::canonicalize(file).unwrap_or_else(|_| file.to_path_buf())
}

/// How many diagnostics of each severity, by the words the surface uses.
fn counts(items: &[Value]) -> Value {
    let mut counts = json!({"error": 0, "warning": 0, "information": 0, "hint": 0});
    let Some(object) = counts.as_object_mut() else {
        return counts;
    };
    for item in items {
        let Some(severity) = item.get("severity").and_then(Value::as_str) else {
            continue;
        };
        if let Some(count) = object.get_mut(severity).and_then(|value| value.as_u64()) {
            object.insert(severity.to_owned(), Value::from(count.saturating_add(1)));
        }
    }
    counts
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;
    use std::time::Duration;

    use crate::replen_config::{Artifact, TrustStore};
    use crate::replen_testkit::TempDir;

    use super::*;
    use crate::replen_lsp::registry::workspace_file;
    use crate::replen_lsp::session::SessionConfig;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A scripted language server: it publishes a diagnostic for every line
    /// that holds `= ;`, and nothing else.
    ///
    /// The answers are fixed and the positions are zero-based, as LSP defines
    /// them; the tests assert that the surface adds the one. `--silent` makes it
    /// publish nothing, which is the server that never settles. `--noisy` makes
    /// it publish an error for another file before its own answer, which is the
    /// publication that lands during the settle window.
    const SERVER: &str = r#"import json
import sys

SILENT = "--silent" in sys.argv[1:]
NOISY = "--noisy" in sys.argv[1:]
documents = {}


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
    return json.loads(sys.stdin.buffer.read(int(headers["content-length"])))


def send(value):
    body = json.dumps(value, separators=(",", ":")).encode("utf-8")
    sys.stdout.buffer.write(b"Content-Length: %d\r\n\r\n" % len(body))
    sys.stdout.buffer.write(body)
    sys.stdout.buffer.flush()


def publish(uri, text):
    if SILENT:
        return
    diagnostics = []
    for index, line in enumerate(text.split("\n")):
        at = line.find("= ;")
        if at < 0:
            continue
        diagnostics.append({
            "range": {
                "start": {"line": index, "character": at},
                "end": {"line": index, "character": at + 3},
            },
            "severity": 1,
            "code": "E0001",
            "source": "fixture",
            "message": "expected expression after `=`, found `;`",
        })
    if NOISY:
        send({
            "jsonrpc": "2.0",
            "method": "textDocument/publishDiagnostics",
            "params": {"uri": "file:///noisy/elsewhere.rs", "diagnostics": [{
                "range": {
                    "start": {"line": 0, "character": 0},
                    "end": {"line": 0, "character": 1},
                },
                "severity": 1,
                "code": "E0002",
                "source": "fixture",
                "message": "an error in another file",
            }]},
        })
    send({
        "jsonrpc": "2.0",
        "method": "textDocument/publishDiagnostics",
        "params": {"uri": uri, "diagnostics": diagnostics},
    })


while True:
    message = read_message()
    if message is None:
        break
    method = message.get("method")
    params = message.get("params") or {}
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": message.get("id"), "result": {
            "capabilities": {"textDocumentSync": 1}}})
    elif method == "textDocument/didOpen":
        document = params["textDocument"]
        documents[document["uri"]] = document["text"]
        publish(document["uri"], document["text"])
    elif method == "textDocument/didChange":
        uri = params["textDocument"]["uri"]
        text = documents.get(uri, "")
        for change in params["contentChanges"]:
            text = change["text"]
        documents[uri] = text
        publish(uri, text)
    elif method == "shutdown":
        send({"jsonrpc": "2.0", "id": message.get("id"), "result": None})
    elif method == "exit":
        break
    elif "id" in message:
        send({"jsonrpc": "2.0", "id": message.get("id"), "result": None})
"#;

    /// A workspace with two source files, a scripted server entry and a trust
    /// record that accepts it.
    fn workspace(
        label: &str,
        extra: &[&str],
        settle: Duration,
    ) -> Result<(TempDir, TempDir, Lsp), Box<dyn std::error::Error>> {
        let root = TempDir::new(label)?;
        std::fs::create_dir_all(root.join(crate::replen_core::WORKSPACE_MARKER))?;
        let script = root.join("server.py");
        std::fs::write(&script, SERVER)?;
        std::fs::write(root.join("main.rs"), "fn main() {\n    let x = ;\n}\n")?;
        std::fs::write(root.join("other.rs"), "fn other() {\n    let y = ;\n}\n")?;
        let mut args = vec![script.display().to_string()];
        args.extend(extra.iter().map(|argument| (*argument).to_owned()));
        let args = args
            .iter()
            .map(|argument| format!("\"{argument}\""))
            .collect::<Vec<String>>()
            .join(", ");
        let mut text = String::new();
        text.push_str("[[server]]\nname = \"fixture\"\ncommand = \"python3\"\n");
        let _ = writeln!(text, "args = [{args}]");
        text.push_str("languages = [\"rust\"]\nroots = []\npriority = 10\n");
        std::fs::write(root.path().join(workspace_file()), text)?;
        let bytes = std::fs::read(root.path().join(workspace_file()))?;
        let artifact = Artifact::lsp("fixture", workspace_file(), &bytes)?;
        let record = TempDir::new("diagnose-trust")?;
        let trust = record.join("trust.toml");
        let mut store = TrustStore::load(&trust)?;
        store.accept(root.path(), &artifact, "test")?;
        let client = Lsp::open(root.path())?
            .with_trust_path(&trust)
            .with_config(SessionConfig {
                request_timeout: Duration::from_secs(10),
                startup_timeout: Duration::from_secs(10),
                diagnostics_settle: settle,
                max_restarts: 1,
                idle: Duration::from_secs(3600),
            });
        Ok((root, record, client))
    }

    #[test]
    fn a_written_file_that_does_not_parse_comes_back_as_a_diagnostic() -> TestResult {
        let (_root, _record, client) = workspace("diagnose-broken", &[], Duration::from_secs(2))?;
        let diagnostics = after_write(&client, Path::new("main.rs"), "rust");
        assert_eq!(diagnostics.state, SETTLED, "{diagnostics:?}");
        assert_eq!(diagnostics.items.len(), 1, "{diagnostics:?}");
        let item = &diagnostics.items[0];
        assert_eq!(
            item["severity"],
            json!("error"),
            "the server's own severity"
        );
        assert_eq!(item["code"], json!("E0001"));
        assert_eq!(
            item["message"],
            json!("expected expression after `=`, found `;`"),
            "the server's own sentence, not a generic `syntax error`"
        );
        assert_eq!(
            item["range"]["line"],
            json!(2),
            "1-based, on the broken line"
        );
        assert_eq!(item["range"]["character"], json!(11));
        assert_eq!(item["range"]["end_line"], json!(2));
        assert_eq!(item["range"]["end_character"], json!(14));
        assert_eq!(item["path"], json!("main.rs"));

        let value = diagnostics.to_json();
        assert_eq!(value["state"], json!(SETTLED));
        assert_eq!(value["server"], json!("fixture"));
        assert_eq!(
            value["counts"],
            json!({"error": 1, "warning": 0, "information": 0, "hint": 0})
        );
        let mut result = json!({"path": "main.rs", "bytes": 30});
        diagnostics.merge_into(&mut result);
        assert_eq!(result["bytes"], json!(30), "the write's own members stay");
        assert_eq!(result["diagnostics"]["items"][0]["code"], json!("E0001"));
        Ok(())
    }

    #[test]
    fn a_server_that_never_settles_is_pending_with_its_bound() -> TestResult {
        let (_root, _record, client) = workspace(
            "diagnose-pending",
            &["--silent"],
            Duration::from_millis(120),
        )?;
        let diagnostics = after_write(&client, Path::new("main.rs"), "rust");
        assert_eq!(diagnostics.state, PENDING, "{diagnostics:?}");
        assert!(diagnostics.items.is_empty(), "nothing was published");
        assert!(!diagnostics.settled());
        let value = diagnostics.to_json();
        assert_eq!(value["state"], json!(PENDING));
        assert_eq!(
            value["bound_ms"],
            json!(120),
            "a pending check says what it waited: {value}"
        );
        assert!(value.get("items").is_none(), "pending carries no list");
        assert!(
            value.get("counts").is_none(),
            "a count of nothing is not an answer"
        );
        Ok(())
    }

    #[test]
    fn a_missing_backend_is_a_typed_missing_tool() -> TestResult {
        let root = TempDir::new("diagnose-missing")?;
        std::fs::create_dir_all(root.join(crate::replen_core::WORKSPACE_MARKER))?;
        std::fs::write(root.join("main.rs"), "fn main() {}\n")?;
        std::fs::write(
            root.path().join(workspace_file()),
            "[[server]]\nname = \"absent\"\ncommand = \"replen-lsp-command-that-is-not-installed\"\n\
             args = []\nlanguages = [\"rust\"]\nroots = []\npriority = 10\n",
        )?;
        let bytes = std::fs::read(root.path().join(workspace_file()))?;
        let artifact = Artifact::lsp("absent", workspace_file(), &bytes)?;
        let record = TempDir::new("diagnose-trust")?;
        let trust = record.join("trust.toml");
        let mut store = TrustStore::load(&trust)?;
        store.accept(root.path(), &artifact, "test")?;
        let client = Lsp::open(root.path())?.with_trust_path(&trust);

        let diagnostics = after_write(&client, Path::new("main.rs"), "rust");
        assert_eq!(diagnostics.state, UNAVAILABLE, "{diagnostics:?}");
        let value = diagnostics.to_json();
        assert_eq!(value["state"], json!(UNAVAILABLE));
        assert_eq!(value["code"], json!("lsp-missing-tool"));
        assert_eq!(
            value["details"]["override"],
            json!("a `[[server]]` entry for `rust`"),
            "the refusal names the entry that fixes it: {value}"
        );
        assert!(
            value["reason"]
                .as_str()
                .is_some_and(|reason| reason.contains("[[server]]")),
            "the reason is the typed sentence: {value}"
        );
        Ok(())
    }

    #[test]
    fn only_the_written_files_diagnostics_are_listed_and_the_rest_are_counted() -> TestResult {
        let (_root, _record, client) =
            workspace("diagnose-elsewhere", &[], Duration::from_secs(2))?;
        // Open the other file first, so the server has published an error for
        // it. That publication is what `elsewhere` counts.
        let other = client.diagnostics(&DocumentRequest {
            file: Path::new("other.rs"),
            language: "rust",
            server: None,
        })?;
        assert_eq!(other["diagnostics"].as_array().map(Vec::len), Some(1));

        let diagnostics = after_write(&client, Path::new("main.rs"), "rust");
        assert_eq!(diagnostics.state, SETTLED, "{diagnostics:?}");
        assert_eq!(diagnostics.items.len(), 1, "one file's list, never two");
        assert_eq!(diagnostics.items[0]["path"], json!("main.rs"));
        assert_eq!(
            diagnostics.elsewhere, 1,
            "the other file's error is a count, not a row: {diagnostics:?}"
        );
        assert_eq!(diagnostics.to_json()["elsewhere"], json!(1));
        Ok(())
    }

    #[test]
    fn elsewhere_is_counted_after_the_settle_window_not_before_it() -> TestResult {
        // The count was sampled between opening the document and waiting for
        // it, so an error the server published for another file *during* the
        // settle window was missed, and the field read zero exactly when it
        // was informative. This server publishes the other file's error before
        // the written file's own answer, so the count can only be right if it
        // is read after the wait, from the same store the wait reads.
        let (_root, _record, client) = workspace(
            "diagnose-elsewhere-late",
            &["--noisy"],
            Duration::from_secs(2),
        )?;
        let diagnostics = after_write(&client, Path::new("main.rs"), "rust");
        assert_eq!(diagnostics.state, SETTLED, "{diagnostics:?}");
        assert_eq!(
            diagnostics.items.len(),
            1,
            "one file's list, and the other file's error is a count"
        );
        assert_eq!(
            diagnostics.elsewhere, 1,
            "the publication that landed during the window is counted: {diagnostics:?}"
        );
        assert_eq!(diagnostics.to_json()["elsewhere"], json!(1));
        Ok(())
    }
}
