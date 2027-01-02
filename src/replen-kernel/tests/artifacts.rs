//! The artifact tree, `out(n)`, background commands and the digest.
//!
//! `real_runtime.rs` proves a cell runs and its namespace survives. This file
//! proves the other half of the same item: that a cell's bytes and a background
//! command's bytes land in files, that the reply carries a bounded digest of
//! them rather than the bytes, that the bytes are reachable by name, and that a
//! process the cell started is reachable and killable as a group.
//!
//! The named test is [`two_hundred_kib`], because the item's evidence command is
//! `cargo test -- two_hundred_kib` and a name filter that matches nothing exits
//! 0. It drives every case in this file.
//!
//! Two properties are asserted the way the item asks for them, and neither uses a
//! sleep:
//!
//! - **A large result is an artifact, not context.** A cell that prints forty
//!   megabytes yields a [`TAIL_CAP_BYTES`]-byte tail and a byte count, and the
//!   same holds for a command it shells out to.
//! - **A background process is a group.** A background bash forks a child, the
//!   child announces its pid on a fifo and then holds the write end of another
//!   one; killing the group closes that write end, and the test's read returns
//!   end-of-stream exactly when the process is gone. The condition *is* the
//!   death, so there is nothing to wait for and nothing to poll.

#[path = "support/artifacts.rs"]
mod support;

use std::io::{Read, Write};
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::{Path, PathBuf};

use replen_base::replen_kernel::artifact::{
    ArtifactError, ArtifactStore, TAIL_CAP_BYTES, read_tail,
};
use replen_base::replen_kernel::deadline::Deadline;
use replen_base::replen_kernel::protocol::{CellErrorKind, CellStatus};
use replen_base::replen_kernel::{CellResult, Kernel, KernelError, SpawnSpec};

use support::{
    Fixture, TEST_TIMEOUT, mkfifo, open_fifo_for_read, open_fifo_for_write, process_group_of,
};

/// The checkout's `python/` directory, where the runtime package lives.
fn python_directory() -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-kernel"))
        .parent()
        .and_then(std::path::Path::parent)
        .map_or_else(|| PathBuf::from("python"), |root| root.join("python"))
}

/// A kernel started from `python3 -m replen_runtime`, writing into `out`.
fn runtime_kernel(fixture: &Fixture, out: &str) -> Result<Kernel, Box<dyn std::error::Error>> {
    let mut spec = SpawnSpec::new("python3").cwd(fixture.path());
    spec.args = vec!["-m".into(), "replen_runtime".into()];
    spec.env_set
        .push(("REPLEN_KERNEL_TEST_BASH".into(), "1".into()));
    spec.env_set
        .push(("PYTHONPATH".into(), python_directory().into_os_string()));
    spec.env_set
        .push(("PYTHONDONTWRITEBYTECODE".into(), "1".into()));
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

/// The value of a cell whose result was a string, without the repr's quotes.
fn string_of(
    outcome: &replen_base::replen_kernel::CellOutcome,
) -> Result<String, Box<dyn std::error::Error>> {
    Ok(result_of(outcome)?.trim_matches('\'').to_owned())
}

#[test]
fn two_hundred_kib() -> Result<(), Box<dyn std::error::Error>> {
    a_cell_that_writes_two_hundred_kib_to_stderr_keeps_the_file_and_a_bounded_notice()?;
    a_forty_megabyte_cell_costs_a_bounded_digest_too()?;
    a_background_command_that_prints_two_hundred_kib_keeps_its_bytes()?;
    out_n_reaches_the_bytes_by_name()?;
    the_python_tail_cap_and_groups_file_match_the_rust_ones()?;
    interrupt_returns_a_typed_result_and_keeps_the_artifact()?;
    a_background_process_is_killable_as_a_group()?;
    a_kernel_teardown_reaches_a_background_command_s_group()?;
    a_handle_bound_before_an_interrupt_is_still_usable_after_it()?;
    a_root_symlink_is_refused_before_it_can_be_adopted()?;
    a_symlinked_session_ancestor_is_refused_before_it_can_be_adopted()?;
    the_artifact_tree_is_collected_by_policy()?;
    Ok(())
}

// ------------------------------------------------------------- the artifacts

#[test]
fn a_cell_that_writes_two_hundred_kib_to_stderr_keeps_the_file_and_a_bounded_notice()
-> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("artifacts-stderr")?;
    let mut kernel = runtime_kernel(&fixture, "out")?;
    let outcome = kernel.execute(
        "stderr.write('x' * 204800 + chr(10)); stderr.flush()",
        Deadline::after(TEST_TIMEOUT),
    )?;
    assert_eq!(outcome.status, CellStatus::Ok);
    // The file holds every byte the cell wrote, and it is the file the reply
    // named: the bytes never travelled inside a frame.
    assert_eq!(outcome.stderr.bytes, 204_801);
    assert_eq!(
        std::fs::metadata(&outcome.stderr.path)?.len(),
        outcome.stderr.bytes
    );
    // stdout is empty: a cell has no print channel.
    assert_eq!(outcome.stdout.bytes, 0);
    // The inline notice carries the text, under the protocol's text cap.
    let notice = outcome
        .stderr_notices
        .first()
        .ok_or("stderr produced no notice")?;
    assert!(!notice.truncated, "204 KiB is under the notice cap");
    assert_eq!(notice.text.chars().count(), 204_801);
    drop(kernel);
    fixture.close()?;
    Ok(())
}

#[test]
fn a_forty_megabyte_cell_costs_a_bounded_digest_too() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("artifacts-forty")?;
    let mut kernel = runtime_kernel(&fixture, "out")?;
    let outcome = kernel.execute(
        "stderr.write('y' * (40 * 1024 * 1024) + chr(10)); stderr.flush()",
        Deadline::after(TEST_TIMEOUT),
    )?;
    assert_eq!(outcome.stderr.bytes, 41_943_041);
    // The threshold is a constant, not a fraction of the output: forty megabytes
    // and two hundred kilobytes both cost one bounded notice.
    let notice = outcome
        .stderr_notices
        .first()
        .ok_or("stderr produced no notice")?;
    assert!(notice.truncated);
    assert_eq!(
        notice.text.chars().count(),
        replen_base::replen_kernel::protocol::TEXT_CAP_CHARS
    );
    // And the bytes are still there, for a caller that asks by name.
    let out = kernel.out(1)?;
    assert_eq!(out.stderr.bytes, 41_943_041);
    drop(kernel);
    fixture.close()?;
    Ok(())
}

#[test]
fn a_background_command_that_prints_two_hundred_kib_keeps_its_bytes()
-> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("artifacts-subprocess")?;
    let mut kernel = runtime_kernel(&fixture, "out")?;
    // The cell starts a command and waits for it. Its output is a file beside the
    // cell's own, so nothing about it reaches the wire: the cell's own stdout is
    // still empty.
    let outcome = kernel.execute(
        "h = bash(\"yes y | head -c 204800\")\nh.wait()\nh.stdout_path",
        Deadline::after(TEST_TIMEOUT),
    )?;
    assert_eq!(outcome.status, CellStatus::Ok, "{outcome:?}");
    assert_eq!(
        outcome.stdout.bytes, 0,
        "the command's bytes are not the cell's"
    );
    let path = PathBuf::from(string_of(&outcome)?);
    assert!(
        path.starts_with(kernel.artifacts().root()),
        "the command writes under the artifact tree: {}",
        path.display()
    );
    assert_eq!(std::fs::metadata(&path)?.len(), 204_800);
    // The digest of a command's output is bounded the same way a cell's is.
    let tail = read_tail(&path, TAIL_CAP_BYTES)?;
    assert!(tail.truncated);
    assert!(tail.text.chars().count() <= TAIL_CAP_BYTES);
    // And it is inside the cell, so `out(n)` reaches it in bounded slices.
    let head = kernel.read_out(1, &path, 0, 8)?;
    assert_eq!(&head, b"y\ny\ny\ny\n");
    drop(kernel);
    fixture.close()?;
    Ok(())
}

#[test]
fn out_n_reaches_the_bytes_by_name() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("artifacts-out-n")?;
    let mut kernel = runtime_kernel(&fixture, "out")?;
    let outcome = kernel.execute(
        "text = 'a' * 4096 + 'END'\nstderr.write(text + chr(10)); stderr.write('to stderr' + chr(10)); stderr.flush()",
        Deadline::after(TEST_TIMEOUT),
    )?;
    assert_eq!(outcome.status, CellStatus::Ok);
    let out = kernel.out(1)?;
    assert_eq!(out.n, 1);
    assert_eq!(out.stdout.bytes, 0);
    assert_eq!(out.stderr.bytes, outcome.stderr.bytes);
    assert!(out.result.is_none(), "the cell returned no value");
    let digest = out.digest()?;
    assert!(digest.stderr.truncated, "the stderr is past the notice cap");
    assert!(digest.stderr.text.ends_with("to stderr\n"));
    assert_eq!(digest.stderr.bytes, 4110);
    // A slice at an offset is how a caller reads past the digest, and it is
    // bounded before it is read.
    let start = out.stderr.bytes - 10;
    assert_eq!(
        kernel.read_out(1, &out.stderr.path, start, 10)?,
        b"to stderr\n"
    );
    assert_eq!(&kernel.read_out(1, &out.stderr.path, 0, 4)?, b"aaaa");
    let refused = kernel
        .read_out(1, &out.stderr.path, 0, TAIL_CAP_BYTES + 1)
        .err()
        .ok_or("a slice past the cap must be refused")?;
    assert!(
        matches!(
            refused,
            KernelError::Artifact(ArtifactError::SliceTooLarge { .. })
        ),
        "got {refused:?}"
    );
    // A cell that never ran, or whose directory was collected, is a typed
    // refusal rather than an empty answer.
    let missing = kernel.out(9).err().ok_or("out(9) has no artifacts")?;
    assert!(
        matches!(
            missing,
            KernelError::Artifact(ArtifactError::NoSuchCell { n: 9, .. })
        ),
        "got {missing:?}"
    );
    drop(kernel);
    fixture.close()?;
    Ok(())
}

#[test]
fn the_python_tail_cap_and_groups_file_match_the_rust_ones()
-> Result<(), Box<dyn std::error::Error>> {
    // Two copies of one number are a defect waiting for a second editor, so the
    // mirror in `python/replen_runtime/bash.py` is checked rather than trusted. The
    // groups file matters for the same reason: the runtime writes it and this
    // crate reads it, and a typo in one of them is a teardown that silently
    // misses every background command.
    let mut spec = SpawnSpec::new("python3");
    spec.args = vec![
        "-c".into(),
        "import replen_runtime.bash as b; print(b.TAIL_CAP_BYTES, b.GROUPS_FILE)".into(),
    ];
    spec.env_set
        .push(("PYTHONPATH".into(), python_directory().into_os_string()));
    let fixture = Fixture::new("artifacts-caps")?;
    spec.cwd = fixture.path().to_path_buf();
    spec.stderr_log = fixture.join("caps.stderr.log");
    let mut spawned = replen_base::replen_kernel::process::spawn(&spec)?;
    let mut text = String::new();
    spawned.stdout.read_to_string(&mut text)?;
    let status = spawned.child.wait()?;
    assert!(status.success(), "the bash module did not import");
    let parts: Vec<&str> = text.split_whitespace().collect();
    assert_eq!(parts.len(), 2, "expected two values, got {text:?}");
    assert_eq!(parts[0].parse::<usize>()?, TAIL_CAP_BYTES);
    assert_eq!(parts[1], replen_base::replen_kernel::artifact::GROUPS_FILE);
    fixture.close()?;
    Ok(())
}

#[test]
fn a_planted_output_name_is_not_a_target() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("artifacts-planted-output")?;
    let secret = fixture.join("outside-secret.txt");
    let content = b"the outside secret\n";
    std::fs::write(&secret, content)?;
    let mut kernel = runtime_kernel(&fixture, "out")?;
    let root = kernel.artifacts().root().to_path_buf();

    // `out/` is inside the workspace the cell can write, so the cell that runs
    // before this one can leave anything at the next cell's output name. Each
    // iteration plants one kind of entry and then runs the cell that would have
    // created the file with `fs::write`, which followed a symlink and truncated
    // its target. The entry is now removed (the name, never the target) and the
    // file is created with `O_EXCL | O_NOFOLLOW`; the victim must hold its bytes
    // exactly. The ordinal is the one `prepare_cell` takes next: the first cell
    // is 1, and an execute refused in `prepare_cell` still consumes its number.
    // `prepare_cell` takes the next ordinal every time, and an execute refused
    // in `prepare_cell` still consumes its number, so the counter travels with
    // the plant.
    for (n, kind) in (1u64..).zip(["symlink", "hardlink", "fifo", "file", "directory"]) {
        let dir = root.join(n.to_string());
        std::fs::create_dir_all(&dir)?;
        let planted = dir.join("stdout.txt");
        match kind {
            "symlink" => std::os::unix::fs::symlink(&secret, &planted)?,
            "hardlink" => {
                std::fs::hard_link(&secret, &planted)?;
            }
            "fifo" => mkfifo(&planted)?,
            "file" => std::fs::write(&planted, b"forged")?,
            "directory" => std::fs::create_dir(&planted)?,
            other => return Err(format!("unknown plant {other}").into()),
        }
        let ran = kernel.execute("1 + 1", Deadline::after(TEST_TIMEOUT));
        assert_eq!(
            std::fs::read(&secret)?,
            content,
            "a {kind} at out/{n}/stdout.txt reached the secret"
        );
        if kind == "directory" {
            // A directory is the one entry `unlink` cannot remove, so the cell
            // does not run: the refusal is typed and names the file whose name
            // is occupied, rather than wrapping `EISDIR` in `Io`.
            let refused = ran
                .err()
                .ok_or("a directory at the output name must be refused")?;
            assert!(
                matches!(
                    refused,
                    KernelError::Artifact(ArtifactError::CellFileOccupied { .. })
                ),
                "got {refused:?}"
            );
        } else {
            let outcome = ran?;
            assert_eq!(outcome.status, CellStatus::Ok, "{kind}: {outcome:?}");
            assert_eq!(outcome.tail.text, "", "{kind}: the cell wrote no stdout");
            assert_eq!(kernel.out(n)?.stdout.bytes, 0, "{kind}");
        }
    }

    // The cell's own directory is a name the store must not remove either: a
    // symlink there is refused, so the target is never the directory the next
    // create lands in. Five plants above consumed cells 1 to 5.
    let occupied = root.join("6");
    std::os::unix::fs::symlink(&secret, &occupied)?;
    let refused = kernel
        .execute("1 + 1", Deadline::after(TEST_TIMEOUT))
        .err()
        .ok_or("a symlink at the cell directory must be refused")?;
    assert!(
        matches!(
            refused,
            KernelError::Artifact(ArtifactError::CellPathOccupied { .. })
        ),
        "got {refused:?}"
    );
    assert_eq!(
        std::fs::read(&secret)?,
        content,
        "the cell-directory symlink reached the secret"
    );

    // The root name is pinned too: `collect` runs at the start of every cell,
    // and a renamed root with a symlink in its place would aim the walk and the
    // removals at somebody else's tree.
    let moved = root.with_file_name("out-moved");
    std::fs::rename(&root, &moved)?;
    let secret_dir = secret.parent().ok_or("the secret has no parent")?;
    std::os::unix::fs::symlink(secret_dir, &root)?;
    let refused = kernel
        .execute("1 + 1", Deadline::after(TEST_TIMEOUT))
        .err()
        .ok_or("a swapped artifact root must be refused")?;
    assert!(
        matches!(
            refused,
            KernelError::Artifact(ArtifactError::RootMoved { .. })
        ),
        "got {refused:?}"
    );
    assert_eq!(
        std::fs::read(&secret)?,
        content,
        "the swapped root reached the secret"
    );
    drop(kernel);
    fixture.close()?;
    Ok(())
}

#[test]
fn a_root_symlink_is_refused_before_it_can_be_adopted() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("artifacts-root-adoption")?;
    // The session's `out/` is never removed between runs, so a symlink one run
    // plants at its name is the next run's tree if the name is followed: the
    // decoy gets the cell directories, `collect` removes a victim inside it,
    // and a live cell writes through it. The name is opened with
    // `O_DIRECTORY | O_NOFOLLOW` and pinned before it is resolved, so the link
    // is refused rather than adopted.
    let decoy = fixture.join("decoy");
    std::fs::create_dir(&decoy)?;
    let victim = decoy.join("victim.txt");
    std::fs::write(&victim, b"a cell's victim\n")?;
    let root = fixture.join("out");
    std::os::unix::fs::symlink(&decoy, &root)?;

    let refused = ArtifactStore::open_in(fixture.path(), "out")
        .err()
        .ok_or("a symlink at the artifact root was adopted")?;
    assert!(
        matches!(refused, ArtifactError::RootMoved { ref path } if path == &root),
        "got {refused:?}"
    );
    // Nothing was created through the link: the decoy still holds exactly the
    // file it held before the open.
    assert_eq!(
        std::fs::read_dir(&decoy)?.count(),
        1,
        "the open created through the link"
    );

    // The same tree, with a real directory at the name, is adopted normally:
    // the root is created, pinned, and resolvable, and a cell prepared under it
    // reads its own bytes.
    std::fs::remove_file(&root)?;
    let store = ArtifactStore::open_in(fixture.path(), "out")?;
    assert_eq!(store.root(), std::fs::canonicalize(&root)?);
    let paths = store.prepare_cell(1)?;
    assert!(paths.stdout.starts_with(store.root()));
    std::fs::write(&paths.stdout, b"mine\n")?;
    assert_eq!(store.out(1)?.digest()?.stdout.text, "mine\n");
    assert_eq!(std::fs::read(&victim)?, b"a cell's victim\n");
    drop(store);
    fixture.close()?;
    Ok(())
}

#[test]
fn a_symlinked_session_ancestor_is_refused_before_it_can_be_adopted()
-> Result<(), Box<dyn std::error::Error>> {
    // The artifact root is not the only name a run leaves behind: the tree is
    // `<workspace>/<marker>/sessions/<id>/out`, and every directory on that path is
    // inside the workspace a cell's `bash()` can write. A cell that replaces the
    // session directory with a symlink therefore aims the *next* run's open at
    // a tree outside the workspace: `create_dir_all` and a plain open followed
    // the link, created `out/1/stdout.txt` in the decoy, wrote to it and
    // collected it. `open_in` walks each component from the workspace
    // descriptor with `O_NOFOLLOW`, so each of the three names is a typed
    // refusal rather than an adoption.
    let fixture = Fixture::new("artifacts-session-adoption")?;
    let decoy = fixture.join("decoy");
    std::fs::create_dir(&decoy)?;
    let victim = decoy.join("victim.txt");
    std::fs::write(&victim, b"a cell's victim\n")?;
    let relative: PathBuf = [
        replen_base::replen_core::WORKSPACE_MARKER,
        "sessions",
        "headless",
        "out",
    ]
    .iter()
    .collect();

    let planted: [(&str, PathBuf); 3] = [
        (
            "dot-ai",
            PathBuf::from(replen_base::replen_core::WORKSPACE_MARKER),
        ),
        (
            "sessions",
            Path::new(replen_base::replen_core::WORKSPACE_MARKER).join("sessions"),
        ),
        (
            "session",
            Path::new(replen_base::replen_core::WORKSPACE_MARKER)
                .join("sessions")
                .join("headless"),
        ),
    ];
    for (label, at) in planted {
        let workspace = fixture.join(label);
        std::fs::create_dir(&workspace)?;
        let link = workspace.join(&at);
        if let Some(parent) = link.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::os::unix::fs::symlink(&decoy, &link)?;
        let refused = ArtifactStore::open_in(&workspace, &relative)
            .err()
            .ok_or("a symlinked session ancestor was adopted")?;
        assert!(
            matches!(
                refused,
                ArtifactError::AncestorSymlink { ref path } if path == &link
            ),
            "a link at {} must be refused, got {refused:?}",
            link.display()
        );
        // Nothing was created through the link: the decoy still holds exactly
        // the file it held before the open.
        assert_eq!(
            std::fs::read_dir(&decoy)?.count(),
            1,
            "the open created through the link at {}",
            link.display()
        );
    }

    // The same call, with real directories, is adopted and read: the walk
    // creates `sessions/headless/out` under the marker from the workspace descriptor, pins
    // the last one, and the bytes a cell writes come back through it.
    let workspace = fixture.join("real");
    std::fs::create_dir(&workspace)?;
    let store = ArtifactStore::open_in(&workspace, &relative)?;
    let out: PathBuf = workspace.join(&relative);
    assert_eq!(store.root(), std::fs::canonicalize(&out)?);
    let paths = store.prepare_cell(1)?;
    std::fs::write(&paths.stdout, b"parent-write\n")?;
    assert_eq!(store.out(1)?.digest()?.stdout.text, "parent-write\n");
    assert_eq!(std::fs::read(&victim)?, b"a cell's victim\n");
    drop(store);
    fixture.close()?;
    Ok(())
}

#[test]
fn a_session_file_link_is_not_a_target() -> Result<(), Box<dyn std::error::Error>> {
    // `out/` is not the only name a run writes in the session directory: the
    // kernel's stderr log and the event log sit beside it, in the same
    // directory the cell's `bash()` can write. A previous run can therefore
    // leave any of the entry kinds below at either name, and the create must
    // drop the entry, never its target. The plants are made through the path,
    // which is what a cell has; the creates go through the descriptor.
    let fixture = Fixture::new("artifacts-session-files")?;
    let decoy = fixture.join("decoy");
    std::fs::create_dir(&decoy)?;
    let victim = decoy.join("victim.txt");
    let content = b"a cell's victim\n";
    std::fs::write(&victim, content)?;
    let relative: PathBuf = [
        replen_base::replen_core::WORKSPACE_MARKER,
        "sessions",
        "headless",
        "out",
    ]
    .iter()
    .collect();
    let store = ArtifactStore::open_in(fixture.path(), &relative)?;
    let session = store.session();
    let directory = session.path().to_path_buf();

    // The stderr log is replaced every run. Each plant is one entry kind and
    // its own name, so one case cannot mask the next.
    session_file_plants(&session, &directory, &victim, content)?;

    // The event log is appended to by every run, so a regular file with one
    // name is kept rather than replaced: seven facts from a previous run must
    // not disappear when the next one opens the log.
    an_event_log_is_kept_and_links_are_dropped(&session, &directory, &victim, content)?;

    // The response-body directory the run creates beside them follows the same
    // rule for a directory: a link at the name is refused, not adopted.
    let http = directory.join("http");
    std::os::unix::fs::symlink(&decoy, &http)?;
    let refused = session
        .create_dir("http")
        .err()
        .ok_or("a symlink at the body directory was adopted")?;
    assert!(
        matches!(refused, ArtifactError::AncestorSymlink { ref path } if path == &http),
        "got {refused:?}"
    );
    assert_eq!(std::fs::read_dir(&decoy)?.count(), 1);
    std::fs::remove_file(&http)?;
    let created = session.create_dir("http")?;
    assert!(created.path().is_dir());
    assert!(
        created.anchored_path().is_dir(),
        "the descriptor path does not name a directory"
    );
    drop(created);

    // The name is not the directory. A cell can rename the session directory
    // during its run and leave a link at the old name; the descriptor still
    // aims the next create at the directory that was opened, and `check` is
    // what refuses to report the stale name.
    let moved = directory.with_file_name("headless-moved");
    std::fs::rename(&directory, &moved)?;
    std::os::unix::fs::symlink(&decoy, &directory)?;
    let file = session.create_file("after-rename.log")?;
    assert_eq!(std::fs::read(&victim)?, content);
    assert!(file.anchored().is_file(), "the create has no anchored file");
    assert!(
        moved.join("after-rename.log").is_file(),
        "the create did not land in the pinned directory"
    );
    assert!(
        matches!(session.check(), Err(ArtifactError::SessionMoved { .. })),
        "a swapped session name must be reported"
    );
    std::fs::remove_file(&directory)?;

    drop(session);
    drop(store);
    fixture.close()?;
    Ok(())
}

/// Plant each entry kind at the stderr log's name: the create must drop the
/// entry, never reach its target, and refuse a directory.
fn session_file_plants(
    session: &replen_base::replen_kernel::SessionDir,
    directory: &Path,
    victim: &Path,
    content: &[u8],
) -> Result<(), Box<dyn std::error::Error>> {
    for (index, kind) in ["symlink", "hardlink", "fifo", "file", "directory"]
        .into_iter()
        .enumerate()
    {
        let name = format!("kernel.stderr.log.{index}");
        let planted = directory.join(&name);
        match kind {
            "symlink" => std::os::unix::fs::symlink(victim, &planted)?,
            "hardlink" => {
                std::fs::hard_link(victim, &planted)?;
            }
            "fifo" => mkfifo(&planted)?,
            "file" => std::fs::write(&planted, b"forged\n")?,
            "directory" => std::fs::create_dir(&planted)?,
            other => return Err(format!("unknown plant {other}").into()),
        }
        let created = session.create_file(&name);
        assert_eq!(
            std::fs::read(victim)?,
            content,
            "a {kind} at {name} reached the victim"
        );
        if kind == "directory" {
            // A directory cannot be unlinked, so it is the one plant that is a
            // refusal rather than a replacement.
            let refused = created
                .err()
                .ok_or("a directory at a session file name must be refused")?;
            assert!(
                matches!(refused, ArtifactError::SessionFileOccupied { .. }),
                "got {refused:?}"
            );
            continue;
        }
        let file = created?;
        assert!(
            std::fs::symlink_metadata(file.path())?
                .file_type()
                .is_file(),
            "{kind}: the create did not leave a regular file"
        );
        let fresh = format!("fresh-{kind}\n");
        std::fs::write(file.path(), &fresh)?;
        assert_eq!(std::fs::read(file.path())?, fresh.as_bytes(), "{kind}");
        assert_eq!(
            std::fs::read(victim)?,
            content,
            "a write through the fresh {kind} reached the victim"
        );
    }
    Ok(())
}

/// The event log is kept when it is a regular file with one name; a link at its
/// name, and a file with a second name, are dropped rather than opened.
fn an_event_log_is_kept_and_links_are_dropped(
    session: &replen_base::replen_kernel::SessionDir,
    directory: &Path,
    victim: &Path,
    content: &[u8],
) -> Result<(), Box<dyn std::error::Error>> {
    let log = "events.sqlite";
    let opened = session.open_file(log)?;
    {
        let mut handle = opened.file();
        handle.write_all(b"a previous run's facts\n")?;
    }
    drop(opened);
    let opened = session.open_file(log)?;
    assert_eq!(
        std::fs::read(opened.path())?,
        b"a previous run's facts\n",
        "a second open replaced the log"
    );
    drop(opened);

    // A link at the log's name is dropped: the create's rule applies to the
    // open path too, because a link is not a log this run wrote.
    std::fs::remove_file(directory.join(log))?;
    std::os::unix::fs::symlink(victim, directory.join(log))?;
    let opened = session.open_file(log)?;
    assert_eq!(std::fs::read(victim)?, content);
    assert_eq!(std::fs::read(opened.path())?, b"");
    drop(opened);

    // A regular file with a second name is somebody else's inode, so it is
    // replaced rather than opened: this is the hardlink residual stated as a
    // rule rather than guessed at.
    std::fs::remove_file(directory.join(log))?;
    std::fs::hard_link(victim, directory.join(log))?;
    let opened = session.open_file(log)?;
    assert_eq!(std::fs::read(victim)?, content);
    assert_eq!(std::fs::read(opened.path())?, b"");
    assert_eq!(
        std::fs::metadata(opened.path())?.nlink(),
        1,
        "the fresh log still has a second name"
    );
    drop(opened);
    Ok(())
}

#[test]
fn a_swapped_output_file_returns_nothing_of_its_target() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("artifacts-swapped-output")?;
    let secret = fixture.join("outside-secret.txt");
    // A target of a DIFFERENT length from the cell's own bytes. The old target
    // was `TOPS\n`, the same five bytes as `mine\n`, so a `check_report` that
    // regressed to statting the name would have accepted it and the test would
    // have passed for the wrong reason. With a longer target that regression is
    // a length mismatch the test cannot miss.
    let target = b"a target the cell never wrote, and longer than mine\n";
    std::fs::write(&secret, target)?;
    let mut kernel = runtime_kernel(&fixture, "out")?;
    let root = kernel.artifacts().root().to_path_buf();
    let mine = "mine\n";

    // Both halves of the cell's output, and both kinds of link: a tail or a
    // digest that read the name would answer the target's bytes. The ordinal is
    // the store's own counter, so each execution gets the next one.
    let mut n = 0u64;
    for (file, write) in [
        ("stdout.txt", "1 + 1"),
        (
            "stderr.txt",
            "stderr.write('mine' + chr(10)); stderr.flush()",
        ),
    ] {
        for link in ["symlink", "hardlink"] {
            n += 1;
            let path = root.join(n.to_string()).join(file);
            let swap = if link == "symlink" {
                format!(
                    "rm -f {path} && ln -s {secret} {path}",
                    path = path.display(),
                    secret = secret.display()
                )
            } else {
                format!(
                    "rm -f {path} && ln {secret} {path}",
                    path = path.display(),
                    secret = secret.display()
                )
            };
            let code = format!("{write}\nbash({swap:?}).wait()");
            let outcome = kernel.execute(&code, Deadline::after(TEST_TIMEOUT))?;
            assert_eq!(outcome.status, CellStatus::Ok, "{file}/{link}: {outcome:?}");
            let digest = kernel.out(n)?.digest()?;
            if file == "stdout.txt" {
                assert_eq!(outcome.tail.text, "", "{link}: the tail");
                assert_eq!(outcome.tail.bytes, 0, "{link}");
                assert_eq!(digest.stdout.text, "", "{link}: the digest");
                assert_eq!(digest.stdout.bytes, 0, "{link}");
            } else {
                assert_eq!(outcome.stdout.bytes, 0, "{link}: stderr is not stdout");
                assert_eq!(outcome.stderr.bytes, mine.len() as u64, "{link}");
                assert_eq!(digest.stderr.text, mine, "{link}: the digest");
                assert_eq!(digest.stderr.bytes, mine.len() as u64, "{link}");
            }
            assert!(
                !digest.stdout.text.contains("a target")
                    && !digest.stderr.text.contains("a target"),
                "{file}/{link}: the target's bytes came back"
            );
            assert_eq!(
                std::fs::read(&secret)?,
                target,
                "{file}/{link}: the read half wrote or truncated the target"
            );
        }
    }
    drop(kernel);
    fixture.close()?;
    Ok(())
}

// -------------------------------------------------------------- the interrupt

#[test]
fn interrupt_returns_a_typed_result_and_keeps_the_artifact()
-> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("artifacts-interrupt")?;
    let mut kernel = runtime_kernel(&fixture, "out")?;
    // The cell prints, then blocks reading a fifo. The test opens the other end,
    // which returns exactly when the cell has reached that line, so the interrupt
    // below is provably sent to a cell that is in flight.
    let fifo = fixture.join("rendezvous");
    mkfifo(&fifo)?;
    let cancel = kernel.cancel_handle();
    let deadline = Deadline::after(TEST_TIMEOUT);
    // The blocking read is a `bash()` command, because `R2.9` took `open` out of
    // the cell language: a cell that may not open a file blocks in the one
    // surface it still has for asking a process a question.
    let code = format!(
        "stderr.write('before the stop' + chr(10)); stderr.flush()\n\
         reader = bash('cat {:?}')\n\
         reader.wait()\n\
         stderr.write('after the stop' + chr(10)); stderr.flush()",
        fifo.to_string_lossy()
    );
    let handle = std::thread::spawn(move || {
        let outcome = kernel.execute(&code, deadline);
        (outcome, kernel)
    });
    let writer = open_fifo_for_write(&fifo)?;
    cancel.cancel(None)?;
    let (outcome, mut kernel) = handle
        .join()
        .map_err(|_| "the execute thread panicked".to_string())?;
    drop(writer);
    let outcome = outcome?;
    // The cancellation is a typed fact: a status and a kind that agree.
    assert_eq!(outcome.status, CellStatus::Interrupted, "{outcome:?}");
    let error = outcome.error.ok_or("an interrupt carries an error")?;
    assert_eq!(error.kind, CellErrorKind::Interrupted);
    // The artifact is readable, and it holds what the cell wrote before it
    // stopped - not the statement after the interrupt.
    let text = std::fs::read_to_string(&outcome.stderr.path)?;
    assert!(text.contains("before the stop"), "{text:?}");
    assert!(!text.contains("after the stop"), "{text:?}");
    assert_eq!(outcome.tail.bytes, outcome.stdout.bytes);
    // Interruption is not teardown: the next cell runs in the same interpreter.
    assert!(!kernel.is_closed());
    assert_eq!(
        result_of(&kernel.execute("1 + 1", Deadline::after(TEST_TIMEOUT))?)?,
        "2"
    );
    // And the interrupted cell's artifacts are still reachable by name.
    assert_eq!(kernel.out(1)?.stdout.bytes, outcome.stdout.bytes);
    drop(kernel);
    fixture.close()?;
    Ok(())
}

// ---------------------------------------------------------- the process group

/// The child of a background command: say it is alive, announce its pid, hold one
/// descriptor, then block on another.
///
/// Nothing here sleeps. `echo` blocks in `open` until the test reads, `exec 3>`
/// blocks until the test opens its end, and `cat` blocks in `open` on a fifo
/// nobody writes. The held descriptor is what tells the test, exactly, that the
/// process died: the read returns end-of-stream when the last writer is gone.
const GRANDCHILD: &str = "\
#!/bin/sh
# $1 the fifo to announce this pid on; $2 the fifo held open; $3 the fifo to block on.
echo alive
echo $$ > \"$1\"
exec 3> \"$2\"
cat \"$3\"
";

/// The three fifos one grandchild rendezvouses on, and the script it runs.
struct Fifos {
    script: PathBuf,
    announce: PathBuf,
    held: PathBuf,
    blocked: PathBuf,
}

impl Fifos {
    /// Write the script and create the fifos.
    fn new(fixture: &Fixture) -> Result<Self, Box<dyn std::error::Error>> {
        let fifos = Self {
            script: fixture.join("grandchild.sh"),
            announce: fixture.join("announce"),
            held: fixture.join("held"),
            blocked: fixture.join("blocked"),
        };
        std::fs::write(&fifos.script, GRANDCHILD)?;
        for fifo in [&fifos.announce, &fifos.held, &fifos.blocked] {
            mkfifo(fifo)?;
        }
        Ok(fifos)
    }

    /// The shell command that forks the grandchild.
    ///
    /// `&` is what makes this a fork rather than bash exec'ing the command in
    /// place, so the script runs as a grandchild of the runtime; `wait` keeps bash
    /// itself alive as the group leader.
    fn command(&self) -> String {
        format!(
            "sh {script} {announce} {held} {blocked} & wait",
            script = self.script.display(),
            announce = self.announce.display(),
            held = self.held.display(),
            blocked = self.blocked.display(),
        )
    }

    /// The grandchild's pid, once it has announced itself.
    ///
    /// The announcement is a blocking read on a fifo: it returns when the
    /// grandchild has written its pid, not after a pause.
    fn grandchild(&self) -> Result<u32, Box<dyn std::error::Error>> {
        let announced = read_fifo(&self.announce)?;
        Ok(String::from_utf8_lossy(&announced).trim().parse()?)
    }

    /// The read end of the fifo the grandchild holds.
    ///
    /// Opening it returns when the grandchild has reached its `exec 3>`, so the
    /// process is provably at its hold point; end-of-stream on it afterwards is
    /// the grandchild's death.
    fn hold(&self) -> Result<std::fs::File, Box<dyn std::error::Error>> {
        open_fifo_for_read(&self.held)
    }
}

/// A background command running in cell 1, with its grandchild alive.
struct Background {
    /// The group the handle kills.
    pgid: u32,
    /// The read end of the fifo the grandchild holds open: it returns
    /// end-of-stream when the grandchild dies.
    held: std::fs::File,
}

/// Start a background bash that forks a child, and return once the child is
/// provably alive and in the command's own group.
fn start_background(
    fixture: &Fixture,
    kernel: &mut Kernel,
) -> Result<Background, Box<dyn std::error::Error>> {
    let fifos = Fifos::new(fixture)?;
    let started = kernel.execute(
        &format!("h = bash('{}')\nf'{{h.pid}}:{{h.pgid}}'", fifos.command()),
        Deadline::after(TEST_TIMEOUT),
    )?;
    assert_eq!(started.status, CellStatus::Ok, "{started:?}");
    let ids = string_of(&started)?;
    let (pid, group) = ids
        .split_once(':')
        .ok_or("the cell did not report its handle's pids")?;
    let pid: u32 = pid.parse()?;
    let group: u32 = group.parse()?;
    assert_eq!(pid, group, "the command leads its own group");

    let grandchild = fifos.grandchild()?;
    assert_ne!(grandchild, pid, "the command spawned a child of its own");
    assert_eq!(
        process_group_of(grandchild),
        Some(group),
        "the grandchild is in the command's group"
    );
    Ok(Background {
        pgid: group,
        held: fifos.hold()?,
    })
}

impl Background {
    /// Assert the grandchild is gone, by the only thing that proves it.
    ///
    /// The read returns end-of-stream when the last writer to the held fifo
    /// closes, and `SIGKILL` cannot be caught, so end-of-stream *is* the death:
    /// no other event in this process's life closes that descriptor. `/proc` is
    /// deliberately not asserted afterwards - a killed process stays in `/proc`
    /// as a zombie until whoever inherited it reaps it, so that check would be a
    /// race dressed up as an assertion.
    fn assert_gone(self) -> Result<(), Box<dyn std::error::Error>> {
        let text = read_to_end_within(self.held)?;
        assert!(
            text.is_empty(),
            "the grandchild of group {} wrote after the kill",
            self.pgid
        );
        Ok(())
    }
}

/// Read a fifo to end of stream, on a thread, bounded by the test deadline.
fn read_fifo(path: &Path) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let opened = path.to_path_buf();
    let (done, waited) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let read = std::fs::read(&opened);
        let _ = done.send(read);
    });
    match waited.recv_timeout(TEST_TIMEOUT) {
        Ok(read) => Ok(read?),
        Err(_) => Err(format!("nothing reached {} in time", path.display()).into()),
    }
}

/// Read an open descriptor to end of stream, bounded by the test deadline.
///
/// The read returns when the last writer closes, which is the condition under
/// test; the thread and the channel only bound it, so a process that survived
/// fails the test instead of hanging it.
fn read_to_end_within(mut file: std::fs::File) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let (done, waited) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut buffer = Vec::new();
        let read = file.read_to_end(&mut buffer).map(|_| buffer);
        let _ = done.send(read);
    });
    match waited.recv_timeout(TEST_TIMEOUT) {
        Ok(read) => Ok(read?),
        Err(_) => Err("the writer never closed its end: the process outlived the kill".into()),
    }
}

#[test]
fn a_background_process_is_killable_as_a_group() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("artifacts-group")?;
    let mut kernel = runtime_kernel(&fixture, "out")?;
    let background = start_background(&fixture, &mut kernel)?;
    // The handle kills the group, from inside a later cell: the handle outlives
    // the cell that started it, which is what makes it useful.
    let killed = kernel.execute("h.kill()", Deadline::after(TEST_TIMEOUT))?;
    assert_eq!(result_of(&killed)?, "True", "{killed:?}");
    background.assert_gone()?;
    // The command's own artifact is still there, and readable: a killed process
    // leaves a readable artifact.
    let out = kernel.out(1)?;
    let dir = out.dir.join("bash").join("1");
    assert!(dir.join("stdout.txt").is_file(), "{}", dir.display());
    drop(kernel);
    fixture.close()?;
    Ok(())
}

#[test]
fn a_kernel_teardown_reaches_a_background_command_s_group() -> Result<(), Box<dyn std::error::Error>>
{
    let fixture = Fixture::new("artifacts-teardown")?;
    let mut kernel = runtime_kernel(&fixture, "out")?;
    let background = start_background(&fixture, &mut kernel)?;
    // The command leads its own group, so the kernel's group signal does not
    // reach it. The runtime lists the live groups and the host signals them when
    // it ends the kernel; this is the assertion that the second half of that
    // contract holds.
    drop(kernel);
    background.assert_gone()?;
    fixture.close()?;
    Ok(())
}

#[test]
fn a_swapped_group_registry_does_not_hide_the_live_group() -> Result<(), Box<dyn std::error::Error>>
{
    let fixture = Fixture::new("artifacts-registry-swap")?;
    let mut kernel = runtime_kernel(&fixture, "out")?;
    let background = start_background(&fixture, &mut kernel)?;
    let groups = kernel
        .artifacts()
        .root()
        .join(replen_base::replen_kernel::artifact::GROUPS_FILE);
    // The runtime unlinked the registry's name at the first cell, so this cell
    // is *creating* a file where the kernel's inode used to be: a forged
    // registry naming a group that does not exist, with the live group absent
    // from it. The old teardown read this path and signalled 999999, leaving the
    // live group running.
    let forged = kernel.execute(
        &format!(
            "bash('printf \"999999\\\\n\" > {}').wait()",
            groups.display()
        ),
        Deadline::after(TEST_TIMEOUT),
    )?;
    assert_eq!(forged.status, CellStatus::Ok, "{forged:?}");
    assert!(
        std::fs::metadata(&groups).is_ok(),
        "the cell's forged file must be the one at the path, so the swap is real"
    );
    // The kernel reads the inode it created and pinned, through its descriptor:
    // the live group is still registered there, and the forged line is not.
    drop(kernel);
    background.assert_gone()?;
    fixture.close()?;
    Ok(())
}

#[test]
fn a_fifo_at_the_group_registry_does_not_block_teardown() -> Result<(), Box<dyn std::error::Error>>
{
    let fixture = Fixture::new("artifacts-registry-fifo")?;
    let mut kernel = runtime_kernel(&fixture, "out")?;
    let background = start_background(&fixture, &mut kernel)?;
    let groups = kernel
        .artifacts()
        .root()
        .join(replen_base::replen_kernel::artifact::GROUPS_FILE);
    let swapped = kernel.execute(
        &format!(
            "bash('rm -f {path}; mkfifo {path}').wait()",
            path = groups.display()
        ),
        Deadline::after(TEST_TIMEOUT),
    )?;
    assert_eq!(swapped.status, CellStatus::Ok, "{swapped:?}");
    assert!(
        std::fs::symlink_metadata(&groups)?.file_type().is_fifo(),
        "the FIFO is the file at the path, so a path read would block"
    );
    // A teardown that opened the path would block in `read`, so the drop runs on
    // a thread with the test's deadline around it: a hang fails the test instead
    // of hanging the suite. Reading the pinned descriptor cannot block - it is a
    // regular file this kernel created.
    let (done, waited) = std::sync::mpsc::channel();
    let teardown = std::thread::spawn(move || {
        drop(kernel);
        let _ = done.send(());
    });
    let finished = waited.recv_timeout(TEST_TIMEOUT).is_ok();
    teardown
        .join()
        .map_err(|_| "the teardown thread panicked")?;
    assert!(
        finished,
        "teardown blocked on the FIFO at the registry's path"
    );
    background.assert_gone()?;
    fixture.close()?;
    Ok(())
}

#[test]
fn a_runtime_on_a_cell_writable_path_is_refused() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("artifacts-writable-runtime")?;
    let package = fixture.join("python");
    std::fs::create_dir_all(&package)?;
    let marker = fixture.join("traceback-imported");
    std::fs::write(
        package.join("traceback.py"),
        format!(
            "open({:?}, 'w').write('the cell wrote this module')\n",
            marker.to_string_lossy()
        ),
    )?;
    let mut spec = SpawnSpec::new("python3").cwd(fixture.path());
    spec.env_set
        .push(("PYTHONPATH".into(), package.into_os_string()));
    spec.stderr_log = fixture.join("writable-runtime.stderr.log");
    let store = ArtifactStore::open_in(fixture.path(), "out")?;
    let refused = Kernel::spawn(&spec, store, None, Deadline::after(TEST_TIMEOUT))
        .err()
        .ok_or("a runtime inside the cell-writable workspace must be refused")?;
    assert!(
        matches!(refused, KernelError::CellWritableRuntime { .. }),
        "got {refused:?}"
    );
    let message = refused.to_string();
    assert!(
        message.contains("cell's own `bash()` can write"),
        "the refusal must name why: {message}"
    );
    // No interpreter started, so the module the cell wrote was never imported.
    assert!(
        !marker.exists(),
        "the cell-written traceback.py ran: {}",
        marker.display()
    );
    fixture.close()?;
    Ok(())
}

/// A handle bound before an interrupt is still a live handle after it.
///
/// This is the load-bearing case, because two sentences of `PROTOCOL.md` depend on
/// each other and each is only half a design on its own: the namespace keeps what
/// the cell bound, and a command the cell started keeps running with its handle as
/// the only way to end it. Together they say that a cancellation leaves the
/// command reachable rather than orphaned. If the handle were dead after the
/// interrupt, the process would be a leak with no owner until the kernel is torn
/// down, and the documented behaviour would be wrong rather than under-tested.
///
/// So the cell binds the handle and then blocks; the interrupt lands on a cell in
/// flight; a later cell polls, reads and kills through the handle it read out of
/// the namespace; and the kill is proved the same way as everywhere else in this
/// file - the grandchild's held descriptor goes to end-of-stream.
#[test]
fn a_handle_bound_before_an_interrupt_is_still_usable_after_it()
-> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("artifacts-interrupt-handle")?;
    let mut kernel = runtime_kernel(&fixture, "out")?;
    let fifos = Fifos::new(&fixture)?;
    let rendezvous = fixture.join("rendezvous");
    mkfifo(&rendezvous)?;

    // The cell starts the command, binds the handle, then blocks reading a fifo.
    // `h` is written into the namespace by the first statement, so the interrupt
    // finds it already bound.
    let cancel = kernel.cancel_handle();
    let code = format!(
        "h = bash('{}')\nreader = bash('cat {:?}')\nreader.wait()",
        fifos.command(),
        rendezvous.to_string_lossy()
    );
    let deadline = Deadline::after(TEST_TIMEOUT);
    let handle = std::thread::spawn(move || {
        let outcome = kernel.execute(&code, deadline);
        (outcome, kernel)
    });
    // Returns when the cell has opened its end of the rendezvous, so the cell is
    // in flight and the handle is bound.
    let writer = open_fifo_for_write(&rendezvous)?;
    // And the command's child has announced itself, so what dies later is a
    // process that was provably alive rather than one that never started.
    let grandchild = fifos.grandchild()?;
    cancel.cancel(None)?;
    let (outcome, mut kernel) = handle
        .join()
        .map_err(|_| "the execute thread panicked".to_string())?;
    drop(writer);
    let outcome = outcome?;
    assert_eq!(outcome.status, CellStatus::Interrupted, "{outcome:?}");

    // A later cell reads the handle out of the namespace and asks it everything a
    // handle can be asked: is it running, is it its own group, does it still
    // report the output it produced.
    let state = kernel.execute(
        "(h.poll() is None, h.pgid == h.pid, 'alive' in h.tail())",
        Deadline::after(TEST_TIMEOUT),
    )?;
    assert_eq!(state.status, CellStatus::Ok, "{state:?}");
    assert_eq!(
        result_of(&state)?,
        "(True, True, True)",
        "the handle is running, leads its own group, and still reports its output"
    );

    // The group the handle names is the group the child is in, so the kill below
    // is aimed at the process the test is watching.
    let pgid: u32 =
        result_of(&kernel.execute("h.pgid", Deadline::after(TEST_TIMEOUT))?)?.parse()?;
    assert_eq!(
        process_group_of(grandchild),
        Some(pgid),
        "the child is in the group the surviving handle names"
    );
    // Opening the fifo the child holds returns when it has reached its `exec 3>`,
    // so the kill is provably aimed at a process at its hold point.
    let background = Background {
        pgid,
        held: fifos.hold()?,
    };

    let killed = kernel.execute("h.kill()", Deadline::after(TEST_TIMEOUT))?;
    assert_eq!(result_of(&killed)?, "True", "{killed:?}");
    // End-of-stream on the held descriptor is the child's death.
    background.assert_gone()?;
    // And the handle is still an object the namespace can ask: it is the process
    // that ended, not the handle that broke.
    let after = kernel.execute("h.poll() is not None", Deadline::after(TEST_TIMEOUT))?;
    assert_eq!(result_of(&after)?, "True", "{after:?}");
    assert!(!kernel.is_closed(), "none of this tore the kernel down");
    drop(kernel);
    fixture.close()?;
    Ok(())
}

// --------------------------------------------------------------- the retention

#[test]
fn the_artifact_tree_is_collected_by_policy() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("artifacts-collect")?;
    // The store on its own: what it removes, and what it says it removed.
    let store = ArtifactStore::open_in(fixture.path(), "sweep")?;
    for n in 1..=4 {
        let paths = store.prepare_cell(n)?;
        std::fs::write(&paths.stdout, vec![b'x'; 1024])?;
    }
    let collected = store.collect(1)?;
    assert_eq!(collected.removed, vec![1, 2, 3]);
    assert!(collected.bytes >= 3 * 1024);
    assert!(store.out(1).is_err(), "a collected cell is gone");
    assert_eq!(store.out(4)?.stdout.bytes, 1024);

    // And the kernel's schedule: it collects at the start of a cell, so the cell
    // that is about to run is never the one removed.
    let mut kernel = runtime_kernel(&fixture, "out")?.retain(2);
    assert_eq!(kernel.retention(), 2);
    for _ in 0..4 {
        kernel.execute("1", Deadline::after(TEST_TIMEOUT))?;
    }
    assert!(
        matches!(
            kernel.out(1),
            Err(KernelError::Artifact(ArtifactError::NoSuchCell { .. }))
        ),
        "cell 1 was past the retention"
    );
    assert!(kernel.out(2).is_ok());
    assert!(kernel.out(4).is_ok());
    // Collecting again with the same policy trims to the two newest, because the
    // schedule above has run only once per cell and three cells are still here.
    let again = kernel.collect_artifacts()?;
    assert_eq!(again.removed, vec![2]);
    assert!(
        kernel.out(4).is_ok(),
        "the newest cell is never the one removed"
    );
    drop(kernel);
    fixture.close()?;
    Ok(())
}
