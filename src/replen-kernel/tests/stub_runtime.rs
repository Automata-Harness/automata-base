//! The kernel against the stub runtime: a real child, real pipes, every case.
//!
//! `python/replen_runtime/stub.py` is a protocol fixture, not an interpreter
//! (`R2.2` owns the interpreter). It exists so the four cases the item names -
//! a cell that raises, one whose value is too large, one cancelled
//! mid-execution and one that prints to stderr - are exercised through a real
//! process boundary rather than only against an in-process script.
//!
//! `python3` is a repository prerequisite: `scripts/gates/offline.sh` refuses to
//! run without it. A missing interpreter fails the test with a sentence instead
//! of skipping, because a skip is not a pass.

#[path = "support/stub_runtime.rs"]
mod support;

use std::io::Read as _;
use std::path::PathBuf;
use std::time::Duration;

use replen_base::replen_kernel::artifact::ArtifactStore;
use replen_base::replen_kernel::deadline::Deadline;
use replen_base::replen_kernel::protocol::{CellStatus, KERNEL_PROTOCOL};
use replen_base::replen_kernel::supervisor::NoCapabilities;
use replen_base::replen_kernel::{CellResult, DrainHow, Kernel, KernelError};

use support::{Fixture, TEST_TIMEOUT};

/// The checkout's `python/` directory, where the stub package lives.
fn python_directory() -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-kernel"))
        .parent()
        .and_then(std::path::Path::parent)
        .map_or_else(|| PathBuf::from("python"), |root| root.join("python"))
}

/// A kernel started from `python -m replen_runtime.stub`.
fn stub_kernel(fixture: &Fixture) -> Result<Kernel, Box<dyn std::error::Error>> {
    let python = python_directory();
    let mut spec = replen_base::replen_kernel::SpawnSpec::new("python3").cwd(fixture.path());
    spec.args = vec!["-m".into(), "replen_runtime.stub".into()];
    spec.env_set
        .push(("PYTHONPATH".into(), python.into_os_string()));
    spec.stderr_log = fixture.join("kernel.stderr.log");
    let out = ArtifactStore::open_in(fixture.path(), "out")?;
    Ok(Kernel::spawn(
        &spec,
        out,
        None,
        Deadline::after(TEST_TIMEOUT),
    )?)
}

#[test]
fn the_stub_speaks_the_documented_version() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("stub-ready")?;
    let kernel = stub_kernel(&fixture)?;
    assert_eq!(kernel.ready().protocol, KERNEL_PROTOCOL);
    assert_eq!(kernel.ready().runtime, "0.1.0-stub");
    assert!(
        kernel.ready().python.starts_with('3'),
        "the runtime reports the interpreter it is: {}",
        kernel.ready().python
    );
    drop(kernel);
    fixture.close()?;
    Ok(())
}

#[test]
fn a_cell_returns_its_value_and_its_bytes_land_on_disk() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("stub-ok")?;
    let mut kernel = stub_kernel(&fixture)?;
    let outcome = kernel.execute("ok", Deadline::after(TEST_TIMEOUT))?;
    assert_eq!(outcome.status, CellStatus::Ok);
    assert_eq!(outcome.result, CellResult::Inline("3".to_owned()));
    // The cell wrote to stdout, so the file has the bytes and the frame's
    // length matches them.
    assert_eq!(std::fs::read_to_string(&outcome.stdout.path)?, "3\n");
    assert_eq!(outcome.stdout.bytes, 2);
    fixture.close()?;
    Ok(())
}

#[test]
fn a_cell_that_raises_produces_the_documented_error_frame() -> Result<(), Box<dyn std::error::Error>>
{
    let fixture = Fixture::new("stub-raise")?;
    let mut kernel = stub_kernel(&fixture)?;
    let outcome = kernel.execute("raise", Deadline::after(TEST_TIMEOUT))?;
    assert_eq!(outcome.status, CellStatus::Error);
    let error = outcome.error.ok_or("a raise carries an error frame")?;
    assert_eq!(
        error.kind,
        replen_base::replen_kernel::protocol::CellErrorKind::CellError
    );
    assert_eq!(error.message, "ZeroDivisionError: division by zero");
    assert!(error.traceback.is_some());
    // The kernel survives a cell that raised: the next cell runs.
    let second = kernel.execute("ok", Deadline::after(TEST_TIMEOUT))?;
    assert_eq!(second.status, CellStatus::Ok);
    fixture.close()?;
    Ok(())
}

#[test]
fn a_cell_whose_value_is_too_large_names_an_artifact() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("stub-big")?;
    let mut kernel = stub_kernel(&fixture)?;
    let outcome = kernel.execute("big", Deadline::after(TEST_TIMEOUT))?;
    let CellResult::Spilled(artifact) = &outcome.result else {
        return Err(format!("expected a spilled result, got {:?}", outcome.result).into());
    };
    assert!(artifact.path.ends_with("result.txt"));
    let text = kernel.artifacts().read_artifact(1, artifact)?;
    assert_eq!(
        text.len(),
        replen_base::replen_kernel::protocol::RESULT_INLINE_CAP_CHARS + 1
    );
    fixture.close()?;
    Ok(())
}

#[test]
fn a_cell_that_prints_to_stderr_reports_it_and_keeps_the_bytes()
-> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("stub-stderr")?;
    let mut kernel = stub_kernel(&fixture)?;
    let outcome = kernel.execute("stderr", Deadline::after(TEST_TIMEOUT))?;
    assert_eq!(outcome.stderr_notices.len(), 1);
    assert_eq!(outcome.stderr_notices[0].text, "a warning from the cell\n");
    assert!(!outcome.stderr_notices[0].truncated);
    assert_eq!(
        std::fs::read_to_string(&outcome.stderr.path)?,
        "a warning from the cell\n"
    );
    fixture.close()?;
    Ok(())
}

#[test]
fn a_cancelled_cell_ends_interrupted_and_the_kernel_survives()
-> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("stub-cancel")?;
    let mut kernel = stub_kernel(&fixture)?;
    let cancel = kernel.cancel_handle();
    let deadline = Deadline::after(TEST_TIMEOUT);
    let handle = std::thread::spawn(move || {
        let outcome = kernel.execute("interrupt", deadline);
        (outcome, kernel)
    });
    // The stub's `interrupt` directive blocks reading the stream, so the cell is
    // running when the interrupt is written. The write goes out on the other
    // half of the pipe from this thread: that is what makes it a cancellation
    // rather than a request that queues behind the cell.
    let cancelled = cancel.cancel(None);
    let (outcome, kernel) = handle
        .join()
        .map_err(|_| "the execute thread panicked".to_string())?;
    cancelled?;
    let outcome = outcome?;
    assert_eq!(outcome.status, CellStatus::Interrupted);
    let error = outcome.error.ok_or("an interrupt carries an error frame")?;
    assert_eq!(
        error.kind,
        replen_base::replen_kernel::protocol::CellErrorKind::Interrupted
    );
    assert!(!kernel.is_closed(), "an interrupt is not a teardown");
    drop(kernel);
    fixture.close()?;
    Ok(())
}

#[test]
fn a_cell_that_outlives_its_deadline_tears_the_kernel_down()
-> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("stub-deadline")?;
    let mut kernel = stub_kernel(&fixture)?;
    // `interrupt` never answers on its own, so this cell is the one that has to
    // hit the deadline. The bound is the deadline, not a sleep.
    let error = kernel
        .execute("interrupt", Deadline::after(Duration::from_millis(100)))
        .err()
        .ok_or("a cell that outlives its deadline is refused")?;
    assert!(
        matches!(error, KernelError::Deadline { .. }),
        "got {error:?}"
    );
    assert!(
        kernel.is_closed(),
        "the kernel is torn down, not left running"
    );
    fixture.close()?;
    Ok(())
}

#[test]
fn a_protocol_error_from_the_runtime_is_counted_and_the_cell_still_settles()
-> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("stub-repair")?;
    let mut kernel = stub_kernel(&fixture)?;
    let outcome = kernel.execute("protocol-error", Deadline::after(TEST_TIMEOUT))?;
    assert_eq!(outcome.status, CellStatus::Ok);
    assert_eq!(outcome.repairs, 1, "the runtime's repair notice is counted");
    fixture.close()?;
    Ok(())
}

#[test]
fn an_exit_directive_ends_the_runtime_and_the_kernel_says_so()
-> Result<(), Box<dyn std::error::Error>> {
    // `exit` is the stub's only answer that is not a `done` frame: it writes
    // the `exit` event and lets the process end, which is the shape a real
    // runtime leaves on. Without this case a stub that answered `exit` with a
    // `done` would leave the kernel waiting for a cell that never settles, and
    // the only symptom would be the deadline in
    // `a_cell_that_outlives_its_deadline_tears_the_kernel_down` going red for
    // an unrelated reason.
    let fixture = Fixture::new("stub-exit")?;
    let mut kernel = stub_kernel(&fixture)?;
    let error = kernel
        .execute("exit", Deadline::after(TEST_TIMEOUT))
        .err()
        .ok_or("an `exit` frame is not a `done` frame, so the cell cannot settle")?;
    let KernelError::Exited { stderr, .. } = &error else {
        return Err(format!("expected a typed exit, got {error:?}").into());
    };
    // The exit code is not asserted: the frame arrives before the process is
    // reaped, so the kernel's own teardown races the stub's exit and the code
    // is `None` when the kill lands first. What is certain is the typed error,
    // the teardown it reports and the empty witness - a stub that wrote to
    // stderr before exiting would put the text here.
    assert!(
        stderr.is_empty(),
        "the stub exits without a word on stderr: {stderr:?}"
    );
    assert!(kernel.is_closed(), "an `exit` frame is a teardown");
    drop(kernel);
    fixture.close()?;
    Ok(())
}

#[test]
fn an_unknown_directive_settles_an_empty_cell_and_the_kernel_survives()
-> Result<(), Box<dyn std::error::Error>> {
    // The fallback `_Cell.other`: a word the stub does not know is answered
    // with an `ok` `done` that carries no result, rather than an error frame or
    // no answer at all. A refactor that dropped the fallback would make every
    // misspelled directive a deadline, which is why it is driven here.
    let fixture = Fixture::new("stub-unknown")?;
    let mut kernel = stub_kernel(&fixture)?;
    let outcome = kernel.execute("no-such-directive", Deadline::after(TEST_TIMEOUT))?;
    assert_eq!(outcome.status, CellStatus::Ok);
    assert_eq!(
        outcome.result,
        CellResult::Empty,
        "the fallback answers with no result, not with the `ok` directive's `3`"
    );
    assert_eq!(outcome.stdout.bytes, 0);
    assert_eq!(std::fs::read_to_string(&outcome.stdout.path)?, "");
    assert_eq!(outcome.stderr.bytes, 0);
    assert_eq!(outcome.stderr_notices, Vec::new());
    assert_eq!(outcome.displays, Vec::new());
    assert_eq!(outcome.repairs, 0, "the fallback is not a repair");
    // The negative needs its positive: the next cell still runs and still
    // answers with the `ok` directive's value.
    let second = kernel.execute("ok", Deadline::after(TEST_TIMEOUT))?;
    assert_eq!(second.status, CellStatus::Ok);
    assert_eq!(second.result, CellResult::Inline("3".to_owned()));
    fixture.close()?;
    Ok(())
}

#[test]
fn shutdown_drains_a_real_runtime() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("stub-shutdown")?;
    let mut kernel = stub_kernel(&fixture)?;
    let shutdown = kernel.shutdown(Deadline::after(Duration::from_secs(5)), &mut NoCapabilities)?;
    assert_eq!(shutdown.how, DrainHow::Drained);
    assert_eq!(shutdown.exit_code, Some(0));
    fixture.close()?;
    Ok(())
}

#[test]
fn a_display_frame_from_a_real_process_is_collected() -> Result<(), Box<dyn std::error::Error>> {
    // The frame the stub writes is the frame the supervisor reads: a real child,
    // real pipes, the documented shape. A display fact that only ever crossed an
    // in-process channel would prove nothing about the wire.
    let fixture = Fixture::new("stub-display")?;
    let mut kernel = stub_kernel(&fixture)?;
    let outcome = kernel.execute("display", Deadline::after(TEST_TIMEOUT))?;
    assert_eq!(outcome.status, CellStatus::Ok);
    assert_eq!(outcome.displays.len(), 1, "{:?}", outcome.displays);
    let fact = &outcome.displays[0];
    assert_eq!(fact.kind(), "diff");
    assert_eq!(fact.data()["path"], "stub.txt");
    assert_eq!(
        fact.data()["hunks"][0]["removed"],
        serde_json::json!(["before"])
    );
    assert_eq!(outcome.displays_dropped, 0);
    fixture.close()?;
    Ok(())
}

#[test]
fn the_python_caps_match_the_rust_caps() -> Result<(), Box<dyn std::error::Error>> {
    // Two copies of one number are a defect waiting for a second editor, so the
    // mirror is checked rather than trusted. Every cap the runtime measures
    // itself against is here, `MAX_FRAME_BYTES` included: a runtime that wrote a
    // frame the host refuses is the same defect seen from the other side.
    let python = python_directory();
    let mut spec = replen_base::replen_kernel::SpawnSpec::new("python3");
    spec.args = vec![
        "-c".into(),
        "import replen_runtime.protocol as p, replen_runtime.wire as w; print(\
         p.KERNEL_PROTOCOL, p.TEXT_CAP_CHARS, p.RESULT_INLINE_CAP_CHARS, \
         p.MAX_REPORTED_BINDINGS, p.MAX_DISPLAY_CHARS, p.MAX_DELTA_NAMES, \
         p.MAX_DELTA_NAME_CHARS, w.MAX_FRAME_BYTES)"
            .into(),
    ];
    spec.env_set
        .push(("PYTHONPATH".into(), python.into_os_string()));
    let fixture = Fixture::new("stub-caps")?;
    spec.cwd = fixture.path().to_path_buf();
    spec.stderr_log = fixture.join("caps.stderr.log");
    let mut spawned = replen_base::replen_kernel::process::spawn(&spec)?;
    let mut text = String::new();
    spawned.stdout.read_to_string(&mut text)?;
    let status = spawned.child.wait()?;
    assert!(status.success(), "the constants modules did not import");
    let parts: Vec<&str> = text.split_whitespace().collect();
    assert_eq!(parts.len(), 8, "expected eight values, got {text:?}");
    assert_eq!(parts[0], KERNEL_PROTOCOL.to_string());
    assert_eq!(
        parts[1].parse::<usize>()?,
        replen_base::replen_kernel::protocol::TEXT_CAP_CHARS
    );
    assert_eq!(
        parts[2].parse::<usize>()?,
        replen_base::replen_kernel::protocol::RESULT_INLINE_CAP_CHARS
    );
    assert_eq!(
        parts[3].parse::<usize>()?,
        replen_base::replen_kernel::protocol::MAX_REPORTED_BINDINGS
    );
    assert_eq!(
        parts[4].parse::<usize>()?,
        replen_base::replen_kernel::protocol::MAX_DISPLAY_CHARS
    );
    assert_eq!(
        parts[5].parse::<usize>()?,
        replen_base::replen_kernel::protocol::MAX_DELTA_NAMES
    );
    assert_eq!(
        parts[6].parse::<usize>()?,
        replen_base::replen_kernel::protocol::MAX_DELTA_NAME_CHARS
    );
    assert_eq!(
        parts[7].parse::<usize>()?,
        replen_base::replen_kernel::protocol::MAX_FRAME_BYTES
    );
    fixture.close()?;
    Ok(())
}
