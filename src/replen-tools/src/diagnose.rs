//! `diagnose::after_write`: ask the language server what a write just broke.
//!
//! `fs.write`, `fs.edit` and `fs.multi_edit` call
//! [`after_write`](crate::replen_tools::diagnose::after_write) once their bytes are on disk
//! **and the formatter has run**, so the positions the server answers are
//! measured on the file as the call left it (R2.5c moves the lines). The answer
//! is merged into the write's own result: the model learns what it broke in the
//! same turn, not one turn later when a test fails.
//!
//! # One client, one lifecycle
//!
//! The client is [`Workspace::lsp`](crate::replen_tools::fs::Workspace::lsp): by default the
//! process-wide [`crate::replen_lsp::Lsp::shared`] for this root, which is the same
//! instance the daemon declares for `ai.lsp`. That is deliberate. A second
//! client would be a second backend lifecycle, and the failure it invites is
//! exact: a write asks a fresh client, which starts a server the idle reaper
//! had just stopped, and the daemon thrashes. Sharing the cache is what makes
//! "the check must not restart what shutdown stopped" true by construction.
//!
//! A host that wants a scripted answer - a test - attaches its own client with
//! [`Workspace::with_lsp`](crate::replen_tools::fs::Workspace::with_lsp); one that wants no
//! check at all detaches it with
//! [`Workspace::without_lsp`](crate::replen_tools::fs::Workspace::without_lsp), and a write
//! then reports `unavailable` with a typed `lsp-no-client`, never a silent pass.
//!
//! # The write's exit status is the write's
//!
//! A file with errors is still a file that was written. The check is a member of
//! the result, never a refusal: `bytes`, `hash` and `formatted` describe the
//! file, and `diagnostics` describes what the server said about it. A read never
//! calls this module.
//!
//! # A file with no language is not asked about
//!
//! When the write path cannot name the file's language - a `.txt`, a fixture, a
//! file the extractor's table does not know - this function answers `None` and
//! the write's result carries no `diagnostics` member at all. That is not the
//! silent pass the item forbids: there is no language to ask a server about, so
//! there is no fact the model could act on, and a row saying that no language
//! server serves an empty language name would bury the one row that matters.
//! The silent pass is the case that *does* resolve a language and has no
//! server, and that case is `unavailable` with its code and its reason.
//!
//! # What the model is told
//!
//! The shape is [`crate::replen_lsp::Diagnostics`], not a second one: `settled` with the
//! server's own severity, range, message and code for the file that was
//! written plus a count of errors elsewhere; `pending` with the bound it waited
//! when the server did not settle; `unavailable` with the typed refusal when
//! there is no server. One diagnostic path, and the kernel's
//! `display.diagnostics` fact reads this same member.

use crate::replen_lsp::diagnose::{PENDING, SETTLED, UNAVAILABLE};
use crate::replen_lsp::{Diagnostics, LspError};

use crate::replen_tools::fs::Workspace;

/// Ask the language server what the file the call just wrote broke.
///
/// `language` is the language the write path already resolved (the formatter's
/// [`FormatOutcome::language`](crate::replen_tools::format::FormatOutcome)), and `None` asks
/// this function to resolve it from the same per-file table the formatter uses,
/// so the two cannot disagree about what a file is.
///
/// The answer is never an error: a missing client, a missing backend and a
/// server that does not settle are all reported in the value, because the write
/// already landed. `None` means the file has no language this build can name,
/// so nothing was asked and the result carries no member.
#[must_use]
pub fn after_write(
    workspace: &Workspace,
    path: &str,
    language: Option<&str>,
) -> Option<Diagnostics> {
    let language = language
        .map(str::to_owned)
        .or_else(|| crate::replen_tools::format::language_of(path, None))?;
    let Some(client) = workspace.lsp() else {
        return Some(Diagnostics {
            state: UNAVAILABLE,
            path: path.to_owned(),
            language,
            server: None,
            items: Vec::new(),
            elsewhere: 0,
            bound: None,
            error: Some(LspError::NoClient {
                workspace: workspace.root().to_path_buf(),
            }),
        });
    };
    Some(crate::replen_lsp::diagnose::after_write(
        &client,
        std::path::Path::new(path),
        &language,
    ))
}

/// Whether a state word is one the write path can produce.
///
/// A test asserts the three words are exactly the ones
/// [`crate::replen_lsp::diagnose`] defines, so a renamed state cannot pass silently.
#[must_use]
pub fn is_state(word: &str) -> bool {
    matches!(word, SETTLED | PENDING | UNAVAILABLE)
}

#[cfg(test)]
mod tests {
    use crate::replen_tools::fs::CreatePolicy;
    use std::sync::Arc;
    use std::time::Duration;

    use crate::replen_lsp::{Lsp, SessionConfig};
    use crate::replen_permissions::Action;
    use crate::replen_permissions::{Decision, Pattern, Policy, Rule, Scope};
    use crate::replen_testkit::TempDir;
    use serde_json::{Value, json};

    use super::*;
    use crate::replen_tools::fmt::Formatter;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A scripted language server that reports one error on the line holding
    /// `BROKEN`, and nothing else.
    ///
    /// It speaks real `Content-Length` framing and real LSP methods; only the
    /// answer is fixed. Its positions are zero-based, as LSP defines them, and
    /// it answers for whatever text the client last sent - which is the whole
    /// point of the post-format test.
    const SERVER: &str = r#"import json
import sys

TOUCH = sys.argv[sys.argv.index("--touch") + 1] if "--touch" in sys.argv else None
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
    diagnostics = []
    for index, line in enumerate(text.split("\n")):
        at = line.find("BROKEN")
        if at < 0:
            continue
        diagnostics.append({
            "range": {
                "start": {"line": index, "character": at},
                "end": {"line": index, "character": at + 6},
            },
            "severity": 1,
            "code": "E0001",
            "source": "fixture",
            "message": "expected expression, found `BROKEN`",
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
    if TOUCH:
        with open(TOUCH, "a", encoding="utf-8") as log:
            log.write("message\n")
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

    /// Delete blank lines, which moves every line below the first one.
    const SQUEEZE_BLANKS: &str = "#!/bin/sh\nsed -i '/^$/d' \"$1\"\n";

    /// A policy that lets the write path read, write, rewrite and run a
    /// formatter.
    fn policy() -> Result<Policy, Box<dyn std::error::Error>> {
        Ok(Policy::build(
            Scope::Workspace,
            vec![
                Rule::new(
                    Action::FsRead,
                    Pattern::any(),
                    Decision::Allow,
                    Scope::Workspace,
                ),
                Rule::new(
                    Action::FsWrite,
                    Pattern::any(),
                    Decision::Allow,
                    Scope::Workspace,
                ),
                Rule::new(
                    Action::FsEdit,
                    Pattern::any(),
                    Decision::Allow,
                    Scope::Workspace,
                ),
                Rule::new(
                    Action::ProcExec,
                    Pattern::any(),
                    Decision::Allow,
                    Scope::Workspace,
                ),
            ],
        )?)
    }

    /// A formatter table whose one row runs `body` on a `.rs` file.
    fn table(
        dir: &TempDir,
        body: &str,
    ) -> Result<&'static [Formatter], Box<dyn std::error::Error>> {
        let script = dir.join("format.sh");
        std::fs::write(&script, body)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut permissions = std::fs::metadata(&script)?.permissions();
            permissions.set_mode(0o755);
            std::fs::set_permissions(&script, permissions)?;
        }
        let script: &'static str =
            Box::leak(script.to_string_lossy().into_owned().into_boxed_str());
        let args: &'static [&'static str] = Box::leak(vec![script].into_boxed_slice());
        Ok(Box::leak(
            vec![Formatter {
                language: "rust",
                extensions: &["rs"],
                program: "/bin/sh",
                args,
            }]
            .into_boxed_slice(),
        ))
    }

    /// A workspace with a scripted client that answers for `rust`.
    ///
    /// The entry goes in a **global** layer, not the workspace's `lsp.toml` under the marker:
    /// a global layer is read without a trust record (it is not a checkout
    /// artifact), so the fixture needs no trust store and this crate needs no
    /// dependency on the one that writes them.
    fn scripted(
        dir: &TempDir,
        formatters: &'static [Formatter],
    ) -> Result<(Workspace, TempDir), Box<dyn std::error::Error>> {
        scripted_with(dir, formatters, &[])
    }

    /// [`scripted`], with the scripted server's own arguments.
    ///
    /// `extra` is how a test turns on `--touch` (the server marks every message
    /// it receives) or `--noisy` (it publishes for another file first).
    fn scripted_with(
        dir: &TempDir,
        formatters: &'static [Formatter],
        extra: &[&str],
    ) -> Result<(Workspace, TempDir), Box<dyn std::error::Error>> {
        let script = dir.join("server.py");
        std::fs::write(&script, SERVER)?;
        let global = TempDir::new("diagnose-tools-global")?;
        let mut args = vec![format!("\"{}\"", script.display())];
        for argument in extra {
            args.push(format!("\"{argument}\""));
        }
        let args = args.join(", ");
        std::fs::write(
            global.join("lsp.toml"),
            format!(
                "[[server]]\nname = \"fixture\"\ncommand = \"python3\"\nargs = [{args}]\n\
                 languages = [\"rust\"]\nroots = []\npriority = 10\n"
            ),
        )?;
        let client = Lsp::open(dir.path())?
            .with_global_dir(global.path())
            .with_config(SessionConfig {
                request_timeout: Duration::from_secs(10),
                startup_timeout: Duration::from_secs(10),
                diagnostics_settle: Duration::from_secs(2),
                max_restarts: 1,
                idle: Duration::from_secs(3600),
            });
        let workspace = Workspace::open(dir.path())?
            .with_policy(policy()?)
            .with_formatters(formatters)
            .with_lsp(Arc::new(client));
        Ok((workspace, global))
    }

    /// The written text, with one blank line before the broken line.
    const WRITTEN: &str = "fn main() {\n\n    BROKEN\n}\n";
    /// What the formatter leaves: the blank line is gone, so `BROKEN` moved up.
    const FORMATTED: &str = "fn main() {\n    BROKEN\n}\n";

    #[test]
    fn a_write_that_does_not_parse_comes_back_with_the_servers_diagnostic() -> TestResult {
        let dir = TempDir::new("diagnose-tools-broken")?;
        let table = table(&dir, SQUEEZE_BLANKS)?;
        let (workspace, _record) = scripted(&dir, table)?;
        let result = workspace.write("main.rs", WRITTEN, CreatePolicy::Create)?;

        // The write is the write: a file with errors is still written.
        assert_eq!(result["created"], json!(true));
        assert_eq!(
            result["bytes"],
            json!(FORMATTED.len()),
            "the bytes are the file as the formatter left it: {result}"
        );
        let diagnostics = &result["diagnostics"];
        assert_eq!(diagnostics["state"], json!("settled"), "{result}");
        assert_eq!(diagnostics["counts"]["error"], json!(1), "{result}");
        let item = &diagnostics["items"][0];
        assert_eq!(item["severity"], json!("error"));
        assert_eq!(item["code"], json!("E0001"));
        assert_eq!(
            item["message"],
            json!("expected expression, found `BROKEN`"),
            "the server's own sentence, not a generic parse error"
        );
        Ok(())
    }

    #[test]
    fn the_positions_are_measured_after_the_formatter_moved_the_lines() -> TestResult {
        // The checklist's most likely bug: a diagnostic measured before the
        // formatter is at the wrong place. The write has `BROKEN` on line 3
        // (1-based); the formatter deletes the blank line, so the error is on
        // line 2 in the file the server read.
        let dir = TempDir::new("diagnose-tools-post-format")?;
        let table = table(&dir, SQUEEZE_BLANKS)?;
        let (workspace, _record) = scripted(&dir, table)?;
        assert!(
            WRITTEN.lines().position(|line| line.contains("BROKEN")) == Some(2),
            "the write has the error on the third line"
        );
        let result = workspace.write("main.rs", WRITTEN, CreatePolicy::Create)?;
        assert_eq!(
            std::fs::read_to_string(dir.join("main.rs"))?,
            FORMATTED,
            "the formatter moved the line"
        );
        let range = &result["diagnostics"]["items"][0]["range"];
        assert_eq!(
            range["line"],
            json!(2),
            "the diagnostic is where the error is after formatting, not before: {result}"
        );
        assert_eq!(range["character"], json!(5), "{result}");
        assert_eq!(range["end_character"], json!(11), "the range has both ends");
        Ok(())
    }

    #[test]
    fn an_edit_is_checked_too_and_reports_elsewhere() -> TestResult {
        let dir = TempDir::new("diagnose-tools-edit")?;
        let table = table(&dir, "#!/bin/sh\nexit 0\n")?;
        let (workspace, _record) = scripted(&dir, table)?;
        std::fs::write(dir.join("main.rs"), "fn main() {\n    let x = 1;\n}\n")?;
        let result = workspace.edit("main.rs", "let x = 1;", "BROKEN", None)?;
        assert_eq!(
            result["diagnostics"]["state"],
            json!("settled"),
            "an edit is a write and is checked: {result}"
        );
        assert_eq!(
            result["diagnostics"]["items"][0]["code"],
            json!("E0001"),
            "{result}"
        );
        assert_eq!(result["diagnostics"]["elsewhere"], json!(0));
        Ok(())
    }

    #[test]
    fn a_multi_edit_is_checked_too() -> TestResult {
        let dir = TempDir::new("diagnose-tools-multi")?;
        let table = table(&dir, "#!/bin/sh\nexit 0\n")?;
        let (workspace, _record) = scripted(&dir, table)?;
        std::fs::write(dir.join("main.rs"), "fn main() {\n    let x = 1;\n}\n")?;
        let edits = vec![json!({"find": "let x = 1;", "replace": "BROKEN"})];
        let result = workspace.multi_edit("main.rs", &edits)?;
        assert_eq!(result["diagnostics"]["state"], json!("settled"), "{result}");
        assert_eq!(result["diagnostics"]["items"][0]["range"]["line"], json!(2));
        Ok(())
    }

    #[test]
    fn a_detached_client_is_unavailable_with_its_reason_not_a_silent_pass() -> TestResult {
        let dir = TempDir::new("diagnose-tools-detached")?;
        let workspace = Workspace::open(dir.path())?
            .with_policy(policy()?)
            .without_lsp();
        let result = workspace.write("main.rs", "fn main() {}\n", CreatePolicy::Create)?;
        let diagnostics = &result["diagnostics"];
        assert_eq!(diagnostics["state"], json!("unavailable"), "{result}");
        assert_eq!(diagnostics["code"], json!("lsp-no-client"), "{result}");
        assert!(
            diagnostics["reason"]
                .as_str()
                .is_some_and(|reason| reason.contains("unknown, not clean")),
            "the reason says what the state means: {result}"
        );
        assert_eq!(
            result["bytes"],
            json!("fn main() {}\n".len()),
            "the write still succeeded: {result}"
        );
        Ok(())
    }

    #[test]
    fn a_missing_backend_is_a_typed_missing_tool_on_the_write_result() -> TestResult {
        let dir = TempDir::new("diagnose-tools-missing")?;
        let global = TempDir::new("diagnose-tools-missing-global")?;
        std::fs::write(
            global.join("lsp.toml"),
            "[[server]]\nname = \"absent\"\ncommand = \"replen-lsp-command-that-is-not-installed\"\n\
             args = []\nlanguages = [\"rust\"]\nroots = []\npriority = 10\n",
        )?;
        let client = Lsp::open(dir.path())?.with_global_dir(global.path());
        let workspace = Workspace::open(dir.path())?
            .with_policy(policy()?)
            .with_lsp(Arc::new(client));
        let result = workspace.write("main.rs", "fn main() {}\n", CreatePolicy::Create)?;
        let diagnostics = &result["diagnostics"];
        assert_eq!(diagnostics["state"], json!("unavailable"), "{result}");
        assert_eq!(diagnostics["code"], json!("lsp-missing-tool"), "{result}");
        assert_eq!(
            diagnostics["details"]["override"],
            json!("a `[[server]]` entry for `rust`"),
            "{result}"
        );
        Ok(())
    }

    #[test]
    fn a_read_never_asks_the_language_server() -> TestResult {
        // The invariant the item names: only a write diagnoses. Asserting only
        // that the member is absent would pass for a read that asked and threw
        // the answer away, so the proof is the server's own mark: it appends to
        // a marker on every message it receives, and a read that asked would
        // have made the server write one.
        let dir = TempDir::new("diagnose-tools-read")?;
        let table = table(&dir, "#!/bin/sh\nexit 0\n")?;
        let mark = dir.join("server-touched");
        let mark_path = mark.display().to_string();
        let (workspace, _record) = scripted_with(&dir, table, &["--touch", &mark_path])?;
        std::fs::write(dir.join("main.rs"), "fn main() {}\n")?;
        let result = workspace.read("main.rs", 0, None, crate::replen_tools::fs::Encoding::Utf8)?;
        assert!(
            result.get("diagnostics").is_none(),
            "a read carries no diagnostics: {result}"
        );
        assert!(
            !mark.exists(),
            "a read never asks: the server writes its marker on the first \
             message it receives, and it received none"
        );
        // The write that follows does ask, which is what proves the marker
        // mechanism: a server that never marked would make the assertion above
        // pass for the wrong reason.
        let written = workspace.write("main.rs", "fn main() {}\n", CreatePolicy::Create)?;
        assert_eq!(
            written["diagnostics"]["state"],
            json!("settled"),
            "a write asks: {written}"
        );
        assert!(mark.exists(), "the marker is written once a write asks");
        Ok(())
    }

    #[test]
    fn the_state_words_are_the_ones_the_lsp_crate_defines() {
        for word in ["settled", "pending", "unavailable"] {
            assert!(is_state(word), "{word}");
        }
        assert!(!is_state("clean"));
    }

    #[test]
    fn the_unavailable_shape_is_the_merge_the_kernel_reads() -> TestResult {
        // The kernel's `display.diagnostics` fact reads this member, so the
        // shape is one object with a `state` and never a bare string.
        let dir = TempDir::new("diagnose-tools-shape")?;
        let workspace = Workspace::open(dir.path())?
            .with_policy(policy()?)
            .without_lsp();
        let diagnostics = after_write(&workspace, "main.rs", Some("rust"))
            .ok_or("a named language is asked about")?;
        let value: Value = diagnostics.to_json();
        assert_eq!(value["state"], json!("unavailable"));
        assert_eq!(value["path"], json!("main.rs"));
        assert_eq!(value["language"], json!("rust"));
        assert!(
            value["items"].is_null(),
            "an unavailable check lists nothing"
        );
        assert_eq!(
            diagnostics.state, UNAVAILABLE,
            "the constant and the value agree"
        );
        Ok(())
    }

    #[test]
    fn a_file_with_no_language_is_not_asked_about() -> TestResult {
        // A `.txt` has no language server by construction, so there is nothing
        // the model could act on: no member, and no row saying so on every
        // scratch file. The typed skip is for the file that *has* a language
        // and no server, which is the next test.
        let dir = TempDir::new("diagnose-tools-unknown")?;
        let workspace = Workspace::open(dir.path())?
            .with_policy(policy()?)
            .without_lsp();
        assert!(after_write(&workspace, "notes.xyz", None).is_none());
        let result = workspace.write("notes.txt", "hello\n", CreatePolicy::Create)?;
        assert!(
            result.get("diagnostics").is_none(),
            "a nameless file carries no check: {result}"
        );
        Ok(())
    }
}
