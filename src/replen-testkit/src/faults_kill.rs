//! A process killed at a point the test controls, and the fold that reads what
//! it left behind.
//!
//! Three of the item's faults are "a process died in the middle of something":
//! the daemon killed mid-turn, the kernel killed mid-cell, and a delegated child
//! killed before it reported. They share one shape - a process writes part of a
//! fact, the test kills it at a barrier the process itself raises, and a reader
//! folds what survived - so the mechanism lives here once.
//!
//! # What this is, and what it is not
//!
//! This is **not** a second event store. It is the fault injector's witness: two
//! files whose formats are stated in the fixture, plus the fold a recovery path
//! performs over them. The production folds are `replen-store`'s
//! (`Store::replay`) and `replen-session`'s (`Session::resume`), and their tests
//! already prove the real thing: `crates/replen-store/tests/crash.rs` kills a
//! process mid-append and `crates/replen-session/src/session.rs` folds a log a dead
//! process left. What those tests do not have is a shared, named way to *cause*
//! the death at a chosen point, and that is what [`Journal`], [`Snapshot`] and
//! [`Recovery`] supply.
//!
//! So the claim proved here is narrower and stated plainly: a process that dies
//! after committing a start and before committing a finish leaves a journal whose
//! fold is a **typed** [`Recovery::Unfinished`], a snapshot whose hash no longer
//! matches is a **typed** [`Recovery::Lost`], and a child that never wrote a
//! report is a **typed** [`Report::Missing`] rather than an empty string a caller
//! could mistake for an answer. In every case the next write succeeds.
//!
//! # Why the barrier is a pipe and not a sleep
//!
//! The child prints one line when it is armed and then blocks on its standard
//! input. The parent's read returns when the line is written and never before,
//! so the kill lands at the injection point on every run. A `sleep` here would be
//! a race with a schedule, and this tree forbids that in code and in a command.
//!
//! # Why the torn tail is written, not raced
//!
//! A kill that lands *inside* a `write(2)` leaves a line with no newline. Causing
//! that by timing a kill is a coin flip, so the test writes the exact byte
//! sequence such a kill leaves and asserts what a reader does with it: report it
//! as torn and ignore it, never parse it as a record. The bytes are the fault;
//! how they came to be is not something the reader can see either.

use std::error::Error;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::replen_testkit::faults::{Expected, Fault, FaultError, Fixture};
use crate::replen_testkit::hash::fnv1a_64;

/// The journal's first line, so a file that is not a journal is refused by name.
pub const JOURNAL_HEADER: &str = "AIHJRNL1";

/// The snapshot's first line.
pub const SNAPSHOT_HEADER: &str = "AIHSNAP1";

/// One fact a process committed before it died.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct TurnRecord {
    /// The kind, `start` or `finish` in these fixtures.
    pub kind: String,
    /// The position it was written at, counting from one.
    pub seq: u64,
}

/// An append-only file a dying process leaves behind.
#[derive(Clone, Debug)]
pub struct Journal {
    path: PathBuf,
}

impl Journal {
    /// Open (creating) the journal at `path`.
    ///
    /// # Errors
    ///
    /// Returns the operating system's reason when the file cannot be created or
    /// its header cannot be written.
    pub fn create(path: &Path) -> Result<Self, Box<dyn Error>> {
        let mut file = File::options()
            .create(true)
            .write(true)
            .truncate(true)
            .open(path)?;
        writeln!(file, "{JOURNAL_HEADER}")?;
        file.sync_all()?;
        Ok(Self {
            path: path.to_path_buf(),
        })
    }

    /// A journal that is already on disk.
    #[must_use]
    pub fn at(path: &Path) -> Self {
        Self {
            path: path.to_path_buf(),
        }
    }

    /// The file.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Truncate a torn tail so the next record can be appended.
    ///
    /// An append-only log whose last line has no newline cannot take another
    /// record: appending would concatenate the two into one line nobody wrote.
    /// So the repair is a truncation to the last complete line, and it is a
    /// separate, named step rather than something `append` does silently -
    /// `append` refuses while the tail is torn, and this is the caller saying it
    /// has folded the tear and chosen to drop the partial write.
    ///
    /// # Errors
    ///
    /// Returns the operating system's reason when the file cannot be read or
    /// written, and the fold's own error when the file is not a journal.
    pub fn repair(&self) -> Result<(), Box<dyn Error>> {
        let text = std::fs::read_to_string(&self.path)?;
        let Some(last_newline) = text.rfind('\n') else {
            return Err(format!("{} has no complete line", self.path.display()).into());
        };
        if last_newline + 1 == text.len() {
            return Ok(());
        }
        let file = File::options().write(true).open(&self.path)?;
        file.set_len(u64::try_from(last_newline + 1)?)?;
        file.sync_all()?;
        Ok(())
    }

    /// Append one record and force it to the device before returning.
    ///
    /// The `sync_all` is the whole point: the record is durable *before* the
    /// caller is told it landed, so a kill after this returns cannot lose it.
    /// That is the property the daemon's turn boundary depends on.
    ///
    /// # Errors
    ///
    /// Returns the operating system's reason when the record cannot be written
    /// or synced, and a refusal when the journal has a torn tail: appending over
    /// one would write a line nobody wrote.
    pub fn append(&self, record: &TurnRecord) -> Result<(), Box<dyn Error>> {
        if let Some(torn) = self.fold()?.torn {
            return Err(format!(
                "the journal ends in the torn record {torn:?}; repair it before appending"
            )
            .into());
        }
        let mut file = File::options().append(true).open(&self.path)?;
        writeln!(file, "{} {}", record.kind, record.seq)?;
        file.sync_all()?;
        Ok(())
    }

    /// Fold the journal: the records that committed, and the torn tail, if any.
    ///
    /// A line with no trailing newline is a write that was cut short. It is
    /// returned as `torn` and **not** as a record, because a reader that parsed it
    /// would be answering from a fact nobody committed.
    ///
    /// # Errors
    ///
    /// Returns the operating system's reason when the file cannot be read, and a
    /// message naming the header when the file is not a journal.
    pub fn fold(&self) -> Result<Fold, Box<dyn Error>> {
        let text = std::fs::read_to_string(&self.path)?;
        let mut lines = text.split_inclusive('\n');
        let header = lines.next().ok_or("the journal is empty")?;
        if header.trim_end_matches('\n') != JOURNAL_HEADER {
            return Err(format!(
                "{} does not start with {JOURNAL_HEADER}",
                self.path.display()
            )
            .into());
        }
        let mut records = Vec::new();
        let mut torn = None;
        for line in lines {
            if !line.ends_with('\n') {
                torn = Some(line.to_owned());
                break;
            }
            let body = line.trim_end_matches('\n');
            let (kind, seq) = body
                .split_once(' ')
                .ok_or_else(|| format!("{body:?} is not a record"))?;
            records.push(TurnRecord {
                kind: kind.to_owned(),
                seq: seq.parse()?,
            });
        }
        Ok(Fold { records, torn })
    }

    /// The recovery this journal's fold calls for.
    ///
    /// A journal whose last record is a `start` with no `finish` is the process
    /// dying mid-turn: the fold names the unfinished call and nothing is invented
    /// to complete it.
    ///
    /// # Errors
    ///
    /// Returns the fold's own error.
    pub fn recovery(&self) -> Result<Recovery, Box<dyn Error>> {
        let fold = self.fold()?;
        let head = fold.records.last().map_or(0, |record| record.seq);
        let unfinished = fold
            .records
            .iter()
            .rev()
            .find(|record| record.kind == "start")
            .filter(|start| {
                !fold
                    .records
                    .iter()
                    .any(|other| other.kind == "finish" && other.seq == start.seq)
            });
        Ok(match unfinished {
            Some(start) => Recovery::Unfinished {
                started: start.seq,
                torn_tail: fold.torn.is_some(),
            },
            None => Recovery::Complete {
                head,
                torn_tail: fold.torn.is_some(),
            },
        })
    }
}

/// What a fold of a journal holds.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Fold {
    /// The records that committed, in order.
    pub records: Vec<TurnRecord>,
    /// The cut-short tail, when the last write never completed.
    pub torn: Option<String>,
}

/// A snapshot of a namespace, with the hash that says whether it is whole.
#[derive(Clone, Debug)]
pub struct Snapshot {
    path: PathBuf,
}

impl Snapshot {
    /// The snapshot at `path`.
    #[must_use]
    pub fn at(path: &Path) -> Self {
        Self {
            path: path.to_path_buf(),
        }
    }

    /// Write a whole snapshot and sync it.
    ///
    /// # Errors
    ///
    /// Returns the operating system's reason when the file cannot be written.
    pub fn write(&self, body: &str) -> Result<(), Box<dyn Error>> {
        let mut file = File::options()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&self.path)?;
        writeln!(file, "{SNAPSHOT_HEADER} {:016x}", fnv1a_64(body.as_bytes()))?;
        file.write_all(body.as_bytes())?;
        file.sync_all()?;
        Ok(())
    }

    /// Write the first `cut` bytes of a snapshot, as a process killed mid-write
    /// leaves it: a header that promises a body the file does not hold.
    ///
    /// # Errors
    ///
    /// Returns the operating system's reason when the file cannot be written, and
    /// refuses a `cut` past the body, which would be a whole snapshot.
    pub fn write_truncated(&self, body: &str, cut: usize) -> Result<(), Box<dyn Error>> {
        if cut >= body.len() {
            return Err(format!("a cut of {cut} is not inside a body of {}", body.len()).into());
        }
        let mut file = File::options()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&self.path)?;
        writeln!(file, "{SNAPSHOT_HEADER} {:016x}", fnv1a_64(body.as_bytes()))?;
        file.write_all(&body.as_bytes()[..cut])?;
        file.sync_all()?;
        Ok(())
    }

    /// The body, if the hash matches; a typed loss if it does not.
    ///
    /// # Errors
    ///
    /// Returns the operating system's reason when the file cannot be read, and a
    /// message naming the header when the file is not a snapshot.
    pub fn restore(&self) -> Result<String, SnapshotError> {
        let bytes = std::fs::read(&self.path).map_err(|source| SnapshotError::Absent {
            path: self.path.clone(),
            source,
        })?;
        let text = String::from_utf8_lossy(&bytes).into_owned();
        let (header, body) = text
            .split_once('\n')
            .ok_or_else(|| SnapshotError::Malformed {
                path: self.path.clone(),
            })?;
        let recorded = header
            .strip_prefix(SNAPSHOT_HEADER)
            .map(str::trim)
            .ok_or_else(|| SnapshotError::Malformed {
                path: self.path.clone(),
            })?;
        let found = fnv1a_64(body.as_bytes());
        let recorded = u64::from_str_radix(recorded, 16).map_err(|_| SnapshotError::Malformed {
            path: self.path.clone(),
        })?;
        if recorded != found {
            return Err(SnapshotError::Checksum {
                path: self.path.clone(),
                recorded,
                found,
            });
        }
        Ok(body.to_owned())
    }
}

/// Why a snapshot could not be restored.
#[derive(Debug)]
pub enum SnapshotError {
    /// There is no snapshot file.
    Absent {
        /// The path that was looked for.
        path: PathBuf,
        /// The operating system's reason.
        source: std::io::Error,
    },
    /// The file is not a snapshot.
    Malformed {
        /// The path that was read.
        path: PathBuf,
    },
    /// The body is not the body the header recorded.
    Checksum {
        /// The path that was read.
        path: PathBuf,
        /// The hash the header promised.
        recorded: u64,
        /// The hash the body has.
        found: u64,
    },
}

impl std::fmt::Display for SnapshotError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Absent { path, source } => {
                write!(
                    formatter,
                    "no namespace snapshot at {}: {source}",
                    path.display()
                )
            }
            Self::Malformed { path } => {
                write!(formatter, "{} is not a namespace snapshot", path.display())
            }
            Self::Checksum {
                path,
                recorded,
                found,
            } => write!(
                formatter,
                "{} records {recorded:016x} and holds {found:016x}: the snapshot is \
                 not whole",
                path.display()
            ),
        }
    }
}

impl Error for SnapshotError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Absent { source, .. } => Some(source),
            Self::Malformed { .. } | Self::Checksum { .. } => None,
        }
    }
}

/// What a recovery path found, and what it owes the caller.
///
/// One variant per shape the item names, and each one is the *typed* answer: a
/// caller matches on it, and no variant can be mistaken for a successful
/// completion.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Recovery {
    /// The log ends at a start with no finish.
    Unfinished {
        /// The position of the start.
        started: u64,
        /// Whether the death also cut a record short.
        torn_tail: bool,
    },
    /// The namespace snapshot is not whole.
    Lost {
        /// Why it is gone, as the snapshot's own error spells it.
        why: String,
    },
    /// Nothing was lost.
    Complete {
        /// The last committed position.
        head: u64,
        /// Whether the death also cut a record short.
        torn_tail: bool,
    },
}

impl Recovery {
    /// The outcome the item allows for this shape.
    #[must_use]
    pub const fn expected(&self) -> Expected {
        match self {
            Self::Unfinished { .. } | Self::Lost { .. } => Expected::Resume,
            // A fold that lost nothing still reports: the caller is told the head
            // and the tear, and neither is inferred from silence.
            Self::Complete { .. } => Expected::Notice,
        }
    }

    /// Whether the recovery says something was lost.
    #[must_use]
    pub const fn is_loss(&self) -> bool {
        matches!(self, Self::Unfinished { .. } | Self::Lost { .. })
    }
}

/// What a delegated child left for its parent.
///
/// Two variants, and the missing one is a *value*: a delegation that answered
/// "nothing" when the child died would be the silent wrong answer the item
/// forbids.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Report {
    /// The child wrote its report.
    Arrived {
        /// The report's text.
        text: String,
    },
    /// The child never wrote one.
    Missing {
        /// The child, by the name its caller gave it.
        child: String,
    },
}

impl Report {
    /// The outcome the item allows: a notice when the report never arrived.
    #[must_use]
    pub const fn expected(&self) -> Expected {
        Expected::Notice
    }

    /// Whether the report is absent.
    #[must_use]
    pub const fn is_missing(&self) -> bool {
        matches!(self, Self::Missing { .. })
    }
}

/// Read a child's report, or say it never arrived.
#[must_use]
pub fn report_of(child: &str, path: &Path) -> Report {
    match std::fs::read_to_string(path) {
        Ok(text) if !text.trim().is_empty() => Report::Arrived { text },
        _ => Report::Missing {
            child: child.to_owned(),
        },
    }
}

/// The environment variable that turns a test binary into one of the children.
pub const CHILD_ENV: &str = "REPLEN_FAULT_CHILD";

/// Which child a spawned test binary runs.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Role {
    /// Append a start, arm, and wait to be killed.
    DaemonMidTurn,
    /// Write half a snapshot, arm, and wait to be killed.
    KernelMidCell,
    /// Arm and wait to be killed, having written no report.
    ChildAgent,
}

impl Role {
    /// The environment value that selects this role.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::DaemonMidTurn => "daemon",
            Self::KernelMidCell => "kernel",
            Self::ChildAgent => "child-agent",
        }
    }

    /// The ignored test entry that runs this role.
    #[must_use]
    pub const fn entry(self) -> &'static str {
        match self {
            Self::DaemonMidTurn => "replen_testkit::faults_kill::tests::daemon_child_entry",
            Self::KernelMidCell => "replen_testkit::faults_kill::tests::kernel_child_entry",
            Self::ChildAgent => "replen_testkit::faults_kill::tests::child_agent_entry",
        }
    }

    /// The fault whose fixture describes this role.
    #[must_use]
    pub const fn fault(self) -> Fault {
        match self {
            Self::DaemonMidTurn => Fault::DaemonKilledMidTurn,
            Self::KernelMidCell => Fault::KernelKilledMidCell,
            Self::ChildAgent => Fault::ChildAgentKilled,
        }
    }
}

/// The fixture for `role`, checked against the catalogue.
///
/// # Errors
///
/// Returns the fixture's own error.
pub fn role_fixture(role: Role) -> Result<Fixture, FaultError> {
    let fixture = Fixture::load(role.fault())?;
    fixture.check(role.fault())?;
    Ok(fixture)
}

#[cfg(test)]
mod tests {
    use super::{
        CHILD_ENV, JOURNAL_HEADER, Journal, Recovery, Report, Role, SNAPSHOT_HEADER, Snapshot,
        SnapshotError, TurnRecord, report_of, role_fixture,
    };
    use crate::replen_testkit::TempDir;
    use crate::replen_testkit::faults::{Child, Expected, SIGKILL};
    use std::error::Error;
    use std::path::Path;

    type Fallible = Result<(), Box<dyn Error>>;

    /// The snapshot body a kernel writes: the names a cell had bound.
    const NAMESPACE: &str = "count=3\npath=/workspace\n";

    /// Spawn this test binary as `role`, pointed at `target`.
    fn spawn(role: Role, target: &Path) -> Result<Child, Box<dyn Error>> {
        let mut command = std::process::Command::new(std::env::current_exe()?);
        command
            .args(["--ignored", "--exact", role.entry()])
            .env(CHILD_ENV, target)
            .env("REPLEN_FAULT_ROLE", role.label());
        Child::spawn(command)
    }

    /// The daemon half: commit a start, arm, wait for the kill.
    #[test]
    #[ignore = "spawned by a_daemon_killed_mid_turn_is_a_typed_unfinished_call"]
    fn daemon_child_entry() -> Fallible {
        let path = std::env::var_os(CHILD_ENV).ok_or("only run as a child")?;
        let journal = Journal::create(Path::new(&path))?;
        journal.append(&TurnRecord {
            kind: String::from("start"),
            seq: 1,
        })?;
        // Committed and durable: the parent's fold must see this record.
        crate::replen_testkit::faults::raise_barrier()?;
        let mut sink = String::new();
        let _ = std::io::stdin().read_line(&mut sink)?;
        Ok(())
    }

    /// The kernel half: write half a snapshot, arm, wait for the kill.
    #[test]
    #[ignore = "spawned by a_kernel_killed_mid_cell_names_the_lost_namespace"]
    fn kernel_child_entry() -> Fallible {
        let path = std::env::var_os(CHILD_ENV).ok_or("only run as a child")?;
        let snapshot = Snapshot::at(Path::new(&path));
        snapshot.write_truncated(NAMESPACE, 8)?;
        crate::replen_testkit::faults::raise_barrier()?;
        let mut sink = String::new();
        let _ = std::io::stdin().read_line(&mut sink)?;
        Ok(())
    }

    /// The delegated-child half: arm, write nothing, wait for the kill.
    #[test]
    #[ignore = "spawned by a_killed_child_agent_is_a_typed_missing_report"]
    fn child_agent_entry() -> Fallible {
        if std::env::var_os(CHILD_ENV).is_none() {
            return Err("only run as a child".into());
        }
        crate::replen_testkit::faults::raise_barrier()?;
        let mut sink = String::new();
        let _ = std::io::stdin().read_line(&mut sink)?;
        Ok(())
    }

    #[test]
    fn a_daemon_killed_mid_turn_is_a_typed_unfinished_call() -> Fallible {
        let fixture = role_fixture(Role::DaemonMidTurn)?;
        assert_eq!(fixture.expected, Expected::Resume);
        assert!(
            fixture.kill_point.is_some(),
            "the fixture must say where the kill lands"
        );

        let directory = TempDir::new("fault-daemon")?;
        let path = directory.join("turn.journal");
        let mut child = spawn(Role::DaemonMidTurn, &path)?;
        child.wait_for_line("armed")?;

        // The witness: the start is on disk *before* the kill, so the record
        // after it is the property and not an artefact of a process that wrote
        // nothing.
        let journal = Journal::at(&path);
        assert_eq!(
            journal.fold()?.records,
            vec![TurnRecord {
                kind: String::from("start"),
                seq: 1
            }]
        );

        child.kill()?;
        assert_eq!(child.wait()?.signal(), Some(SIGKILL));

        // The typed outcome: a resume naming the unfinished call, not an empty
        // transcript and not a completed turn.
        let recovery = journal.recovery()?;
        assert_eq!(
            recovery,
            Recovery::Unfinished {
                started: 1,
                torn_tail: false
            },
            "a turn killed between start and finish must be named, not silently dropped"
        );
        assert!(recovery.is_loss());
        assert_eq!(recovery.expected(), Expected::Resume);

        // The recovery: the next process appends the finish caused by the start,
        // and the fold is complete with both records. A duplicate start here
        // would mean the killed append had committed.
        journal.append(&TurnRecord {
            kind: String::from("finish"),
            seq: 1,
        })?;
        assert_eq!(
            journal.recovery()?,
            Recovery::Complete {
                head: 1,
                torn_tail: false
            }
        );
        assert_eq!(journal.fold()?.records.len(), 2);
        Ok(())
    }

    #[test]
    fn a_kernel_killed_mid_cell_names_the_lost_namespace() -> Fallible {
        let fixture = role_fixture(Role::KernelMidCell)?;
        assert_eq!(fixture.expected, Expected::Resume);

        let directory = TempDir::new("fault-kernel")?;
        let path = directory.join("namespace.snapshot");
        let mut child = spawn(Role::KernelMidCell, &path)?;
        child.wait_for_line("armed")?;

        // The witness: the header promises a whole body and the file holds half
        // of one, which is what a kill inside the write leaves.
        let partial = std::fs::read_to_string(&path)?;
        assert!(partial.starts_with(SNAPSHOT_HEADER));
        assert!(partial.len() < SNAPSHOT_HEADER.len() + 1 + 16 + 1 + NAMESPACE.len());

        child.kill()?;
        assert_eq!(child.wait()?.signal(), Some(SIGKILL));

        // The typed outcome: the snapshot is not whole, and the error says which
        // hashes disagree rather than returning a truncated namespace.
        let error = Snapshot::at(&path).restore().err();
        let recovery = match error {
            Some(SnapshotError::Checksum {
                recorded, found, ..
            }) => {
                assert_ne!(recorded, found);
                Recovery::Lost {
                    why: format!("{recorded:016x} != {found:016x}"),
                }
            }
            other => return Err(format!("expected a checksum loss, got {other:?}").into()),
        };
        assert!(recovery.is_loss());
        assert_eq!(recovery.expected(), Expected::Resume);

        // The recovery: a fresh run writes the whole snapshot, and the next
        // restore returns exactly the namespace the cell had bound.
        let snapshot = Snapshot::at(&path);
        snapshot.write(NAMESPACE)?;
        assert_eq!(snapshot.restore()?, NAMESPACE);
        Ok(())
    }

    #[test]
    fn a_killed_child_agent_is_a_typed_missing_report() -> Fallible {
        let fixture = role_fixture(Role::ChildAgent)?;
        assert_eq!(fixture.expected, Expected::Notice);

        let directory = TempDir::new("fault-child-agent")?;
        let report = directory.join("report.txt");
        let mut child = spawn(Role::ChildAgent, &report)?;
        child.wait_for_line("armed")?;
        child.kill()?;
        assert_eq!(child.wait()?.signal(), Some(SIGKILL));

        // The typed outcome: the parent is told the child never reported. An
        // empty string here would be an answer the child never gave.
        let recovery = report_of("builder-1", &report);
        assert_eq!(
            recovery,
            Report::Missing {
                child: String::from("builder-1")
            }
        );
        assert!(recovery.is_missing());
        assert_eq!(recovery.expected(), Expected::Notice);
        assert!(!report.exists(), "the killed child wrote no report");

        // The recovery: the next child reports, and the parent reads it.
        std::fs::write(&report, "the work is done\n")?;
        let recovered = report_of("builder-1", &report);
        assert_eq!(
            recovered,
            Report::Arrived {
                text: String::from("the work is done\n")
            },
            "the next child's report must be read, got {recovered:?}"
        );
        Ok(())
    }

    #[test]
    fn a_torn_tail_is_reported_and_never_parsed_as_a_record() -> Fallible {
        let directory = TempDir::new("fault-torn")?;
        let path = directory.join("turn.journal");
        let journal = Journal::create(&path)?;
        journal.append(&TurnRecord {
            kind: String::from("start"),
            seq: 1,
        })?;
        journal.append(&TurnRecord {
            kind: String::from("finish"),
            seq: 1,
        })?;

        // The exact bytes a kill inside a `write` leaves: a record with no
        // newline. Written directly because racing a kill against a write is a
        // coin flip, and the reader cannot tell the difference anyway.
        let mut file = std::fs::OpenOptions::new().append(true).open(&path)?;
        std::io::Write::write_all(&mut file, b"start 2")?;
        drop(file);

        let fold = journal.fold()?;
        assert_eq!(fold.records.len(), 2, "a torn tail is not a record");
        assert_eq!(fold.torn.as_deref(), Some("start 2"));
        assert_eq!(
            journal.recovery()?,
            Recovery::Complete {
                head: 1,
                torn_tail: true
            },
            "the committed head is unchanged and the tear is named"
        );

        // The refusal: appending over a torn tail would write a line nobody
        // wrote, so `append` says so instead of concatenating.
        let refused = journal
            .append(&TurnRecord {
                kind: String::from("start"),
                seq: 2,
            })
            .err();
        assert!(
            refused.is_some(),
            "appending over a torn tail must be refused, not silently concatenated"
        );

        // The recovery: repair truncates the partial write, and the next record
        // is read as its own line. A repair that lost the committed records
        // would be worse than the tear.
        journal.repair()?;
        assert_eq!(journal.fold()?.torn, None);
        assert_eq!(journal.fold()?.records.len(), 2);
        journal.append(&TurnRecord {
            kind: String::from("start"),
            seq: 2,
        })?;
        let recovery = journal.recovery()?;
        assert_eq!(
            recovery,
            Recovery::Unfinished {
                started: 2,
                torn_tail: false
            },
            "the repaired journal takes the next record as its own line, got {recovery:?}"
        );
        Ok(())
    }

    #[test]
    fn a_whole_snapshot_restores_and_a_missing_one_is_typed() -> Fallible {
        let directory = TempDir::new("fault-snapshot")?;
        let path = directory.join("namespace.snapshot");
        let snapshot = Snapshot::at(&path);

        // The control for the checksum: the same reader over a whole snapshot
        // returns the body, so the loss above came from the damage and not from a
        // reader that refuses everything.
        snapshot.write(NAMESPACE)?;
        assert_eq!(snapshot.restore()?, NAMESPACE);

        let absent = Snapshot::at(&directory.join("nowhere.snapshot"))
            .restore()
            .err();
        assert!(
            matches!(absent, Some(SnapshotError::Absent { .. })),
            "a missing snapshot is named, got {absent:?}"
        );

        let not_a_snapshot = directory.join("other.bin");
        std::fs::write(&not_a_snapshot, b"nonsense")?;
        let malformed = Snapshot::at(&not_a_snapshot).restore().err();
        assert!(matches!(malformed, Some(SnapshotError::Malformed { .. })));
        Ok(())
    }

    #[test]
    fn a_cut_that_is_not_inside_the_body_is_refused() -> Fallible {
        // The control for `write_truncated`'s guard: the same call with a cut
        // inside the body writes a header and a prefix, and the same call with a
        // cut at or past the end is refused. Without this, the guard is a branch
        // no test has ever taken, and a "truncated" snapshot that was whole would
        // be a snapshot the kernel test could not tell from a kill mid-write.
        let directory = TempDir::new("fault-cut-control")?;
        let inside = directory.join("inside.snapshot");
        Snapshot::at(&inside).write_truncated(NAMESPACE, 8)?;
        let written = std::fs::read_to_string(&inside)?;
        assert!(written.starts_with(SNAPSHOT_HEADER));
        assert_eq!(
            written.len(),
            SNAPSHOT_HEADER.len() + 1 + 16 + 1 + 8,
            "a cut of 8 writes the header and eight bytes of body"
        );

        for cut in [NAMESPACE.len(), NAMESPACE.len() + 1] {
            let path = directory.join(&format!("cut-{cut}.snapshot"));
            let error = Snapshot::at(&path)
                .write_truncated(NAMESPACE, cut)
                .err()
                .map(|error| error.to_string());
            let message = error.ok_or("a cut that is not inside the body is refused")?;
            assert!(
                message.contains(&cut.to_string())
                    && message.contains(&NAMESPACE.len().to_string()),
                "the refusal names the cut and the body length: {message}"
            );
            assert!(!path.exists(), "a refused cut writes no file");
        }
        Ok(())
    }

    #[test]
    fn a_journal_with_no_complete_line_cannot_be_repaired() -> Fallible {
        // The control for `repair`'s other refusal: a file whose every byte is
        // one unfinished write has no last complete line to truncate to, and
        // repair says so rather than leaving a journal that still cannot take a
        // record. The torn-tail test above takes the success path; this is the
        // branch that has no line at all.
        let directory = TempDir::new("fault-repair-control")?;
        let path = directory.join("no-newline.journal");
        std::fs::write(&path, JOURNAL_HEADER.as_bytes())?;
        let error = Journal::at(&path)
            .repair()
            .err()
            .map(|error| error.to_string());
        let message = error.ok_or("a journal with no complete line cannot be repaired")?;
        assert!(
            message.contains("no complete line"),
            "the refusal says what it could not find: {message}"
        );
        assert_eq!(
            std::fs::read(&path)?,
            JOURNAL_HEADER.as_bytes(),
            "a refused repair leaves the file exactly as it was"
        );

        // The control's control: the same file with one newline is repairable.
        std::fs::write(&path, format!("{JOURNAL_HEADER}\nstart 1"))?;
        Journal::at(&path).repair()?;
        assert_eq!(
            std::fs::read_to_string(&path)?,
            format!("{JOURNAL_HEADER}\n")
        );
        Ok(())
    }

    #[test]
    fn a_journal_that_is_not_one_is_refused() -> Fallible {
        let directory = TempDir::new("fault-journal-header")?;
        let path = directory.join("not-a-journal");
        std::fs::write(&path, b"something else\nstart 1\n")?;
        let error = Journal::at(&path)
            .fold()
            .err()
            .map(|error| error.to_string());
        let message = error.ok_or("a file without the header is not a journal")?;
        assert!(
            message.contains(JOURNAL_HEADER),
            "the refusal names the header it looked for: {message}"
        );
        assert_eq!(JOURNAL_HEADER, "AIHJRNL1");
        Ok(())
    }
}
