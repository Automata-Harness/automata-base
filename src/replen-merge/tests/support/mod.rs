//! Fixtures for the merge-queue tests: a throwaway repository and its lanes.
//!
//! The directory is `replen_base::replen_testkit::TempDir`, the one implementation of the
//! fixture root, so the queue tests agree on `REPLEN_TEST_TMPDIR` and on a cleanup
//! that raises. A repository is created inside it because these tests need
//! their own history and must not find the checkout's `.git` by walking up.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use replen_base::replen_core::WORKSPACE_MARKER;

pub use replen_base::replen_testkit::TempDir as Fixture;

/// Build a repository with one commit on `main`.
///
/// `regenerate.sh` and `Cargo.lock` are committed here so the mechanical
/// conflict test has a generator both lanes can disagree about.
///
/// # Errors
///
/// Returns git or filesystem errors while building the repository.
pub fn repository(
    label: &str,
) -> Result<(Fixture, PathBuf), Box<dyn std::error::Error + Send + Sync>> {
    let fixture = Fixture::new(label).map_err(|error| error.to_string())?;
    let root = fixture.join("repo");
    fs::create_dir(&root)?;
    git_ok(&root, &["init", "-b", "main"])?;
    git_ok(&root, &["config", "user.name", "fluffy-den"])?;
    git_ok(
        &root,
        &["config", "user.email", "louisquentin.pa.noe@gmail.com"],
    )?;
    fs::write(
        root.join(".gitignore"),
        format!("/{WORKSPACE_MARKER}/worktrees/\n"),
    )?;
    fs::write(root.join("README.md"), "a merge fixture\n")?;
    fs::write(root.join("Cargo.lock"), "initial lock\n")?;
    fs::write(
        root.join("regenerate.sh"),
        "printf 'canonical lock\\n' > Cargo.lock\n",
    )?;
    // The same regeneration, followed by a mode no indexer can read. It makes
    // `git add` fail after a mechanical rule ran, which is the case the abort
    // path exists for.
    fs::write(
        root.join("unindexable.sh"),
        "printf 'canonical lock\\n' > Cargo.lock\nchmod 000 Cargo.lock\n",
    )?;
    git_ok(&root, &["add", "-A"])?;
    git_ok(&root, &["commit", "-m", "chore: initial fixture"])?;
    Ok((fixture, root))
}

/// Run git at `path` with the host's configuration kept out of it.
///
/// # Errors
///
/// Returns the operating system error when git cannot be started.
pub fn git(path: &Path, args: &[&str]) -> io::Result<Output> {
    Command::new("git")
        .arg("-C")
        .arg(path)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C")
        .output()
}

/// Run git at `path`, failing when it does.
///
/// # Errors
///
/// Returns the git command error or the non-zero exit status.
pub fn git_ok(
    path: &Path,
    args: &[&str],
) -> Result<String, Box<dyn std::error::Error + Send + Sync>> {
    let output = git(path, args)?;
    if !output.status.success() {
        return Err(format!(
            "git {} at {} failed: {}",
            args.join(" "),
            path.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        )
        .into());
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

/// Whether a local branch exists.
///
/// # Errors
///
/// Returns the git command error.
pub fn branch_exists(
    path: &Path,
    branch: &str,
) -> Result<bool, Box<dyn std::error::Error + Send + Sync>> {
    let reference = format!("refs/heads/{branch}");
    let output = git(path, &["show-ref", "--verify", "--quiet", &reference])?;
    Ok(output.status.success())
}
