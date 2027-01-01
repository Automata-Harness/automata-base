//! A real merge conflict in a real repository.
//!
//! The fault is not a `MergeError` value a test constructs: it is two branches
//! that changed the same line, a `git merge` that refuses to decide, and the
//! conflict markers git writes into the working tree. The recovery is
//! [`Conflict::abort`], which leaves a clean tree the next commit can use.
//!
//! # Why a real repository
//!
//! The merge queue's recovery path is `replen-merge`'s, and it is exercised there
//! against `replen-git`'s `Repository` in `crates/replen-merge/tests/queue.rs`. What
//! this module supplies is the smallest deterministic way to *make* the
//! conflict, so a test in any crate can produce one without re-deriving the same
//! six git commands. It uses `/usr/bin/git` with `GIT_CONFIG_GLOBAL=/dev/null`,
//! so the host's configuration cannot change what the merge does.
//!
//! # Why the fixture holds the three texts
//!
//! `base.txt`, `ours.txt` and `theirs.txt` are the three versions of one file.
//! The conflict is "both sides changed the same line", and the fixture's three
//! texts are what makes that true: a fixture that changed different lines would
//! merge cleanly and the test would assert a conflict that never happened. The
//! test below proves the three texts really do conflict before it asserts on the
//! conflict git reports.

use std::error::Error;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use crate::replen_testkit::faults::{Expected, Fault, FaultError, Fixture};

/// The git program a fixture repository is built with.
const GIT: &str = "git";

/// Run git in `directory` with the host's configuration kept out of it.
///
/// # Errors
///
/// Returns the operating system's reason when git cannot be started.
pub fn git(directory: &Path, args: &[&str]) -> Result<Output, Box<dyn Error>> {
    Ok(Command::new(GIT)
        .arg("-C")
        .arg(directory)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C")
        .output()?)
}

/// Run git in `directory`, failing when it does.
///
/// # Errors
///
/// Returns git's own stderr when it exits non-zero, which is what makes a broken
/// fixture visible as the command that broke it.
pub fn git_ok(directory: &Path, args: &[&str]) -> Result<String, Box<dyn Error>> {
    let output = git(directory, args)?;
    if !output.status.success() {
        return Err(format!(
            "git {} at {} failed: {}",
            args.join(" "),
            directory.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        )
        .into());
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

/// A conflict the test made, and the way back out of it.
#[derive(Clone, Debug)]
pub struct Conflict {
    /// The repository the conflict is in.
    pub repository: PathBuf,
    /// The path git reports as unmerged.
    pub path: String,
}

impl Conflict {
    /// Build a repository at `directory` whose two branches changed the same
    /// line, merge them, and return the conflict git reported.
    ///
    /// # Errors
    ///
    /// Returns the operating system's reason when a step fails, and an error
    /// naming the step when git exits non-zero or when the merge *succeeded*
    /// (which would mean the fixture is not a conflict).
    pub fn make(
        directory: &Path,
        path: &str,
        base: &str,
        ours: &str,
        theirs: &str,
    ) -> Result<Self, Box<dyn Error>> {
        std::fs::create_dir_all(directory)?;
        git_ok(directory, &["init", "-b", "main"])?;
        git_ok(directory, &["config", "user.name", "fluffy-den"])?;
        git_ok(
            directory,
            &["config", "user.email", "louisquentin.pa.noe@gmail.com"],
        )?;

        std::fs::write(directory.join(path), base)?;
        git_ok(directory, &["add", "-A"])?;
        git_ok(directory, &["commit", "-m", "chore(fixture): the base"])?;

        // Ours: a branch off the base with one line changed.
        git_ok(directory, &["checkout", "-b", "ours"])?;
        std::fs::write(directory.join(path), ours)?;
        git_ok(directory, &["commit", "-am", "feat(fixture): ours"])?;

        // Theirs: the base again, with the same line changed differently.
        git_ok(directory, &["checkout", "main"])?;
        git_ok(directory, &["checkout", "-b", "theirs"])?;
        std::fs::write(directory.join(path), theirs)?;
        git_ok(directory, &["commit", "-am", "feat(fixture): theirs"])?;

        git_ok(directory, &["checkout", "ours"])?;
        let merged = git(directory, &["merge", "theirs"])?;
        if merged.status.success() {
            return Err(format!(
                "the fixture merged cleanly, so it is not the conflict it claims: {}",
                String::from_utf8_lossy(&merged.stdout).trim()
            )
            .into());
        }

        Ok(Self {
            repository: directory.to_path_buf(),
            path: path.to_owned(),
        })
    }

    /// The paths git reports as unmerged, sorted.
    ///
    /// # Errors
    ///
    /// Returns git's own failure when it cannot list the index.
    pub fn unmerged(&self) -> Result<Vec<String>, Box<dyn Error>> {
        let listing = git_ok(
            &self.repository,
            &["diff", "--name-only", "--diff-filter=U"],
        )?;
        let mut paths: Vec<String> = listing
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(str::to_owned)
            .collect();
        paths.sort();
        Ok(paths)
    }

    /// Whether the working tree holds git's conflict markers.
    ///
    /// # Errors
    ///
    /// Returns the operating system's reason when the file cannot be read.
    pub fn has_markers(&self) -> Result<bool, Box<dyn Error>> {
        let contents = std::fs::read_to_string(self.repository.join(&self.path))?;
        Ok(contents.contains("<<<<<<<")
            && contents.contains("=======")
            && contents.contains(">>>>>>>"))
    }

    /// Abort the merge, leaving a tree the next commit can use.
    ///
    /// # Errors
    ///
    /// Returns git's own failure when the abort fails, which leaves the merge
    /// staged and is exactly what the caller must not treat as a clean stop.
    pub fn abort(&self) -> Result<(), Box<dyn Error>> {
        git_ok(&self.repository, &["merge", "--abort"])?;
        Ok(())
    }

    /// The outcome the recovery path owes: a clean stop that names the path.
    #[must_use]
    pub const fn expected(&self) -> Expected {
        Expected::Stop
    }
}

/// The fixture's three texts, as the corpus carries them.
///
/// # Errors
///
/// Returns [`FaultError::MissingFile`] when any of the three is absent, because a
/// conflict fixture missing one of its sides is a conflict with nothing to
/// conflict about.
pub fn texts() -> Result<(Fixture, String, String, String, String), FaultError> {
    let fixture = Fixture::load(Fault::MergeConflict)?;
    fixture.check(Fault::MergeConflict)?;
    let path = fixture.path.clone().ok_or_else(|| FaultError::Malformed {
        path: crate::replen_testkit::faults::fixture_root().join(Fault::MergeConflict.label()),
        message: String::from("merge-conflict must name the path it conflicts on"),
    })?;
    let read = |name: &str| -> Result<String, FaultError> {
        let path = fixture.file(Some(&name.to_owned()))?;
        std::fs::read_to_string(path).map_err(|source| FaultError::Missing {
            path: PathBuf::from(name),
            source,
        })
    };
    let base = read("base.txt")?;
    let ours = read("ours.txt")?;
    let theirs = read("theirs.txt")?;
    Ok((fixture, path, base, ours, theirs))
}

#[cfg(test)]
mod tests {
    use super::{Conflict, texts};
    use crate::replen_testkit::TempDir;
    use crate::replen_testkit::faults::Expected;
    use std::error::Error;

    type Fallible = Result<(), Box<dyn Error>>;

    #[test]
    fn a_real_merge_conflict_is_reported_and_aborted() -> Fallible {
        let (_fixture, path, base, ours, theirs) = texts()?;
        // The three texts must genuinely differ on one line, or the merge is not
        // a conflict and the test below would be asserting on a fixture that
        // cannot produce the fault it names.
        assert_ne!(ours, theirs);
        assert_ne!(ours, base);
        assert_ne!(theirs, base);

        let directory = TempDir::new("fault-merge")?;
        let repository = directory.join("repo");
        let conflict = Conflict::make(&repository, &path, &base, &ours, &theirs)?;

        // The witness: git says the path is unmerged, and the markers are in the
        // file. Both, because a status without markers is a different fault.
        assert_eq!(conflict.unmerged()?, vec![path]);
        assert!(
            conflict.has_markers()?,
            "the working tree must hold git's conflict markers"
        );
        assert_eq!(conflict.expected(), Expected::Stop);

        // The recovery: the abort leaves a clean index and a tree the next
        // commit can use. Asserting only "abort returned Ok" would pass on a
        // repository that was never in a merge.
        conflict.abort()?;
        assert!(conflict.unmerged()?.is_empty(), "the index must be clean");
        assert!(!conflict.has_markers()?);
        let status = super::git_ok(&repository, &["status", "--porcelain"])?;
        assert_eq!(status, "", "the abort must leave a clean tree");
        std::fs::write(repository.join("after.txt"), "after\n")?;
        super::git_ok(&repository, &["add", "-A"])?;
        super::git_ok(&repository, &["commit", "-m", "chore(fixture): after"])?;
        Ok(())
    }

    #[test]
    fn a_fixture_that_merges_cleanly_is_refused() -> Fallible {
        // The control: the same builder with texts that do not conflict must
        // refuse, so the conflict above cannot pass for a fixture that conflicts
        // with itself. The two sides change *different* lines, which git merges
        // without asking.
        let directory = TempDir::new("fault-merge-clean")?;
        let base = "one\ntwo\nthree\nfour\nfive\n";
        let ours = "ONE\ntwo\nthree\nfour\nfive\n";
        let theirs = "one\ntwo\nthree\nfour\nFIVE\n";
        let error = Conflict::make(&directory.join("repo"), "notes.txt", base, ours, theirs)
            .err()
            .map(|error| error.to_string());
        let message = error.ok_or("a merge that succeeds is not a conflict")?;
        assert!(
            message.contains("merged cleanly"),
            "the refusal names what it found: {message}"
        );
        Ok(())
    }
}
