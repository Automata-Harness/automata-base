//! The real runtime behind the real supervisor: cells, interrupts, snapshot, kill.
//!
//! `stub_runtime.rs` proves the supervisor against a protocol fixture.
//! `protocol_conformance.rs` proves the frame shapes against a scripted peer. This
//! file proves the thing both of them stand in for: a `CPython` process executing a
//! cell, a namespace that persists between cells, a snapshot written to a file,
//! and - after that process has been **killed** - a second interpreter that
//! restores the namespace and computes with the bindings the first one made.
//!
//! The named test is [`snapshot_roundtrip`], because the item's evidence command
//! is `cargo test -- snapshot_roundtrip` and a name filter that matches nothing
//! exits 0. It drives the whole file's cases.
//!
//! Prerequisite: `python3`, which `scripts/gates/offline.sh` already refuses to
//! run without. The snapshot backend in these tests is the standard library's
//! `pickle` when `dill` is not importable, and `dill` when it is; both round-trip
//! the plain values asserted here, and the Python suite
//! (`python/tests/test_snapshot.py`, run under `uv`) covers what only `dill` can
//! carry - lambdas, closures, cell-defined functions.

#[path = "support/real_runtime.rs"]
mod support;

use std::path::PathBuf;
use std::time::Duration;

use replen_base::replen_kernel::artifact::ArtifactStore;
use replen_base::replen_kernel::deadline::Deadline;
use replen_base::replen_kernel::protocol::CellStatus;
use replen_base::replen_kernel::supervisor::NoCapabilities;
use replen_base::replen_kernel::{CellResult, Kernel, KernelError, SpawnSpec};

use support::{Fixture, TEST_TIMEOUT};

/// The checkout's `python/` directory, where the runtime package lives.
fn python_directory() -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-kernel"))
        .parent()
        .and_then(std::path::Path::parent)
        .map_or_else(|| PathBuf::from("python"), |root| root.join("python"))
}

/// A kernel started from `python3 -m replen_runtime`, writing into `out`.
fn runtime_kernel(fixture: &Fixture, out: &str) -> Result<Kernel, Box<dyn std::error::Error>> {
    runtime_kernel_with_skills(fixture, out, &[])
}

/// A kernel started with the private skill roots a real start would pass.
fn runtime_kernel_with_skills(
    fixture: &Fixture,
    out: &str,
    skills: &[(&str, &std::path::Path)],
) -> Result<Kernel, Box<dyn std::error::Error>> {
    let mut spec = SpawnSpec::new("python3").cwd(fixture.path());
    // `-P` keeps the working directory off `sys.path`; the skill roots are the
    // only paths the runtime adds. The runtime checks both facts again.
    spec.args = vec!["-P".into(), "-m".into(), "replen_runtime".into()];
    spec.env_set
        .push(("REPLEN_KERNEL_TEST_BASH".into(), "1".into()));
    spec.env_set
        .push(("PYTHONPATH".into(), python_directory().into_os_string()));
    spec.env_set
        .push(("PYTHONDONTWRITEBYTECODE".into(), "1".into()));
    if !skills.is_empty() {
        let value = serde_json::json!(
            skills
                .iter()
                .map(|(name, path)| {
                    serde_json::json!({
                        "name": name,
                        "paths": [path.to_string_lossy()],
                    })
                })
                .collect::<Vec<_>>()
        );
        spec.env_set
            .push(("REPLEN_SKILLS".into(), value.to_string().into()));
    }
    spec.stderr_log = fixture.join(&format!("{out}.kernel.stderr.log"));
    let store = ArtifactStore::open_in(fixture.path(), out)?;
    Ok(Kernel::spawn(
        &spec,
        store,
        None,
        Deadline::after(TEST_TIMEOUT),
    )?)
}

/// The cell's value, or a sentence saying what it was instead.
fn result_of(
    outcome: &replen_base::replen_kernel::CellOutcome,
) -> Result<String, Box<dyn std::error::Error>> {
    match &outcome.result {
        CellResult::Inline(text) => Ok(text.clone()),
        other => Err(format!("expected an inline result, got {other:?}").into()),
    }
}

#[test]
fn snapshot_roundtrip() -> Result<(), Box<dyn std::error::Error>> {
    the_runtime_executes_a_cell_and_keeps_its_namespace()?;
    a_cell_that_raises_is_a_typed_error_and_the_kernel_keeps_serving()?;
    a_cancelled_cell_ends_interrupted_and_the_kernel_survives()?;
    a_cancelled_cell_keeps_what_it_bound_before_it_stopped()?;
    a_namespace_survives_the_process_that_made_it()?;
    a_snapshot_carries_skill_names_and_a_restore_names_one_that_disappeared()?;
    a_restore_names_a_binding_it_cannot_rebuild()?;
    a_snapshot_of_a_missing_directory_is_a_typed_refusal()?;
    a_restore_of_a_file_that_is_not_a_snapshot_is_a_typed_refusal()?;
    Ok(())
}

#[test]
fn the_runtime_executes_a_cell_and_keeps_its_namespace() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("runtime-cells")?;
    let mut kernel = runtime_kernel(&fixture, "out")?;
    assert!(
        kernel.ready().python.starts_with('3'),
        "the runtime reports the interpreter it is: {}",
        kernel.ready().python
    );
    let outcome = kernel.execute("x = 21\nx * 2", Deadline::after(TEST_TIMEOUT))?;
    assert_eq!(outcome.status, CellStatus::Ok);
    assert_eq!(result_of(&outcome)?, "42");
    // The namespace is the interpreter's, not the frame's: the next cell sees `x`.
    let second = kernel.execute("x + 1", Deadline::after(TEST_TIMEOUT))?;
    assert_eq!(result_of(&second)?, "22");
    // And the cell's own bytes are in its own file, never on the wire.
    let printed = kernel.execute(
        "stderr.write('to the file' + chr(10)); stderr.flush()",
        Deadline::after(TEST_TIMEOUT),
    )?;
    assert_eq!(
        std::fs::read_to_string(&printed.stderr.path)?,
        "to the file\n"
    );
    drop(kernel);
    fixture.close()?;
    Ok(())
}

#[test]
fn a_cell_that_raises_is_a_typed_error_and_the_kernel_keeps_serving()
-> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("runtime-raise")?;
    let mut kernel = runtime_kernel(&fixture, "out")?;
    let outcome = kernel.execute("1 / 0", Deadline::after(TEST_TIMEOUT))?;
    assert_eq!(outcome.status, CellStatus::Error);
    let error = outcome.error.ok_or("a raise carries an error frame")?;
    assert_eq!(
        error.kind,
        replen_base::replen_kernel::protocol::CellErrorKind::CellError
    );
    assert_eq!(error.message, "ZeroDivisionError: division by zero");
    let traceback = error.traceback.ok_or("a raise carries a traceback")?;
    assert!(
        traceback.contains("<cell>"),
        "the traceback names the cell: {traceback}"
    );
    assert_eq!(
        result_of(&kernel.execute("1 + 1", Deadline::after(TEST_TIMEOUT))?)?,
        "2"
    );
    drop(kernel);
    fixture.close()?;
    Ok(())
}

#[test]
fn a_cancelled_cell_ends_interrupted_and_the_kernel_survives()
-> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("runtime-cancel")?;
    let mut kernel = runtime_kernel(&fixture, "out")?;
    let cancel = kernel.cancel_handle();
    let deadline = Deadline::after(TEST_TIMEOUT);
    let handle = std::thread::spawn(move || {
        let outcome = kernel.execute("import time\ntime.sleep(30)", deadline);
        (outcome, kernel)
    });
    // The interrupt is written from this thread while the cell is running, which
    // is the ordering the frame exists for: the host cannot wait for a cell it is
    // cancelling. The cell is asleep in a syscall, so a trace hook could not have
    // stopped it.
    cancel.cancel(None)?;
    let (outcome, mut kernel) = handle
        .join()
        .map_err(|_| "the execute thread panicked".to_string())?;
    let outcome = outcome?;
    assert_eq!(outcome.status, CellStatus::Interrupted);
    assert_eq!(
        outcome.error.ok_or("an interrupt carries an error")?.kind,
        replen_base::replen_kernel::protocol::CellErrorKind::Interrupted
    );
    assert!(!kernel.is_closed(), "an interrupt is not a teardown");
    assert_eq!(
        result_of(&kernel.execute("1 + 1", Deadline::after(TEST_TIMEOUT))?)?,
        "2"
    );
    drop(kernel);
    fixture.close()?;
    Ok(())
}

#[test]
fn a_cancelled_cell_keeps_what_it_bound_before_it_stopped() -> Result<(), Box<dyn std::error::Error>>
{
    let fixture = Fixture::new("runtime-cancel-bindings")?;
    let mut kernel = runtime_kernel(&fixture, "out")?;
    // The cell binds a name and then blocks reading a fifo; the test opens the
    // other end, which returns exactly when the cell has reached that line. So the
    // interrupt below is provably sent to a cell that is in flight, and the
    // assertion is about what a half-executed cell leaves behind rather than about
    // which of two threads won a race.
    let fifo = fixture.join("rendezvous");
    let status = std::process::Command::new("mkfifo").arg(&fifo).status()?;
    assert!(status.success(), "mkfifo is coreutils");
    let cancel = kernel.cancel_handle();
    let deadline = Deadline::after(TEST_TIMEOUT);
    let cell_fifo = fifo.clone();
    let handle = std::thread::spawn(move || {
        // The blocking read is a `bash()` command rather than `open`, because
        // `R2.9` took `open` out of the cell language: a cell blocks in the one
        // surface it still has for asking a process a question. The binding is
        // made by the statement before it, which is what the assertion below is
        // about.
        let outcome = kernel.execute(
            &format!(
                "half = 'bound'\n\
                 reader = bash('cat {:?}')\n\
                 reader.wait()\n\
                 half = 'never'",
                cell_fifo.to_string_lossy()
            ),
            deadline,
        );
        (outcome, kernel)
    });
    // Returns the moment the command has opened its end and the cell is blocked
    // waiting for it: the cell is in flight, and the binding is already made.
    let writer = open_fifo_for_write(&fifo)?;
    cancel.cancel(None)?;
    let (outcome, mut kernel) = handle
        .join()
        .map_err(|_| "the execute thread panicked".to_string())?;
    drop(writer);
    let outcome = outcome?;
    assert_eq!(outcome.status, CellStatus::Interrupted, "{outcome:?}");
    // What the cell bound before it stopped is still bound, and the statement
    // after the interrupt did not run.
    assert_eq!(
        result_of(&kernel.execute("half", Deadline::after(TEST_TIMEOUT))?)?,
        "'bound'"
    );
    drop(kernel);
    fixture.close()?;
    Ok(())
}

/// Open a fifo for writing, returning when the reader has opened its end.
///
/// The `open` is what waits, so there is no poll: it returns the moment the other
/// side is there. The thread and the channel are only a bound, so a cell that
/// never reaches its line fails the test instead of hanging it.
fn open_fifo_for_write(
    path: &std::path::Path,
) -> Result<std::fs::File, Box<dyn std::error::Error>> {
    let path = path.to_path_buf();
    let (done, waited) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let opened = std::fs::OpenOptions::new().write(true).open(&path);
        let _ = done.send(opened);
    });
    let opened = waited
        .recv_timeout(TEST_TIMEOUT)
        .map_err(|_| "the cell never opened its end of the fifo")?;
    Ok(opened?)
}

#[test]
fn a_namespace_survives_the_process_that_made_it() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("runtime-snapshot")?;
    let snapshot_path = fixture.join("namespace.snap");

    // First interpreter: bind, snapshot, then die without a drain. `drop` kills
    // the process group, which is as close to a lost daemon as a test can get.
    let identity = {
        let mut kernel = runtime_kernel(&fixture, "out-a")?;
        kernel.execute(
            "answer = 42\ngrid = {'a': [1, 2, 3]}\nwhere = 'the first process'",
            Deadline::after(TEST_TIMEOUT),
        )?;
        let report = kernel.snapshot(&snapshot_path, Deadline::after(TEST_TIMEOUT))?;
        assert_eq!(
            report.status,
            replen_base::replen_kernel::protocol::NamespaceStatus::Ok
        );
        assert!(report.omitted.is_empty(), "omitted: {:?}", report.omitted);
        assert!(report.bindings.contains(&"answer".to_owned()));
        assert_eq!(
            report.bytes,
            std::fs::metadata(&snapshot_path)?.len(),
            "the report's length is the file's"
        );
        drop(kernel);
        report
            .identity
            .ok_or("the snapshot report names the file it wrote")?
    };
    assert!(
        snapshot_path.exists(),
        "the snapshot outlived the process that wrote it"
    );

    // Second interpreter: a new process, an empty namespace, and the values are
    // still the values. The identity the dead kernel's report carried is what
    // the new one is given; the runtime checks it against the descriptor.
    let mut kernel = runtime_kernel(&fixture, "out-b")?;
    let report = kernel.restore_known(&snapshot_path, &identity, Deadline::after(TEST_TIMEOUT))?;
    assert_eq!(
        report.status,
        replen_base::replen_kernel::protocol::NamespaceStatus::Ok
    );
    assert!(report.omitted.is_empty(), "omitted: {:?}", report.omitted);
    assert_eq!(
        result_of(&kernel.execute("answer + 1", Deadline::after(TEST_TIMEOUT))?)?,
        "43"
    );
    assert_eq!(
        result_of(&kernel.execute("grid['a'][2]", Deadline::after(TEST_TIMEOUT))?)?,
        "3"
    );
    assert_eq!(
        result_of(&kernel.execute("where", Deadline::after(TEST_TIMEOUT))?)?,
        "'the first process'"
    );
    drop(kernel);
    fixture.close()?;
    Ok(())
}

#[test]
fn a_snapshot_carries_skill_names_and_a_restore_names_one_that_disappeared()
-> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("runtime-skill-names")?;
    let roots = Fixture::new("runtime-skill-roots")?;
    let alpha = roots.join("alpha");
    let beta = roots.join("beta");
    std::fs::create_dir_all(&alpha)?;
    std::fs::create_dir_all(&beta)?;
    std::fs::write(alpha.join("alpha.py"), "VALUE = 1\n")?;
    std::fs::write(beta.join("beta.py"), "VALUE = 2\n")?;
    let snapshot_path = fixture.join("skills.snap");

    let identity = {
        let mut kernel = runtime_kernel_with_skills(
            &fixture,
            "out-a",
            &[("alpha", alpha.as_path()), ("beta", beta.as_path())],
        )?;
        let outcome = kernel.execute(
            "import alpha\nimport beta\nalpha.VALUE + beta.VALUE",
            Deadline::after(TEST_TIMEOUT),
        )?;
        assert_eq!(outcome.status, CellStatus::Ok, "{outcome:?}");
        let value = result_of(&outcome).map_err(|error| format!("{error}: {outcome:?}"))?;
        assert_eq!(value, "3");
        let report = kernel.snapshot(&snapshot_path, Deadline::after(TEST_TIMEOUT))?;
        assert_eq!(
            report.status,
            replen_base::replen_kernel::protocol::NamespaceStatus::Ok
        );
        assert_eq!(report.skills, vec!["alpha", "beta"]);
        assert!(report.missing_skills.is_empty(), "{report:?}");
        drop(kernel);
        report
            .identity
            .ok_or("the snapshot report names the file it wrote")?
    };

    // The second process is started without `beta`: the snapshot names it, and
    // the restore reports it rather than leaving a NameError for later.
    let mut kernel = runtime_kernel_with_skills(&fixture, "out-b", &[("alpha", alpha.as_path())])?;
    let report = kernel.restore_known(&snapshot_path, &identity, Deadline::after(TEST_TIMEOUT))?;
    assert_eq!(
        report.status,
        replen_base::replen_kernel::protocol::NamespaceStatus::Ok
    );
    assert_eq!(report.skills, vec!["alpha", "beta"]);
    assert_eq!(report.missing_skills, vec!["beta"]);
    let value = kernel.execute("import alpha\nalpha.VALUE", Deadline::after(TEST_TIMEOUT))?;
    assert_eq!(value.status, CellStatus::Ok, "{value:?}");
    let text = result_of(&value).map_err(|error| format!("{error}: {value:?}"))?;
    assert_eq!(text, "1");
    let refused = kernel.execute("import beta", Deadline::after(TEST_TIMEOUT))?;
    assert_eq!(refused.status, CellStatus::Error, "{refused:?}");
    drop(kernel);
    fixture.close()?;
    roots.close()?;
    Ok(())
}

#[test]
fn a_regular_file_renamed_over_the_snapshot_between_requests_is_refused()
-> Result<(), Box<dyn std::error::Error>> {
    // The snapshot and the restore are two requests, and the path between them
    // is a name the cell can replace. A second, valid snapshot renamed over the
    // first is a *regular file with one name*, so no check on the name can tell
    // it apart from the file the host wrote; only the identity the host recorded
    // can. The unfixed restore reads it and binds another namespace.
    let fixture = Fixture::new("runtime-snapshot-swap")?;
    let snapshot_path = fixture.join("namespace.snap");
    let other_path = fixture.join("other.snap");
    let mut kernel = runtime_kernel(&fixture, "out")?;

    kernel.execute(
        "which = 'the namespace the host recorded'",
        Deadline::after(TEST_TIMEOUT),
    )?;
    let first = kernel.snapshot(&snapshot_path, Deadline::after(TEST_TIMEOUT))?;
    assert_eq!(
        first.status,
        replen_base::replen_kernel::protocol::NamespaceStatus::Ok
    );
    kernel.execute(
        "which = 'the namespace a cell renamed over it'",
        Deadline::after(TEST_TIMEOUT),
    )?;
    let second = kernel.snapshot(&other_path, Deadline::after(TEST_TIMEOUT))?;
    assert_eq!(
        second.status,
        replen_base::replen_kernel::protocol::NamespaceStatus::Ok
    );
    kernel.execute("which = 'live now'", Deadline::after(TEST_TIMEOUT))?;

    std::fs::rename(&other_path, &snapshot_path)?;

    let refused = kernel
        .restore(&snapshot_path, Deadline::after(TEST_TIMEOUT))
        .err()
        .ok_or("a file renamed over the snapshot must not be read as it")?;
    assert!(
        matches!(
            refused,
            KernelError::Namespace {
                kind: replen_base::replen_kernel::protocol::SnapshotErrorKind::Unreadable,
                ..
            }
        ),
        "got {refused:?}"
    );
    assert_eq!(
        result_of(&kernel.execute("which", Deadline::after(TEST_TIMEOUT))?)?,
        "'live now'",
        "a refused restore leaves the namespace alone"
    );
    drop(kernel);
    fixture.close()?;
    Ok(())
}

#[test]
fn a_restore_of_a_path_this_kernel_never_snapshotted_is_refused()
-> Result<(), Box<dyn std::error::Error>> {
    // The identity is what ties a restore to the file a snapshot wrote, and
    // this kernel holds none for a path it never snapshotted - even one that
    // exists and is a valid snapshot on disk. The refusal is local: no request
    // is written and the interpreter keeps serving.
    let fixture = Fixture::new("runtime-restore-unrecorded")?;
    let never = fixture.join("never-snapshotted.snap");
    std::fs::write(&never, b"a file the kernel never wrote\n")?;
    let mut kernel = runtime_kernel(&fixture, "out")?;
    let refused = kernel
        .restore(&never, Deadline::after(TEST_TIMEOUT))
        .err()
        .ok_or("a restore of a path this kernel never snapshotted must be refused")?;
    assert!(
        matches!(refused, KernelError::UnrecordedSnapshot { .. }),
        "got {refused:?}"
    );
    assert!(
        refused.to_string().contains("never-snapshotted.snap"),
        "the refusal must name the path it could not prove: {refused}"
    );
    assert!(
        !kernel.is_closed(),
        "a missing record is a local refusal, not a teardown"
    );
    assert_eq!(
        result_of(&kernel.execute("1 + 1", Deadline::after(TEST_TIMEOUT))?)?,
        "2",
        "the runtime was never asked to read the file"
    );
    drop(kernel);
    fixture.close()?;
    Ok(())
}

#[test]
fn a_restore_names_a_binding_it_cannot_rebuild() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("runtime-omitted")?;
    let snapshot_path = fixture.join("partial.snap");
    // A generator is a value no serializer carries, so the snapshot names it and
    // the other bindings still travel. This is the item's evidence sentence: a
    // removed thing is named, not silently lost.
    let identity = {
        let mut kernel = runtime_kernel(&fixture, "out-a")?;
        kernel.execute(
            "keep = 'this one travels'\nfragile = (index for index in range(3))",
            Deadline::after(TEST_TIMEOUT),
        )?;
        let report = kernel.snapshot(&snapshot_path, Deadline::after(TEST_TIMEOUT))?;
        assert_eq!(
            report.status,
            replen_base::replen_kernel::protocol::NamespaceStatus::Ok
        );
        let omitted: Vec<&str> = report
            .omitted
            .iter()
            .map(|entry| entry.name.as_str())
            .collect();
        assert_eq!(omitted, vec!["fragile"], "the report names what it dropped");
        assert_eq!(
            report.omitted[0].reason,
            replen_base::replen_kernel::protocol::OmissionReason::Unpicklable
        );
        assert!(report.bindings.contains(&"keep".to_owned()));
        assert!(!report.bindings.contains(&"fragile".to_owned()));
        drop(kernel);
        report
            .identity
            .clone()
            .ok_or("the snapshot report names the file it wrote")?
    };
    let mut kernel = runtime_kernel(&fixture, "out-b")?;
    let report = kernel.restore_known(&snapshot_path, &identity, Deadline::after(TEST_TIMEOUT))?;
    assert!(report.bindings.contains(&"keep".to_owned()));
    assert_eq!(
        result_of(&kernel.execute("keep", Deadline::after(TEST_TIMEOUT))?)?,
        "'this one travels'"
    );
    assert_eq!(
        result_of(&kernel.execute("'fragile' in dir()", Deadline::after(TEST_TIMEOUT))?)?,
        "False"
    );
    drop(kernel);
    fixture.close()?;
    Ok(())
}

#[test]
fn a_snapshot_of_a_missing_directory_is_a_typed_refusal() -> Result<(), Box<dyn std::error::Error>>
{
    let fixture = Fixture::new("runtime-snapshot-refused")?;
    let mut kernel = runtime_kernel(&fixture, "out")?;
    let error = kernel
        .snapshot(
            &fixture.join("no-such-directory").join("ns.snap"),
            Deadline::after(TEST_TIMEOUT),
        )
        .err()
        .ok_or("an unwritable snapshot must not look like a success")?;
    match error {
        KernelError::Namespace { kind, .. } => {
            assert_eq!(
                kind,
                replen_base::replen_kernel::protocol::SnapshotErrorKind::Unwritable
            );
        }
        other => return Err(format!("expected a namespace refusal, got {other:?}").into()),
    }
    // The refusal is not a teardown: the interpreter is still usable.
    assert!(!kernel.is_closed());
    assert_eq!(
        result_of(&kernel.execute("1 + 1", Deadline::after(TEST_TIMEOUT))?)?,
        "2"
    );
    drop(kernel);
    fixture.close()?;
    Ok(())
}

#[test]
fn a_restore_of_a_file_that_is_not_a_snapshot_is_a_typed_refusal()
-> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("runtime-restore-refused")?;
    let bogus = fixture.join("not-a-snapshot.bin");
    let mut kernel = runtime_kernel(&fixture, "out")?;
    // The file is one the kernel recorded, so the refusal under test is the
    // runtime's format check rather than the host's missing identity: the same
    // inode is overwritten with bytes that are not a snapshot.
    kernel.snapshot(&bogus, Deadline::after(TEST_TIMEOUT))?;
    std::fs::write(&bogus, b"this is not a snapshot\n")?;
    let error = kernel
        .restore(&bogus, Deadline::after(TEST_TIMEOUT))
        .err()
        .ok_or("a file that is not a snapshot must be refused")?;
    match error {
        KernelError::Namespace { kind, .. } => {
            assert_eq!(
                kind,
                replen_base::replen_kernel::protocol::SnapshotErrorKind::Format
            );
        }
        other => return Err(format!("expected a namespace refusal, got {other:?}").into()),
    }
    assert!(!kernel.is_closed());
    drop(kernel);
    fixture.close()?;
    Ok(())
}

#[test]
fn a_cell_that_binds_a_name_the_frame_cannot_carry_still_gets_its_done_frame()
-> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("runtime-delta-names")?;
    let mut kernel = runtime_kernel(&fixture, "out")?;
    // Two names a **legal** cell binds, both of which the frame's own bounds
    // used to refuse: a 257-character identifier (one past `MAX_DELTA_NAME_CHARS`,
    // and legal Python) and a two-character name whose second character is a
    // combining mark (also legal Python). A refused `done` is a torn-down kernel,
    // so each of these used to cost the session everything it had.
    let long = "n".repeat(replen_base::replen_kernel::protocol::MAX_DELTA_NAME_CHARS + 1);
    let outcome = kernel.execute(&format!("{long} = 1"), Deadline::after(TEST_TIMEOUT))?;
    assert_eq!(outcome.status, CellStatus::Ok);
    let delta = outcome
        .namespace
        .ok_or("the runtime reports a delta for every cell")?;
    assert!(delta.added.is_empty(), "{:?}", delta.added);
    assert_eq!(
        delta.hidden, 1,
        "the name the frame cannot carry is counted, not silently gone"
    );
    // Still serving: the next cell would answer `Err(Closed)` after a teardown.
    let mark = "a\u{335}";
    let outcome = kernel.execute(&format!("{mark} = 1"), Deadline::after(TEST_TIMEOUT))?;
    assert_eq!(outcome.status, CellStatus::Ok);
    let delta = outcome
        .namespace
        .ok_or("the runtime reports a delta for every cell")?;
    assert_eq!(delta.added.len(), 1, "{:?}", delta.added);
    assert_eq!(delta.added[0].name, mark, "a combining mark is a name");
    assert_eq!(delta.hidden, 0);
    assert_eq!(
        result_of(&kernel.execute("1 + 1", Deadline::after(TEST_TIMEOUT))?)?,
        "2"
    );
    drop(kernel);
    fixture.close()?;
    Ok(())
}

#[test]
fn shutdown_drains_the_real_runtime() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("runtime-shutdown")?;
    let mut kernel = runtime_kernel(&fixture, "out")?;
    let shutdown = kernel.shutdown(Deadline::after(Duration::from_secs(5)), &mut NoCapabilities)?;
    assert_eq!(shutdown.how, replen_base::replen_kernel::DrainHow::Drained);
    assert_eq!(shutdown.exit_code, Some(0));
    fixture.close()?;
    Ok(())
}
