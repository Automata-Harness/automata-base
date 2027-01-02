//! A throwaway workspace: a fixture vault, repo and skill set.
//!
//! The harness's durable state lives in the marker directory (`SPEC.md`
//! section 3), so a test that touches the filesystem needs a workspace that
//! looks like one and disappears afterwards. [`TempWorkspace`] is that, and it
//! deliberately does not use a temporary-directory crate: the standard library
//! does this in twenty lines, and a dependency that exists to be a dependency
//! is a cost every lane pays.
//!
//! # No clock in the path
//!
//! A directory name is the one piece of a test that cannot be fully
//! deterministic, because two runs must not collide. The usual answer is the
//! wall clock in nanoseconds. This one uses the process id and a counter
//! instead, and retries on `AlreadyExists`: a path that never contains a
//! timestamp is a path that cannot leak one into a golden file, and a test that
//! prints its workspace on failure prints the same shape every run.
//!
//! `REPLEN_TEST_TMPDIR` is honoured, so a machine with a small `/tmp` can point
//! the suite elsewhere. That is host configuration, not host state: nothing in
//! the fixture's *contents* depends on it. [`crate::replen_testkit::tempdir`] owns that
//! resolution, so this crate's two fixtures cannot disagree about where they
//! put their directories.
//!
//! # What the fixture holds
//!
//! | Path | What it is |
//! |---|---|
//! | `vault/`, under the marker | an Obsidian-format vault: frontmatter, headings, a wikilink |
//! | `skills/`, under the marker | one skill, `SKILL.toml` plus its Python entry point |
//! | `repo/` | a small source tree |
//!
//! There is no `workspace.toml`. Its schema belongs to `replen-workspace`, and a
//! fixture that invented one would be a second, wrong copy of it. A test that
//! needs a manifest writes its own through [`TempWorkspace::write`].
//!
//! The `repo/` tree is a directory, not a git repository. Shelling out to `git`
//! from a fixture would make every test that uses it depend on a tool being
//! installed and on the host's git configuration; a test that needs a
//! repository asks for one explicitly.

use core::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::replen_core::WORKSPACE_MARKER;

/// Why a workspace could not be created or read.
#[derive(Debug)]
pub enum WorkspaceError {
    /// A filesystem operation failed.
    Io {
        /// The path.
        path: String,
        /// The message.
        message: String,
    },
    /// The label is not usable in a directory name.
    Label {
        /// The label as given.
        label: String,
    },
    /// The directory could not be created after every attempt.
    Exhausted {
        /// The last path tried.
        path: String,
    },
    /// The file is not UTF-8.
    NotUtf8 {
        /// The path.
        path: String,
    },
}

impl fmt::Display for WorkspaceError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, message } => write!(formatter, "{path}: {message}"),
            Self::Label { label } => write!(
                formatter,
                "label {label:?} must be ASCII letters, digits, dot, dash or underscore"
            ),
            Self::Exhausted { path } => {
                write!(formatter, "could not create a fresh directory at {path}")
            }
            Self::NotUtf8 { path } => write!(formatter, "{path} is not UTF-8"),
        }
    }
}

impl std::error::Error for WorkspaceError {}

/// The process-wide counter that keeps two fixtures in one process apart.
static COUNTER: AtomicU64 = AtomicU64::new(0);

/// How many names a single workspace creation will try.
///
/// The counter alone makes a collision impossible within a process; the retry
/// exists for a stale directory left by a killed run that reused this process
/// id. Eight attempts is far past anything a real collision needs, and a bound
/// is what keeps this from being an unbounded loop.
const ATTEMPTS: u32 = 8;

/// A workspace directory that deletes itself when the test ends.
#[derive(Debug)]
pub struct TempWorkspace {
    root: PathBuf,
    keep: bool,
}

impl TempWorkspace {
    /// An empty workspace named after `label`.
    ///
    /// The label is part of the path, so a failing test says which fixture it
    /// was. It is restricted to ASCII letters, digits, dash and underscore: a
    /// label with a separator in it would silently place the directory
    /// somewhere else.
    ///
    /// # Errors
    ///
    /// [`WorkspaceError::Label`] for an unusable label, [`WorkspaceError::Io`]
    /// when the fixture root or the directory cannot be created, and
    /// [`WorkspaceError::Exhausted`] when every attempt finds an existing
    /// directory.
    pub fn empty(label: &str) -> Result<Self, WorkspaceError> {
        if !is_usable_label(label) {
            return Err(WorkspaceError::Label {
                label: label.to_owned(),
            });
        }
        let base = crate::replen_testkit::tempdir::root().map_err(|error| WorkspaceError::Io {
            path: String::from(crate::replen_testkit::tempdir::SCRATCH),
            message: format!("cannot create the fixture root: {error}"),
        })?;
        let first = COUNTER.fetch_add(u64::from(ATTEMPTS), Ordering::Relaxed);
        create_unique(&base, label, std::process::id(), first)
            .map(|root| Self { root, keep: false })
    }

    /// A workspace with the fixture vault, skills and repo written into it.
    ///
    /// # Errors
    ///
    /// Every error [`TempWorkspace::empty`] reports, plus
    /// [`WorkspaceError::Io`] from [`TempWorkspace::write_fixtures`].
    pub fn fixture(label: &str) -> Result<Self, WorkspaceError> {
        let workspace = Self::empty(label)?;
        workspace.write_fixtures()?;
        Ok(workspace)
    }

    /// Write the fixture tree into an existing workspace.
    ///
    /// Every file is written from a constant in this module, so the fixture is
    /// the same on every machine and its hashes are stable. A test can call
    /// this twice: the second call rewrites the same bytes.
    ///
    /// # Errors
    ///
    /// [`WorkspaceError::Io`] when a fixture file cannot be written.
    pub fn write_fixtures(&self) -> Result<(), WorkspaceError> {
        for (path, contents) in FIXTURES_UNDER_MARKER {
            self.write(&format!("{WORKSPACE_MARKER}/{path}"), contents)?;
        }
        for (path, contents) in FIXTURES_AT_ROOT {
            self.write(path, contents)?;
        }
        Ok(())
    }

    /// The workspace root.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The marker directory, the harness's own.
    #[must_use]
    pub fn ai(&self) -> PathBuf {
        self.root.join(WORKSPACE_MARKER)
    }

    /// The marker directory's `vault/`.
    #[must_use]
    pub fn vault(&self) -> PathBuf {
        self.ai().join("vault")
    }

    /// The marker directory's `skills/`.
    #[must_use]
    pub fn skills(&self) -> PathBuf {
        self.ai().join("skills")
    }

    /// `repo/`, the fixture source tree.
    #[must_use]
    pub fn repo(&self) -> PathBuf {
        self.root.join("repo")
    }

    /// A path relative to the root.
    ///
    /// Rejects an absolute path and one that climbs out of the workspace: a
    /// fixture that writes to `/etc` because a test passed the wrong string is
    /// the accident this whole crate exists to make impossible.
    ///
    /// # Errors
    ///
    /// [`WorkspaceError::Io`] when `relative` is empty, absolute, or contains a
    /// component that climbs out of the workspace.
    pub fn path(&self, relative: &str) -> Result<PathBuf, WorkspaceError> {
        if relative.is_empty() || Path::new(relative).is_absolute() {
            return Err(WorkspaceError::Io {
                path: relative.to_owned(),
                message: String::from("a fixture path must be relative and non-empty"),
            });
        }
        for component in Path::new(relative).components() {
            if matches!(
                component,
                std::path::Component::ParentDir
                    | std::path::Component::RootDir
                    | std::path::Component::Prefix(_)
            ) {
                return Err(WorkspaceError::Io {
                    path: relative.to_owned(),
                    message: String::from("a fixture path may not climb out of the workspace"),
                });
            }
        }
        Ok(self.root.join(relative))
    }

    /// Write `contents` to `relative`, creating parent directories.
    ///
    /// # Errors
    ///
    /// Every error [`TempWorkspace::path`] reports, plus
    /// [`WorkspaceError::Io`] when a parent directory or the file cannot be
    /// written.
    pub fn write(&self, relative: &str, contents: &str) -> Result<PathBuf, WorkspaceError> {
        let path = self.path(relative)?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| WorkspaceError::Io {
                path: parent.display().to_string(),
                message: error.to_string(),
            })?;
        }
        std::fs::write(&path, contents).map_err(|error| WorkspaceError::Io {
            path: path.display().to_string(),
            message: error.to_string(),
        })?;
        Ok(path)
    }

    /// Read `relative` as text.
    ///
    /// # Errors
    ///
    /// Every error [`TempWorkspace::path`] reports, [`WorkspaceError::Io`] when
    /// the file cannot be read, and [`WorkspaceError::NotUtf8`] when its bytes
    /// are not UTF-8.
    pub fn read(&self, relative: &str) -> Result<String, WorkspaceError> {
        let path = self.path(relative)?;
        let bytes = std::fs::read(&path).map_err(|error| WorkspaceError::Io {
            path: path.display().to_string(),
            message: error.to_string(),
        })?;
        String::from_utf8(bytes).map_err(|_| WorkspaceError::NotUtf8 {
            path: path.display().to_string(),
        })
    }

    /// Whether `relative` exists.
    #[must_use]
    pub fn exists(&self, relative: &str) -> bool {
        self.path(relative).is_ok_and(|path| path.exists())
    }

    /// Keep the directory after the test, and return its path.
    ///
    /// For a failure a human has to look at. It is explicit, because a fixture
    /// that leaked by default would fill `/tmp` one lane at a time.
    #[must_use]
    pub fn keep(mut self) -> PathBuf {
        self.keep = true;
        self.root.clone()
    }
}

impl Drop for TempWorkspace {
    fn drop(&mut self) {
        if !self.keep {
            crate::replen_testkit::tempdir::remove(&self.root);
        }
    }
}

/// The path one creation attempt would use.
///
/// Single-sourced with the test that pre-creates a candidate: a test that
/// spelled the format a second time would keep passing after the real name
/// changed.
fn candidate_path(base: &Path, label: &str, pid: u32, unique: u64) -> PathBuf {
    base.join(format!("replen-testkit-{label}-{pid}-{unique}"))
}

/// Try [`ATTEMPTS`] consecutive names, starting at `first`.
///
/// Split out from [`TempWorkspace::empty`] so a test can hand it a base and a
/// known first number. The retry and the bound are loop behaviour, and a loop
/// whose only caller draws from a shared counter cannot be driven to its edge:
/// the test would have to guess which number the next call will take, and a
/// concurrent test could take it first.
fn create_unique(
    base: &Path,
    label: &str,
    pid: u32,
    first: u64,
) -> Result<PathBuf, WorkspaceError> {
    let mut last = base.to_path_buf();
    let attempts = u64::from(ATTEMPTS);
    for offset in 0..attempts {
        let path = candidate_path(base, label, pid, first.saturating_add(offset));
        path.clone_into(&mut last);
        match std::fs::create_dir(&path) {
            Ok(()) => return Ok(path),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => {
                return Err(WorkspaceError::Io {
                    path: path.display().to_string(),
                    message: error.to_string(),
                });
            }
        }
    }
    Err(WorkspaceError::Exhausted {
        path: last.display().to_string(),
    })
}

/// Whether a label can go in a directory name.
///
/// A dot is allowed because work items are named `F0.7`, and a dot cannot
/// escape a directory: the label is one component of the joined path, and a
/// component that happens to contain `..` inside it is still one component.
fn is_usable_label(label: &str) -> bool {
    !label.is_empty()
        && label.len() <= 64
        && label.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_' || byte == b'.'
        })
}

/// The fixture tree under the marker directory: path relative to it, contents.
///
/// A `const` array, not a directory of files next to the crate: a fixture that
/// lives in the source is one the compiler ships and a reviewer reads in the
/// same diff as the test that uses it. The marker's own name is not written
/// here; [`TempWorkspace::write_fixtures`] joins it, so the fixture moves with
/// the constant.
const FIXTURES_UNDER_MARKER: &[(&str, &str)] = &[
    (
        "vault/index.md",
        "---\ntitle: Fixture vault\nstatus: current\n---\n\n# Index\n\n\
         The entry point of the fixture vault. It links to\n\
         [[notes/architecture]] so a link resolver has something to resolve.\n",
    ),
    (
        "vault/notes/architecture.md",
        "---\ntitle: Architecture\nstatus: current\nclaims:\n  - crates/replen-testkit/src/clock.rs\n---\n\n\
         # Architecture\n\n\
         The fake clock is the only clock a test reads.\n\n\
         ## Why\n\n\
         A replay that reads the wall clock yields two states.\n",
    ),
    (
        "skills/greet/SKILL.toml",
        "# A fixture skill. `replen-skills` owns the schema; this file only has to\n\
         # parse as TOML and name itself.\n\
         name = \"greet\"\n\
         description = \"Say hello. A fixture; it does nothing else.\"\n\
         entry = \"main.py\"\n",
    ),
    (
        "skills/greet/main.py",
        "# The fixture skill's entry point.\ndef run(name: str = \"world\") -> str:\n    \
         return f\"hello, {name}\"\n",
    ),
];

/// The fixture tree beside the marker: path relative to the root, contents.
const FIXTURES_AT_ROOT: &[(&str, &str)] = &[
    (
        "repo/README.md",
        "# Fixture repo\n\nA small source tree for tests that need one.\n",
    ),
    (
        "repo/src/lib.rs",
        "//! A fixture library.\n\n\
         /// Add one.\npub fn increment(value: u64) -> u64 {\n    value + 1\n}\n",
    ),
    (
        "repo/src/main.rs",
        "fn main() {\n    println!(\"{}\", fixture::increment(41));\n}\n",
    ),
];

#[cfg(test)]
mod tests {
    use super::{
        ATTEMPTS, COUNTER, TempWorkspace, WorkspaceError, candidate_path, create_unique,
        is_usable_label,
    };
    use crate::replen_core::WORKSPACE_MARKER;
    use std::path::Path;
    use std::sync::atomic::Ordering;

    /// Pre-create `count` candidate directories starting at `first`, and hand
    /// them to guards so a failing assertion does not leak them.
    fn take_candidates(
        base: &Path,
        label: &str,
        pid: u32,
        first: u64,
        count: u64,
    ) -> Result<Vec<TempWorkspace>, Box<dyn std::error::Error>> {
        let mut taken = Vec::new();
        for offset in 0..count {
            let path = candidate_path(base, label, pid, first.saturating_add(offset));
            std::fs::create_dir(&path)?;
            taken.push(TempWorkspace {
                root: path,
                keep: false,
            });
        }
        Ok(taken)
    }

    /// A fixture path under the marker, so the test names no directory.
    fn under_marker(relative: &str) -> String {
        format!("{WORKSPACE_MARKER}/{relative}")
    }

    #[test]
    fn labels_are_restricted() {
        assert!(is_usable_label("clock"));
        assert!(is_usable_label("F0.7-clock_1"));
        assert!(!is_usable_label(""));
        assert!(!is_usable_label("../escape"));
        assert!(!is_usable_label("a/b"));
        assert!(!is_usable_label(&"x".repeat(65)));
    }

    #[test]
    fn a_fixture_workspace_holds_the_three_trees() -> Result<(), Box<dyn std::error::Error>> {
        let workspace = TempWorkspace::fixture("three-trees")?;
        assert!(workspace.exists(&under_marker("vault/index.md")));
        assert!(workspace.exists(&under_marker("skills/greet/SKILL.toml")));
        assert!(workspace.exists("repo/src/lib.rs"));
        let index = workspace.read(&under_marker("vault/index.md"))?;
        assert!(
            index.contains("[[notes/architecture]]"),
            "the wikilink is missing"
        );
        assert_eq!(
            workspace.vault(),
            workspace.root().join(under_marker("vault"))
        );
        assert_eq!(workspace.repo(), workspace.root().join("repo"));
        Ok(())
    }

    #[test]
    fn two_workspaces_do_not_collide() -> Result<(), Box<dyn std::error::Error>> {
        let first = TempWorkspace::empty("collide")?;
        let second = TempWorkspace::empty("collide")?;
        assert_ne!(first.root(), second.root());
        assert!(first.root().is_dir());
        assert!(second.root().is_dir());
        Ok(())
    }

    #[test]
    fn the_path_helpers_refuse_to_escape() -> Result<(), Box<dyn std::error::Error>> {
        let workspace = TempWorkspace::empty("escape")?;
        assert!(workspace.path("/etc/passwd").is_err());
        assert!(workspace.path("../outside").is_err());
        assert!(workspace.path("").is_err());
        assert!(workspace.path("inside/ok.txt").is_ok());
        Ok(())
    }

    #[test]
    fn an_empty_workspace_has_no_fixtures() -> Result<(), Box<dyn std::error::Error>> {
        let workspace = TempWorkspace::empty("no-fixtures")?;
        assert!(!workspace.exists(&under_marker("vault/index.md")));
        workspace.write_fixtures()?;
        assert!(workspace.exists(&under_marker("vault/index.md")));
        Ok(())
    }

    #[test]
    fn dropping_removes_the_tree_and_keep_does_not() -> Result<(), Box<dyn std::error::Error>> {
        let path = {
            let workspace = TempWorkspace::empty("drop")?;
            workspace.root().to_path_buf()
        };
        assert!(!path.exists(), "the directory must be gone after the drop");

        let kept = TempWorkspace::empty("keep")?.keep();
        assert!(kept.is_dir(), "keep must leave the directory in place");
        std::fs::remove_dir_all(&kept)?;
        Ok(())
    }

    #[test]
    fn a_bad_label_is_a_typed_refusal() {
        let error = TempWorkspace::empty("not/a/label").err();
        assert!(
            matches!(error, Some(WorkspaceError::Label { .. })),
            "unexpected: {error:?}"
        );
    }

    /// The retry: a directory a killed run left behind is stepped over, not
    /// returned as an error. Without this test, replacing the `AlreadyExists`
    /// arm with an immediate `return` leaves every test green.
    #[test]
    fn a_stale_candidate_is_retried() -> Result<(), Box<dyn std::error::Error>> {
        let base = crate::replen_testkit::tempdir::root()?;
        let pid = std::process::id();
        let first = COUNTER.fetch_add(u64::from(ATTEMPTS), Ordering::Relaxed);
        let stale = take_candidates(&base, "retry", pid, first, 1)?;

        let created = TempWorkspace {
            root: create_unique(&base, "retry", pid, first)?,
            keep: false,
        };
        assert_eq!(
            created.root(),
            candidate_path(&base, "retry", pid, first.saturating_add(1)),
            "the retry must move past the stale candidate"
        );
        assert!(
            stale
                .first()
                .is_some_and(|workspace| workspace.root().is_dir()),
            "the stale directory is not ours to remove"
        );
        Ok(())
    }

    /// The bound: exactly eight names are tried. Pre-creating all eight and
    /// expecting `Exhausted` pins both directions -- a smaller cap exhausts
    /// before the eighth name (and names a different path), a larger one finds
    /// a free ninth and succeeds.
    #[test]
    fn eight_taken_candidates_are_exhausted() -> Result<(), Box<dyn std::error::Error>> {
        let base = crate::replen_testkit::tempdir::root()?;
        let pid = std::process::id();
        let first = COUNTER.fetch_add(u64::from(ATTEMPTS), Ordering::Relaxed);
        let _taken = take_candidates(&base, "exhausted", pid, first, 8)?;

        let error = create_unique(&base, "exhausted", pid, first).err();
        let expected = candidate_path(&base, "exhausted", pid, first.saturating_add(7));
        assert!(
            matches!(
                error,
                Some(WorkspaceError::Exhausted { ref path })
                    if path == &expected.display().to_string()
            ),
            "the last attempted name must be the eighth, got {error:?}"
        );
        Ok(())
    }

    #[test]
    fn a_non_utf8_file_is_a_typed_refusal() -> Result<(), Box<dyn std::error::Error>> {
        let workspace = TempWorkspace::empty("not-utf8")?;
        let path = workspace.path("binary.bin")?;
        std::fs::write(&path, [0xff_u8, 0xfe, 0x00])?;
        let error = workspace.read("binary.bin").err();
        assert!(
            matches!(error, Some(WorkspaceError::NotUtf8 { ref path }) if path.ends_with("binary.bin")),
            "unexpected: {error:?}"
        );
        Ok(())
    }
}
