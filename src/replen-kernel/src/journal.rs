//! The orphan journal: how a kernel that outlived its daemon is found again.
//!
//! A kernel is a child process, and a child does not die because its parent
//! did. A daemon killed with `SIGKILL` leaves a `CPython` interpreter holding a
//! cell's file descriptors, its temporary directory and its process group, and
//! nothing in the next daemon's memory knows it exists. The journal is the
//! record that closes that gap.
//!
//! # What an entry is
//!
//! One line per live kernel: the pid, the pid's *start time* from
//! `/proc/<pid>/stat`, and the group id. The start time is the part that makes
//! the record safe. A pid is reused, so "the journal says 4211" is not a reason
//! to send a signal: it may be a different 4211. A pid plus the kernel's own
//! start time is an identity, and the process that now holds that pid is the
//! same process only if both halves match.
//!
//! # What reconciliation will not do
//!
//! Four refusals, each because the alternative is worse than leaving a kernel
//! running:
//!
//! - **Never its own process.** The daemon writes the journal, so an entry for
//!   the daemon's own pid is a bug in the writer, and killing the writer to fix
//!   a bookkeeping error is not a recovery.
//! - **Never an entry with no start time.** Without it there is no identity,
//!   and a pid alone is not one.
//! - **Never a pid whose start time moved.** That is a different process now.
//! - **Never a signal it cannot send.** A failed kill keeps the entry, so the
//!   next reconciliation tries again rather than forgetting.
//!
//! Reconciliation is deterministic (`SPEC.md` section 4: process teardown is
//! not a model's decision), so it takes a [`Signal`] rather than reaching for
//! `kill` itself: the rule is tested with a recorder, and the syscall is a thin
//! implementation of the same trait.

use std::fmt::Write as _;
use std::fs::{self, File, OpenOptions};
use std::io::ErrorKind;
use std::os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::replen_kernel::process::{self, SignalError};

/// The start time of a process, from `/proc/<pid>/stat`, in clock ticks.
pub type StartTime = u64;

/// A pid plus the identity that makes it safe to signal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct KernelIdentity {
    /// The process id.
    pub pid: u32,
    /// The group id, which is the pid because a spawn makes the child its own
    /// group leader.
    pub pgid: u32,
    /// The process's start time, or `None` when it could not be read.
    pub start_time: Option<StartTime>,
}

impl KernelIdentity {
    /// Read the identity of a live process.
    #[must_use]
    pub fn of(pid: u32) -> Self {
        Self {
            pid,
            pgid: pid,
            start_time: start_time_of(pid),
        }
    }

    /// A line of the journal.
    #[must_use]
    pub fn to_line(self) -> String {
        let start = self
            .start_time
            .map_or_else(|| "-".to_owned(), |t| t.to_string());
        format!("{} {} {}", self.pid, self.pgid, start)
    }

    /// Parse a line of the journal, refusing a line it cannot read.
    ///
    /// # Errors
    ///
    /// Returns [`JournalError::Malformed`] when `line` is not exactly three
    /// whitespace-separated fields, or when the pid or group id is not a
    /// `u32` or the start time is neither `-` nor a `u64`.
    pub fn parse_line(line: &str) -> Result<Self, JournalError> {
        let mut parts = line.split_whitespace();
        let (Some(pid), Some(group), Some(start), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(JournalError::Malformed {
                line: line.to_owned(),
            });
        };
        let pid = pid.parse::<u32>().map_err(|_| JournalError::Malformed {
            line: line.to_owned(),
        })?;
        let group = group.parse::<u32>().map_err(|_| JournalError::Malformed {
            line: line.to_owned(),
        })?;
        let start_time = if start == "-" {
            None
        } else {
            Some(
                start
                    .parse::<StartTime>()
                    .map_err(|_| JournalError::Malformed {
                        line: line.to_owned(),
                    })?,
            )
        };
        Ok(Self {
            pid,
            pgid: group,
            start_time,
        })
    }
}

/// The start time of a process, from field 22 of `/proc/<pid>/stat`.
///
/// The second field is the command in parentheses and may contain spaces and
/// parentheses, so the parse starts after the *last* `)`. `None` when the
/// process is gone or `/proc` does not answer, which reconciliation treats as
/// "no identity" rather than "safe to kill".
#[must_use]
pub fn start_time_of(pid: u32) -> Option<StartTime> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let close = stat.rfind(')')?;
    let rest = stat.get(close + 1..)?;
    // Field 3 is `state` and field 22 is `starttime`, so the 20th token after
    // the command is the start time.
    rest.split_whitespace().nth(19)?.parse().ok()
}

/// What a reconciliation did about one entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReapOutcome {
    /// The identity matched and the group was signalled.
    Signalled,
    /// The process is gone, so the entry is stale.
    Gone,
    /// The pid is held by a different process now.
    Reused {
        /// The start time the journal recorded.
        recorded: StartTime,
        /// The start time the process reports now.
        current: StartTime,
    },
    /// The journal recorded the reconciler itself.
    SelfProcess,
    /// The entry has no start time, so it has no identity.
    UnknownIdentity,
    /// The signal could not be sent.
    Failed(SignalError),
}

impl ReapOutcome {
    /// Whether the entry is finished with, and may leave the journal.
    #[must_use]
    pub const fn is_terminal(&self) -> bool {
        match self {
            Self::Signalled | Self::Gone | Self::Reused { .. } | Self::SelfProcess => true,
            Self::UnknownIdentity | Self::Failed(_) => false,
        }
    }

    /// The word a log line uses.
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Signalled => "signalled",
            Self::Gone => "gone",
            Self::Reused { .. } => "reused",
            Self::SelfProcess => "self",
            Self::UnknownIdentity => "unknown-identity",
            Self::Failed(_) => "failed",
        }
    }
}

/// The journal of kernels this daemon started.
///
/// The journal is a record of processes the next daemon may signal, so its
/// bytes are a decision input. It must live in a directory the cell cannot
/// write - `Kernel::spawn` refuses one inside the workspace for exactly that
/// reason - but "the host chose the directory" is not "nothing can be planted
/// in it": a shared temporary directory, a session root, and a test fixture all
/// have neighbours. The daemon therefore **opens the journal once**, checks
/// that what it opened is a regular file with one name, records its
/// `(st_dev, st_ino)`, and from then on reads and rewrites the inode through
/// that descriptor. A cell that pre-created the name as a symlink is refused by
/// `O_NOFOLLOW`; a hardlink is refused because the inode has a second name; a
/// FIFO is refused before anything reads it, because a read that opened a FIFO
/// would wait for a writer instead of failing. A plant that arrives *after* the
/// open does not change which inode this descriptor reads, and a rewrite checks
/// that the name still resolves to the pinned inode, so the record cannot
/// silently land somewhere the next daemon will never look.
///
/// The identity check is not decoration. `record`, `forget` and `reconcile`
/// all read the current entries and write the survivors, so a name swapped
/// between those two steps used to make the daemon read the cell's forged
/// entries and then write them back where the next daemon would trust them.
///
/// The other half of this type's contract is therefore its location. None of
/// the checks above pins the **bytes**: a process that can write this inode
/// through a path of its own changes what this daemon reads and what the next
/// one reconciles, and the descriptor cannot see it because the identity still
/// matches. `Kernel::spawn` refuses a journal inside the workspace for that
/// reason, and `crate::replen_delegates::process::start` refuses one inside the
/// delegate's root, because the worker's `cwd` is that root. Neither check
/// belongs to this type: the journal cannot know which directory its holder
/// treats as writable.
#[derive(Debug, Clone)]
pub struct OrphanJournal {
    path: PathBuf,
    file: Arc<File>,
    identity: (u64, u64),
}

impl OrphanJournal {
    /// Open a journal file, creating its directory and the file.
    ///
    /// The file is created when it is missing and kept when it exists, because
    /// the journal's whole job is to outlive the daemon that wrote it. Both
    /// cases pin the inode here: a create is `O_NOFOLLOW` and needs no
    /// `O_EXCL`, since an existing regular file is the previous daemon's record
    /// and the checks below are what tell it apart from a plant.
    ///
    /// # Errors
    ///
    /// Returns [`JournalError::Io`] when the directory or the file cannot be
    /// created or opened, [`JournalError::NotAFile`] when what was opened is
    /// not a regular file, and [`JournalError::Linked`] when its inode has more
    /// than one name.
    pub fn open(path: impl Into<PathBuf>) -> Result<Self, JournalError> {
        let path = path.into();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|source| JournalError::Io {
                what: "create the journal directory",
                path: parent.to_path_buf(),
                source,
            })?;
        }
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .mode(0o600)
            .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_CLOEXEC)
            .open(&path)
            .map_err(|source| JournalError::Io {
                what: "open the journal",
                path: path.clone(),
                source,
            })?;
        let metadata = file.metadata().map_err(|source| JournalError::Io {
            what: "stat the journal",
            path: path.clone(),
            source,
        })?;
        if !metadata.file_type().is_file() {
            return Err(JournalError::NotAFile { path });
        }
        if metadata.nlink() != 1 {
            return Err(JournalError::Linked {
                path,
                links: metadata.nlink(),
            });
        }
        Ok(Self {
            path,
            file: Arc::new(file),
            identity: (metadata.dev(), metadata.ino()),
        })
    }

    /// The journal file.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Record a live kernel.
    ///
    /// Appended and flushed before the caller may use the kernel: a kernel that
    /// is serving and not in the journal is a kernel that outlives its daemon
    /// with nobody knowing.
    ///
    /// # Errors
    ///
    /// Returns [`JournalError::Io`] when the journal cannot be read or
    /// rewritten, [`JournalError::Malformed`] when a stored line is not one,
    /// [`JournalError::Replaced`] when the descriptor or the name no longer
    /// holds the inode this journal opened, and [`JournalError::Linked`] when
    /// that inode has gained a second name.
    pub fn record(&self, identity: KernelIdentity) -> Result<(), JournalError> {
        let mut text = self.read()?;
        if let Some(existing) = text.iter_mut().find(|entry| entry.pid == identity.pid) {
            *existing = identity;
        } else {
            text.push(identity);
        }
        self.write(&text)
    }

    /// Forget a kernel that ended.
    ///
    /// # Errors
    ///
    /// Returns [`JournalError::Io`] when the journal cannot be read or
    /// rewritten, [`JournalError::Malformed`] when a stored line is not one,
    /// [`JournalError::Replaced`] when the descriptor or the name no longer
    /// holds the inode this journal opened, and [`JournalError::Linked`] when
    /// that inode has gained a second name.
    pub fn forget(&self, pid: u32) -> Result<(), JournalError> {
        let mut entries = self.read()?;
        entries.retain(|entry| entry.pid != pid);
        self.write(&entries)
    }

    /// Every entry, in pid order.
    ///
    /// # Errors
    ///
    /// Returns [`JournalError::Io`] when the journal cannot be read,
    /// [`JournalError::Malformed`] when a stored line is not one, and
    /// [`JournalError::Replaced`] when the descriptor no longer holds the inode
    /// this journal opened.
    pub fn entries(&self) -> Result<Vec<KernelIdentity>, JournalError> {
        self.read()
    }

    /// Decide what to do about every entry, and signal the ones that match.
    ///
    /// Returns one outcome per entry, in pid order, and leaves the journal
    /// holding only the entries that are not finished with.
    ///
    /// # Errors
    ///
    /// Returns [`JournalError::Io`] when the journal cannot be read or
    /// rewritten, [`JournalError::Malformed`] when a stored line is not one,
    /// [`JournalError::Replaced`] when the descriptor or the name no longer
    /// holds the inode this journal opened, and [`JournalError::Linked`] when
    /// that inode has gained a second name. A signal that fails is not an
    /// error here: it is [`ReapOutcome::Failed`] for its own entry.
    pub fn reconcile(
        &self,
        signal: &dyn Signal,
    ) -> Result<Vec<(KernelIdentity, ReapOutcome)>, JournalError> {
        let entries = self.read()?;
        let mut outcomes = Vec::with_capacity(entries.len());
        let mut keep = Vec::new();
        for entry in entries {
            let outcome = reconcile_one(entry, signal);
            if !outcome.is_terminal() {
                keep.push(entry);
            }
            outcomes.push((entry, outcome));
        }
        self.write(&keep)?;
        Ok(outcomes)
    }

    fn read(&self) -> Result<Vec<KernelIdentity>, JournalError> {
        let text = self.text()?;
        let mut entries = Vec::new();
        for line in text.lines().filter(|line| !line.trim().is_empty()) {
            entries.push(KernelIdentity::parse_line(line)?);
        }
        entries.sort();
        entries.dedup_by_key(|entry| entry.pid);
        Ok(entries)
    }

    /// Every byte the descriptor holds, from the start.
    ///
    /// `pread` rather than `read` because the descriptor is shared: a second
    /// `Kernel` holds a clone of this journal and may record at the same time,
    /// and a shared file offset would make the two reads depend on each other's
    /// position. The identity is checked first, so the bytes are the inode this
    /// daemon pinned and not whatever the name means now.
    fn text(&self) -> Result<String, JournalError> {
        self.check_identity()?;
        let mut bytes = Vec::new();
        let mut buffer = [0u8; 4096];
        let mut offset = 0u64;
        loop {
            let read =
                self.file
                    .read_at(&mut buffer, offset)
                    .map_err(|source| JournalError::Io {
                        what: "read the journal",
                        path: self.path.clone(),
                        source,
                    })?;
            if read == 0 {
                break;
            }
            bytes.extend_from_slice(&buffer[..read]);
            offset += read as u64;
        }
        String::from_utf8(bytes).map_err(|error| JournalError::Io {
            what: "read the journal",
            path: self.path.clone(),
            source: std::io::Error::new(ErrorKind::InvalidData, error),
        })
    }

    fn write(&self, entries: &[KernelIdentity]) -> Result<(), JournalError> {
        self.check_identity()?;
        self.check_name()?;
        let mut text = String::new();
        for entry in entries {
            let _ = writeln!(text, "{}", entry.to_line());
        }
        let mut offset = 0usize;
        while offset < text.len() {
            let written = self
                .file
                .write_at(&text.as_bytes()[offset..], offset as u64)
                .map_err(|source| JournalError::Io {
                    what: "write the journal",
                    path: self.path.clone(),
                    source,
                })?;
            if written == 0 {
                return Err(JournalError::Io {
                    what: "write the journal",
                    path: self.path.clone(),
                    source: std::io::Error::from(ErrorKind::WriteZero),
                });
            }
            offset += written;
        }
        // A shorter set leaves the tail of the longer one behind otherwise, and
        // a journal with a line nobody wrote is the same defect as a forged one.
        self.file
            .set_len(text.len() as u64)
            .map_err(|source| JournalError::Io {
                what: "write the journal",
                path: self.path.clone(),
                source,
            })
    }

    /// The descriptor still names the inode this daemon opened.
    ///
    /// This is the identity half of the rule, and it is what the reads rely on:
    /// the journal is an object, so what it holds is a fact about the object
    /// rather than about the path. A process that replaced the descriptor
    /// itself - nothing in this crate can, which is why the check is a refusal
    /// rather than a repair - is not the same journal.
    fn check_identity(&self) -> Result<(), JournalError> {
        let metadata = self.file.metadata().map_err(|source| JournalError::Io {
            what: "stat the journal descriptor",
            path: self.path.clone(),
            source,
        })?;
        let found = (metadata.dev(), metadata.ino());
        if found != self.identity {
            return Err(JournalError::Replaced {
                path: self.path.clone(),
                expected: self.identity,
                found,
            });
        }
        Ok(())
    }

    /// The name still resolves to the inode this daemon opened, and only to it.
    ///
    /// A rewritten record the next daemon cannot find is worse than a refusal:
    /// the daemon would report the orphans reconciled while the file at the
    /// name is the cell's. The check runs before every rewrite and after no
    /// read, because a swapped name does not make this daemon's own record
    /// wrong - it makes the *next* daemon's wrong, and a rewrite is the moment
    /// this daemon would be writing for it.
    fn check_name(&self) -> Result<(), JournalError> {
        let metadata = fs::symlink_metadata(&self.path).map_err(|source| JournalError::Io {
            what: "stat the journal",
            path: self.path.clone(),
            source,
        })?;
        let found = (metadata.dev(), metadata.ino());
        if !metadata.file_type().is_file() || found != self.identity {
            return Err(JournalError::Replaced {
                path: self.path.clone(),
                expected: self.identity,
                found,
            });
        }
        if metadata.nlink() != 1 {
            return Err(JournalError::Linked {
                path: self.path.clone(),
                links: metadata.nlink(),
            });
        }
        Ok(())
    }
}

fn reconcile_one(entry: KernelIdentity, signal: &dyn Signal) -> ReapOutcome {
    if entry.pid == std::process::id() {
        return ReapOutcome::SelfProcess;
    }
    let Some(recorded) = entry.start_time else {
        return ReapOutcome::UnknownIdentity;
    };
    let Some(current) = start_time_of(entry.pid) else {
        return ReapOutcome::Gone;
    };
    if current != recorded {
        return ReapOutcome::Reused { recorded, current };
    }
    match signal.kill_group(entry.pgid) {
        Ok(()) => ReapOutcome::Signalled,
        Err(error) => ReapOutcome::Failed(error),
    }
}

/// The one thing reconciliation may do to a process.
///
/// A trait rather than a direct call so the rule is testable: a test records
/// the signals it would have sent and asserts that the four refusals never
/// reach this method.
pub trait Signal {
    /// Kill a process group.
    ///
    /// # Errors
    ///
    /// Returns [`SignalError`] with the group id and the system's reason when
    /// the group cannot be signalled.
    fn kill_group(&self, pgid: u32) -> Result<(), SignalError>;
}

/// The real signal: `SIGKILL` to a process group.
#[derive(Debug, Clone, Copy, Default)]
pub struct ProcessGroups;

impl Signal for ProcessGroups {
    fn kill_group(&self, pgid: u32) -> Result<(), SignalError> {
        process::kill_group(pgid)
    }
}

/// Why the journal could not be read or written.
#[derive(Debug)]
pub enum JournalError {
    /// A filesystem call failed.
    Io {
        /// What was being attempted.
        what: &'static str,
        /// The path involved.
        path: PathBuf,
        /// What the system said.
        source: std::io::Error,
    },
    /// A journal line is not three fields.
    Malformed {
        /// The line.
        line: String,
    },
    /// The path is not a regular file, so it cannot hold a journal.
    NotAFile {
        /// The path.
        path: PathBuf,
    },
    /// The file at the path has more than one name.
    ///
    /// A hardlink is a second name for one inode, so a cell holding it can read
    /// the daemon's entries and write forged ones. A journal with two names is
    /// a journal with two writers, and the second is not this daemon.
    Linked {
        /// The path.
        path: PathBuf,
        /// How many names the inode has.
        links: u64,
    },
    /// The path no longer names the inode this daemon opened.
    Replaced {
        /// The path.
        path: PathBuf,
        /// The `(st_dev, st_ino)` the daemon pinned.
        expected: (u64, u64),
        /// What the name resolves to now.
        found: (u64, u64),
    },
}

impl std::fmt::Display for JournalError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io { what, path, source } => {
                write!(f, "{what} at {}: {source}", path.display())
            }
            Self::Malformed { line } => write!(f, "`{line}` is not a journal line"),
            Self::NotAFile { path } => write!(
                f,
                "{} is not a regular file; a journal is a file this daemon creates, \
                 and a FIFO or a directory is a name that cannot hold one",
                path.display()
            ),
            Self::Linked { path, links } => write!(
                f,
                "{} has {links} names; the journal must be the only name for its \
                 inode, because a second name is a second writer",
                path.display()
            ),
            Self::Replaced {
                path,
                expected,
                found,
            } => write!(
                f,
                "{} no longer names the journal this daemon opened (expected \
                 {}:{}, found {}:{})",
                path.display(),
                expected.0,
                expected.1,
                found.0,
                found.1
            ),
        }
    }
}

impl std::error::Error for JournalError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}
