//! The typed `ai.lsp` module, imported through the runtime that installs it.
//!
//! `python/replen_runtime/ai/lsp.py` is a hand-written surface, so the Rust schema
//! table cannot generate it. Its own suite cannot live beside it either: the
//! Python tests are under `python/tests`, and the point of this test is that
//! `replen_runtime.ai.install` binds the module as `ai.lsp` rather than leaving a
//! file on disk that no caller can see. The child process imports the package,
//! installs the binding, and replaces the module's one bridge call with a
//! recorder so the capability name and the arguments are asserted without a
//! host on the other end of a wire.

use std::path::PathBuf;
use std::process::Command;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const SCRIPT: &str = r#"
from replen_runtime.ai import install, lsp

root = install()
assert root.lsp.definition is lsp.definition, "install bound a different function"
assert root.lsp.server_status.__doc__.startswith("Report the registry"), (
    "the typed docstring did not survive the binding"
)

calls = []


def record(name, arguments, *, background=False):
    calls.append((name, arguments, background))
    return {}


lsp._call = record
root.lsp.definition(file="a.rs", line=1, character=2, language="rust")
root.lsp.references(file="a.rs", line=1, character=2, language="rust")
root.lsp.hover(file="a.rs", line=1, character=2, language="rust")
root.lsp.symbols(file="a.rs", language="rust")
root.lsp.diagnostics(file="a.rs", language="rust")
root.lsp.code_actions(file="a.rs", line=1, character=2, language="rust")
root.lsp.rename(file="a.rs", line=1, character=2, new_name="b", language="rust")
root.lsp.call_hierarchy(file="a.rs", line=1, character=2, language="rust")
root.lsp.implementation(file="a.rs", line=1, character=2, language="rust")
root.lsp.server_status()

expected = [
    "lsp.definition",
    "lsp.references",
    "lsp.hover",
    "lsp.symbols",
    "lsp.diagnostics",
    "lsp.code_actions",
    "lsp.rename",
    "lsp.call_hierarchy",
    "lsp.implementation",
    "lsp.server_status",
]
assert [name for name, _, _ in calls] == expected, calls
assert calls[0][1] == {
    "file": "a.rs",
    "line": 1,
    "character": 2,
    "language": "rust",
    "server": "",
}, calls[0]
assert calls[9][1] == {"language": ""}, calls[9]
assert not any(background for _, _, background in calls), calls
root.lsp.definition(file="a.rs", line=1, character=2, language="rust", background=True)
assert calls[-1][2] is True, calls[-1]
print("ai.lsp installed and reaches the bridge with ten capabilities")
"#;

#[test]
fn the_typed_lsp_module_is_installed_and_calls_through_the_bridge() -> TestResult {
    let manifest = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-lsp"));
    let root = manifest
        .parent()
        .and_then(|path| path.parent())
        .ok_or("the crate is not under a repository root")?;
    let python = root.join("python");
    let output = Command::new("python3")
        .arg("-c")
        .arg(SCRIPT)
        .env("PYTHONPATH", &python)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .output()
        .map_err(|error| format!("python3 could not run: {error}"))?;
    assert!(
        output.status.success(),
        "the runtime binding failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("ten capabilities"),
        "unexpected stdout: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    Ok(())
}
