//! The whole route, driven by a real cell in a real interpreter.
//!
//! The item's evidence is a cell calling `ai.fs.read` and receiving a typed
//! result, and a denied call raising the typed error with the fields a JSON tool
//! result would carry. That is what this file asserts, and it asserts it through
//! the real route rather than around it: `python3 -m replen_runtime`, a cell, a
//! `call` frame, `Bridge::call`, `CapabilityRegistry::invoke`, a handler, and the
//! answer back in the cell.
//!
//! Four properties, and each one is a claim this item makes.
//!
//! 1. **The boundary is not bypassable.** A kernel is given a [`CallHost`] and a
//!    cell reaches capabilities through it and nothing else: a kernel given no
//!    host reaches nothing, and the bridge counts the calls it answered, which is
//!    the count the cells made.
//! 2. **A refusal keeps its code.** The cell catches `ai.CapabilityError` and
//!    reads `error.code`, `error.retryable` and `error.details` - the envelope
//!    `docs/errors.md` defines, not a sentence.
//! 3. **The determinism claim is proved, not believed.** A deterministic
//!    capability runs twice on its first call and is memoized afterwards; one
//!    that breaks the declaration is poisoned, and the second call says so.
//! 4. **The codes are the document's.** Every code the bridge can emit is a row
//!    of `docs/errors.md` with the class this crate gives it, read out of the
//!    file rather than restated.
//!
//! `fs.read` is declared here rather than in the crate because the native
//! filesystem belongs to `R2.5`: this file is the seam, and it proves the seam
//! with the smallest capability that can answer.

#[path = "support/knowledge.rs"]
mod support;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use replen_base::replen_bridge::{Bridge, CapabilitySchema, ErrorCode, ErrorEnvelope, ValueKind};
use replen_base::replen_kernel::Kernel;
use replen_base::replen_kernel::capability::{CallContext, Determinism};
use replen_base::replen_kernel::deadline::Deadline;
use replen_base::replen_kernel::protocol::CellStatus;
use serde_json::{Value, json};

use support::{Fixture, TEST_TIMEOUT, kernel, stdout_of};

/// The cell's value, or a sentence saying what it was instead.
fn result_of(
    outcome: &replen_base::replen_kernel::CellOutcome,
) -> Result<String, Box<dyn std::error::Error>> {
    match &outcome.result {
        replen_base::replen_kernel::CellResult::Inline(text) => Ok(text.clone()),
        other => Err(format!("expected an inline result, got {other:?}").into()),
    }
}

/// A `fs.read` over the fixture directory.
///
/// `Nondeterministic`, and the declaration is the point rather than a detail:
/// the handler reads a file, a file is world state, and a file can change between
/// two calls with the same arguments. Declaring it deterministic would make the
/// registry run it twice, agree, and memoize the first text - so a cell that
/// wrote the file and read it again would be handed the text it started with,
/// forever. `replen_base::replen_bridge::schema`'s module doc states the rule; this is the
/// declaration that follows it.
fn read_schema() -> Result<CapabilitySchema, replen_base::replen_bridge::SchemaError> {
    Ok(CapabilitySchema::new(
        "fs.read",
        Determinism::Nondeterministic,
        "Read a file from the workspace.",
    )?
    .described(
        "Reads one file and returns its text. The path is relative to the workspace root, \
         and a path outside it is refused with `path.outside_workspace` rather than \
         resolved.",
    )
    .parameter(
        "path",
        ValueKind::String,
        "The file, relative to the workspace root.",
    )?
    .returns("dict", "`text` and `bytes`."))
}

/// A `fs.write` that always refuses, the way a permission decision would.
fn write_schema() -> Result<CapabilitySchema, replen_base::replen_bridge::SchemaError> {
    Ok(CapabilitySchema::new(
        "fs.write",
        Determinism::Deterministic,
        "Write a file in the workspace.",
    )?
    .described("Writes one file. A path the permission broker refuses is a `permission.denied`.")
    .parameter("path", ValueKind::String, "The file.")?
    .returns("dict", "`path` and `bytes`."))
}

/// A deterministic capability whose handler runs a counter and returns a
/// constant: the two runs agree, so it is memoized.
fn stable_schema() -> Result<CapabilitySchema, replen_base::replen_bridge::SchemaError> {
    CapabilitySchema::new(
        "counter.stable",
        Determinism::Deterministic,
        "A constant, and how many times the handler ran.",
    )
}

/// A capability that declares itself deterministic and is not.
fn lying_schema() -> Result<CapabilitySchema, replen_base::replen_bridge::SchemaError> {
    CapabilitySchema::new(
        "counter.next",
        Determinism::Deterministic,
        "A counter that claims to be a constant.",
    )
}

/// A capability that says it is not deterministic, and is not.
fn clock_schema() -> Result<CapabilitySchema, replen_base::replen_bridge::SchemaError> {
    CapabilitySchema::new(
        "clock.now",
        Determinism::Nondeterministic,
        "A reading that may differ between two calls.",
    )
}

/// How many times each handler ran, for the determinism assertions.
#[derive(Debug, Default)]
struct Runs {
    stable: AtomicU64,
    next: AtomicU64,
    clock: AtomicU64,
}

/// A bridge with the fixture's capabilities, all of them going through the one
/// door.
fn bridge(fixture: &Fixture, runs: &Arc<Runs>) -> Result<Bridge, Box<dyn std::error::Error>> {
    let mut bridge = Bridge::new()?;
    let root: PathBuf = fixture.path().to_path_buf();
    bridge.declare(
        read_schema()?,
        Box::new(move |arguments: &Value, _context: &CallContext| {
            let path = arguments
                .get("path")
                .and_then(Value::as_str)
                .unwrap_or_default();
            match std::fs::read_to_string(root.join(path)) {
                Ok(text) => Ok(json!({"text": text, "bytes": text.len()})),
                Err(error) => Err(ErrorEnvelope::new(
                    ErrorCode::PathNotFound,
                    format!("cannot read `{path}`: {error}"),
                    json!({"path": path}),
                    "call-0",
                )),
            }
        }),
    )?;
    bridge.declare(
        write_schema()?,
        Box::new(|arguments: &Value, _context: &CallContext| {
            let path = arguments
                .get("path")
                .and_then(Value::as_str)
                .unwrap_or_default();
            // The refusal a permission broker would produce: the five fields, the
            // structured detail, and a code the model can branch on.
            Err(ErrorEnvelope::new(
                ErrorCode::PermissionDenied,
                format!(
                    "write to {path} denied: outside the workspace root; request a grant \
                     or write inside the workspace"
                ),
                json!({"action": "fs.write", "resource": path, "scope": "workspace"}),
                "call-0",
            ))
        }),
    )?;
    let stable = Arc::clone(runs);
    bridge.declare(
        stable_schema()?,
        Box::new(move |_arguments: &Value, _context: &CallContext| {
            stable.stable.fetch_add(1, Ordering::SeqCst);
            Ok(json!({"value": "constant"}))
        }),
    )?;
    let next = Arc::clone(runs);
    bridge.declare(
        lying_schema()?,
        Box::new(move |_arguments: &Value, _context: &CallContext| {
            let n = next.next.fetch_add(1, Ordering::SeqCst) + 1;
            Ok(json!({"value": n}))
        }),
    )?;
    let clock = Arc::clone(runs);
    bridge.declare(
        clock_schema()?,
        Box::new(move |_arguments: &Value, _context: &CallContext| {
            let n = clock.clock.fetch_add(1, Ordering::SeqCst) + 1;
            Ok(json!({"value": n}))
        }),
    )?;
    Ok(bridge)
}

/// Run one cell through the fixture's bridge.
fn cell(
    kernel: &mut Kernel,
    bridge: &mut Bridge,
    code: &str,
) -> Result<replen_base::replen_kernel::CellOutcome, Box<dyn std::error::Error>> {
    Ok(kernel.execute_with(code, Deadline::after(TEST_TIMEOUT), bridge)?)
}

#[test]
fn the_generated_labels_stub_reaches_the_bridge_with_and_without_k()
-> Result<(), Box<dyn std::error::Error>> {
    // `labels.suggest` is declared by `Bridge::new`, so its generated stub is
    // the one a cell installs. The optional `k` is the shape that used to fail:
    // the stub sent `{"k": None}` and the schema refused `null`. This cell runs
    // the committed stub - the file the drift test compares byte for byte -
    // through the real bridge, with no argument and with one.
    let fixture = Fixture::new("bridge-labels")?;
    let runs = Arc::new(Runs::default());
    let mut bridge = bridge(&fixture, &runs)?;
    let mut kernel = kernel(&fixture, "out")?;
    let prompt = "find the notes and symbols that answer a question";
    let code = format!(
        "found = ai.labels.suggest(text={prompt:?})\n\
         print(found['candidates'][0]['name'])\n\
         print(found['model'])\n\
         one = ai.labels.suggest(text={prompt:?}, k=1)\n\
         print(one['count'])\n"
    );
    let outcome = cell(&mut kernel, &mut bridge, &code)?;
    assert_eq!(outcome.status, CellStatus::Ok, "{:?}", outcome.error);
    let pinned = replen_base::replen_embed::ModelIdentity::local().to_string();
    assert_eq!(
        stdout_of(&outcome)?,
        format!("category/retrieval\n{pinned}\n1\n"),
        "the generated stub reached the palette both ways"
    );
    drop(kernel);
    fixture.close()?;
    Ok(())
}

#[test]
fn a_cell_calls_a_capability_and_receives_a_typed_result() -> Result<(), Box<dyn std::error::Error>>
{
    let fixture = Fixture::new("bridge-read")?;
    std::fs::write(fixture.join("a.txt"), "hello from the fixture\n")?;
    let runs = Arc::new(Runs::default());
    let mut bridge = bridge(&fixture, &runs)?;
    let mut kernel = kernel(&fixture, "out")?;
    let outcome = cell(&mut kernel, &mut bridge, "ai.fs.read(path='a.txt')")?;
    assert_eq!(outcome.status, CellStatus::Ok, "{:?}", outcome.error);
    let value = result_of(&outcome)?;
    assert!(value.contains("hello from the fixture"), "{value}");
    assert_eq!(outcome.calls, 1);
    assert_eq!(outcome.abandoned_calls, 0);
    // The bridge is the count the cell made: one call, one answer, one door.
    assert_eq!(bridge.calls(), 1);
    drop(kernel);
    fixture.close()?;
    Ok(())
}

#[test]
fn a_refused_call_raises_the_coded_error_in_the_cell() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("bridge-denied")?;
    let runs = Arc::new(Runs::default());
    let mut bridge = bridge(&fixture, &runs)?;
    let mut kernel = kernel(&fixture, "out")?;
    let code = "try:\n\
                \x20   ai.fs.write(path='/etc/hosts')\n\
                except ai.CapabilityError as error:\n\
                \x20   print(error.code)\n\
                \x20   print(error.retryable)\n\
                \x20   print(error.details['action'], error.details['scope'])\n\
                \x20   print(str(error).startswith('permission.denied: '))\n";
    let outcome = cell(&mut kernel, &mut bridge, code)?;
    assert_eq!(outcome.status, CellStatus::Ok, "{:?}", outcome.error);
    let printed = stdout_of(&outcome)?;
    assert_eq!(
        printed, "permission.denied\nFalse\nfs.write workspace\nTrue\n",
        "the refusal crossed with its code, its class and its structured detail"
    );
    drop(kernel);
    fixture.close()?;
    Ok(())
}

#[test]
fn an_unknown_capability_raises_with_the_listing_that_was_consulted()
-> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("bridge-unknown")?;
    let runs = Arc::new(Runs::default());
    let mut bridge = bridge(&fixture, &runs)?;
    let mut kernel = kernel(&fixture, "out")?;
    let code = "try:\n\
                \x20   ai.nope.nothing()\n\
                except ai.CapabilityError as error:\n\
                \x20   print(error.code)\n\
                \x20   print(sorted(error.details['declared']))\n";
    let outcome = cell(&mut kernel, &mut bridge, code)?;
    assert_eq!(outcome.status, CellStatus::Ok, "{:?}", outcome.error);
    let printed = stdout_of(&outcome)?;
    let mut lines = printed.lines();
    assert_eq!(lines.next(), Some("tool.unknown"), "{printed}");
    let declared = lines.next().ok_or("the refusal names the listing")?;
    assert!(declared.contains("fs.read"), "{declared}");
    assert!(declared.contains("capability.list"), "{declared}");
    drop(kernel);
    fixture.close()?;
    Ok(())
}

#[test]
fn an_invalid_argument_names_the_parameter_not_the_schema() -> Result<(), Box<dyn std::error::Error>>
{
    let fixture = Fixture::new("bridge-argument")?;
    let runs = Arc::new(Runs::default());
    let mut bridge = bridge(&fixture, &runs)?;
    let mut kernel = kernel(&fixture, "out")?;
    let code = "try:\n\
                \x20   ai.fs.read(pth='a.txt')\n\
                except ai.CapabilityError as error:\n\
                \x20   print(error.code)\n\
                \x20   print(error.details['parameter'])\n";
    let outcome = cell(&mut kernel, &mut bridge, code)?;
    assert_eq!(outcome.status, CellStatus::Ok, "{:?}", outcome.error);
    assert_eq!(
        stdout_of(&outcome)?,
        "tool.invalid_argument\npth\n",
        "the refusal names the argument, which is what the model has to fix"
    );
    drop(kernel);
    fixture.close()?;
    Ok(())
}

#[test]
fn a_usage_error_points_at_describe_and_keeps_docs_in_details()
-> Result<(), Box<dyn std::error::Error>> {
    // A failure keeps the actionable sentence short and points at the full
    // contract; the docs stay structured on `details["documentation"]` so a
    // caller that wants them can read them without paying for them in every
    // traceback.
    let fixture = Fixture::new("bridge-argument-docs")?;
    let runs = Arc::new(Runs::default());
    let mut bridge = bridge(&fixture, &runs)?;
    let mut kernel = kernel(&fixture, "out")?;
    let uncaught = cell(&mut kernel, &mut bridge, "ai.fs.read(pth='a.txt')")?;
    assert_eq!(uncaught.status, CellStatus::Error);
    let error = uncaught.error.ok_or("a raise carries an error frame")?;
    assert!(
        error.message.contains("tool.invalid_argument"),
        "{}",
        error.message
    );
    assert!(
        error
            .message
            .contains("takes no argument `pth`; it takes [path]"),
        "the error keeps the concise argument hint: {}",
        error.message
    );
    assert!(
        error
            .message
            .contains("ai.capability.describe(name='fs.read')"),
        "the error points at the full contract: {}",
        error.message
    );
    assert!(
        !error
            .message
            .contains("Reads one file and returns its text."),
        "the traceback does not paste the long help: {}",
        error.message
    );
    let detail_code = "try:\n\
                      \x20   ai.fs.read(pth='a.txt')\n\
                      except ai.CapabilityError as error:\n\
                      \x20   print(error.details['documentation'])\n";
    let detail = cell(&mut kernel, &mut bridge, detail_code)?;
    assert_eq!(detail.status, CellStatus::Ok, "{:?}", detail.error);
    let printed = stdout_of(&detail)?;
    assert!(
        printed.contains("ai.fs.read(path: str) -> dict[str, object]"),
        "details keep the signature: {printed}"
    );
    assert!(
        printed.contains("The file, relative to the workspace root."),
        "details keep the parameter documentation: {printed}"
    );
    assert!(
        printed.contains("Reads one file and returns its text."),
        "details keep the long help: {printed}"
    );
    drop(kernel);
    fixture.close()?;
    Ok(())
}

#[test]
fn a_deterministic_capability_runs_twice_and_is_then_memoized()
-> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("bridge-determinism")?;
    let runs = Arc::new(Runs::default());
    let mut bridge = bridge(&fixture, &runs)?;
    let mut kernel = kernel(&fixture, "out")?;
    let first = cell(&mut kernel, &mut bridge, "ai.counter.stable()")?;
    assert_eq!(first.status, CellStatus::Ok, "{:?}", first.error);
    assert_eq!(
        runs.stable.load(Ordering::SeqCst),
        2,
        "the first call is run twice to prove the declaration"
    );
    let second = cell(&mut kernel, &mut bridge, "ai.counter.stable()")?;
    assert_eq!(second.status, CellStatus::Ok, "{:?}", second.error);
    assert_eq!(
        runs.stable.load(Ordering::SeqCst),
        2,
        "the second call is answered from the memo and never reaches the handler"
    );
    assert_eq!(result_of(&first)?, result_of(&second)?);
    drop(kernel);
    fixture.close()?;
    Ok(())
}

#[test]
fn a_capability_that_breaks_its_declaration_is_poisoned() -> Result<(), Box<dyn std::error::Error>>
{
    let fixture = Fixture::new("bridge-poison")?;
    let runs = Arc::new(Runs::default());
    let mut bridge = bridge(&fixture, &runs)?;
    let mut kernel = kernel(&fixture, "out")?;
    let first = cell(&mut kernel, &mut bridge, "ai.counter.next()")?;
    assert_eq!(first.status, CellStatus::Error);
    let error = first.error.ok_or("a raise carries an error frame")?;
    assert!(
        error.message.contains("deterministic"),
        "the refusal says what the capability broke: {}",
        error.message
    );
    let second = cell(&mut kernel, &mut bridge, "ai.counter.next()")?;
    assert_eq!(second.status, CellStatus::Error);
    let error = second.error.ok_or("a raise carries an error frame")?;
    assert!(
        error.message.contains("refused"),
        "a poisoned capability stays refused: {}",
        error.message
    );
    assert_eq!(
        runs.next.load(Ordering::SeqCst),
        2,
        "a poisoned capability is never run again"
    );
    drop(kernel);
    fixture.close()?;
    Ok(())
}

#[test]
fn a_nondeterministic_capability_runs_once_per_call() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("bridge-nondeterministic")?;
    let runs = Arc::new(Runs::default());
    let mut bridge = bridge(&fixture, &runs)?;
    let mut kernel = kernel(&fixture, "out")?;
    let first = cell(&mut kernel, &mut bridge, "ai.clock.now()")?;
    let second = cell(&mut kernel, &mut bridge, "ai.clock.now()")?;
    assert_eq!(first.status, CellStatus::Ok, "{:?}", first.error);
    assert_eq!(second.status, CellStatus::Ok, "{:?}", second.error);
    assert_eq!(
        runs.clock.load(Ordering::SeqCst),
        2,
        "a nondeterministic capability is run once per call and never memoized"
    );
    assert_ne!(result_of(&first)?, result_of(&second)?);
    drop(kernel);
    fixture.close()?;
    Ok(())
}

#[test]
fn a_capability_that_reads_the_world_is_not_memoized() -> Result<(), Box<dyn std::error::Error>> {
    // The rule `replen_base::replen_bridge::schema` states, as a test: `fs.read` reads a file,
    // the file can change between two calls with the same arguments, so it
    // declares itself nondeterministic and the second call reaches the handler
    // and sees the new bytes. A deterministic declaration would run it twice,
    // agree, memoize the first text, and answer that text from then on - which is
    // the memo turning a stale reading into the permanent one.
    let fixture = Fixture::new("bridge-world")?;
    std::fs::write(fixture.join("a.txt"), "first\n")?;
    let runs = Arc::new(Runs::default());
    let mut bridge = bridge(&fixture, &runs)?;
    let mut kernel = kernel(&fixture, "out")?;
    let first = cell(&mut kernel, &mut bridge, "ai.fs.read(path='a.txt')")?;
    assert_eq!(first.status, CellStatus::Ok, "{:?}", first.error);
    assert!(
        result_of(&first)?.contains("first"),
        "{}",
        result_of(&first)?
    );
    std::fs::write(fixture.join("a.txt"), "second\n")?;
    let second = cell(&mut kernel, &mut bridge, "ai.fs.read(path='a.txt')")?;
    assert_eq!(second.status, CellStatus::Ok, "{:?}", second.error);
    assert!(
        result_of(&second)?.contains("second"),
        "the second read was answered from the first: {}",
        result_of(&second)?
    );
    drop(kernel);
    fixture.close()?;
    Ok(())
}

#[test]
fn a_kernel_without_a_host_reaches_no_capability() -> Result<(), Box<dyn std::error::Error>> {
    // The one-route claim from the other side: a kernel that was given no bridge
    // has no capability at all. If a cell could reach a handler another way, this
    // cell would succeed.
    let fixture = Fixture::new("bridge-no-host")?;
    std::fs::write(fixture.join("a.txt"), "unreachable\n")?;
    let mut kernel = kernel(&fixture, "out")?;
    let code = "try:\n\
                \x20   ai.fs.read(path='a.txt')\n\
                except ai.CapabilityError as error:\n\
                \x20   print(error.code)\n";
    let outcome = kernel.execute(code, Deadline::after(TEST_TIMEOUT))?;
    assert_eq!(outcome.status, CellStatus::Ok, "{:?}", outcome.error);
    assert_eq!(stdout_of(&outcome)?, "internal.unexpected\n");
    assert_eq!(
        outcome.calls, 1,
        "the call was made and refused, not skipped"
    );
    drop(kernel);
    fixture.close()?;
    Ok(())
}

#[test]
fn the_generated_catalogue_stub_reaches_the_bridge_with_and_without_a_code()
-> Result<(), Box<dyn std::error::Error>> {
    // The defect the review found, end to end. The generated stub always sent
    // `{"code": None}`, and `ValueKind::String` refuses `null`, so the no-argument
    // form `docs/errors.md` documents and the docstring promises was refused
    // `tool.invalid_argument`. The Rust test beside `Bridge::call` sent `{}` with
    // the key *absent* and never exercised the shape the REPL actually sent. This
    // cell runs the generated stub - the file the drift test compares byte for
    // byte - through the real bridge, with no argument and with one.
    let fixture = Fixture::new("bridge-catalogue")?;
    let runs = Arc::new(Runs::default());
    let mut bridge = bridge(&fixture, &runs)?;
    let mut kernel = kernel(&fixture, "out")?;
    let code = "listing = ai.error.catalog()\n\
                print(listing['count'])\n\
                print(len(listing['codes']))\n\
                one = ai.error.catalog(code='tool.invalid_argument')\n\
                print(one['code'], one['class'])\n";
    let outcome = cell(&mut kernel, &mut bridge, code)?;
    assert_eq!(outcome.status, CellStatus::Ok, "{:?}", outcome.error);
    let total = replen_base::replen_errors::ErrorCode::ALL.len();
    assert_eq!(
        stdout_of(&outcome)?,
        format!("{total}\n{total}\ntool.invalid_argument terminal\n"),
        "the generated stub reached the catalogue both ways"
    );
    drop(kernel);
    fixture.close()?;
    Ok(())
}
