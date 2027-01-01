//! Invoking an indexer: the job, its deadline, and its typed degradation.
//!
//! # Why an invocation is data
//!
//! A SCIP index is produced by running somebody else's program over a checkout.
//! That program needs a working directory, an output path, arguments, and a
//! deadline; and the result needs to be recorded against the commit it was built
//! from, or the graph will keep claiming precision over bytes nobody indexed.
//! So the invocation is a value ([`IndexerJob`]) rather than a line of shell in
//! whichever crate needed one, and the four supported indexers are declared
//! once, here, with the arguments their documentation gives.
//!
//! # The degradation is typed, and it is the point
//!
//! An indexer that is not installed is [`ScipError::MissingTool`]. Not an empty
//! index, not an empty success, and not a quiet fall back to the approximate
//! tier that forgets to say so: the caller records that this project's rows are
//! approximate, and the graph never presents a heuristic edge as an exact one.
//! The same rule covers the other three ways an invocation can fail to produce
//! an index: it ran and failed ([`ScipError::Indexer`]), it ran too long
//! ([`ScipError::Timeout`]), or it exited cleanly and wrote nothing
//! ([`ScipError::NoOutput`]).
//!
//! # The output belongs to this run, or it is not an output
//!
//! The failure that looks like success is a file at the output path that this
//! run did not write: an index left by an earlier run over an earlier tree,
//! read after a run that wrote nothing and then recorded against *this* tree's
//! commit. [`IndexerJob::run`] therefore unlinks the output before it spawns the
//! indexer, so the existence check afterwards means "this run wrote it". A stale
//! index that cannot be removed is [`ScipError::Io`], because reading it is the
//! bug this avoids.
//!
//! # Why the deadline kills a process group
//!
//! An indexer is a build tool: `rust-analyzer scip` spawns `cargo`, which spawns
//! rustc. Killing the direct child leaves the grandchild compiling, which is the
//! failure mode that looks fixed and is not. The child is therefore started in
//! its own process group and the deadline signals the group, the same way
//! `replen-kernel` tears a cell down. `std` exposes `process_group` but not
//! `killpg`, so the signal comes from `nix` - a safe wrapper, which keeps the
//! workspace's `unsafe_code = "forbid"` intact.
//!
//! # What is not a clock
//!
//! Nothing here records a timestamp. A [`IndexRecord`] is keyed by the commit and
//! the dirty state, because those are what decide whether the index describes
//! the tree; a wall clock would make two identical runs produce different rows.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::Duration;

use nix::sys::signal::{Signal, killpg};
use nix::unistd::Pid;

use crate::replen_scip::error::ScipError;
use crate::replen_scip::index::ScipIndex;

/// How long a timed-out indexer's waiter is given to reap its child.
///
/// The group has already been signalled, so this is the time it takes the
/// kernel to tear the processes down, not a second deadline for the work. A
/// grandchild that escaped the group (a `setsid` in a build script) can hold the
/// pipe open; the caller is told the index timed out either way rather than
/// waiting on a process nobody is watching.
const REAP: Duration = Duration::from_secs(5);

/// The indexers this build knows how to run.
///
/// Four of the eight languages the extractor covers. Luau has no indexer at all,
/// so it stays on the approximate tier - and [`Indexer::for_language`] answering
/// `None` for it is how a caller finds that out without a table of its own.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum Indexer {
    /// rust-analyzer's `scip` subcommand.
    Rust,
    /// Sourcegraph's C and C++ indexer.
    Cpp,
    /// Sourcegraph's Python indexer.
    Python,
    /// Sourcegraph's TypeScript indexer.
    TypeScript,
}

impl Indexer {
    /// Every indexer this build runs, in declaration order.
    pub const ALL: &'static [Self] = &[Self::Rust, Self::Cpp, Self::Python, Self::TypeScript];

    /// The program's name, which is also how a report names it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Rust => "rust-analyzer",
            Self::Cpp => "scip-clang",
            Self::Python => "scip-python",
            Self::TypeScript => "scip-typescript",
        }
    }

    /// The language tag discovery and the extractor use.
    #[must_use]
    pub const fn language(self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::Cpp => "cpp",
            Self::Python => "python",
            Self::TypeScript => "typescript",
        }
    }

    /// The indexer for a language, when one exists.
    ///
    /// `luau` is deliberately absent: there is no Luau indexer, and a table that
    /// pretended otherwise would be a promise the harness cannot keep. The
    /// caller's answer for Luau is the approximate tier, always.
    #[must_use]
    pub fn for_language(language: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|indexer| indexer.language() == language)
    }

    /// The arguments this indexer's documentation gives, with `output` as the
    /// file to write.
    #[must_use]
    fn arguments(self, directory: &Path, output: &Path) -> Vec<OsString> {
        let mut arguments: Vec<OsString> = Vec::new();
        match self {
            Self::Rust => {
                arguments.push(OsString::from("scip"));
                arguments.push(directory.as_os_str().to_owned());
            }
            Self::Cpp => {
                arguments.push(OsString::from("--compdb-path"));
                arguments.push(directory.join("compile_commands.json").into_os_string());
            }
            Self::Python => {
                arguments.push(OsString::from("index"));
                arguments.push(directory.as_os_str().to_owned());
            }
            Self::TypeScript => {
                arguments.push(OsString::from("index"));
            }
        }
        arguments.push(OsString::from("--output"));
        arguments.push(output.as_os_str().to_owned());
        arguments
    }
}

/// One declared invocation of one indexer.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct IndexerJob {
    indexer: Indexer,
    program: PathBuf,
    arguments: Vec<OsString>,
    directory: PathBuf,
    output: PathBuf,
    timeout: Duration,
}

/// Whether the tree had uncommitted changes when an index was produced.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum TreeState {
    /// The tree was clean.
    Clean,
    /// The tree had uncommitted changes.
    Dirty,
}

impl IndexerJob {
    /// The documented invocation for `indexer`, over `directory`, writing
    /// `output`.
    #[must_use]
    pub fn for_indexer(
        indexer: Indexer,
        directory: impl Into<PathBuf>,
        output: impl Into<PathBuf>,
    ) -> Self {
        let directory = directory.into();
        let output = output.into();
        let arguments = indexer.arguments(&directory, &output);
        Self {
            indexer,
            program: PathBuf::from(indexer.name()),
            arguments,
            directory,
            output,
            timeout: Duration::from_mins(15),
        }
    }

    /// Run a different program, keeping the declared arguments.
    ///
    /// The escape hatch a workspace needs: a pinned toolchain's
    /// `rust-analyzer` is often not the one on `PATH`.
    #[must_use]
    pub fn with_program(mut self, program: impl Into<PathBuf>) -> Self {
        self.program = program.into();
        self
    }

    /// Append an argument.
    #[must_use]
    pub fn with_argument(mut self, argument: impl Into<OsString>) -> Self {
        self.arguments.push(argument.into());
        self
    }

    /// Use a different deadline.
    #[must_use]
    pub const fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Which indexer this is.
    #[must_use]
    pub const fn indexer(&self) -> Indexer {
        self.indexer
    }

    /// The program that will be run.
    #[must_use]
    pub fn program(&self) -> &Path {
        &self.program
    }

    /// The arguments, in order.
    #[must_use]
    pub fn arguments(&self) -> &[OsString] {
        &self.arguments
    }

    /// The working directory.
    #[must_use]
    pub fn directory(&self) -> &Path {
        &self.directory
    }

    /// The file the index will be written to.
    #[must_use]
    pub fn output(&self) -> &Path {
        &self.output
    }

    /// The deadline.
    #[must_use]
    pub const fn timeout(&self) -> Duration {
        self.timeout
    }

    /// Find the program, without running it.
    ///
    /// A path with a separator is taken as a path and checked; a bare name is
    /// looked up on `PATH`. This is what makes "the indexer is not installed" a
    /// typed answer that a test can reach without a process: the degradation is
    /// decided by a lookup, not by a spawn that failed for some other reason.
    ///
    /// # Errors
    ///
    /// Returns [`ScipError::MissingTool`] when nothing executable is found.
    pub fn resolve(&self) -> Result<PathBuf, ScipError> {
        let missing = || ScipError::MissingTool {
            indexer: self.indexer.name(),
            program: self.program.display().to_string(),
        };
        if self.program.components().count() > 1 {
            return if executable(&self.program) {
                Ok(self.program.clone())
            } else {
                Err(missing())
            };
        }
        let Some(path) = std::env::var_os("PATH") else {
            return Err(missing());
        };
        for directory in std::env::split_paths(&path) {
            let candidate = directory.join(&self.program);
            if executable(&candidate) {
                return Ok(candidate);
            }
        }
        Err(missing())
    }

    /// The command this job declares, resolved and ready to spawn.
    ///
    /// # Errors
    ///
    /// Returns [`ScipError::MissingTool`] when the program is not installed.
    pub fn command(&self) -> Result<Command, ScipError> {
        let program = self.resolve()?;
        Ok(self.command_for(&program))
    }

    /// The command for a program this job has already resolved.
    fn command_for(&self, program: &Path) -> Command {
        let mut command = Command::new(program);
        command
            .args(&self.arguments)
            .current_dir(&self.directory)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // Its own group, so the deadline reaches `cargo` and rustc and not
            // only the process this job started.
            .process_group(0);
        command
    }

    /// Run the indexer and read what it wrote.
    ///
    /// # Errors
    ///
    /// Returns [`ScipError::MissingTool`] when the program is not installed,
    /// [`ScipError::Io`] when the output path cannot be cleared, or the program
    /// cannot be started or reaped, [`ScipError::Timeout`] when it outlives the
    /// deadline, [`ScipError::Indexer`] when it exits non-zero,
    /// [`ScipError::NoOutput`] when it exits cleanly and writes nothing, and
    /// everything [`ScipIndex::read`] refuses about the file it wrote.
    pub fn run(&self) -> Result<ScipIndex, ScipError> {
        let program = self.resolve()?;
        // Before the spawn, so that "the output exists" can only mean "this run
        // wrote it". See [`IndexerJob::clear_output`].
        self.clear_output()?;
        let child = self
            .command_for(&program)
            .spawn()
            .map_err(|source| ScipError::Io {
                path: program.clone(),
                source,
            })?;
        let pid = child.id();
        let (sender, receiver) = channel();
        let waiter = std::thread::spawn(move || {
            let outcome = child.wait_with_output();
            let _ = sender.send(outcome);
        });
        let outcome = match receiver.recv_timeout(self.timeout) {
            Ok(outcome) => outcome,
            Err(RecvTimeoutError::Timeout) => {
                kill_group(pid);
                let _ = receiver.recv_timeout(REAP);
                return Err(ScipError::Timeout {
                    indexer: self.indexer.name(),
                    seconds: self.timeout.as_secs(),
                });
            }
            Err(RecvTimeoutError::Disconnected) => {
                return Err(ScipError::Indexer {
                    indexer: self.indexer.name(),
                    detail: String::from("the waiter ended without reporting a status"),
                });
            }
        };
        let _ = waiter.join();
        let output = outcome.map_err(|source| ScipError::Io {
            path: program,
            source,
        })?;
        // The status is checked *before* the output is read, and the ordering is
        // the truncation argument rather than a detail: an indexer that writes a
        // file and then fails is exactly where a partial index comes from, and a
        // reader that looked first would report success over it. The tests below
        // pin the ordering with a program that writes a complete index and exits
        // 1, because a program that writes nothing cannot tell the two orders
        // apart.
        if !output.status.success() {
            return Err(ScipError::Indexer {
                indexer: self.indexer.name(),
                detail: failure(&output),
            });
        }
        if !self.output.exists() {
            return Err(ScipError::NoOutput {
                indexer: self.indexer.name(),
                path: self.output.clone(),
            });
        }
        ScipIndex::read(&self.output)
    }

    /// Remove anything already at the output path, before the indexer runs.
    ///
    /// A file at the output path is not evidence about this run: it is whatever
    /// an earlier run, or a person, left there. Reading it would hand the
    /// importer an index of an older tree under this run's commit, which
    /// [`IndexRecord::is_fresh`] would then call fresh. Unlinking first makes
    /// the existence check afterwards mean what it says.
    ///
    /// # Errors
    ///
    /// Returns [`ScipError::Io`] when something is there and cannot be removed:
    /// a stale index that survives the unlink would be read as this run's, so
    /// that is a refusal rather than a warning.
    fn clear_output(&self) -> Result<(), ScipError> {
        match std::fs::remove_file(&self.output) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(source) => Err(ScipError::Io {
                path: self.output.clone(),
                source,
            }),
        }
    }

    /// The record to keep for an index this job produced.
    ///
    /// `commit` is the commit the index was built from, when the workspace has
    /// one, and `dirty` says whether the tree had uncommitted changes at the
    /// time. Both are recorded rather than inferred: an index whose commit is
    /// unknown cannot be checked against anything, and one built over a dirty
    /// tree is not the index of any commit.
    #[must_use]
    pub fn record(
        &self,
        index: &ScipIndex,
        commit: Option<String>,
        tree: TreeState,
    ) -> IndexRecord {
        IndexRecord {
            indexer: self.indexer,
            version: index.tool().map(|tool| tool.version.clone()),
            commit,
            dirty: matches!(tree, TreeState::Dirty),
        }
    }
}

/// Whether a path is a file this process may execute.
fn executable(path: &Path) -> bool {
    std::fs::metadata(path)
        .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
}

/// Signal a process group to stop.
///
/// Failure is ignored on purpose: the group may already be gone, which is the
/// outcome wanted. The caller reports a timeout either way.
fn kill_group(pid: u32) {
    if let Ok(pid) = i32::try_from(pid) {
        let _ = killpg(Pid::from_raw(pid), Signal::SIGKILL);
    }
}

/// What an indexer said when it failed, for the report.
fn failure(output: &std::process::Output) -> String {
    let text = String::from_utf8_lossy(&output.stderr);
    let text = text.trim();
    if text.is_empty() {
        return format!("it exited with {}", output.status);
    }
    let mut lines: Vec<&str> = text.lines().rev().take(5).collect();
    lines.reverse();
    format!("it exited with {}: {}", output.status, lines.join(" | "))
}

/// What the workspace looked like when an index was produced, and now.
///
/// Two questions with one type, because they are the same question asked at
/// different times: the record answers "what was indexed", and the freshness
/// answers "what is here now". A dirty path is the third state - the tree has
/// uncommitted changes to it - and it is per path because a dirty `README.md`
/// does not make `src/lib.rs`'s index wrong.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Freshness {
    commit: Option<String>,
    dirty: BTreeSet<String>,
}

impl Freshness {
    /// The tree is at `commit`.
    #[must_use]
    pub fn at(commit: impl Into<String>) -> Self {
        Self {
            commit: Some(commit.into()),
            dirty: BTreeSet::new(),
        }
    }

    /// The tree has no commit this build can read.
    ///
    /// Not an error, and not a pass: an index built here can never be shown
    /// fresh, because there is nothing to compare it to.
    #[must_use]
    pub fn unknown() -> Self {
        Self::default()
    }

    /// Record that `path` has uncommitted changes.
    #[must_use]
    pub fn with_dirty(mut self, path: impl Into<String>) -> Self {
        self.dirty.insert(path.into());
        self
    }

    /// The commit, when there is one.
    #[must_use]
    pub fn commit(&self) -> Option<&str> {
        self.commit.as_deref()
    }

    /// The paths with uncommitted changes, in path order.
    pub fn dirty(&self) -> impl Iterator<Item = &str> {
        self.dirty.iter().map(String::as_str)
    }

    /// Whether a path has uncommitted changes.
    #[must_use]
    pub fn is_dirty(&self, path: &str) -> bool {
        self.dirty.contains(path)
    }
}

/// The record of one index: what produced it, and from which tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexRecord {
    /// The indexer that produced it.
    pub indexer: Indexer,
    /// The version the index reports, when it reports one.
    ///
    /// `None` is not "version zero": an index whose `tool_info` is empty cannot
    /// be told apart from one produced by a different build, so the absence is
    /// recorded rather than filled in.
    pub version: Option<String>,
    /// The commit the index was built from, when the workspace had one.
    pub commit: Option<String>,
    /// Whether the tree had uncommitted changes when it was built.
    pub dirty: bool,
}

impl IndexRecord {
    /// The key an index cache is stored under.
    ///
    /// Commit plus dirty state plus indexer, because those three decide whether
    /// two indexes describe the same tree: the same commit indexed by a
    /// different indexer is a different answer, and a dirty tree's index belongs
    /// to no commit at all.
    #[must_use]
    pub fn key(&self) -> String {
        format!(
            "{}:{}:{}:{}",
            self.indexer.name(),
            self.version.as_deref().unwrap_or("-"),
            self.commit.as_deref().unwrap_or("-"),
            if self.dirty { "dirty" } else { "clean" }
        )
    }

    /// Whether this index still describes the tree.
    ///
    /// Three ways to be stale, and all three are refusals rather than guesses: a
    /// different commit, an index built over a dirty tree, or an index with no
    /// commit to compare. What is *not* refused is a dirty path elsewhere in the
    /// tree - the importer skips the dirty documents one at a time and reports
    /// them.
    #[must_use]
    pub fn is_fresh(&self, now: &Freshness) -> bool {
        !self.dirty && self.commit.is_some() && self.commit == now.commit
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A valid SCIP index, in the shape the indexers write it.
    ///
    /// Built here rather than committed as bytes so the fixture is the protocol
    /// messages and not a digest: the point of these tests is what a run does
    /// with a file it did or did not write, and a file the decoder accepts is
    /// what makes that question reachable.
    fn valid_index(version: &str) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        use protobuf::Message;

        let mut metadata = scip::types::Metadata::new();
        metadata.version =
            protobuf::EnumOrUnknown::new(scip::types::ProtocolVersion::UnspecifiedProtocolVersion);
        metadata.project_root = String::from("file:///workspace");
        let mut info = scip::types::ToolInfo::new();
        info.name = String::from("rust-analyzer");
        info.version = version.to_owned();
        metadata.tool_info = protobuf::MessageField::some(info);
        let mut document = scip::types::Document::new();
        document.relative_path = String::from("src/lib.rs");
        document.language = String::from("rust");
        document.position_encoding = protobuf::EnumOrUnknown::new(
            scip::types::PositionEncoding::UTF8CodeUnitOffsetFromLineStart,
        );
        let mut index = scip::types::Index::new();
        index.metadata = protobuf::MessageField::some(metadata);
        index.documents.push(document);
        Ok(index.write_to_bytes()?)
    }

    /// Write an executable `sh` script and return its path.
    ///
    /// A scripted program is the only way to run a job in a test: no test in
    /// this tree may invoke a real indexer, and the two behaviours these tests
    /// need - write a file and then fail, write a file and then succeed - are
    /// not what `/usr/bin/true` and `/usr/bin/false` do. `/bin/sh` is a host
    /// prerequisite the repository already assumes.
    ///
    /// The bytes go through [`crate::replen_testkit::executable::install`], not
    /// `std::fs::write` plus `chmod`: this test binary runs its tests on
    /// several threads and spawns programs from them, and a write descriptor
    /// still open in the process when a sibling thread forks is inherited by
    /// that child and makes the exec fail with `ETXTBSY` until the child
    /// reaches its own exec. `cp` creates the destination as a child and is
    /// reaped before the caller can run it, so this process never holds a
    /// writer on the script at all. That is H8.14: the flake was this exact
    /// fixture, and it is why the helper is shared in `replen-testkit`.
    fn script(
        directory: &crate::replen_testkit::TempDir,
        name: &str,
        body: &str,
    ) -> Result<PathBuf, Box<dyn std::error::Error>> {
        crate::replen_testkit::executable::install(directory, name, body)
    }

    /// A script that copies the index at `index` to the path the job declares,
    /// then exits with `status`.
    ///
    /// The job appends `--output <path>`, so the last argument is the output
    /// path. `$1` is not used for it: the declared arguments come first.
    fn copy_index_script(
        directory: &crate::replen_testkit::TempDir,
        name: &str,
        index: &Path,
        status: u8,
    ) -> Result<PathBuf, Box<dyn std::error::Error>> {
        script(
            directory,
            name,
            &format!(
                "#!/bin/sh\n\
                 # The job appends `--output <path>`: the last argument is where\n\
                 # this run was told to write.\n\
                 for output; do :; done\n\
                 cat '{}' > \"$output\"\n\
                 exit {status}\n",
                index.display()
            ),
        )
    }

    #[test]
    fn a_run_that_fails_after_writing_an_index_is_refused() -> Result<(), Box<dyn std::error::Error>>
    {
        // The truncation argument in `index.rs` rests on the status check
        // happening before the output is read. A program that writes nothing
        // cannot tell the two orders apart - `NoOutput` and `Indexer` differ,
        // but both are refusals and neither depends on a file - so the fixture
        // here writes a complete, decodable index and *then* exits 1. Read
        // first, that file is an `Ok`; read after the status, it is a refusal.
        let directory = crate::replen_testkit::TempDir::new("scip-written-then-failed")?;
        let index = directory.join("valid.scip");
        std::fs::write(&index, valid_index("2026-11-01")?)?;
        let output = directory.join("out.scip");
        let program = copy_index_script(&directory, "writes-then-fails.sh", &index, 1)?;
        let job =
            IndexerJob::for_indexer(Indexer::Rust, directory.path(), &output).with_program(program);

        let error = job.run();
        assert!(
            matches!(&error, Err(ScipError::Indexer { indexer, detail })
                if *indexer == "rust-analyzer" && detail.contains("exited with")),
            "a run that failed after writing an index was not refused: {error:?}"
        );
        // The refusal is about the ordering and not about a program that failed
        // to write: the file is there, and it decodes. If it were read first,
        // this test's subject would be an `Ok`.
        assert!(output.exists(), "the fixture program wrote nothing");
        assert!(
            ScipIndex::read(&output).is_ok(),
            "the fixture index is not one this build would accept"
        );
        Ok(())
    }

    #[test]
    fn a_stale_output_is_not_read_as_this_runs_index() -> Result<(), Box<dyn std::error::Error>> {
        // A valid index already at the output path, and a program that exits
        // cleanly and writes nothing. The file belongs to an earlier run over an
        // earlier tree: reading it would record an index of those bytes against
        // this run's commit, and `IndexRecord::is_fresh` would say yes.
        let directory = crate::replen_testkit::TempDir::new("scip-stale-output")?;
        let output = directory.join("out.scip");
        std::fs::write(&output, valid_index("2020-01-01")?)?;
        let job = IndexerJob::for_indexer(Indexer::Rust, directory.path(), &output)
            .with_program("/usr/bin/true");

        let error = job.run();
        assert!(
            matches!(&error, Err(ScipError::NoOutput { indexer, .. })
                if *indexer == "rust-analyzer"),
            "a stale index was read as this run's: {error:?}"
        );
        assert!(
            !output.exists(),
            "the stale index is still at the output path"
        );
        Ok(())
    }

    #[test]
    fn a_record_is_built_from_the_run_that_produced_the_index()
    -> Result<(), Box<dyn std::error::Error>> {
        // The end-to-end case `record` exists for: a job runs, the index it
        // produced is read, and the record carries the indexer, the version the
        // index reports and the tree the caller indexed. Nothing here is
        // inferred from the job's declaration.
        let directory = crate::replen_testkit::TempDir::new("scip-record")?;
        let index = directory.join("valid.scip");
        std::fs::write(&index, valid_index("2026-11-01")?)?;
        let output = directory.join("out.scip");
        let program = copy_index_script(&directory, "writes.sh", &index, 0)?;
        let job =
            IndexerJob::for_indexer(Indexer::Rust, directory.path(), &output).with_program(program);

        let read = job.run()?;
        assert_eq!(
            read.tool().map(|tool| tool.version.as_str()),
            Some("2026-11-01")
        );
        let record = job.record(&read, Some(String::from("abc")), TreeState::Clean);
        assert_eq!(record.key(), "rust-analyzer:2026-11-01:abc:clean");
        assert!(record.is_fresh(&Freshness::at("abc")));
        assert!(!record.is_fresh(&Freshness::at("def")));
        // A tree that was dirty when it was indexed is the same commit with the
        // state named, and it is never fresh.
        let dirty = job.record(&read, Some(String::from("abc")), TreeState::Dirty);
        assert_eq!(dirty.key(), "rust-analyzer:2026-11-01:abc:dirty");
        assert!(!dirty.is_fresh(&Freshness::at("abc")));
        Ok(())
    }

    #[test]
    fn a_missing_indexer_degrades() -> Result<(), Box<dyn std::error::Error>> {
        // A program name nothing installs. The degradation is decided by the
        // lookup, so this test needs no process and no fixture beyond a path
        // that does not exist.
        let directory = crate::replen_testkit::TempDir::new("scip-missing")?;
        let job =
            IndexerJob::for_indexer(Indexer::Rust, directory.path(), directory.join("x.scip"))
                .with_program("replen-no-such-indexer-anywhere");
        let error = job.resolve();
        assert!(
            matches!(
                &error,
                Err(ScipError::MissingTool { indexer, program })
                    if *indexer == "rust-analyzer"
                        && program == "replen-no-such-indexer-anywhere"
            ),
            "unexpected: {error:?}"
        );
        // The same answer from the runner, and no empty success.
        let error = job.run();
        assert!(
            matches!(error, Err(ScipError::MissingTool { .. })),
            "unexpected: {error:?}"
        );
        Ok(())
    }

    #[test]
    fn an_absent_path_is_missing_too() -> Result<(), Box<dyn std::error::Error>> {
        let directory = crate::replen_testkit::TempDir::new("scip-absent")?;
        let job = IndexerJob::for_indexer(Indexer::Cpp, directory.path(), directory.join("x.scip"))
            .with_program(directory.join("scip-clang"));
        assert!(matches!(job.resolve(), Err(ScipError::MissingTool { .. })));
        Ok(())
    }

    #[test]
    fn a_clean_exit_without_an_index_is_not_a_success() -> Result<(), Box<dyn std::error::Error>> {
        // A program that exits zero and writes nothing stands in for an indexer
        // that was told to write somewhere else. The run is not a success: an
        // empty answer is the one thing this tier must never report.
        let directory = crate::replen_testkit::TempDir::new("scip-empty")?;
        let output = directory.join("never.scip");
        let job = IndexerJob::for_indexer(Indexer::Rust, directory.path(), output)
            .with_program("/usr/bin/true");
        let error = job.run();
        assert!(
            matches!(&error, Err(ScipError::NoOutput { indexer, .. })
                if *indexer == "rust-analyzer"),
            "unexpected: {error:?}"
        );
        Ok(())
    }

    #[test]
    fn a_failing_indexer_is_reported_with_what_it_said() -> Result<(), Box<dyn std::error::Error>> {
        let directory = crate::replen_testkit::TempDir::new("scip-failing")?;
        let job =
            IndexerJob::for_indexer(Indexer::Rust, directory.path(), directory.join("x.scip"))
                .with_program("/usr/bin/false");
        let error = job.run();
        assert!(
            matches!(&error, Err(ScipError::Indexer { indexer, detail })
                if *indexer == "rust-analyzer" && detail.contains("exited with")),
            "unexpected: {error:?}"
        );
        Ok(())
    }

    #[test]
    fn a_job_declares_the_documented_invocation() {
        let job = IndexerJob::for_indexer(Indexer::Rust, "/w", "/w/out.scip");
        let arguments: Vec<String> = job
            .arguments()
            .iter()
            .map(|argument| argument.to_string_lossy().into_owned())
            .collect();
        assert_eq!(arguments, ["scip", "/w", "--output", "/w/out.scip"]);
        assert_eq!(job.program(), Path::new("rust-analyzer"));
        assert_eq!(job.indexer().language(), "rust");
        for indexer in Indexer::ALL {
            let job = IndexerJob::for_indexer(*indexer, "/w", "/w/out.scip");
            assert!(
                job.arguments()
                    .iter()
                    .any(|argument| argument == "--output"),
                "{} declares no output",
                indexer.name()
            );
        }
    }

    #[test]
    fn luau_has_no_indexer() {
        assert_eq!(Indexer::for_language("luau"), None);
        assert_eq!(Indexer::for_language("rust"), Some(Indexer::Rust));
        assert_eq!(Indexer::for_language("cpp"), Some(Indexer::Cpp));
        assert_eq!(Indexer::for_language("python"), Some(Indexer::Python));
        assert_eq!(
            Indexer::for_language("typescript"),
            Some(Indexer::TypeScript)
        );
    }

    #[test]
    fn a_dirty_tree_is_reported_and_never_fresh() {
        let now = Freshness::at("abc").with_dirty("src/a.rs");
        assert!(now.is_dirty("src/a.rs"));
        assert!(!now.is_dirty("src/b.rs"));
        assert_eq!(now.dirty().collect::<Vec<_>>(), ["src/a.rs"]);
        let record = IndexRecord {
            indexer: Indexer::Rust,
            version: Some(String::from("2026-11-01")),
            commit: Some(String::from("abc")),
            dirty: false,
        };
        assert!(record.is_fresh(&now));
        assert!(
            !IndexRecord {
                dirty: true,
                ..record.clone()
            }
            .is_fresh(&now)
        );
        assert!(
            !IndexRecord {
                commit: Some(String::from("def")),
                ..record.clone()
            }
            .is_fresh(&now)
        );
        assert!(
            !IndexRecord {
                commit: None,
                ..record.clone()
            }
            .is_fresh(&now)
        );
        assert!(!record.is_fresh(&Freshness::unknown()));
    }

    #[test]
    fn a_record_is_keyed_by_indexer_commit_and_state() {
        let record = IndexRecord {
            indexer: Indexer::Rust,
            version: Some(String::from("1.0")),
            commit: Some(String::from("abc")),
            dirty: false,
        };
        assert_eq!(record.key(), "rust-analyzer:1.0:abc:clean");
        assert_ne!(
            record.key(),
            IndexRecord {
                dirty: true,
                ..record
            }
            .key()
        );
        assert_eq!(
            IndexRecord {
                indexer: Indexer::Rust,
                version: None,
                commit: None,
                dirty: false
            }
            .key(),
            "rust-analyzer:-:-:clean"
        );
    }
}
