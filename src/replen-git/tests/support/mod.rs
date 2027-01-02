//! Fixtures for the lane tests: a throwaway repository under the approved root.
//!
//! The directory itself is `replen_base::replen_testkit::TempDir`, the one implementation of
//! the fixture root, so the lane tests and every other suite agree on
//! `REPLEN_TEST_TMPDIR` and on the cleanup that raises. A repository is created
//! inside it because these tests need their own git history and must not find
//! the checkout's `.git` by walking up.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use replen_base::replen_core::WORKSPACE_MARKER;

pub use replen_base::replen_testkit::TempDir as Fixture;

/// Build a repository with one commit on `main`.
///
/// The fixture is returned with the repository so the guard outlives the test.
///
/// # Errors
///
/// Returns an error when the fixture directory or git repository cannot be created.
pub fn repository(
    label: &str,
) -> Result<(Fixture, PathBuf), Box<dyn std::error::Error + Send + Sync>> {
    let fixture = Fixture::new(label).map_err(|error| error.to_string())?;
    let root = fixture.join("repo");
    fs::create_dir(&root)?;
    git_ok(&root, &["init", "-b", "main"])?;
    git_ok(&root, &["config", "user.name", "Replen Test"])?;
    git_ok(&root, &["config", "user.email", "test@example.com"])?;
    fs::write(
        root.join(".gitignore"),
        format!("/{WORKSPACE_MARKER}/worktrees/\n"),
    )?;
    fs::write(root.join("README.md"), "a lane fixture\n")?;
    git_ok(&root, &["add", "-A"])?;
    git_ok(&root, &["commit", "-m", "chore: initial fixture"])?;
    Ok((fixture, root))
}

/// Run git at `path` with the host's configuration kept out of it.
///
/// # Errors
///
/// Returns an I/O error when git cannot be spawned.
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
/// Returns an error when git cannot run or exits non-zero.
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
/// Returns an I/O error when git cannot be spawned.
pub fn branch_exists(
    path: &Path,
    branch: &str,
) -> Result<bool, Box<dyn std::error::Error + Send + Sync>> {
    let reference = format!("refs/heads/{branch}");
    let output = git(path, &["show-ref", "--verify", "--quiet", &reference])?;
    Ok(output.status.success())
}
