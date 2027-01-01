//! Benchmark the native capability bridge and representative real tools.
//!
//! Run with:
//!
//!     CARGO_TARGET_DIR=target cargo run --release -p replen-tools --example bench_native_tools

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use replen_base::replen_bridge::{Bridge, CapabilitySchema, ValueKind};
use replen_base::replen_kernel::capability::{CallCancels, CallContext, Determinism};
use replen_base::replen_kernel::deadline::Deadline;
use replen_base::replen_kernel::protocol::{CallEvent, CallId, CellId};
use replen_base::replen_tools::fs::Workspace;
use serde_json::{Value, json};

fn call(bridge: &mut Bridge, name: &str, arguments: &Value) -> Result<Value, String> {
    let cell = CellId::new("cell-bench").map_err(|error| error.to_string())?;
    let request = CallEvent {
        id: cell.clone(),
        call: CallId::new("call-bench").map_err(|error| error.to_string())?,
        capability: name.to_owned(),
        arguments: arguments.clone(),
        background: false,
    };
    let context = CallContext::new(
        cell,
        Deadline::after(Duration::from_secs(30)),
        Arc::new(CallCancels::new()),
    );
    bridge
        .call(&request, &context)
        .map_err(|error| format!("{}: {}", error.code, error.message))
}

fn git(root: &Path, args: &[&str]) -> Result<(), String> {
    let output = Command::new("git")
        .args(args)
        .current_dir(root)
        .output()
        .map_err(|error| error.to_string())?;
    if output.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).into_owned())
    }
}

fn measure(
    bridge: &mut Bridge,
    name: &str,
    label: &str,
    arguments: &Value,
    samples: usize,
) -> (String, String) {
    let started = Instant::now();
    let first = call(bridge, name, arguments);
    let first_ms = started.elapsed().as_secs_f64() * 1000.0;
    if let Err(error) = first {
        return (label.to_owned(), format!("error: {error}"));
    }
    let mut times = Vec::with_capacity(samples);
    for _ in 0..samples {
        let started = Instant::now();
        if let Err(error) = call(bridge, name, arguments) {
            return (label.to_owned(), format!("error: {error}"));
        }
        times.push(started.elapsed().as_secs_f64() * 1000.0);
    }
    times.sort_by(f64::total_cmp);
    let p50 = times[times.len() / 2];
    let p90_index = (times.len() * 9 / 10).saturating_sub(1);
    println!(
        "| {label} | {samples} | {first_ms:.3} | {p50:.3} | {:.3} | ok |",
        times[p90_index]
    );
    (label.to_owned(), String::from("ok"))
}

fn prepare_workspace() -> Result<PathBuf, Box<dyn std::error::Error>> {
    let root = PathBuf::from(format!("/tmp/opencode/bench-native-{}", std::process::id()));
    if root.exists() {
        fs::remove_dir_all(&root)?;
    }
    fs::create_dir_all(root.join("src"))?;
    let mut source = String::new();
    {
        use std::fmt::Write as _;
        for index in 0..2000 {
            writeln!(
                source,
                "fn bench_{index:04}(value: usize) -> usize {{ value + {index} }}"
            )?;
        }
    }
    fs::write(root.join("src/main.rs"), source)?;
    fs::write(root.join("notes.txt"), "alpha beta gamma\n".repeat(200))?;
    git(&root, &["init", "-q"])?;
    git(&root, &["config", "user.name", "Bench"])?;
    git(&root, &["config", "user.email", "bench@example.com"])?;
    git(&root, &["add", "."])?;
    git(&root, &["commit", "-q", "-m", "initial"])?;
    fs::write(root.join("notes.txt"), "changed gamma\n".repeat(200))?;
    git(&root, &["add", "notes.txt"])?;
    git(&root, &["commit", "-q", "-m", "second"])?;
    Ok(root)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = prepare_workspace()?;
    let mut bridge = Bridge::new()?;
    let workspace = Workspace::open(&root).map_err(|error| error.to_string())?;
    replen_base::replen_tools::fs::declare(&mut bridge, &workspace)?;
    replen_base::replen_tools::search::declare(&mut bridge, &workspace)?;
    replen_base::replen_tools::fmt::declare(&mut bridge, &workspace)?;
    replen_base::replen_tools::git::declare(&mut bridge, &workspace)?;

    bridge.declare(
        CapabilitySchema::new(
            "bench.echo",
            Determinism::Nondeterministic,
            "Echo a payload.",
        )?
        .parameter("payload", ValueKind::String, "Payload.")?
        .returns("dict", "The echoed payload."),
        Box::new(|arguments: &Value, _context: &CallContext| {
            let payload = arguments
                .get("payload")
                .and_then(Value::as_str)
                .unwrap_or("");
            Ok(json!({"payload": payload, "len": payload.len()}))
        }),
    )?;
    bridge.declare(
        CapabilitySchema::new(
            "bench.sink",
            Determinism::Nondeterministic,
            "Measure a payload.",
        )?
        .parameter("payload", ValueKind::String, "Payload.")?
        .returns("dict", "The payload length."),
        Box::new(|arguments: &Value, _context: &CallContext| {
            let payload = arguments
                .get("payload")
                .and_then(Value::as_str)
                .unwrap_or("");
            Ok(json!({"len": payload.len()}))
        }),
    )?;
    bridge.declare(
        CapabilitySchema::new(
            "bench.stable",
            Determinism::Deterministic,
            "Stable counter.",
        )?
        .returns("dict", "A constant."),
        Box::new(|_arguments: &Value, _context: &CallContext| Ok(json!({"value": 1}))),
    )?;

    println!("| tool | samples | first_ms | p50_ms | p90_ms | status |");
    println!("|---|---:|---:|---:|---:|---|");
    let cases: Vec<(&str, Value)> = vec![
        ("capability.list", json!({})),
        ("capability.describe", json!({"name": "fs.read"})),
        ("error.catalog", json!({})),
        ("fmt.list", json!({})),
        ("fs.stat", json!({"path": "src/main.rs"})),
        ("fs.read", json!({"path": "src/main.rs"})),
        ("fs.list", json!({"path": "."})),
        (
            "search.grep",
            json!({"pattern": "bench_19", "max_matches": 20}),
        ),
        ("search.glob", json!({"pattern": "*.rs"})),
        ("git.status", json!({"path": "."})),
        ("git.log", json!({"path": ".", "limit": 5})),
        (
            "git.diff",
            json!({"path": ".", "from": "HEAD~1", "to": "HEAD"}),
        ),
        ("git.show", json!({"path": ".", "rev": "HEAD"})),
        ("bench.echo", json!({"payload": "small"})),
        ("bench.stable", json!({})),
    ];
    for (name, arguments) in cases {
        let (_, status) = measure(&mut bridge, name, name, &arguments, 20);
        if status != "ok" {
            println!("| {name} | 20 | - | - | - | {status} |");
        }
    }

    for (label, size) in [
        ("bench.sink 1 KB", 1024),
        ("bench.sink 64 KB", 65536),
        ("bench.sink 1 MB", 1_048_576),
    ] {
        let payload = "x".repeat(size);
        let arguments = json!({"payload": payload});
        let (_, status) = measure(&mut bridge, "bench.sink", label, &arguments, 10);
        if status != "ok" {
            println!("| {label} | 10 | - | - | - | {status} |");
        }
    }
    fs::remove_dir_all(&root)?;
    Ok(())
}
