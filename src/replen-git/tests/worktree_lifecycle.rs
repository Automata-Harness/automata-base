//! The lane lifecycle, end to end against real git repositories.
//!
//! The item's evidence runs this file with the `worktree_lifecycle` filter, so
//! every test here carries that word in its name. The tests use a throwaway
//! repository under the approved fixture root, commit in three worktrees in
//! parallel, and then exercise the two retirement refusals and the frozen
//! reviewer checkout.

mod support;

use std::error::Error;
use std::sync::mpsc;

use replen_base::replen_git::{Coordinator, ItemLane, LaneError, LaneName, Repository};

type Fallible = Result<(), Box<dyn Error + Send + Sync>>;

fn lane(name: &str) -> Result<LaneName, Box<dyn Error + Send + Sync>> {
    Ok(LaneName::new(name)?)
}

/// Bootstrap a fixture repository and return its main root and coordinator
/// worktree.
fn fixture(
    label: &str,
) -> Result<(support::Fixture, std::path::PathBuf, std::path::PathBuf), Box<dyn Error + Send + Sync>>
{
    let (guard, root) = support::repository(label)?;
    let main = Repository::discover(&root)?;
    let integration = main.bootstrap("main")?;
    let coord = integration.path().to_path_buf();
    Ok((guard, root, coord))
}

/// Create the three item lanes, check each is on its branch, and prove a second
/// start is a no-op rather than a second worktree.
fn create_lanes(
    coord: &Coordinator<'_>,
    coord_repo: &Repository,
    names: &[LaneName],
) -> Result<Vec<ItemLane>, Box<dyn Error + Send + Sync>> {
    let mut lanes = Vec::new();
    for name in names {
        lanes.push(coord.start(name)?);
    }
    for lane in &lanes {
        assert!(
            lane.path().exists(),
            "{} was not created",
            lane.path().display()
        );
        assert_eq!(
            coord_repo.current_branch(lane.path())?.as_deref(),
            Some(lane.branch()),
            "{} is not on its branch",
            lane.path().display()
        );
    }
    assert_eq!(
        coord_repo.worktrees()?.len(),
        5,
        "the main worktree, the coordinator and three item worktrees"
    );
    let again = coord.start(&names[0])?;
    assert_eq!(again, lanes[0]);
    assert_eq!(coord_repo.worktrees()?.len(), 5);
    Ok(lanes)
}

/// Commit one file in each lane, in parallel, and return the heads in lane
/// order.
fn commit_in_parallel(lanes: &[ItemLane]) -> Result<Vec<String>, Box<dyn Error + Send + Sync>> {
    let (sender, receiver) = mpsc::channel();
    std::thread::scope(|scope| {
        for lane in lanes {
            let lane = lane.clone();
            let sender = sender.clone();
            scope.spawn(move || {
                let result = (|| -> Result<String, Box<dyn Error + Send + Sync>> {
                    let file = lane.path().join(format!("{}.txt", lane.name()));
                    std::fs::write(&file, lane.branch())?;
                    support::git_ok(lane.path(), &["add", "."])?;
                    support::git_ok(
                        lane.path(),
                        &["commit", "-m", &format!("test: add {}", lane.name())],
                    )?;
                    support::git_ok(lane.path(), &["rev-parse", "HEAD"])
                })();
                let _ = sender.send(result);
            });
        }
    });
    drop(sender);
    let mut heads = Vec::new();
    for _ in lanes {
        heads.push(receiver.recv()??);
    }
    Ok(heads)
}

/// A dirty coordinator worktree refuses the merge: git would carry the
/// unrelated change into the merge commit.
fn assert_dirty_coordinator_refuses_merge(
    coord: &Coordinator<'_>,
    coord_path: &std::path::Path,
) -> Fallible {
    std::fs::write(coord_path.join("scratch.txt"), b"coordinator scratch")?;
    match coord.merge("replen/dev-A6.6", "chore(lane): merge A6.6") {
        Err(LaneError::DirtyWorktree { path, .. }) => {
            assert_eq!(path.as_path(), coord_path);
        }
        other => return Err(format!("unexpected merge result: {other:?}").into()),
    }
    std::fs::remove_file(coord_path.join("scratch.txt"))?;
    Ok(())
}

#[test]
fn worktree_lifecycle() -> Fallible {
    let (_guard, root, coord_path) = fixture("lifecycle")?;
    let coord_repo = Repository::discover(&coord_path)?;
    let coord = coord_repo.coordinator()?;
    assert_eq!(coord.integration()?.branch(), "replen/dev");

    // The main checkout is not the coordinator, so it cannot mint the proof.
    let main = Repository::discover(&root)?;
    assert!(
        matches!(main.coordinator(), Err(LaneError::NotCoordinator { .. })),
        "the main worktree minted a coordinator proof"
    );

    let names = [lane("A6.5")?, lane("A6.6")?, lane("A6.7")?];
    let lanes = create_lanes(&coord, &coord_repo, &names)?;

    // Three commits in parallel, each in its own checkout. The files never
    // cross: a path in one worktree is absent from the others.
    let heads = commit_in_parallel(&lanes)?;
    assert_eq!(heads.len(), 3);
    for (index, head) in heads.iter().enumerate() {
        for other in heads.iter().skip(index + 1) {
            assert_ne!(head, other, "two lanes committed to the same tree");
        }
    }
    assert!(!lanes[1].path().join("A6.5.txt").exists());
    assert!(!lanes[0].path().join("A6.6.txt").exists());

    // A dirty tree is refused by retirement and is not removed.
    std::fs::write(lanes[0].path().join("scratch.txt"), b"dirty")?;
    match coord.retire(&names[0]) {
        Err(LaneError::DirtyWorktree { path, entries }) => {
            assert_eq!(path, lanes[0].path());
            assert!(
                entries.iter().any(|entry| entry.contains("scratch.txt")),
                "the refusal did not name the dirty path: {entries:?}"
            );
        }
        other => return Err(format!("unexpected retirement result: {other:?}").into()),
    }
    assert!(
        lanes[0].path().exists(),
        "a refused retirement removed the lane"
    );
    std::fs::remove_file(lanes[0].path().join("scratch.txt"))?;

    // Clean but unmerged is the other refusal.
    match coord.retire(&names[0]) {
        Err(LaneError::UnmergedBranch { branch, base }) => {
            assert_eq!(branch, "replen/dev-A6.5");
            assert_eq!(base, "replen/dev");
        }
        other => return Err(format!("unexpected retirement result: {other:?}").into()),
    }
    assert!(lanes[0].path().exists());

    // A dirty coordinator worktree refuses the merge.
    assert_dirty_coordinator_refuses_merge(&coord, &coord_path)?;

    // The coordinator merges A6.6 through the proof; an item lane has no such
    // call. Retirement then removes both the worktree and the branch.
    let merge = coord.merge("replen/dev-A6.6", "chore(lane): merge A6.6")?;
    assert!(merge.commit.len() >= 40);
    assert_eq!(
        support::git_ok(&coord_path, &["rev-parse", "HEAD"])?,
        merge.commit
    );
    assert!(
        coord_path.join("A6.6.txt").exists(),
        "the merged lane's file did not land in the coordinator worktree"
    );
    let retired = coord.retire(&names[1])?;
    assert_eq!(retired.branch, "replen/dev-A6.6");
    assert!(!lanes[1].path().exists());
    assert!(!support::branch_exists(&root, "replen/dev-A6.6")?);

    // The reviewer checkout is detached, frozen, at the literal
    // `<item>-review` path and read-only; it is discarded only through the
    // coordinator.
    let review = coord.freeze(&names[2], &heads[2])?;
    let expected = root
        .join(replen_base::replen_git::worktree_directory())
        .join("A6.7-review");
    assert_eq!(
        review.path(),
        expected.as_path(),
        "the reviewer checkout is not at the literal <item>-review path"
    );
    assert!(review.path().ends_with(&expected));
    assert_eq!(review.commit(), heads[2]);
    review.verify()?;

    // Freezing the same commit twice is a no-op, not a second worktree.
    let worktrees_before = coord_repo.worktrees()?.len();
    let second = coord.freeze(&names[2], &heads[2])?;
    assert_eq!(second.path(), review.path());
    assert_eq!(second.commit(), review.commit());
    assert_eq!(
        coord_repo.worktrees()?.len(),
        worktrees_before,
        "a second freeze added a worktree"
    );
    assert!(
        std::fs::write(second.path().join("intruder.txt"), b"nope").is_err(),
        "the reviewer checkout accepted a file write after a second freeze"
    );
    let commit = support::git(
        second.path(),
        &["commit", "--allow-empty", "-m", "test: intruder"],
    )?;
    assert!(
        !commit.status.success(),
        "the reviewer checkout accepted a commit"
    );
    assert_eq!(
        support::git_ok(second.path(), &["rev-parse", "HEAD"])?,
        heads[2]
    );
    coord.discard(&second)?;
    assert!(!second.path().exists());
    Ok(())
}

#[test]
fn worktree_lifecycle_refuses_a_branch_checked_out_twice() -> Fallible {
    let (_guard, root, coord_path) = fixture("branch-twice")?;
    let coord_repo = Repository::discover(&coord_path)?;
    let coord = coord_repo.coordinator()?;

    support::git_ok(&root, &["branch", "replen/dev-A6.8", "replen/dev"])?;
    let elsewhere = root
        .join(replen_base::replen_git::worktree_directory())
        .join("elsewhere");
    std::fs::create_dir_all(
        elsewhere
            .parent()
            .ok_or("the elsewhere path has no parent")?,
    )?;
    let elsewhere_text = elsewhere.to_str().ok_or("the fixture path is not UTF-8")?;
    support::git_ok(
        &root,
        &["worktree", "add", elsewhere_text, "replen/dev-A6.8"],
    )?;

    match coord.start(&lane("A6.8")?) {
        Err(LaneError::BranchCheckedOut { branch, path }) => {
            assert_eq!(branch, "replen/dev-A6.8");
            assert_eq!(path, elsewhere);
        }
        other => return Err(format!("unexpected start result: {other:?}").into()),
    }
    assert!(
        !root
            .join(replen_base::replen_git::worktree_directory())
            .join("A6.8")
            .exists(),
        "a refused start created a second worktree"
    );
    Ok(())
}

#[test]
fn worktree_lifecycle_refuses_retirement_of_a_dirty_tree() -> Fallible {
    let (_guard, _root, coord_path) = fixture("dirty")?;
    let coord_repo = Repository::discover(&coord_path)?;
    let coord = coord_repo.coordinator()?;
    let name = lane("A6.5")?;
    let lane_view = coord.start(&name)?;
    std::fs::write(lane_view.path().join("clean-me.txt"), b"work")?;
    match coord.retire(&name) {
        Err(LaneError::DirtyWorktree { entries, .. }) => {
            assert!(
                entries.iter().any(|entry| entry.contains("clean-me.txt")),
                "the refusal did not name the file: {entries:?}"
            );
        }
        other => return Err(format!("unexpected retirement result: {other:?}").into()),
    }
    assert!(lane_view.path().exists());
    Ok(())
}

#[test]
fn worktree_lifecycle_bootstrap_is_idempotent() -> Fallible {
    let (_guard, root) = support::repository("bootstrap")?;
    let main = Repository::discover(&root)?;
    let first = main.bootstrap("main")?;
    let second = main.bootstrap("main")?;
    assert_eq!(first, second);
    assert_eq!(
        Repository::discover(first.path())?
            .current_branch(first.path())?
            .as_deref(),
        Some("replen/dev")
    );
    Ok(())
}

#[test]
fn worktree_lifecycle_reports_a_conflict_without_resolving_it() -> Fallible {
    let (_guard, _root, coord_path) = fixture("conflict")?;
    let coord_repo = Repository::discover(&coord_path)?;
    let coord = coord_repo.coordinator()?;
    let first = coord.start(&lane("A6.5")?)?;
    let second = coord.start(&lane("A6.6")?)?;

    std::fs::write(first.path().join("README.md"), "from A6.5\n")?;
    support::git_ok(first.path(), &["add", "README.md"])?;
    support::git_ok(
        first.path(),
        &["commit", "-m", "test: a6.5 edits the readme"],
    )?;
    std::fs::write(second.path().join("README.md"), "from A6.6\n")?;
    support::git_ok(second.path(), &["add", "README.md"])?;
    support::git_ok(
        second.path(),
        &["commit", "-m", "test: a6.6 edits the readme"],
    )?;

    coord.merge("replen/dev-A6.6", "chore(lane): merge A6.6")?;
    match coord.merge("replen/dev-A6.5", "chore(lane): merge A6.5") {
        Err(LaneError::MergeConflict {
            branch,
            paths,
            total,
        }) => {
            assert_eq!(branch, "replen/dev-A6.5");
            assert_eq!(total, 1);
            assert!(paths.iter().any(|path| path == "README.md"), "{paths:?}");
        }
        other => return Err(format!("unexpected conflict result: {other:?}").into()),
    }
    // The conflict is a state, not a failure the crate cleans up: A6.14 owns
    // the resolution and its evidence, and the merge is still in progress.
    support::git_ok(&coord_path, &["rev-parse", "--verify", "MERGE_HEAD"])?;
    support::git_ok(&coord_path, &["merge", "--abort"])?;
    Ok(())
}

#[test]
fn worktree_lifecycle_reports_the_full_conflict_count() -> Fallible {
    let (_guard, _root, coord_path) = fixture("conflict-count")?;
    let coord_repo = Repository::discover(&coord_path)?;
    let coord = coord_repo.coordinator()?;
    let first = coord.start(&lane("A6.5")?)?;
    let second = coord.start(&lane("A6.6")?)?;
    for index in 0..6 {
        let name = format!("f{index}.txt");
        std::fs::write(first.path().join(&name), format!("from A6.5 {index}\n"))?;
        std::fs::write(second.path().join(&name), format!("from A6.6 {index}\n"))?;
    }
    support::git_ok(first.path(), &["add", "."])?;
    support::git_ok(first.path(), &["commit", "-m", "test: six files from a6.5"])?;
    support::git_ok(second.path(), &["add", "."])?;
    support::git_ok(
        second.path(),
        &["commit", "-m", "test: six files from a6.6"],
    )?;

    coord.merge("replen/dev-A6.6", "chore(lane): merge A6.6")?;
    let refusal = coord.merge("replen/dev-A6.5", "chore(lane): merge A6.5");
    let message = refusal
        .as_ref()
        .err()
        .map_or_else(String::new, ToString::to_string);
    match refusal {
        Err(LaneError::MergeConflict {
            branch,
            paths,
            total,
        }) => {
            assert_eq!(branch, "replen/dev-A6.5");
            assert_eq!(total, 6, "the refusal lost the pending paths");
            assert_eq!(paths.len(), 5, "the message cap changed");
            assert!(message.contains("6 unmerged path(s)"), "{message}");
            assert!(message.contains("first 5 shown"), "{message}");
        }
        other => return Err(format!("unexpected conflict result: {other:?}").into()),
    }
    support::git_ok(&coord_path, &["merge", "--abort"])?;
    Ok(())
}
