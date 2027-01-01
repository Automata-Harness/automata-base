//! The kernel against a real child process: spawn, environment, group, journal.
//!
//! The conformance suite proves the frame shapes against a scripted peer. This
//! file proves the other half of the item: that a kernel is a *process* this
//! host starts, with an environment the host chose, in a process group of its
//! own, recorded before it serves and forgotten when it ends.
//!
//! Two host prerequisites are assumed and are the repository's own: `/bin/sh`
//! (the gate scripts are `sh` scripts) and `/usr/bin/env` (coreutils). A missing
//! one fails the test with a sentence rather than skipping, because a skip is
//! not a pass.

#[path = "support/kernel_process.rs"]
mod support;

use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use replen_base::replen_kernel::artifact::{ArtifactStore, GROUPS_FILE};
use replen_base::replen_kernel::deadline::{DEFAULT_SHUTDOWN_GRACE, Deadline};
use replen_base::replen_kernel::journal::{KernelIdentity, OrphanJournal, ReapOutcome, Signal};
use replen_base::replen_kernel::process::{self, EnvPolicy, SignalError, SpawnSpec};
use replen_base::replen_kernel::supervisor::NoCapabilities;
use replen_base::replen_kernel::{Kernel, KernelError};

use support::{Fixture, TEST_TIMEOUT, mkfifo};

/// Start `program` with the given arguments and environment policy, and return
/// what it printed on stdout.
fn run_and_capture(
    fixture: &Fixture,
    program: &str,
    args: &[&str],
    env: EnvPolicy,
) -> Result<String, Box<dyn std::error::Error>> {
    let mut spec = SpawnSpec::new(program).cwd(fixture.path());
    spec.env = env;
    spec.args = args.iter().map(|arg| (*arg).into()).collect();
    spec.stderr_log = fixture.join("capture.stderr.log");
    let mut spawned = process::spawn(&spec)?;
    let mut text = String::new();
    spawned.stdout.read_to_string(&mut text)?;
    let status = spawned.child.wait()?;
    assert!(status.success(), "{program} exited with {status}");
    Ok(text)
}

#[test]
fn an_empty_policy_passes_no_environment_at_all() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("env-empty")?;
    let text = run_and_capture(&fixture, "/usr/bin/env", &[], EnvPolicy::new())?;
    assert_eq!(text, "", "the child inherits nothing it was not allowed");
    fixture.close()?;
    Ok(())
}

#[test]
fn the_interpreter_policy_passes_what_a_cell_needs_and_nothing_else()
-> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("env-interpreter")?;
    let text = run_and_capture(&fixture, "/usr/bin/env", &[], EnvPolicy::interpreter())?;
    // `PATH` is set by every environment this builds in; the assertion that
    // matters is the second one: a variable the policy does not name is absent
    // even though the parent has it.
    assert!(
        std::env::var_os("PATH").is_some(),
        "the parent has no PATH, so this test cannot say anything"
    );
    assert!(
        text.contains("PATH="),
        "the child has the PATH it was allowed"
    );
    let leaked =
        std::env::var_os("CARGO_MANIFEST_DIR").is_some() && text.contains("CARGO_MANIFEST_DIR=");
    assert!(
        !leaked,
        "a variable the policy did not name reached the child"
    );
    fixture.close()?;
    Ok(())
}

#[test]
fn the_child_is_its_own_process_group_leader() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("process-group")?;
    let mut spec = SpawnSpec::new("/bin/sh").cwd(fixture.path());
    spec.args = vec!["-c".into(), "read x".into()];
    spec.stderr_log = fixture.join("group.stderr.log");
    let mut spawned = process::spawn(&spec)?;
    let pid = spawned.child.id();
    assert_eq!(spawned.pgid, pid, "the group id is the child's own pid");
    // The kernel's own view of the process agrees, and `/proc` is the same
    // source the journal uses for an identity.
    assert_eq!(
        process_group_of(pid),
        Some(pid),
        "the child leads its group"
    );
    // And a group signal ends it, which is what teardown relies on.
    process::kill_group(pid)?;
    let status = spawned.child.wait()?;
    assert!(!status.success(), "SIGKILL is not a clean exit: {status}");
    fixture.close()?;
    Ok(())
}

/// The process group id of a live process, from field 5 of `/proc/<pid>/stat`.
fn process_group_of(pid: u32) -> Option<u32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let close = stat.rfind(')')?;
    stat.get(close + 1..)?
        .split_whitespace()
        .nth(2)?
        .parse()
        .ok()
}

#[test]
fn a_kernel_records_its_process_and_forgets_it_when_it_ends()
-> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("journal-roundtrip")?;
    let journal = OrphanJournal::open(fixture.join("kernels.journal"))?;
    assert_eq!(journal.entries()?, [] as [KernelIdentity; 0]);

    let mut spec = SpawnSpec::new("/bin/sh").cwd(fixture.path());
    spec.args = vec!["-c".into(), "read x".into()];
    spec.stderr_log = fixture.join("journal.stderr.log");
    let mut spawned = process::spawn(&spec)?;
    let identity = KernelIdentity::of(spawned.pgid);
    assert!(
        identity.start_time.is_some(),
        "a live process has a start time"
    );
    journal.record(identity)?;
    assert_eq!(journal.entries()?, vec![identity]);

    process::kill_group(spawned.pgid)?;
    spawned.child.wait()?;
    journal.forget(identity.pid)?;
    assert_eq!(journal.entries()?, [] as [KernelIdentity; 0]);
    fixture.close()?;
    Ok(())
}

#[test]
fn reconciliation_never_signals_its_own_process() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("journal-self")?;
    let journal = OrphanJournal::open(fixture.join("kernels.journal"))?;
    let recorder = Recorder::default();
    journal.record(KernelIdentity::of(std::process::id()))?;
    let outcomes = journal.reconcile(&recorder)?;
    assert_eq!(outcomes.len(), 1);
    assert_eq!(outcomes[0].1, ReapOutcome::SelfProcess);
    assert!(
        recorder.calls().is_empty(),
        "the reconciler never kills itself"
    );
    // The entry is finished with, so it leaves the journal.
    assert_eq!(journal.entries()?, [] as [KernelIdentity; 0]);
    fixture.close()?;
    Ok(())
}

#[test]
fn reconciliation_never_signals_a_reused_pid() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("journal-reused")?;
    let journal = OrphanJournal::open(fixture.join("kernels.journal"))?;
    let mut spec = SpawnSpec::new("/bin/sh").cwd(fixture.path());
    spec.args = vec!["-c".into(), "read x".into()];
    spec.stderr_log = fixture.join("reused.stderr.log");
    let mut spawned = process::spawn(&spec)?;
    let pid = spawned.child.id();
    // The pid is live, the identity is not: the journal's start time is older
    // than the process holding the pid now.
    let recorded = KernelIdentity {
        pid,
        pgid: pid,
        start_time: Some(1),
    };
    journal.record(recorded)?;
    let signals = Recorder::default();
    let outcomes = journal.reconcile(&signals)?;
    assert!(matches!(outcomes[0].1, ReapOutcome::Reused { .. }));
    assert!(signals.calls().is_empty(), "a reused pid is not signalled");
    process::kill_group(pid)?;
    spawned.child.wait()?;
    fixture.close()?;
    Ok(())
}

#[test]
fn reconciliation_signals_an_identity_that_matches() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("journal-signal")?;
    let journal = OrphanJournal::open(fixture.join("kernels.journal"))?;
    let mut spec = SpawnSpec::new("/bin/sh").cwd(fixture.path());
    spec.args = vec!["-c".into(), "read x".into()];
    spec.stderr_log = fixture.join("signal.stderr.log");
    let mut spawned = process::spawn(&spec)?;
    let identity = KernelIdentity::of(spawned.pgid);
    journal.record(identity)?;
    let recorder = Recorder::default();
    let outcomes = journal.reconcile(&recorder)?;
    assert_eq!(outcomes[0].1, ReapOutcome::Signalled);
    assert_eq!(recorder.calls(), vec![identity.pgid]);
    process::kill_group(spawned.pgid)?;
    spawned.child.wait()?;
    fixture.close()?;
    Ok(())
}

#[test]
fn a_failed_signal_keeps_the_entry_for_the_next_attempt() -> Result<(), Box<dyn std::error::Error>>
{
    let fixture = Fixture::new("journal-failed")?;
    let journal = OrphanJournal::open(fixture.join("kernels.journal"))?;
    let mut spec = SpawnSpec::new("/bin/sh").cwd(fixture.path());
    spec.args = vec!["-c".into(), "read x".into()];
    spec.stderr_log = fixture.join("failed.stderr.log");
    let mut spawned = process::spawn(&spec)?;
    let identity = KernelIdentity::of(spawned.pgid);
    journal.record(identity)?;
    let outcomes = journal.reconcile(&Refusing)?;
    assert!(matches!(outcomes[0].1, ReapOutcome::Failed(_)));
    assert_eq!(
        journal.entries()?.len(),
        1,
        "a signal that could not be sent is not forgotten"
    );
    process::kill_group(spawned.pgid)?;
    spawned.child.wait()?;
    fixture.close()?;
    Ok(())
}

/// A forged journal line, for the plants below: a pid a cell could have chosen.
///
/// It is a *valid* line, which is the point. A victim holding garbage would let
/// a parse error stand in for the refusal this item is about; a victim holding a
/// journal entry is the thing a cell would plant to forge one for the next
/// daemon.
const FORGED: &[u8] = b"999999 999999 1\n";

/// An identity the journal tests can record without a process to match.
const fn recorded_identity() -> KernelIdentity {
    KernelIdentity {
        pid: 4211,
        pgid: 4211,
        start_time: Some(99),
    }
}

#[test]
fn a_journal_planted_as_a_symlink_or_hardlink_is_refused_and_the_victim_kept()
-> Result<(), Box<dyn std::error::Error>> {
    // `out/` is not the only cell-writable directory the kernel names: a
    // journal under the session directory sits in the workspace the cell's own
    // `bash()` writes. The plant is made before the daemon opens the journal,
    // so it is exactly what a cell could leave for the next daemon. The victim
    // holds a *valid* line, so the unfixed read returns the forged entry and the
    // unfixed write lands in the victim; the assertions name both.
    for kind in ["symlink", "hardlink"] {
        let fixture = Fixture::new(&format!("journal-{kind}"))?;
        let victim = fixture.join("victim.journal");
        std::fs::write(&victim, FORGED)?;
        let path = fixture.join("kernels.journal");
        match kind {
            "symlink" => std::os::unix::fs::symlink(&victim, &path)?,
            "hardlink" => {
                std::fs::hard_link(&victim, &path)?;
            }
            other => return Err(format!("unknown plant {other}").into()),
        }

        // On the unfixed code the open succeeds and the record below follows the
        // plant; the assertion after it is where the damage is named.
        if let Ok(journal) = OrphanJournal::open(&path) {
            let _ = journal.record(recorded_identity());
        }
        assert_eq!(
            std::fs::read(&victim)?,
            FORGED,
            "a {kind} at the journal's name put the daemon's write in the victim"
        );

        // And the fix's contract: the plant is refused at the open, by name,
        // because it is not the regular file the daemon pins.
        let error = OrphanJournal::open(&path)
            .err()
            .ok_or("a plant at the journal's name must be refused")?;
        assert!(
            error.to_string().contains("kernels.journal"),
            "{kind}: the refusal does not name the path: {error}"
        );
        fixture.close()?;
    }
    Ok(())
}

#[test]
fn a_journal_planted_as_a_fifo_is_refused_without_reading_it()
-> Result<(), Box<dyn std::error::Error>> {
    // A FIFO is the plant that makes an unchecked read *block* rather than lie:
    // `fs::read_to_string` waits for a writer, so the daemon never reaches its
    // first frame. The refusal has to come from the open, before a byte is read.
    let fixture = Fixture::new("journal-fifo")?;
    let path = fixture.join("kernels.journal");
    mkfifo(&path)?;

    let error = OrphanJournal::open(&path)
        .err()
        .ok_or("a fifo at the journal's name must be refused")?;
    assert!(
        error.to_string().contains("kernels.journal"),
        "the refusal does not name the path: {error}"
    );

    // The positive: a clean path is a journal, and it still round-trips.
    let clean = fixture.join("clean.journal");
    let journal = OrphanJournal::open(&clean)?;
    journal.record(recorded_identity())?;
    assert_eq!(journal.entries()?, vec![recorded_identity()]);
    fixture.close()?;
    Ok(())
}

#[test]
fn a_journal_whose_name_is_swapped_after_open_is_still_the_pinned_inode()
-> Result<(), Box<dyn std::error::Error>> {
    // The plant can arrive *after* the open too: a cell's `bash()` may rename
    // the journal away and leave a link at the name. The read must still be the
    // daemon's own record - not the forged line the decoy holds - and the
    // rewrite must refuse rather than land in the victim, because a journal the
    // next daemon cannot find is not a recovery record.
    let fixture = Fixture::new("journal-swap")?;
    let victim = fixture.join("victim.journal");
    std::fs::write(&victim, FORGED)?;
    let path = fixture.join("kernels.journal");
    let journal = OrphanJournal::open(&path)?;
    let first = recorded_identity();
    journal.record(first)?;

    std::fs::rename(&path, fixture.join("moved.journal"))?;
    std::os::unix::fs::symlink(&victim, &path)?;

    assert_eq!(
        journal.entries()?,
        vec![first],
        "the read followed the swapped name instead of the pinned inode"
    );
    let error = journal
        .record(recorded_identity())
        .err()
        .ok_or("a rewrite through a swapped name must be refused")?;
    assert!(
        error.to_string().contains("kernels.journal"),
        "the refusal does not name the path: {error}"
    );
    assert_eq!(
        std::fs::read(&victim)?,
        FORGED,
        "the rewrite followed the swapped name into the victim"
    );
    fixture.close()?;
    Ok(())
}

/// A `python3` in the workspace's `bin/` that writes `marker` when it runs.
///
/// Returns the directory. The file's own effect is the barrier: a spawn that
/// executed the plant leaves the marker, and a refused spawn leaves nothing, so
/// the probe is a fact about the filesystem rather than about the error the
/// caller happens to read.
fn plant_workspace_interpreter(
    fixture: &Fixture,
    marker: &Path,
) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let bin = fixture.join("bin");
    std::fs::create_dir_all(&bin)?;
    let planted = bin.join("python3");
    std::fs::write(
        &planted,
        format!("#!/bin/sh\nprintf ran > '{}'\n", marker.display()),
    )?;
    let mut permissions = std::fs::metadata(&planted)?.permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&planted, permissions)?;
    Ok(bin)
}

/// A stub runtime started with `path` as its effective `PATH`.
fn workspace_interpreter_spec(fixture: &Fixture, path: &str, log: &str) -> SpawnSpec {
    let mut spec = SpawnSpec::new("python3").cwd(fixture.path());
    spec.args = vec!["-P".into(), "-m".into(), "replen_runtime.stub".into()];
    spec.env_set.push(("PATH".into(), path.into()));
    spec.env_set
        .push(("PYTHONPATH".into(), python_directory().into_os_string()));
    spec.stderr_log = fixture.join(log);
    spec
}

/// Spawn the spec, refusing before it runs, and assert the marker never appeared.
fn assert_workspace_interpreter_refused(
    fixture: &Fixture,
    spec: &SpawnSpec,
    bin: &Path,
    marker: &Path,
    why: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let store = ArtifactStore::open_in(fixture.path(), "out")?;
    let refused = Kernel::spawn(spec, store, None, Deadline::after(TEST_TIMEOUT))
        .err()
        .ok_or_else(|| format!("{why}: the spawn was not refused"))?;
    assert!(
        !marker.exists(),
        "the kernel ran the workspace's python3 ({why}): {}",
        marker.display()
    );
    assert!(
        matches!(refused, KernelError::CellWritableRuntime { .. }),
        "got {refused:?}"
    );
    let message = refused.to_string();
    assert!(
        message.contains(&bin.to_string_lossy().to_string()),
        "the refusal must name the directory that supplied the program: {message}"
    );
    Ok(())
}

#[test]
fn a_workspace_interpreter_on_the_effective_path_is_refused_before_it_runs()
-> Result<(), Box<dyn std::error::Error>> {
    // The kernel starts `python3` by name, and the search happens before the
    // interpreter exists: a workspace `bin/python3` earlier on the effective
    // PATH is what runs, and a check inside `replen_runtime` is a filter the
    // process had to survive first.
    let fixture = Fixture::new("path-workspace-interpreter")?;
    let marker = fixture.join("planted-ran");
    let bin = plant_workspace_interpreter(&fixture, &marker)?;
    let spec = workspace_interpreter_spec(
        &fixture,
        &format!("{}:/usr/bin:/bin", bin.display()),
        "workspace-interpreter.stderr.log",
    );
    assert_workspace_interpreter_refused(
        &fixture,
        &spec,
        &bin,
        &marker,
        "an absolute entry naming the workspace bin",
    )?;
    fixture.close()?;
    Ok(())
}

#[test]
fn a_relative_path_entry_is_resolved_in_the_child_s_directory()
-> Result<(), Box<dyn std::error::Error>> {
    // The search runs with the child's directory as its working directory, so
    // `PATH=bin:/usr/bin:/bin` names `<workspace>/bin` even though the daemon
    // was started somewhere else. Resolving the entry against the daemon's own
    // cwd finds nothing, lets the spawn through, and the child then runs the
    // planted interpreter; the marker is the proof.
    let fixture = Fixture::new("path-relative-interpreter")?;
    let marker = fixture.join("relative-planted-ran");
    let bin = plant_workspace_interpreter(&fixture, &marker)?;
    let spec = workspace_interpreter_spec(
        &fixture,
        "bin:/usr/bin:/bin",
        "relative-interpreter.stderr.log",
    );
    assert_workspace_interpreter_refused(
        &fixture,
        &spec,
        &bin,
        &marker,
        "a relative entry naming the workspace bin",
    )?;
    fixture.close()?;
    Ok(())
}

#[test]
fn an_empty_path_entry_is_resolved_in_the_child_s_directory()
-> Result<(), Box<dyn std::error::Error>> {
    // The empty entry is the current directory, and the child's current
    // directory is the workspace: `PATH=:/usr/bin:/bin` names
    // `<workspace>/python3` and not the daemon's cwd. It is the same rule as
    // `bin:` one step shorter, and it is the entry a shell exports when someone
    // writes `PATH=:$PATH` by accident.
    let fixture = Fixture::new("path-empty-entry")?;
    let workspace = fixture.path().to_path_buf();
    let marker = fixture.join("empty-planted-ran");
    let planted = workspace.join("python3");
    std::fs::write(
        &planted,
        format!("#!/bin/sh\nprintf ran > '{}'\n", marker.display()),
    )?;
    let mut permissions = std::fs::metadata(&planted)?.permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&planted, permissions)?;
    let spec = workspace_interpreter_spec(&fixture, ":/usr/bin:/bin", "empty-entry.stderr.log");

    let store = ArtifactStore::open_in(fixture.path(), "out")?;
    let refused = Kernel::spawn(&spec, store, None, Deadline::after(TEST_TIMEOUT))
        .err()
        .ok_or("an empty PATH entry naming the workspace must be refused")?;
    assert!(
        !marker.exists(),
        "the kernel ran the workspace's python3 through the empty PATH entry: {}",
        marker.display()
    );
    assert!(
        matches!(refused, KernelError::CellWritableRuntime { .. }),
        "got {refused:?}"
    );
    let message = refused.to_string();
    assert!(
        message.contains(&workspace.to_string_lossy().to_string()),
        "the refusal must name the workspace the empty entry resolves to: {message}"
    );
    fixture.close()?;
    Ok(())
}

#[test]
fn a_program_outside_the_workspace_still_spawns() -> Result<(), Box<dyn std::error::Error>> {
    // The other direction, so the check cannot be "refuse everything": a bare
    // name resolved through the parent's PATH - the effective one when the spec
    // sets none - is outside the workspace and reaches `ready`.
    let fixture = Fixture::new("path-outside-interpreter")?;
    let mut spec = SpawnSpec::new("python3").cwd(fixture.path());
    spec.args = vec!["-P".into(), "-m".into(), "replen_runtime.stub".into()];
    spec.env_set
        .push(("PYTHONPATH".into(), python_directory().into_os_string()));
    spec.stderr_log = fixture.join("outside-interpreter.stderr.log");
    let store = ArtifactStore::open_in(fixture.path(), "out")?;
    let mut kernel = Kernel::spawn(&spec, store, None, Deadline::after(TEST_TIMEOUT))?;
    assert_eq!(kernel.ready().runtime, "0.1.0-stub");
    kernel.shutdown(Deadline::after(DEFAULT_SHUTDOWN_GRACE), &mut NoCapabilities)?;
    fixture.close()?;
    Ok(())
}

#[test]
fn a_program_no_path_entry_holds_keeps_the_spawn_error() -> Result<(), Box<dyn std::error::Error>> {
    // The check must not replace the spawn's own answer: a name the effective
    // PATH does not hold is `KernelError::Process`, whose path names the
    // program, and not a second refusal this check invented.
    let fixture = Fixture::new("path-missing-interpreter")?;
    let mut spec = SpawnSpec::new("replen-no-such-interpreter").cwd(fixture.path());
    spec.env_set.push(("PATH".into(), "/usr/bin:/bin".into()));
    spec.stderr_log = fixture.join("missing-interpreter.stderr.log");
    let store = ArtifactStore::open_in(fixture.path(), "out")?;
    let refused = Kernel::spawn(&spec, store, None, Deadline::after(TEST_TIMEOUT))
        .err()
        .ok_or("a program no PATH entry holds must not start")?;
    assert!(
        matches!(refused, KernelError::Process(_)),
        "got {refused:?}"
    );
    assert!(
        refused.to_string().contains("replen-no-such-interpreter"),
        "the spawn error must name the program: {refused}"
    );
    fixture.close()?;
    Ok(())
}

#[test]
fn a_program_that_dies_before_ready_keeps_its_stderr_tail() -> Result<(), Box<dyn std::error::Error>>
{
    // EOF before `ready` is the same death as one mid-cell, and the reason is
    // on the stderr log the spec named. The caller gets the typed exit with the
    // tail, not a bare "the stream closed": the log is removed with the fixture
    // as the error unwinds.
    let fixture = Fixture::new("before-ready")?;
    let mut spec = SpawnSpec::new("/bin/sh").cwd(fixture.path());
    spec.args = vec![
        "-c".into(),
        "printf 'H8.38: died before ready\\n' >&2; exit 1".into(),
    ];
    spec.stderr_log = fixture.join("before-ready.stderr.log");
    let store = ArtifactStore::open_in(fixture.path(), "out")?;
    let error = Kernel::spawn(&spec, store, None, Deadline::after(TEST_TIMEOUT))
        .err()
        .ok_or("a program that exits before ready must not return a kernel")?;
    match &error {
        KernelError::Exited { status, stderr } => {
            assert_eq!(*status, Some(1), "{error}");
            assert!(
                stderr.contains("H8.38: died before ready"),
                "the spawn error must carry the log's tail: {error:?}"
            );
        }
        other => return Err(format!("expected a typed exit, got {other:?}").into()),
    }
    fixture.close()?;
    Ok(())
}

#[test]
fn a_journal_inside_the_workspace_is_refused() -> Result<(), Box<dyn std::error::Error>> {
    // The journal's descriptor pins the inode and the name, not the bytes. A
    // cell that writes the file through the path the session directory gave it
    // changes what the next daemon reads, and reconciliation would act on the
    // cell's entries. The kernel therefore accepts no journal under the
    // workspace, whatever the file's identity is.
    let fixture = Fixture::new("journal-in-workspace")?;
    let path = fixture.join("kernels.journal");
    let journal = OrphanJournal::open(&path)?;
    journal.record(recorded_identity())?;
    std::fs::write(&path, FORGED)?;
    assert_eq!(
        journal.entries()?,
        vec![KernelIdentity::parse_line("999999 999999 1")?],
        "the write through the path is what the descriptor reads back"
    );

    let mut spec = SpawnSpec::new("python3").cwd(fixture.path());
    spec.args = vec!["-P".into(), "-m".into(), "replen_runtime.stub".into()];
    spec.env_set
        .push(("PYTHONPATH".into(), python_directory().into_os_string()));
    spec.stderr_log = fixture.join("journal-in-workspace.stderr.log");
    let store = ArtifactStore::open_in(fixture.path(), "out")?;
    let refused = Kernel::spawn(&spec, store, Some(&journal), Deadline::after(TEST_TIMEOUT))
        .err()
        .ok_or("a journal inside the workspace must be refused")?;
    assert!(
        matches!(refused, KernelError::JournalInWorkspace { .. }),
        "got {refused:?}"
    );
    let message = refused.to_string();
    assert!(
        message.contains("kernels.journal"),
        "the refusal must name the journal: {message}"
    );
    assert!(
        message.contains(&fixture.path().to_string_lossy().to_string()),
        "the refusal must name the workspace: {message}"
    );
    fixture.close()?;
    Ok(())
}

/// A `#!/bin/sh` script whose command name is unique to this test.
///
/// `/proc/<pid>/stat` names a process by the basename of the file it was exec'd
/// with, and the name stays in that file after the process exits, until it is
/// reaped. The script gives the test a way to ask "is the child the failed spawn
/// started still there" without a pid the spawn never returned, and without
/// mistaking another test's child for it: the name carries this process's pid.
///
/// `replen_base::replen_testkit::executable::install` writes it through a `/bin/cp` child that
/// is reaped before this returns, so this process never holds a writer on the
/// file the spawn will exec. That closes the write-then-exec window H8.14 and
/// H8.26 measured. The script lives in the fixture, outside the workspace, so
/// it is not the interpreter the kernel refuses, and its body is a shell
/// builtin, so the shell keeps the script's name as its `comm` instead of
/// exec'ing another program.
fn child_named(directory: &Path, label: &str) -> Result<PathBuf, Box<dyn std::error::Error>> {
    // `comm` is 16 bytes including the terminator, so a longer name would be
    // truncated and could not be compared with the file's own name.
    let name: String = format!("r217c{}-{label}", std::process::id())
        .chars()
        .take(15)
        .collect();
    replen_base::replen_testkit::executable::install(directory, &name, "#!/bin/sh\nread x\n")
}

#[test]
fn every_fixture_lands_under_the_testkit_root() -> Result<(), Box<dyn std::error::Error>> {
    // The witness for `REPLEN_TEST_TMPDIR`: the root is read when the fixture is
    // created, so running the suite with the variable redirected proves both
    // the directory and its child moved with it. The old hardcoded
    // `/tmp/opencode` fails this assertion under the override.
    let root = replen_base::replen_testkit::tempdir::root()?;
    let fixture = Fixture::new("testkit-root")?;
    assert!(
        fixture.path().starts_with(&root),
        "the fixture landed at {} not under {}",
        fixture.path().display(),
        root.display()
    );
    let child = child_named(fixture.path(), "root")?;
    assert!(
        child.starts_with(&root),
        "the child landed at {} not under {}",
        child.display(),
        root.display()
    );
    fixture.close()?;
    Ok(())
}

/// Every process table entry whose command name is `comm`, with its state.
///
/// A child this process has not reaped is still an entry: `R` while it runs,
/// `Z` once it exits. A child that was waited on is not an entry at all, which
/// is the difference the test asks about. The entry must also be a group leader
/// whose parent is this process, so the name cannot match by accident.
fn processes_named(comm: &str) -> Vec<(u32, char)> {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    let own = std::process::id();
    let mut found = Vec::new();
    for entry in entries.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u32>().ok())
        else {
            continue;
        };
        let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else {
            continue;
        };
        // `comm` is parenthesised and may contain spaces, so the fields after
        // it are counted from the last `)`.
        let Some(close) = stat.rfind(')') else {
            continue;
        };
        let Some((_, name)) = stat.get(..close).and_then(|head| head.split_once('(')) else {
            continue;
        };
        if name != comm {
            continue;
        }
        let mut fields = stat.get(close + 1..).unwrap_or_default().split_whitespace();
        let state = fields.next().and_then(|token| token.chars().next());
        let parent = fields.next().and_then(|token| token.parse::<u32>().ok());
        let group = fields.next().and_then(|token| token.parse::<u32>().ok());
        if parent == Some(own) && group == Some(pid) {
            found.push((pid, state.unwrap_or('?')));
        }
    }
    found
}

#[test]
fn the_journal_refusing_the_record_leaves_no_child_and_no_registry()
-> Result<(), Box<dyn std::error::Error>> {
    // `Kernel::spawn` records the kernel before it serves, so a record that
    // fails is a spawn that failed. The caller gets the journal's error and no
    // handle: the child is running and the group registry is named, and nothing
    // else in the tree will ever look for either. The teardown on that path is
    // what this test reads back, through the two things it must have removed.
    let workspace = Fixture::new("journal-record-fails")?;
    // The journal's directory is outside the workspace, because a journal inside
    // it is refused before anything is spawned.
    let elsewhere = Fixture::new("journal-record-fails-store")?;
    let path = elsewhere.join("kernels.journal");
    let journal = OrphanJournal::open(&path)?;
    let victim = elsewhere.join("victim.journal");
    std::fs::write(&victim, FORGED)?;

    let program = child_named(elsewhere.path(), "child")?;
    let command = program
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or("the child's name is not UTF-8")?
        .to_owned();
    let mut spec = SpawnSpec::new(&program).cwd(workspace.path());
    spec.stderr_log = workspace.join("refused-record.stderr.log");

    let out = ArtifactStore::open_in(workspace.path(), "out")?;
    let registry = out.root().join(GROUPS_FILE);

    // The failure needs no permission bit: the name is moved off the inode after
    // the open, so `record` reads the descriptor, finds the name gone, and
    // refuses to write. A read-only journal would make the test depend on a user
    // the filesystem can refuse, and root would not be refused at all.
    std::fs::rename(&path, elsewhere.join("moved.journal"))?;
    std::os::unix::fs::symlink(&victim, &path)?;

    let refused = Kernel::spawn(&spec, out, Some(&journal), Deadline::after(TEST_TIMEOUT))
        .err()
        .ok_or("a journal that refuses the record must fail the spawn")?;
    assert!(
        matches!(refused, KernelError::Journal(_)),
        "the journal's own error is what the caller gets: {refused:?}"
    );

    let left = processes_named(&command);
    for (pid, _) in &left {
        // The defect under test is what left it: a red run must not leak a
        // process group into every later test in this file.
        let _ = process::kill_group(*pid);
    }
    assert!(
        left.is_empty(),
        "the failed spawn left the child behind (pid, state): {left:?}"
    );
    assert!(
        !registry.exists(),
        "the failed spawn left the group registry at {}",
        registry.display()
    );
    workspace.close()?;
    elsewhere.close()?;
    Ok(())
}

/// Records the groups it was asked to signal.
#[derive(Default)]
struct Recorder {
    calls: std::sync::Mutex<Vec<u32>>,
}

impl Recorder {
    fn calls(&self) -> Vec<u32> {
        self.calls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

impl Signal for Recorder {
    fn kill_group(&self, pgid: u32) -> Result<(), SignalError> {
        self.calls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(pgid);
        Ok(())
    }
}

/// Refuses every signal, as a process the host may not kill would.
struct Refusing;

impl Signal for Refusing {
    fn kill_group(&self, pgid: u32) -> Result<(), SignalError> {
        Err(SignalError {
            pgid,
            detail: "operation not permitted".to_owned(),
        })
    }
}

/// A kernel started from the stub runtime, for the drain test.
fn stub_kernel(fixture: &Fixture) -> Result<Kernel, Box<dyn std::error::Error>> {
    let python = python_directory();
    let mut spec = SpawnSpec::new("python3").cwd(fixture.path());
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

/// The checkout's `python/` directory, where the stub package lives.
fn python_directory() -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-kernel"))
        .parent()
        .and_then(std::path::Path::parent)
        .map_or_else(|| PathBuf::from("python"), |root| root.join("python"))
}

#[test]
fn a_kernel_drains_a_real_runtime_and_reports_the_exit() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("drain-real")?;
    let mut kernel = stub_kernel(&fixture)?;
    assert_eq!(kernel.ready().runtime, "0.1.0-stub");
    let shutdown = kernel.shutdown(Deadline::after(DEFAULT_SHUTDOWN_GRACE), &mut NoCapabilities)?;
    assert_eq!(shutdown.how, replen_base::replen_kernel::DrainHow::Drained);
    assert_eq!(shutdown.exit_code, Some(0));
    assert!(kernel.is_closed());
    // A closed kernel refuses a cell rather than writing into a dead pipe.
    let error = kernel
        .execute("ok", Deadline::after(TEST_TIMEOUT))
        .err()
        .ok_or("a closed kernel refuses a cell")?;
    assert!(matches!(error, KernelError::Closed), "got {error:?}");
    fixture.close()?;
    Ok(())
}
