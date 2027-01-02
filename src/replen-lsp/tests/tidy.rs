//! The clang-tidy gate, proved with a stub instead of a real tool.
//!
//! Every test here writes its own `clang-tidy` shell script under the fixture
//! root and counts the runs it sees, so the cache claim is an observation and
//! not an assumption: same bytes and arguments leave the count at one, a
//! changed byte or argument moves it. No test reads the clock, and no test
//! runs the host's clang-tidy.
#![cfg(unix)]

use std::path::{Path, PathBuf};

use replen_base::replen_lsp::tidy::{TOOL_NAME, beside, default_tool};
use replen_base::replen_lsp::{ConfiguredServer, Registry, Tidy};
use replen_base::replen_testkit::executable;
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// The stub counts its invocations in `bin/count`, records its argv in
/// `bin/args`, and answers two diagnostics about the source it was given.
const STUB: &str = r#"#!/bin/sh
dir=$(dirname "$0")
if [ -f "$dir/count" ]; then
    count=$(cat "$dir/count")
else
    count=0
fi
count=$((count + 1))
printf '%s\n' "$count" > "$dir/count"
printf '%s\n' '---' >> "$dir/args"
printf '%s\n' "$@" >> "$dir/args"
printf '%s:3:7: warning: stub diagnostic [stub-check]\n' "$1"
printf '%s:4:2: note: stub note\n' "$1"
"#;

/// A stub that exits non-zero while it still prints one diagnostic.
const FAILING_STUB: &str = r#"#!/bin/sh
printf '%s:3:7: warning: stub diagnostic [stub-check]\n' "$1"
exit 2
"#;

/// A workspace with one source file and an executable stub tool.
///
/// The stub is installed through [`replen_base::replen_testkit::executable::install`], which
/// copies it with `/bin/cp`: a `std::fs::write` followed by `execve` lets a
/// sibling test's fork inherit the writer and turns the spawn into H8.14's
/// `ETXTBSY`.
fn workspace(
    label: &str,
) -> Result<(replen_base::replen_testkit::TempDir, PathBuf), Box<dyn std::error::Error>> {
    let root = replen_base::replen_testkit::TempDir::new(label)?;
    std::fs::write(root.join("main.c"), "int main(void) { return 0; }\n")?;
    let bin = root.join("bin");
    std::fs::create_dir_all(&bin)?;
    let stub = executable::install(&bin, TOOL_NAME, STUB)?;
    Ok((root, stub))
}

/// The default declaration pointed at the stub.
fn tool(stub: &Path) -> ConfiguredServer {
    let mut tool = default_tool();
    tool.command = stub.display().to_string();
    tool
}

/// Write `compile_commands.json` for `file`, with `extra` compiler arguments.
fn compile_commands(
    root: &Path,
    file: &str,
    extra: &[&str],
) -> Result<(), Box<dyn std::error::Error>> {
    let mut arguments = vec![
        "clang".to_owned(),
        "-c".to_owned(),
        file.to_owned(),
        "-o".to_owned(),
        "main.o".to_owned(),
    ];
    arguments.extend(extra.iter().map(|argument| (*argument).to_owned()));
    let database = json!([{
        "directory": root.display().to_string(),
        "file": file,
        "arguments": arguments,
    }]);
    std::fs::write(
        root.join("compile_commands.json"),
        serde_json::to_string_pretty(&database)?,
    )?;
    Ok(())
}

/// How many times the stub ran, or zero when it never did.
fn invocations(root: &Path) -> Result<u64, Box<dyn std::error::Error>> {
    match std::fs::read_to_string(root.join("bin/count")) {
        Ok(text) => Ok(text.trim().parse()?),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(0),
        Err(error) => Err(error.into()),
    }
}

/// The argv of the last stub run.
fn last_arguments(root: &Path) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let text = std::fs::read_to_string(root.join("bin/args"))?;
    let Some(block) = text.rsplit("---\n").next() else {
        return Ok(Vec::new());
    };
    Ok(block.lines().map(str::to_owned).collect())
}

/// Replace the diagnostic stub with one that says nothing and exits `status`.
fn silent_stub(root: &Path, status: i32) -> Result<PathBuf, Box<dyn std::error::Error>> {
    executable::install(
        &root.join("bin"),
        TOOL_NAME,
        &format!("#!/bin/sh\nexit {status}\n"),
    )
}

#[test]
fn tidy_cache_runs_once_for_the_same_bytes_and_arguments() -> TestResult {
    let (root, stub) = workspace("lsp-tidy-cache")?;
    compile_commands(&root, "main.c", &["-std=c11"])?;
    let tidy = Tidy::new(&root).with_tool(tool(&stub));

    let first = tidy.run(Path::new("main.c"))?;
    assert_eq!(invocations(&root)?, 1, "the first run invokes the tool");
    assert!(!first.cached);
    assert_eq!(first.diagnostics.len(), 2, "both diagnostics are parsed");
    println!("=== first tidy run ===");
    println!("{}", serde_json::to_string_pretty(&first.to_json())?);

    let second = tidy.run(Path::new("main.c"))?;
    assert_eq!(
        invocations(&root)?,
        1,
        "a cache hit starts no process at all"
    );
    assert!(second.cached, "the second answer came from the cache");
    assert_eq!(second.diagnostics, first.diagnostics);
    assert_eq!(second.arguments, first.arguments);
    println!("=== second tidy run (same bytes, same arguments) ===");
    println!("{}", serde_json::to_string_pretty(&second.to_json())?);
    println!("stub invocations: {}", invocations(&root)?);
    Ok(())
}

#[test]
fn tidy_cache_reruns_after_a_source_byte_changes() -> TestResult {
    let (root, stub) = workspace("lsp-tidy-byte")?;
    compile_commands(&root, "main.c", &["-std=c11"])?;
    let tidy = Tidy::new(&root).with_tool(tool(&stub));

    let first = tidy.run(Path::new("main.c"))?;
    assert_eq!(invocations(&root)?, 1);
    std::fs::write(root.join("main.c"), "int main(void) { return 1; }\n")?;
    let second = tidy.run(Path::new("main.c"))?;
    assert_eq!(
        invocations(&root)?,
        2,
        "a changed source byte is a new cache key"
    );
    assert!(!second.cached, "a changed source byte is not a cache hit");
    assert!(
        !second.arguments.is_empty(),
        "the run still carries its compiler arguments"
    );
    assert_eq!(first.arguments, second.arguments);
    println!("=== tidy after one source byte changed ===");
    println!("stub invocations: {}", invocations(&root)?);
    println!("cached: {}", second.cached);
    Ok(())
}

#[test]
fn tidy_cache_reruns_after_a_compiler_argument_changes() -> TestResult {
    let (root, stub) = workspace("lsp-tidy-argument")?;
    compile_commands(&root, "main.c", &["-std=c11"])?;
    let tidy = Tidy::new(&root).with_tool(tool(&stub));

    let first = tidy.run(Path::new("main.c"))?;
    assert_eq!(invocations(&root)?, 1);
    compile_commands(&root, "main.c", &["-std=c11", "-DNAME=2"])?;
    let second = tidy.run(Path::new("main.c"))?;
    assert_eq!(
        invocations(&root)?,
        2,
        "a changed compiler argument is a new cache key"
    );
    assert!(!second.cached, "a changed argument is not a cache hit");
    assert!(
        second
            .arguments
            .iter()
            .any(|argument| argument == "-DNAME=2"),
        "the new argument reaches the unit: {:?}",
        second.arguments
    );
    assert_eq!(first.arguments, vec!["-std=c11".to_owned()]);
    println!("=== tidy after one compiler argument changed ===");
    println!("stub invocations: {}", invocations(&root)?);
    println!("arguments: {:?}", second.arguments);
    Ok(())
}

#[test]
fn tidy_passes_the_compiler_arguments_clangd_would_read() -> TestResult {
    let (root, stub) = workspace("lsp-tidy-argv")?;
    compile_commands(
        &root,
        "main.c",
        &["-std=c11", "-Iinclude", "-DNAME=1", "-Wno-unused"],
    )?;
    let tidy = Tidy::new(&root).with_tool(tool(&stub));
    tidy.run(Path::new("main.c"))?;

    let argv = last_arguments(&root)?;
    let source = std::fs::canonicalize(root.join("main.c"))?;
    assert_eq!(argv.first().map(String::as_str), source.to_str());
    assert_eq!(argv.get(1).map(String::as_str), Some("--"));
    assert_eq!(
        argv[2..].to_vec(),
        vec![
            "-std=c11".to_owned(),
            "-Iinclude".to_owned(),
            "-DNAME=1".to_owned(),
            "-Wno-unused".to_owned(),
        ],
        "the compiler, `-c`, the source and the output are gone; the rest is the unit"
    );
    println!("=== the clang-tidy argv the gate builds ===");
    println!("{argv:?}");
    Ok(())
}

#[test]
fn tidy_a_missing_tool_is_a_typed_missing_tool() -> TestResult {
    // No source and no database: the tool check comes first, so the refusal
    // names the fix a person can act on instead of an input they never
    // reached.
    let root = replen_base::replen_testkit::TempDir::new("lsp-tidy-missing")?;
    let mut tool = default_tool();
    tool.command = "replen-clang-tidy-absent-7c1e".to_owned();
    let tidy = Tidy::new(&root)
        .with_tool(tool)
        .with_search_path(Vec::new());
    let error = tidy
        .run(Path::new("main.c"))
        .err()
        .ok_or("a missing tool must refuse")?;
    assert_eq!(error.code(), "lsp-missing-tool");
    assert_eq!(error.details()["command"], "replen-clang-tidy-absent-7c1e");
    assert!(
        error.to_string().contains("replen-clang-tidy-absent-7c1e"),
        "the message names the command: {error}"
    );
    assert!(
        error.details()["override"]
            .as_str()
            .is_some_and(|override_flag| override_flag.contains("clang-tidy")),
        "the refusal names the entry to add: {error}"
    );
    println!("=== a missing clang-tidy ===");
    println!("code: {}", error.code());
    println!("{error}");
    println!("{}", serde_json::to_string_pretty(&error.details())?);
    Ok(())
}

#[test]
fn tidy_without_compile_commands_is_a_typed_refusal() -> TestResult {
    let (root, stub) = workspace("lsp-tidy-input")?;
    let tidy = Tidy::new(&root).with_tool(tool(&stub));
    let error = tidy
        .run(Path::new("main.c"))
        .err()
        .ok_or("a missing compilation database must refuse")?;
    assert_eq!(error.code(), "lsp-tidy-input");
    assert!(
        error.to_string().contains("compile_commands.json"),
        "the refusal names the file to generate: {error}"
    );
    assert_eq!(invocations(&root)?, 0, "the tool never ran");
    println!("=== no compile_commands.json ===");
    println!("code: {}", error.code());
    println!("{error}");
    Ok(())
}

#[test]
fn tidy_diagnostics_carry_clang_tidy_provenance_beside_clangd() -> TestResult {
    let (root, stub) = workspace("lsp-tidy-provenance")?;
    compile_commands(&root, "main.c", &["-std=c11"])?;
    let tidy = Tidy::new(&root).with_tool(tool(&stub));
    let report = tidy.run(Path::new("main.c"))?;

    let report_json = report.to_json();
    assert_eq!(report_json["provenance"], "clang-tidy");
    let first = report.diagnostics.first().ok_or("a diagnostic")?;
    assert_eq!(first["provenance"], "clang-tidy");
    assert_eq!(first["source"], "clang-tidy");
    assert_eq!(first["path"], "main.c");
    assert_eq!(first["severity"], "warning");
    assert_eq!(first["code"], "stub-check");
    assert_eq!(first["range"]["line"], 3);
    assert_eq!(first["range"]["character"], 7);
    assert_eq!(first["message"], "stub diagnostic");

    let server: Vec<Value> = vec![json!({
        "path": "main.c",
        "severity": "error",
        "source": "clangd",
        "message": "from the language server",
    })];
    let combined = beside(&server, &report);
    assert_eq!(combined.len(), 3);
    assert_eq!(combined[0]["provenance"], "clangd");
    assert_eq!(combined[0]["message"], "from the language server");
    assert_eq!(combined[1]["provenance"], "clang-tidy");
    assert_eq!(combined[2]["provenance"], "clang-tidy");

    println!("=== tidy diagnostics with their provenance ===");
    println!("{}", serde_json::to_string_pretty(&report_json)?);
    println!("=== beside the language server's diagnostics ===");
    println!("{}", serde_json::to_string_pretty(&combined)?);
    Ok(())
}

#[test]
fn tidy_nonzero_without_a_diagnostic_is_a_typed_failure() -> TestResult {
    let (root, _) = workspace("lsp-tidy-failed")?;
    let stub = silent_stub(&root, 2)?;
    compile_commands(&root, "main.c", &["-std=c11"])?;
    let tidy = Tidy::new(&root).with_tool(tool(&stub));
    let error = tidy
        .run(Path::new("main.c"))
        .err()
        .ok_or("a non-zero exit with no diagnostic must refuse")?;
    assert_eq!(error.code(), "lsp-tidy-failed");
    assert_eq!(error.details()["status"], "exit status: 2");
    assert!(
        error.to_string().contains("exit status: 2"),
        "the refusal names the status: {error}"
    );
    assert!(
        error.details()["command"]
            .as_str()
            .is_some_and(|command| command.contains(TOOL_NAME)),
        "the refusal names the command: {error}"
    );
    println!("=== clang-tidy exits non-zero with no diagnostic ===");
    println!("code: {}", error.code());
    println!("{error}");
    println!("{}", serde_json::to_string_pretty(&error.details())?);
    Ok(())
}

#[test]
fn tidy_zero_exit_without_a_diagnostic_is_a_clean_report() -> TestResult {
    let (root, _) = workspace("lsp-tidy-clean")?;
    let stub = silent_stub(&root, 0)?;
    compile_commands(&root, "main.c", &["-std=c11"])?;
    let tidy = Tidy::new(&root).with_tool(tool(&stub));

    let report = tidy.run(Path::new("main.c"))?;
    assert!(!report.cached, "the first answer is a run, not a hit");
    assert!(
        report.diagnostics.is_empty(),
        "a zero exit with no diagnostic is a clean file"
    );
    assert_eq!(report.to_json()["provenance"], "clang-tidy");
    let again = tidy.run(Path::new("main.c"))?;
    assert!(again.cached, "the clean answer is cached too");
    assert_eq!(again.diagnostics, [] as [serde_json::Value; 0]);
    println!("=== clang-tidy exits zero with no diagnostic ===");
    println!("{}", serde_json::to_string_pretty(&report.to_json())?);
    println!("second run cached: {}", again.cached);
    Ok(())
}

#[test]
fn tidy_nonzero_with_a_diagnostic_is_a_report_not_a_refusal() -> TestResult {
    let (root, _) = workspace("lsp-tidy-nonzero-report")?;
    let stub = executable::install(&root.join("bin"), TOOL_NAME, FAILING_STUB)?;
    compile_commands(&root, "main.c", &["-std=c11"])?;
    let tidy = Tidy::new(&root).with_tool(tool(&stub));

    let report = tidy.run(Path::new("main.c"))?;
    assert_eq!(
        report.diagnostics.len(),
        1,
        "the diagnostic is the answer, not a refusal"
    );
    assert_eq!(report.diagnostics[0]["provenance"], "clang-tidy");
    assert_eq!(report.diagnostics[0]["code"], "stub-check");
    assert!(!report.cached);
    let again = tidy.run(Path::new("main.c"))?;
    assert!(again.cached, "a report with a diagnostic is cached too");
    assert_eq!(again.diagnostics.len(), 1);
    println!("=== clang-tidy exits non-zero with one diagnostic ===");
    println!("{}", serde_json::to_string_pretty(&report.to_json())?);
    println!("second run cached: {}", again.cached);
    Ok(())
}

#[test]
fn tidy_locates_the_tool_through_the_registry_entry() -> TestResult {
    let (root, stub) = workspace("lsp-tidy-registry")?;
    compile_commands(&root, "main.c", &["-std=c11"])?;
    std::fs::create_dir_all(root.join(replen_base::replen_core::WORKSPACE_MARKER))?;
    std::fs::write(
        root.path().join(replen_base::replen_lsp::workspace_file()),
        format!(
            "[[server]]\nname = \"{TOOL_NAME}\"\ncommand = \"{}\"\n\
             languages = [\"{TOOL_NAME}\"]\npriority = 0\n",
            stub.display()
        ),
    )?;
    let registry = Registry::load(&root, None)?;
    let tidy = Tidy::from_registry(&root, &registry);
    let report = tidy.run(Path::new("main.c"))?;
    assert_eq!(invocations(&root)?, 1, "the registry's command ran");
    assert_eq!(report.diagnostics.len(), 2);
    assert_eq!(report.tool, stub.display().to_string());
    println!("=== clang-tidy located through the registry ===");
    println!("tool: {}", report.tool);
    println!("stub invocations: {}", invocations(&root)?);
    Ok(())
}
