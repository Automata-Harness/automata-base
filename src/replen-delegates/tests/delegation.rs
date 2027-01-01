//! The delegate runtime, end to end against `/bin/sh`.
//!
//! Every test here starts a real process. The child is a shell command rather
//! than a `CPython` kernel so the evidence needs no runtime installation and no
//! provider; what is exercised is the same process-group, journal, stdin,
//! summary and reap path a kernel child uses. The cancellation test proves no
//! grandchild survives by reading end-of-stream from a FIFO the child holds
//! open, which is the death of every writer and not a poll.

mod support;

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc;
use std::time::Duration;

use replen_base::replen_delegates::{
    BRIEF_MAX_BYTES, Brief, BriefError, ChildError, ChildSpec, DelegateError, DelegateRuntime,
};
use replen_base::replen_kernel::deadline::Deadline;
use replen_base::replen_kernel::journal::OrphanJournal;
use replen_base::replen_kernel::subagents::{State as SubagentState, SubagentTable};
use replen_base::replen_roles::{Role, RoleId};

use support::Fixture;

type Fallible = Result<(), Box<dyn Error + Send + Sync>>;
type TestResult<T> = Result<T, Box<dyn Error + Send + Sync>>;

const TEST_TIMEOUT: Duration = Duration::from_secs(20);

/// A fixture with a role prompt and a summary path.
///
/// The guard owns the whole fixture; the delegate's root is `root` inside it,
/// because the journal must live outside the directory the child runs in and
/// only the guard's own tree is cleaned up when the test ends.
fn fixture(label: &str) -> Result<(Fixture, PathBuf), Box<dyn Error + Send + Sync>> {
    let directory = Fixture::new(label).map_err(|error| error.to_string())?;
    let root = directory.join("root");
    std::fs::create_dir(&root)?;
    Ok((directory, root))
}

/// A journal in the fixture, outside the root the child runs in.
fn host_journal(directory: &Path) -> TestResult<OrphanJournal> {
    Ok(OrphanJournal::open(
        directory.join("journal").join("orphans.txt"),
    )?)
}

/// A shell child whose summary and stderr land in `root`.
fn shell(root: &Path, script: &str, journal: &OrphanJournal) -> TestResult<ChildSpec> {
    Ok(ChildSpec::new(
        "sh",
        root,
        root.join("summary.txt"),
        root.join("stderr.txt"),
    )
    .arg("-c")
    .arg(script)
    .journal(journal.clone()))
}

#[test]
fn delegation_returns_a_summary_and_a_session() -> Fallible {
    let (directory, root) = fixture("summary")?;
    let role = Role::of(RoleId::Implementer)?;
    let admitted = DelegateRuntime::admit(&role, "agent.spawn")?;
    let subagent = role.as_subagent()?;
    let brief = Brief::new("report the fixture state")?
        .with_scope(["crates/replen-delegates/"])
        .with_acceptance(["cargo test -p replen-delegates --locked"]);
    let journal = host_journal(&directory)?;
    let spec = shell(&root, "printf 'the summary\\n'", &journal)?;
    let mut table = SubagentTable::new();
    let mut run = DelegateRuntime::start(&admitted, &subagent, &brief, spec, None, &mut table)?;

    assert_eq!(run.record().role().role, RoleId::Implementer);
    assert!(run.record().role().prompt_version >= 1);
    assert_eq!(run.record().role().prompt_hash.len(), 16);
    assert_eq!(journal.entries()?.len(), 1, "the child is not journaled");

    let handoff = run.wait(Deadline::after(TEST_TIMEOUT), &mut table)?;
    assert_eq!(handoff.session(), run.session());
    assert_eq!(handoff.summary(), "the summary");
    assert!(
        journal.entries()?.is_empty(),
        "the journal kept a dead child"
    );
    Ok(())
}

#[test]
fn delegation_refuses_a_capability_the_parent_was_not_granted() -> Fallible {
    let plan = Role::of(RoleId::Plan)?;
    match DelegateRuntime::admit(&plan, "agent.spawn") {
        Err(DelegateError::Refused(refusal)) => assert_eq!(refusal.code(), "role.not_granted"),
        other => return Err(format!("the plan agent was admitted: {other:?}").into()),
    }
    Ok(())
}

#[test]
fn delegation_refuses_a_proof_for_another_capability() -> Fallible {
    let (directory, root) = fixture("wrong-proof")?;
    let role = Role::of(RoleId::Implementer)?;
    let proof = DelegateRuntime::admit(&role, "plan.read")?;
    let subagent = role.as_subagent()?;
    let brief = Brief::new("report the fixture state")?;
    let journal = host_journal(&directory)?;
    let spec = shell(&root, "printf 'never started\\n'", &journal)?;
    let mut table = SubagentTable::new();
    match DelegateRuntime::start(&proof, &subagent, &brief, spec, None, &mut table) {
        Err(DelegateError::WrongCapability { found, wanted }) => {
            assert_eq!(found.name(), "plan.read");
            assert_eq!(wanted.name(), "agent.spawn");
        }
        other => return Err(format!("the wrong proof started a run: {other:?}").into()),
    }
    assert!(
        !root.join("summary.txt").exists(),
        "a refused dispatch created the summary file"
    );
    Ok(())
}

#[test]
fn a_journal_inside_the_delegate_root_is_refused() -> Fallible {
    // The journal's descriptor pins the inode and the name, not the bytes. The
    // delegate's root is the directory its worker can write, so a journal there
    // lets the worker forge the entries the host reads. The refusal comes
    // before a process exists, whatever the journal's identity is.
    let (_directory, root) = fixture("journal-in-root")?;
    let journal = OrphanJournal::open(root.join("orphans.txt"))?;
    let role = Role::of(RoleId::Implementer)?;
    let admitted = DelegateRuntime::admit(&role, "agent.spawn")?;
    let subagent = role.as_subagent()?;
    let brief = Brief::new("never start")?;
    let spec = shell(&root, "printf 'never started\\n'", &journal)?;
    let mut table = SubagentTable::new();
    let refused = match DelegateRuntime::start(&admitted, &subagent, &brief, spec, None, &mut table)
    {
        Err(DelegateError::Child(error @ ChildError::JournalInRoot { .. })) => error,
        other => {
            return Err(format!("a journal inside the root started a run: {other:?}").into());
        }
    };
    // The refusal names the paths the kernel resolved, not the spelling the
    // fixture was created with: `REPLEN_TEST_TMPDIR` may be a symlink, and a probe
    // that compared the unresolved spelling would red while the refusal is
    // right. Compare the fields to their canonical values, and the message to
    // the same.
    let message = refused.to_string();
    let ChildError::JournalInRoot {
        path,
        root: named_root,
    } = &refused
    else {
        unreachable!("the match above selected JournalInRoot");
    };
    assert_eq!(
        path,
        &journal.path().canonicalize()?,
        "the refusal must name the journal"
    );
    assert_eq!(
        named_root,
        &root.canonicalize()?,
        "the refusal must name the canonical root"
    );
    assert!(
        message.contains(&path.to_string_lossy().to_string()),
        "the refusal message must name the journal: {message}"
    );
    assert!(
        message.contains(&named_root.to_string_lossy().to_string()),
        "the refusal message must name the root: {message}"
    );
    assert!(
        !root.join("summary.txt").exists(),
        "a refused dispatch created the summary file"
    );
    Ok(())
}

#[test]
fn a_worker_writing_the_journal_name_leaves_the_host_journal_alone() -> Fallible {
    // The old fixture handed the worker a journal at `root/orphans.txt`, the
    // one path its cwd makes writable. The host's journal now lives outside
    // that root, so a worker writing the name it used to be given writes a file
    // of its own, and the entries the host recorded are the entries it reads.
    let (directory, root) = fixture("worker-journal")?;
    let journal = host_journal(&directory)?;
    let role = Role::of(RoleId::Implementer)?;
    let admitted = DelegateRuntime::admit(&role, "agent.spawn")?;
    let subagent = role.as_subagent()?;
    let brief = Brief::new("write the journal name")?;
    let forged = "999999 999999 1";
    let script = format!("printf '{forged}\\n' > orphans.txt; printf 'the summary\\n'");
    let spec = shell(&root, &script, &journal)?;
    let mut table = SubagentTable::new();
    let mut run = DelegateRuntime::start(&admitted, &subagent, &brief, spec, None, &mut table)?;
    assert_eq!(
        journal.entries()?.len(),
        1,
        "the host journal did not record the child"
    );
    let handoff = run.wait(Deadline::after(TEST_TIMEOUT), &mut table)?;
    assert_eq!(handoff.summary(), "the summary");
    let entries = journal.entries()?;
    assert!(
        entries.is_empty(),
        "the worker's write reached the journal the host reads: {entries:?}"
    );
    let written = std::fs::read_to_string(root.join("orphans.txt"))?;
    assert!(
        written.contains(forged),
        "the worker did not write the name it was handed: {written}"
    );
    Ok(())
}

#[test]
fn delegation_crash_is_typed() -> Fallible {
    let (directory, root) = fixture("crash")?;
    let role = Role::of(RoleId::Implementer)?;
    let admitted = DelegateRuntime::admit(&role, "agent.spawn")?;
    let subagent = role.as_subagent()?;
    let brief = Brief::new("crash on purpose")?;
    let journal = host_journal(&directory)?;
    let spec = shell(&root, "echo boom >&2; exit 7", &journal)?;
    let mut table = SubagentTable::new();
    let mut run = DelegateRuntime::start(&admitted, &subagent, &brief, spec, None, &mut table)?;
    match run.wait(Deadline::after(TEST_TIMEOUT), &mut table) {
        Err(DelegateError::Crashed {
            session,
            code,
            stderr,
        }) => {
            assert_eq!(session, run.session());
            assert_eq!(code, Some(7));
            assert!(stderr.contains("boom"), "the stderr tail was `{stderr}`");
        }
        other => return Err(format!("unexpected crash result: {other:?}").into()),
    }
    assert_eq!(journal.entries()?, Vec::new());
    Ok(())
}

#[test]
fn delegation_timeout_reaps_the_child() -> Fallible {
    let (directory, root) = fixture("timeout")?;
    let role = Role::of(RoleId::Implementer)?;
    let admitted = DelegateRuntime::admit(&role, "agent.spawn")?;
    let subagent = role.as_subagent()?;
    let brief = Brief::new("outlive the deadline")?;
    let journal = host_journal(&directory)?;
    let spec = shell(&root, "sleep 60", &journal)?;
    let mut table = SubagentTable::new();
    let mut run = DelegateRuntime::start(&admitted, &subagent, &brief, spec, None, &mut table)?;
    match run.wait(Deadline::after(Duration::from_millis(300)), &mut table) {
        Err(DelegateError::TimedOut { session }) => assert_eq!(session, run.session()),
        other => return Err(format!("unexpected timeout result: {other:?}").into()),
    }
    assert_eq!(journal.entries()?, Vec::new());
    Ok(())
}

#[test]
fn delegation_cancel_leaves_no_grandchild() -> Fallible {
    let (directory, root) = fixture("cancel")?;
    let fifo = root.join("hold");
    let status = Command::new("mkfifo").arg(&fifo).status()?;
    if !status.success() {
        return Err(format!("mkfifo exited {status}").into());
    }

    let role = Role::of(RoleId::Implementer)?;
    let admitted = DelegateRuntime::admit(&role, "agent.spawn")?;
    let subagent = role.as_subagent()?;
    let brief = Brief::new("hold the fifo and wait")?;
    let journal = host_journal(&directory)?;
    // The shell opens fd 3 on the fifo (blocking until a reader arrives) and
    // starts a `sleep` that inherits it. Both hold the write end, so
    // end-of-stream on the reader is the death of both.
    let script = format!("exec 3>{}; sleep 60 & wait", fifo.display());
    let spec = shell(&root, &script, &journal)?;
    let mut table = SubagentTable::new();
    let mut run = DelegateRuntime::start(&admitted, &subagent, &brief, spec, None, &mut table)?;

    // Opening the read end rendezvous with the child's write end. Bound the
    // open so a child that never gets there fails the test instead of hanging.
    let (opened, opening) = mpsc::channel();
    let join_handle = std::thread::spawn(move || {
        let result = std::fs::File::open(&fifo).map_err(|error| error.to_string());
        let _ = opened.send(result);
    });
    let reader = opening
        .recv_timeout(TEST_TIMEOUT)
        .map_err(|_| "the child never opened the fifo")??;
    join_handle
        .join()
        .map_err(|_| "the opener thread panicked")?;

    run.cancel()?;
    match run.wait(Deadline::after(TEST_TIMEOUT), &mut table) {
        Err(DelegateError::Cancelled { session }) => assert_eq!(session, run.session()),
        other => return Err(format!("unexpected cancel result: {other:?}").into()),
    }
    assert_eq!(journal.entries()?, Vec::new());

    let (ended, ending) = mpsc::channel();
    let handle = std::thread::spawn(move || {
        let mut reader = reader;
        let mut bytes = Vec::new();
        let length = reader.read_to_end(&mut bytes).map(|_| bytes.len());
        let _ = ended.send(length.map_err(|error| error.to_string()));
    });
    let length = ending
        .recv_timeout(TEST_TIMEOUT)
        .map_err(|_| "the fifo stayed open: a process survived the cancel")??;
    handle.join().map_err(|_| "the reader thread panicked")?;
    assert_eq!(length, 0, "the fifo carried data from a survivor");
    Ok(())
}

#[test]
fn delegation_hands_over_only_the_brief() -> Fallible {
    let (directory, root) = fixture("brief")?;
    let role = Role::of(RoleId::Implementer)?;
    let admitted = DelegateRuntime::admit(&role, "agent.spawn")?;
    let subagent = role.as_subagent()?;
    let brief = Brief::new("a task only this brief carries")?
        .with_scope(["crates/replen-delegates/"])
        .with_context(["docs/runbook-coordinator.md"]);
    let journal = host_journal(&directory)?;
    // `cat` echoes stdin and nothing else, so the summary is exactly what the
    // parent wrote: the envelope plus the brief.
    let spec = shell(&root, "cat", &journal)?;
    let mut table = SubagentTable::new();
    let mut run = DelegateRuntime::start(&admitted, &subagent, &brief, spec, None, &mut table)?;
    let handoff = run.wait(Deadline::after(TEST_TIMEOUT), &mut table)?;
    let summary = handoff.summary();
    assert!(summary.starts_with("# Delegate\n"));
    assert!(summary.contains("role: implementer"));
    assert!(summary.contains(&format!("session: {}", run.session())));
    assert!(summary.contains("a task only this brief carries"));
    assert!(summary.contains("crates/replen-delegates/"));
    assert!(summary.contains("docs/runbook-coordinator.md"));
    Ok(())
}

#[test]
fn brief_refuses_an_empty_task() {
    let refused = Brief::new(" \n\t");
    assert!(
        matches!(refused, Err(BriefError::EmptyTask)),
        "an empty task was accepted: {refused:?}"
    );
}

#[test]
fn brief_refuses_an_empty_entry() -> Fallible {
    let brief = Brief::new("a task with one empty scope entry")?.with_scope(["   "]);
    match brief.render() {
        Err(BriefError::EmptyEntry { section }) => assert_eq!(section, "Scope"),
        other => return Err(format!("unexpected brief result: {other:?}").into()),
    }
    Ok(())
}

#[test]
fn brief_refuses_a_task_over_the_limit() -> Fallible {
    let brief = Brief::new("x".repeat(BRIEF_MAX_BYTES + 1))?;
    match brief.render() {
        Err(BriefError::TooLarge { bytes, limit }) => {
            assert_eq!(limit, BRIEF_MAX_BYTES);
            assert!(
                bytes > limit,
                "the refusal undercounted: {bytes} <= {limit}"
            );
        }
        other => return Err(format!("unexpected brief result: {other:?}").into()),
    }
    Ok(())
}

#[test]
fn delegation_refuses_an_empty_summary() -> Fallible {
    let (directory, root) = fixture("empty-summary")?;
    let role = Role::of(RoleId::Implementer)?;
    let admitted = DelegateRuntime::admit(&role, "agent.spawn")?;
    let subagent = role.as_subagent()?;
    let brief = Brief::new("write nothing")?;
    let journal = host_journal(&directory)?;
    let spec = shell(&root, "printf ''", &journal)?;
    let mut table = SubagentTable::new();
    let mut run = DelegateRuntime::start(&admitted, &subagent, &brief, spec, None, &mut table)?;
    match run.wait(Deadline::after(TEST_TIMEOUT), &mut table) {
        Err(DelegateError::EmptySummary { session }) => assert_eq!(session, run.session()),
        other => return Err(format!("unexpected empty-summary result: {other:?}").into()),
    }
    Ok(())
}

#[test]
fn delegation_refuses_a_summary_over_the_limit() -> Fallible {
    let (directory, root) = fixture("summary-limit")?;
    let role = Role::of(RoleId::Implementer)?;
    let admitted = DelegateRuntime::admit(&role, "agent.spawn")?;
    let subagent = role.as_subagent()?;
    let brief = Brief::new("write a long summary")?;
    let journal = host_journal(&directory)?;
    let spec = shell(&root, "printf 'longer than four'", &journal)?;
    let mut table = SubagentTable::new();
    let mut run = DelegateRuntime::start(&admitted, &subagent, &brief, spec, None, &mut table)?
        .summary_limit(4);
    match run.wait(Deadline::after(TEST_TIMEOUT), &mut table) {
        Err(DelegateError::SummaryTooLarge {
            session,
            bytes,
            limit,
        }) => {
            assert_eq!(session, run.session());
            assert_eq!(limit, 4);
            assert!(bytes > 4, "the summary was {bytes} bytes");
        }
        other => return Err(format!("unexpected summary-limit result: {other:?}").into()),
    }
    Ok(())
}

#[test]
fn delegation_reports_only_the_allowlist_and_its_own_names() -> Fallible {
    let (directory, root) = fixture("environment")?;
    let role = Role::of(RoleId::Implementer)?;
    let admitted = DelegateRuntime::admit(&role, "agent.spawn")?;
    let subagent = role.as_subagent()?;
    let brief = Brief::new("print the environment")?;
    let journal = host_journal(&directory)?;
    // `env` is exec'd directly, so the printed environment is exactly the one
    // the kernel handed it: no shell adds PWD, SHLVL or `_`.
    let spec = ChildSpec::new(
        "env",
        &root,
        root.join("summary.txt"),
        root.join("stderr.txt"),
    )
    .journal(journal);
    let allowed: BTreeSet<String> = spec
        .spawn_spec()
        .env
        .names()
        .iter()
        .map(|name| name.to_string_lossy().into_owned())
        .collect();
    let parent: BTreeSet<String> = std::env::vars_os()
        .map(|(name, _)| name.to_string_lossy().into_owned())
        .collect();
    let expected: BTreeSet<String> = allowed.intersection(&parent).cloned().collect();

    let mut table = SubagentTable::new();
    let mut run = DelegateRuntime::start(&admitted, &subagent, &brief, spec, None, &mut table)?;
    let session = run.session().to_string();
    let prompt_file = run.record().role().prompt_file.to_owned();
    let prompt_version = run.record().role().prompt_version.to_string();
    let prompt_hash = run.record().role().prompt_hash.clone();
    let handoff = run.wait(Deadline::after(TEST_TIMEOUT), &mut table)?;
    let child: BTreeMap<String, String> = handoff
        .summary()
        .lines()
        .filter_map(|line| line.split_once('='))
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect();

    assert_eq!(
        child.get("REPLEN_ROLE").map(String::as_str),
        Some("implementer")
    );
    assert_eq!(child.get("REPLEN_SESSION_ID"), Some(&session));
    assert_eq!(child.get("REPLEN_PROMPT_FILE"), Some(&prompt_file));
    assert_eq!(child.get("REPLEN_PROMPT_VERSION"), Some(&prompt_version));
    assert_eq!(child.get("REPLEN_PROMPT_HASH"), Some(&prompt_hash));

    let own = [
        "REPLEN_ROLE",
        "REPLEN_SESSION_ID",
        "REPLEN_PROMPT_FILE",
        "REPLEN_PROMPT_VERSION",
        "REPLEN_PROMPT_HASH",
    ];
    for name in child.keys() {
        if name.starts_with("REPLEN_") {
            assert!(
                own.contains(&name.as_str()),
                "the child saw an REPLEN name the runtime did not set: {name}"
            );
        } else {
            assert!(
                expected.contains(name),
                "the child inherited the parent variable {name}"
            );
        }
    }
    for name in &expected {
        assert!(
            child.contains_key(name),
            "the child lost allowlisted {name}"
        );
    }
    assert_eq!(
        child.len(),
        expected.len() + own.len(),
        "the child saw a variable outside the allowlist and its own five: {child:?}"
    );
    Ok(())
}

/// Two children under one parent, published as the rail's two rows.
///
/// The runtime is the producer of the row, so the row is asserted here and not
/// in a client: `start` records the child with its role, the model the dispatch
/// chose and its own session as the transcript, and the table states one
/// `delegate` fact per change. The two children are moved to different states
/// and settled with different costs, which is the fact `A6.27` asks for.
#[test]
fn two_children_in_two_states_state_two_rows_with_their_own_cost() -> Fallible {
    let (directory, root) = fixture("subagent-table")?;
    let role = Role::of(RoleId::Implementer)?;
    let admitted = DelegateRuntime::admit(&role, "agent.spawn")?;
    let subagent = role.as_subagent()?;
    let journal = host_journal(&directory)?;
    for lane in ["a", "b"] {
        std::fs::create_dir(root.join(lane))?;
    }
    let first = shell(&root.join("a"), "printf 'first\\n'", &journal)?;
    let second = shell(&root.join("b"), "printf 'second\\n'", &journal)?;

    let mut table = SubagentTable::new();
    let mut one = DelegateRuntime::start(
        &admitted,
        &subagent,
        &Brief::new("first child")?,
        first,
        Some("deepseek-v4.1-flash"),
        &mut table,
    )?;
    let mut two = DelegateRuntime::start(
        &admitted,
        &subagent,
        &Brief::new("second child")?,
        second,
        Some("opus"),
        &mut table,
    )?;
    let first_session = one.session();

    // The runtime recorded both, and the fact says so: one row per child, each
    // with its own model and its own transcript handle.
    let spawned = table.fact().ok_or("the spawns state a fact")?;
    let rows = spawned.data()["agents"].as_array().ok_or("agents")?;
    assert_eq!(rows.len(), 2, "one row per subagent");
    assert_eq!(rows[0]["role"], "implementer");
    assert_eq!(rows[0]["state"], "queued");
    assert_eq!(rows[0]["model"], "deepseek-v4.1-flash");
    assert_eq!(rows[0]["transcript"], first_session.to_string());
    assert_eq!(rows[1]["model"], "opus");

    // One acts, the other finishes: two rows in two states, each with its own
    // cost, which is what a reader of the rail needs to tell them apart. Both
    // moves go through the run, not the table, so the runtime is what moves a
    // row.
    assert!(one.state(&mut table, SubagentState::Acting));
    assert!(two.settle(&mut table, "8.1k", "unknown"));
    let settled = table.fact().ok_or("the changes state a fact")?;
    let rows = settled.data()["agents"].as_array().ok_or("agents")?;
    assert_eq!(rows[0]["state"], "acting");
    assert_eq!(rows[0].get("cost"), None, "a live run has no cost yet");
    assert_eq!(rows[1]["state"], "done");
    assert_eq!(rows[1]["tokens"], "8.1k");
    assert_eq!(rows[1]["cost"], "unknown");

    // Both children are reaped, and the exits leave an empty table - the empty
    // fact is the rail's word that no child is running. The removal is
    // `wait`'s, so there is nothing else to call here.
    one.wait(Deadline::after(TEST_TIMEOUT), &mut table)?;
    two.wait(Deadline::after(TEST_TIMEOUT), &mut table)?;
    let empty = table.fact().ok_or("the exits state a fact")?;
    assert_eq!(
        empty.data()["agents"].as_array().map(Vec::len),
        Some(0),
        "the last exit leaves no row"
    );
    assert!(journal.entries()?.is_empty(), "a child survived the test");
    Ok(())
}

/// The runtime walks one child through its whole life, and every step states a
/// fact.
///
/// The four calls are the item's four verbs: `start` writes the row, `state`
/// moves it, `settle` records the child's own tokens and cost, and `wait`
/// removes it because the exit is known there. The fact is taken between them,
/// so deleting any one call leaves the next assertion reading the state the
/// previous step produced.
#[test]
fn the_runtime_walks_a_child_through_spawn_state_settle_and_exit() -> Fallible {
    let (directory, root) = fixture("subagent-life")?;
    let role = Role::of(RoleId::Implementer)?;
    let admitted = DelegateRuntime::admit(&role, "agent.spawn")?;
    let subagent = role.as_subagent()?;
    let journal = host_journal(&directory)?;
    let spec = shell(&root, "printf 'finished\n'", &journal)?;

    let mut table = SubagentTable::new();
    let mut run = DelegateRuntime::start(
        &admitted,
        &subagent,
        &Brief::new("walk the life")?,
        spec,
        Some("opus"),
        &mut table,
    )?;
    let session = run.session();
    assert_eq!(table.len(), 1, "the spawn wrote one row");

    // 1. The spawn: the row names the role, the model and the child's session.
    let spawned = table.fact().ok_or("the spawn states a fact")?;
    assert_eq!(
        spawned.data()["agents"].as_array().map(Vec::len),
        Some(1),
        "one row per subagent: {}",
        spawned.data()
    );
    assert_eq!(spawned.data()["agents"][0]["role"], "implementer");
    assert_eq!(spawned.data()["agents"][0]["state"], "queued");
    assert_eq!(spawned.data()["agents"][0]["model"], "opus");
    assert_eq!(
        spawned.data()["agents"][0]["transcript"],
        session.to_string()
    );
    assert!(
        table.fact().is_none(),
        "a fact is stated once per change, not once per ask"
    );

    // 2. A state change, through the run. The same state again moves nothing.
    assert!(run.state(&mut table, SubagentState::Planning));
    assert!(run.state(&mut table, SubagentState::Acting));
    let acting = table.fact().ok_or("the transitions state a fact")?;
    assert_eq!(acting.data()["agents"][0]["state"], "acting");
    assert!(
        !run.state(&mut table, SubagentState::Acting),
        "a state a row is already in is not a change"
    );
    assert!(table.fact().is_none(), "so it states nothing");

    // 3. Completion: `done`, with the child's own tokens and its cost.
    assert!(run.settle(&mut table, "12.3k", "unknown"));
    let done = table.fact().ok_or("the completion states a fact")?;
    assert_eq!(done.data()["agents"][0]["state"], "done");
    assert_eq!(done.data()["agents"][0]["tokens"], "12.3k");
    assert_eq!(done.data()["agents"][0]["cost"], "unknown");

    // 4. The exit: the child is reaped and its row is gone, which is the fact
    //    that no child is running.
    let handoff = run.wait(Deadline::after(TEST_TIMEOUT), &mut table)?;
    assert_eq!(handoff.summary(), "finished");
    let exited = table.fact().ok_or("the exit states a fact")?;
    assert_eq!(
        exited.data()["agents"].as_array().map(Vec::len),
        Some(0),
        "the exit removed the row: {}",
        exited.data()
    );
    assert!(table.is_empty(), "the table holds no child after the exit");
    assert!(journal.entries()?.is_empty(), "a child survived the test");
    Ok(())
}
