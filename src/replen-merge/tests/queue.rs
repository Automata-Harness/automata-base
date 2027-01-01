//! The merge queue end to end, against real git repositories.
//!
//! Each test builds its own repository under the approved fixture root, starts
//! two lanes through the coordinator proof, commits in them, and then runs
//! [`Queue::drain`] with [`CoordinatorLander`]. The gate runner is a recording
//! fake: the assertions are about *which tree* a gate saw and *what* the queue
//! did with the answer, which is the queue's work. The landing itself is real
//! `Coordinator::merge`, so the merge commits, retirement and cleanup are git's
//! answers, not a mock's.

mod support;

use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};

use replen_base::replen_git::{ItemLane, LaneName, Repository, integration_branch};
use replen_base::replen_merge::{
    Blocked, Candidate, Completed, ConflictOperation, ConflictPolicy, CoordinatorLander,
    Escalation, Event, Gate, GateResult, Handoff, Lander, Mechanical, MergeError, Policy, Queue,
    Runner,
};

type Fallible = Result<(), Box<dyn Error + Send + Sync>>;

/// A throwaway repository with its integration worktree.
struct Fixture {
    _guard: support::Fixture,
    root: PathBuf,
    coord: PathBuf,
}

fn fixture(label: &str) -> Result<Fixture, Box<dyn Error + Send + Sync>> {
    let (guard, root) = support::repository(label)?;
    let main = Repository::discover(&root)?;
    let integration = main.bootstrap("main")?;
    let coord = integration.path().to_path_buf();
    Ok(Fixture {
        _guard: guard,
        root,
        coord,
    })
}

fn lane(name: &str) -> Result<LaneName, Box<dyn Error + Send + Sync>> {
    Ok(LaneName::new(name)?)
}

fn start(fixture: &Fixture, name: &str) -> Result<ItemLane, Box<dyn Error + Send + Sync>> {
    let repository = Repository::discover(&fixture.coord)?;
    let coordinator = repository.coordinator()?;
    Ok(coordinator.start(&lane(name)?)?)
}

fn commit(
    lane: &ItemLane,
    file: &str,
    content: &str,
    message: &str,
) -> Result<String, Box<dyn Error + Send + Sync>> {
    fs::write(lane.path().join(file), content)?;
    support::git_ok(lane.path(), &["add", "--", file])?;
    support::git_ok(lane.path(), &["commit", "-m", message])?;
    support::git_ok(lane.path(), &["rev-parse", "HEAD"])
}

fn candidate(
    item: &str,
    reviewed: &str,
    deps: &[&str],
) -> Result<Candidate, Box<dyn Error + Send + Sync>> {
    let mut names = Vec::new();
    for dependency in deps {
        names.push(lane(dependency)?);
    }
    let candidate = Candidate::new(lane(item)?, format!("add {item}"), reviewed)?;
    Ok(candidate
        .with_deps(names)?
        .with_focused([Gate::labelled("unit", "true")]))
}

/// One gate call, with the integrated files it could see at the time.
struct Call {
    label: String,
    at: PathBuf,
    a: bool,
    b: bool,
}

/// A gate runner that records what the tree looked like and never spawns.
struct RecordingRunner {
    calls: Vec<Call>,
    fail_shared: bool,
}

impl RecordingRunner {
    const fn new() -> Self {
        Self {
            calls: Vec::new(),
            fail_shared: false,
        }
    }

    fn shared(&self) -> Vec<&Call> {
        self.calls
            .iter()
            .filter(|call| call.label == "offline")
            .collect()
    }
}

impl Runner for RecordingRunner {
    fn run(&mut self, at: &Path, gate: &Gate) -> Result<Completed, MergeError> {
        self.calls.push(Call {
            label: gate.label().to_owned(),
            at: at.to_path_buf(),
            a: at.join("a.txt").exists(),
            b: at.join("b.txt").exists(),
        });
        let failed = gate.label() == "fail" || (gate.label() == "offline" && self.fail_shared);
        Ok(Completed::exit(i32::from(failed)))
    }
}

fn queue_of(
    candidates: Vec<Candidate>,
    policy: ConflictPolicy,
) -> Result<Queue, Box<dyn Error + Send + Sync>> {
    Ok(Queue::of(
        candidates,
        [Gate::labelled("offline", "true")],
        policy,
    )?)
}

#[test]
fn dependency_order_wins_over_completion_order() -> Fallible {
    let fixture = fixture("dependency-order")?;
    let a_name = lane("A")?;
    let b_name = lane("B")?;
    let lane_a = start(&fixture, "A")?;
    let reviewed_a = commit(&lane_a, "a.txt", "a\n", "feat(A): add a.txt")?;
    let lane_b = start(&fixture, "B")?;
    let reviewed_b = commit(&lane_b, "b.txt", "b\n", "feat(B): add b.txt")?;

    // B was reported first; A is its premise.
    let queue = queue_of(
        vec![
            candidate("B", &reviewed_b, &["A"])?,
            candidate("A", &reviewed_a, &[])?,
        ],
        ConflictPolicy::merge(),
    )?;
    let first = queue.order()?;
    assert_eq!(
        first.ready,
        vec![a_name.clone()],
        "the dependent was in the first round"
    );
    assert_eq!(first.held.len(), 1);
    assert_eq!(first.held[0].item, b_name);

    let mut lander = CoordinatorLander::discover(&fixture.coord)?;
    let mut runner = RecordingRunner::new();
    let run = queue.drain(&mut lander, &mut runner);
    assert!(run.tree_is_green(), "the run was not green: {run:?}");
    let completed: Vec<LaneName> = run
        .completions
        .iter()
        .map(|completion| completion.item.clone())
        .collect();
    assert_eq!(completed, vec![a_name, b_name]);

    // B's merge commit contains A's: the dependent was synced after A landed.
    let b_after_a = support::git(
        &fixture.coord,
        &[
            "merge-base",
            "--is-ancestor",
            &run.completions[0].merge,
            &run.completions[1].merge,
        ],
    )?;
    assert!(
        b_after_a.status.success(),
        "B's merge does not descend from A's"
    );

    // Cleanup happened only after the green merge.
    assert!(!lane_a.path().exists(), "A's worktree survived the merge");
    assert!(!lane_b.path().exists(), "B's worktree survived the merge");
    assert!(!support::branch_exists(&fixture.root, "replen/dev-A")?);
    assert!(!support::branch_exists(&fixture.root, "replen/dev-B")?);
    assert_eq!(
        support::git_ok(&fixture.coord, &["rev-parse", integration_branch()])?,
        run.completions[1].merge
    );

    // The merge carries a checked commit message, not git's generated one.
    let subject = support::git_ok(
        &fixture.coord,
        &["log", "-1", "--format=%s", &run.completions[0].merge],
    )?;
    assert!(subject.starts_with("feat(merge): land A "), "{subject}");
    assert!(!subject.starts_with("Merge branch"), "{subject}");
    Ok(())
}

#[test]
fn a_red_full_gate_reopens_the_item_and_blocks_the_queue() -> Fallible {
    let fixture = fixture("red-gate")?;
    let lane_a = start(&fixture, "A")?;
    let reviewed_a = commit(&lane_a, "a.txt", "a\n", "feat(A): add a.txt")?;
    let lane_b = start(&fixture, "B")?;
    let reviewed_b = commit(&lane_b, "b.txt", "b\n", "feat(B): add b.txt")?;

    let queue = queue_of(
        vec![
            candidate("A", &reviewed_a, &[])?,
            candidate("B", &reviewed_b, &[])?,
        ],
        ConflictPolicy::merge(),
    )?;
    let mut lander = CoordinatorLander::discover(&fixture.coord)?;
    let mut runner = RecordingRunner::new();
    runner.fail_shared = true;
    let run = queue.drain(&mut lander, &mut runner);

    assert!(!run.tree_is_green());
    assert!(
        run.completions.is_empty(),
        "a red gate recorded a completion"
    );
    assert_eq!(run.reopenings.len(), 1);
    assert_eq!(run.reopenings[0].item, lane("A")?);
    assert_eq!(run.reopenings[0].gates[0].result, GateResult::Red);
    let head = support::git_ok(&fixture.coord, &["rev-parse", integration_branch()])?;
    assert_eq!(
        run.reopenings[0].merge, head,
        "the reopened record does not name the merge commit"
    );
    assert!(matches!(run.blocked, Some(Blocked::RedGate { .. })));

    // Cleanup is only for a green merge: both lanes are still there.
    assert!(lane_a.path().exists(), "a red gate retired A's lane");
    assert!(lane_b.path().exists(), "a blocked queue retired B's lane");
    assert!(support::branch_exists(&fixture.root, "replen/dev-A")?);
    assert!(
        !run.events
            .iter()
            .any(|event| matches!(event, Event::Retired { .. })),
        "a red gate retired a lane"
    );
    let b_name = lane("B")?;
    assert!(
        !run.completions
            .iter()
            .any(|completion| completion.item == b_name)
    );
    Ok(())
}

#[test]
fn conflict_escalates_from_the_implementer_to_a_conflict_item() -> Fallible {
    let fixture = fixture("conflict")?;
    let a_name = lane("A")?;
    let b_name = lane("B")?;
    let lane_a = start(&fixture, "A")?;
    let reviewed_a = commit(&lane_a, "shared.txt", "from A\n", "feat(A): take shared")?;
    let lane_b = start(&fixture, "B")?;
    let reviewed_b = commit(&lane_b, "shared.txt", "from B\n", "feat(B): take shared")?;

    let queue = queue_of(
        vec![
            candidate("A", &reviewed_a, &[])?,
            candidate("B", &reviewed_b, &[])?,
        ],
        ConflictPolicy::merge(),
    )?;
    let mut lander = CoordinatorLander::discover(&fixture.coord)?;
    let mut runner = RecordingRunner::new();
    let run = queue.drain(&mut lander, &mut runner);

    assert_eq!(run.completions.len(), 1, "the conflicted lane landed");
    assert_eq!(run.completions[0].item, a_name);
    match &run.handoffs[0] {
        Handoff::Conflict(Escalation::ToImplementer {
            item,
            operation,
            paths,
            attempt,
        }) => {
            assert_eq!(*item, b_name);
            assert_eq!(*operation, ConflictOperation::Sync);
            assert_eq!(paths, &[String::from("shared.txt")]);
            assert_eq!(*attempt, 1);
        }
        other => {
            return Err(
                format!("the first conflict did not go to B's implementer: {other:?}").into(),
            );
        }
    }
    assert!(lane_b.path().exists(), "the conflicted lane was retired");
    assert!(support::branch_exists(&fixture.root, "replen/dev-B")?);
    assert_eq!(
        support::git_ok(&fixture.coord, &["show", "replen/dev:shared.txt"])?,
        "from A",
        "the queue took a side"
    );

    // The implementer tried again and conflicted again: the item becomes work.
    let mut second = queue_of(
        vec![candidate("B", &reviewed_b, &[])?],
        ConflictPolicy::merge(),
    )?;
    second.already_done(a_name);
    second.prior_conflicts(b_name.clone(), 1);
    let mut lander = CoordinatorLander::discover(&fixture.coord)?;
    let mut runner = RecordingRunner::new();
    let run = second.drain(&mut lander, &mut runner);
    assert_eq!(
        run.completions,
        [] as [replen_base::replen_merge::Completion; 0]
    );
    match &run.handoffs[0] {
        Handoff::Conflict(Escalation::ConflictItem {
            item,
            paths,
            attempt,
            ..
        }) => {
            assert_eq!(*item, b_name);
            assert_eq!(paths, &[String::from("shared.txt")]);
            assert_eq!(*attempt, 2);
        }
        other => {
            return Err(format!("the second conflict did not become an item: {other:?}").into());
        }
    }
    assert_eq!(
        support::git_ok(&fixture.coord, &["show", "replen/dev:shared.txt"])?,
        "from A",
        "the queue took a side on the second attempt"
    );
    Ok(())
}

#[test]
fn a_real_landing_conflict_is_aborted_before_the_handoff() -> Fallible {
    let fixture = fixture("landing-conflict")?;
    let lane_a = start(&fixture, "A")?;
    let reviewed_a = commit(&lane_a, "shared.txt", "from A\n", "feat(A): take shared")?;
    let lane_b = start(&fixture, "B")?;
    let reviewed_b = commit(&lane_b, "shared.txt", "from B\n", "feat(B): take shared")?;
    let a = candidate("A", &reviewed_a, &[])?;
    let b = candidate("B", &reviewed_b, &[])?;

    let mut lander = CoordinatorLander::discover(&fixture.coord)?;
    let landing = lander.land(&a, &a.merge_message())?;
    assert_eq!(
        support::git_ok(&fixture.coord, &["rev-parse", integration_branch()])?,
        landing.commit()
    );

    // B lands without a sync: its base is `main`, while `replen/dev` moved on A's
    // change to the same file, so the landing merge itself conflicts.
    match lander.land(&b, &b.merge_message()) {
        Err(MergeError::Conflict { operation, paths }) => {
            assert_eq!(operation, ConflictOperation::Land);
            assert_eq!(paths, &[String::from("shared.txt")]);
        }
        other => return Err(format!("the landing did not conflict: {other:?}").into()),
    }

    // The half the unit test cannot show: the detection survives and the merge
    // does not. The board records the attempt from the two commits and the
    // resolver reproduces it in its own worktree, so a coordinator left
    // mid-merge would be a hand-off nothing consumes and no second landing can
    // start from.
    let merge_head = support::git(
        &fixture.coord,
        &["rev-parse", "--verify", "--quiet", "MERGE_HEAD"],
    )?;
    assert!(
        !merge_head.status.success(),
        "the landing conflict was handed off mid-merge"
    );
    assert_eq!(
        support::git_ok(&fixture.coord, &["diff", "--name-only", "--diff-filter=U"])?,
        "",
        "the coordinator still has unmerged paths"
    );
    assert_eq!(
        support::git_ok(&fixture.coord, &["status", "--porcelain"])?,
        "",
        "the aborted coordinator worktree is dirty"
    );
    assert_eq!(
        support::git_ok(&fixture.coord, &["rev-parse", integration_branch()])?,
        landing.commit(),
        "replen/dev advanced on a conflicted landing"
    );
    assert!(lane_b.path().exists());
    Ok(())
}

#[test]
fn an_add_failure_aborts_the_lane_merge() -> Fallible {
    let fixture = fixture("add-failure")?;
    let lane_a = start(&fixture, "A")?;
    let reviewed_a = commit(&lane_a, "Cargo.lock", "A lock\n", "feat(A): lock for A")?;
    let lane_b = start(&fixture, "B")?;
    let reviewed_b = commit(&lane_b, "Cargo.lock", "B lock\n", "feat(B): lock for B")?;

    // A lands first; B's sync then conflicts on the lockfile. The generator
    // writes the canonical content and makes the path unreadable, so `git add`
    // fails after the regeneration gate reported green.
    let mut lander = CoordinatorLander::discover(&fixture.coord)?;
    let a = candidate("A", &reviewed_a, &[])?;
    lander.land(&a, &a.merge_message())?;
    let policy = ConflictPolicy::merge().with_mechanical(Mechanical::path(
        "Cargo.lock",
        Gate::labelled("regenerate lock", "sh").with_args(["unindexable.sh"]),
    ));
    let b = candidate("B", &reviewed_b, &[])?;
    match lander.sync(&b, &policy) {
        Err(MergeError::Command { .. }) => {}
        other => return Err(format!("the failed stage was not reported: {other:?}").into()),
    }

    let merge_head = support::git(
        lane_b.path(),
        &["rev-parse", "--verify", "--quiet", "MERGE_HEAD"],
    )?;
    assert!(
        !merge_head.status.success(),
        "a failed stage left the lane mid-merge"
    );
    let status = support::git_ok(lane_b.path(), &["status", "--porcelain"])?;
    assert!(status.is_empty(), "the aborted lane is dirty: {status}");
    Ok(())
}

#[test]
fn a_mechanical_conflict_is_regenerated_and_landed() -> Fallible {
    let fixture = fixture("mechanical")?;
    let a_name = lane("A")?;
    let b_name = lane("B")?;
    let lane_a = start(&fixture, "A")?;
    let reviewed_a = commit(&lane_a, "Cargo.lock", "A lock\n", "feat(A): lock for A")?;
    let lane_b = start(&fixture, "B")?;
    let reviewed_b = commit(&lane_b, "Cargo.lock", "B lock\n", "feat(B): lock for B")?;

    let policy = ConflictPolicy::merge().with_mechanical(Mechanical::path(
        "Cargo.lock",
        Gate::labelled("regenerate lock", "sh").with_args(["regenerate.sh"]),
    ));
    let queue = queue_of(
        vec![
            candidate("A", &reviewed_a, &[])?,
            candidate("B", &reviewed_b, &[])?,
        ],
        policy,
    )?;
    let mut lander = CoordinatorLander::discover(&fixture.coord)?;
    let mut runner = RecordingRunner::new();
    let run = queue.drain(&mut lander, &mut runner);

    assert!(
        run.tree_is_green(),
        "the mechanical run was not green: {run:?}"
    );
    assert_eq!(run.completions.len(), 2, "the second lane did not land");
    assert!(
        run.handoffs.is_empty(),
        "a mechanical conflict escalated: {:?}",
        run.handoffs
    );
    // B is prepared once before A lands (clean) and again after A moves
    // `replen/dev` (the mechanical conflict). The second sync records the gate.
    let regenerated: Vec<Vec<String>> = run
        .events
        .iter()
        .filter_map(|event| match event {
            Event::Synced {
                item, regenerated, ..
            } if *item == b_name => Some(regenerated.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        regenerated.last(),
        Some(&vec![String::from("regenerate lock")]),
        "the regeneration was not recorded: {regenerated:?}"
    );
    assert_eq!(
        support::git_ok(&fixture.coord, &["show", "replen/dev:Cargo.lock"])?,
        "canonical lock",
        "the generated content is not what landed"
    );
    assert!(!lane_b.path().exists());
    let completed: Vec<LaneName> = run
        .completions
        .iter()
        .map(|completion| completion.item.clone())
        .collect();
    assert_eq!(completed, vec![a_name, b_name]);
    Ok(())
}

#[test]
fn work_after_review_is_not_landed() -> Fallible {
    let fixture = fixture("unreviewed")?;
    let lane_a = start(&fixture, "A")?;
    let reviewed_a = commit(&lane_a, "a.txt", "a\n", "feat(A): add a.txt")?;
    let _late = commit(&lane_a, "late.txt", "late\n", "feat(A): work after review")?;

    let queue = queue_of(
        vec![candidate("A", &reviewed_a, &[])?],
        ConflictPolicy::merge(),
    )?;
    let mut lander = CoordinatorLander::discover(&fixture.coord)?;
    let mut runner = RecordingRunner::new();
    let run = queue.drain(&mut lander, &mut runner);

    assert!(run.completions.is_empty(), "unreviewed work landed");
    match &run.handoffs[0] {
        Handoff::Refused { item, detail } => {
            assert_eq!(*item, lane("A")?);
            assert!(
                detail.contains("after the reviewed commit"),
                "the refusal did not name the defect: {detail}"
            );
        }
        other => return Err(format!("unreviewed work was not refused: {other:?}").into()),
    }
    let head = support::git_ok(&fixture.coord, &["rev-parse", integration_branch()])?;
    let main = support::git_ok(&fixture.root, &["rev-parse", "main"])?;
    assert_eq!(head, main, "replen/dev moved for unreviewed work");
    assert!(lane_a.path().exists());
    Ok(())
}

#[test]
fn the_full_gate_sees_the_integrated_tree() -> Fallible {
    let fixture = fixture("integrated-gate")?;
    let lane_a = start(&fixture, "A")?;
    let reviewed_a = commit(&lane_a, "a.txt", "a\n", "feat(A): add a.txt")?;
    let lane_b = start(&fixture, "B")?;
    let reviewed_b = commit(&lane_b, "b.txt", "b\n", "feat(B): add b.txt")?;

    let queue = queue_of(
        vec![
            candidate("A", &reviewed_a, &[])?,
            candidate("B", &reviewed_b, &[])?,
        ],
        ConflictPolicy::merge(),
    )?;
    let mut lander = CoordinatorLander::discover(&fixture.coord)?;
    let mut runner = RecordingRunner::new();
    let run = queue.drain(&mut lander, &mut runner);
    assert!(run.tree_is_green(), "{run:?}");

    let shared = runner.shared();
    assert_eq!(
        shared.len(),
        2,
        "the shared gate did not run after each land"
    );
    assert_eq!(shared[0].at, fixture.coord);
    assert!(shared[0].a, "A's shared gate did not see A's file");
    assert!(!shared[0].b, "A's shared gate saw B's file before B landed");
    assert_eq!(shared[1].at, fixture.coord);
    assert!(shared[1].a, "B's shared gate lost A's file");
    assert!(shared[1].b, "B's shared gate did not see B's file");
    Ok(())
}

#[test]
fn a_rebase_policy_is_refused_by_the_lane_adapter() -> Fallible {
    let fixture = fixture("rebase")?;
    let lane_a = start(&fixture, "A")?;
    let reviewed_a = commit(&lane_a, "a.txt", "a\n", "feat(A): add a.txt")?;
    let candidate = candidate("A", &reviewed_a, &[])?;

    let mut lander = CoordinatorLander::discover(&fixture.coord)?;
    match lander.sync(&candidate, &Policy::rebase()) {
        Err(MergeError::RebaseRefused { branch }) => assert_eq!(branch, "replen/dev-A"),
        other => return Err(format!("a rebase policy was not refused: {other:?}").into()),
    }
    let head = support::git_ok(lane_a.path(), &["rev-parse", "HEAD"])?;
    assert_eq!(head, reviewed_a, "the lane moved under a refused policy");
    Ok(())
}

#[test]
fn a_gate_that_cannot_run_is_not_a_pass() -> Fallible {
    struct CannotRun;
    impl Runner for CannotRun {
        fn run(&mut self, _at: &Path, gate: &Gate) -> Result<Completed, MergeError> {
            if gate.label() == "offline" {
                Ok(Completed::exit(2))
            } else {
                Ok(Completed::exit(0))
            }
        }
    }

    let fixture = fixture("cannot-run")?;
    let lane_a = start(&fixture, "A")?;
    let reviewed_a = commit(&lane_a, "a.txt", "a\n", "feat(A): add a.txt")?;
    let queue = queue_of(
        vec![candidate("A", &reviewed_a, &[])?],
        ConflictPolicy::merge(),
    )?;
    let mut lander = CoordinatorLander::discover(&fixture.coord)?;
    let mut runner = CannotRun;
    let run = queue.drain(&mut lander, &mut runner);

    assert!(!run.tree_is_green());
    assert_eq!(run.reopenings.len(), 1);
    assert_eq!(run.reopenings[0].gates[0].result, GateResult::CannotRun);
    assert!(
        lane_a.path().exists(),
        "an unrun gate retired the lane it could not judge"
    );
    Ok(())
}
