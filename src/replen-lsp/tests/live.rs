//! Live evidence against real clangd and rust-analyzer.
//!
//! Ignored by default: the offline gate has no language server and must not
//! depend on one. Run it on a host that has both:
//!
//! ```sh
//! cargo test -p replen-lsp --test live --locked -- --ignored --nocapture
//! ```
//!
//! It builds one tiny Rust crate and one tiny C project in `/tmp/opencode`,
//! asks definition, references and diagnostics through the same public surface
//! a cell uses, and prints every answer. The fixture suite proves the transport;
//! this proves the transport is the one real servers speak.

use std::path::Path;
use std::time::Duration;

use serde_json::Value;

use replen_base::replen_lsp::{DocumentRequest, Lsp, PositionRequest, SessionConfig, Tidy};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const fn config() -> SessionConfig {
    SessionConfig {
        request_timeout: Duration::from_secs(120),
        startup_timeout: Duration::from_secs(120),
        diagnostics_settle: Duration::from_secs(30),
        max_restarts: 2,
        idle: Duration::from_secs(300),
    }
}

fn print(title: &str, value: &Value) -> TestResult {
    println!("=== {title} ===");
    println!("{}", serde_json::to_string_pretty(value)?);
    println!();
    Ok(())
}

#[test]
#[ignore = "requires real clangd and rust-analyzer on PATH"]
fn rust_analyzer_and_clangd_answer_definition_references_and_diagnostics() -> TestResult {
    rust_analyzer()?;
    clangd()?;
    Ok(())
}

fn rust_analyzer() -> TestResult {
    let directory = replen_base::replen_testkit::TempDir::new("lsp-live-rust")?;
    let root = directory.path();
    std::fs::create_dir_all(root.join("src"))?;
    std::fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"live-lsp\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
         [lib]\npath = \"src/lib.rs\"\n",
    )?;
    std::fs::write(
        root.join("src/lib.rs"),
        "pub fn answer() -> u32 {\n    41\n}\n\npub fn ask() -> u32 {\n    answer()\n}\n\nmod bad;\n",
    )?;
    std::fs::write(
        root.join("src/bad.rs"),
        "pub fn broken() -> u32 {\n    let = 1;\n    0\n}\n",
    )?;
    let record = replen_base::replen_testkit::TempDir::new("lsp-live-rust-record")?;
    let client = Lsp::open(root)?
        .with_trust_path(record.path().join("trust.toml"))
        .with_config(config());
    let selection = client.select("rust", None)?;
    print("rust-analyzer selection", &selection.to_json())?;
    let Some(chosen) = selection.chosen.as_ref() else {
        return Err("rust-analyzer is not available".into());
    };
    assert_eq!(chosen.name(), "rust-analyzer");

    // Opening the file and waiting on its diagnostics is the bounded way to
    // let rust-analyzer finish loading the project; a definition asked before
    // the crate graph exists legitimately answers null.
    let warm = client.diagnostics(&DocumentRequest {
        file: Path::new("src/lib.rs"),
        language: "rust",
        server: None,
    })?;
    print("rust-analyzer settle before the first position", &warm)?;

    let definition = client.definition(&PositionRequest {
        file: Path::new("src/lib.rs"),
        language: "rust",
        line: 6,
        character: 5,
        server: None,
    })?;
    print("rust-analyzer definition", &definition)?;
    let locations = definition["locations"].as_array().ok_or("no locations")?;
    assert!(
        locations
            .iter()
            .any(|location| { location["path"] == "src/lib.rs" && location["line"] == 1 }),
        "the definition is on line 1: {locations:?}"
    );

    let references = client.references(&PositionRequest {
        file: Path::new("src/lib.rs"),
        language: "rust",
        line: 1,
        character: 8,
        server: None,
    })?;
    print("rust-analyzer references", &references)?;
    let locations = references["locations"].as_array().ok_or("no references")?;
    assert!(
        locations.iter().any(|location| location["line"] == 6),
        "the call site is a reference: {locations:?}"
    );

    let diagnostics = client.diagnostics(&DocumentRequest {
        file: Path::new("src/bad.rs"),
        language: "rust",
        server: None,
    })?;
    print("rust-analyzer diagnostics", &diagnostics)?;
    assert_eq!(diagnostics["settled"], true);
    assert!(
        diagnostics["diagnostics"]
            .as_array()
            .is_some_and(|diagnostics| !diagnostics.is_empty()),
        "the syntax error is a diagnostic: {diagnostics}"
    );
    client.shutdown();
    Ok(())
}

fn clangd() -> TestResult {
    let directory = replen_base::replen_testkit::TempDir::new("lsp-live-c")?;
    let root = directory.path();
    std::fs::write(
        root.join("main.c"),
        "int answer(void) { return 41; }\n\nint main(void) {\n    return answer();\n}\n",
    )?;
    std::fs::write(root.join("bad.c"), "int broken(void) { return \"no\"; }\n")?;
    let database = serde_json::json!([
        {
            "directory": root.display().to_string(),
            "command": "clang -c main.c",
            "file": "main.c",
        },
        {
            "directory": root.display().to_string(),
            "command": "clang -c bad.c",
            "file": "bad.c",
        },
    ]);
    std::fs::write(
        root.join("compile_commands.json"),
        serde_json::to_string_pretty(&database)?,
    )?;
    let record = replen_base::replen_testkit::TempDir::new("lsp-live-c-record")?;
    let client = Lsp::open(root)?
        .with_trust_path(record.path().join("trust.toml"))
        .with_config(config());
    let selection = client.select("c", None)?;
    print("clangd selection", &selection.to_json())?;
    let Some(chosen) = selection.chosen.as_ref() else {
        return Err("clangd is not available".into());
    };
    assert_eq!(chosen.name(), "clangd");

    let definition = client.definition(&PositionRequest {
        file: Path::new("main.c"),
        language: "c",
        line: 4,
        character: 12,
        server: None,
    })?;
    print("clangd definition", &definition)?;
    let locations = definition["locations"].as_array().ok_or("no locations")?;
    assert!(
        locations
            .iter()
            .any(|location| { location["path"] == "main.c" && location["line"] == 1 }),
        "the definition is on line 1: {locations:?}"
    );

    let references = client.references(&PositionRequest {
        file: Path::new("main.c"),
        language: "c",
        line: 1,
        character: 5,
        server: None,
    })?;
    print("clangd references", &references)?;
    let locations = references["locations"].as_array().ok_or("no references")?;
    assert!(
        locations.iter().any(|location| location["line"] == 4),
        "the call site is a reference: {locations:?}"
    );

    let diagnostics = client.diagnostics(&DocumentRequest {
        file: Path::new("bad.c"),
        language: "c",
        server: None,
    })?;
    print("clangd diagnostics", &diagnostics)?;
    assert_eq!(diagnostics["settled"], true);
    assert!(
        diagnostics["diagnostics"]
            .as_array()
            .is_some_and(|diagnostics| !diagnostics.is_empty()),
        "the syntax error is a diagnostic: {diagnostics}"
    );
    client.shutdown();
    Ok(())
}

#[test]
#[ignore = "requires real clang-tidy on PATH"]
fn tidy_live_reports_a_compiler_diagnostic_with_provenance() -> TestResult {
    let directory = replen_base::replen_testkit::TempDir::new("lsp-live-tidy")?;
    let root = directory.path();
    std::fs::write(
        root.join("bad.c"),
        "int broken(void) {\n    int value = \"text\";\n    return value;\n}\n",
    )?;
    let database = serde_json::json!([{
        "directory": root.display().to_string(),
        "command": "clang -c bad.c",
        "file": "bad.c",
    }]);
    std::fs::write(
        root.join("compile_commands.json"),
        serde_json::to_string_pretty(&database)?,
    )?;
    let report = Tidy::new(root).run(Path::new("bad.c"))?;
    print("clang-tidy report", &report.to_json())?;
    assert_eq!(report.to_json()["provenance"], "clang-tidy");
    assert!(
        !report.diagnostics.is_empty(),
        "the type error is a diagnostic: {}",
        report.to_json()
    );
    assert!(
        report
            .diagnostics
            .iter()
            .all(|diagnostic| diagnostic["provenance"] == "clang-tidy"),
        "every tidy diagnostic carries its provenance: {}",
        report.to_json()
    );
    Ok(())
}
