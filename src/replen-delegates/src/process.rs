//! The child process: its environment, its group, its summary and its reap.
//!
//! A delegate is a process, not a function call. This module is the narrow
//! layer that starts one, waits with a deadline, signals the process *group*
//! rather than the leader alone, and records the child in the same orphan
//! journal the `CPython` supervisor uses. The kernel's process layer supplies the
//! group and the journal types; what is added here is the lifecycle a delegate
//! needs and a kernel cell does not: a summary channel, a cancel that reaps,
//! and a `Drop` that never leaves a process behind.
//!
//! # The summary is a file, and it is bounded
//!
//! The child's stdout is redirected to a file before it starts. The parent
//! reads that file only after the process has been reaped, so a child that
//! writes more than a pipe buffer cannot block on a reader that is not there.
//! The file is the summary channel and nothing else; the runtime refuses a
//! summary over [`crate::replen_delegates::SUMMARY_MAX_BYTES`] rather than truncating it, because
//! a truncated report is a report nobody can trust.
//!
//! # No orphan survives the three exits
//!
//! A timeout, a cancellation and a dropped [`ChildProcess`] all end the same
//! way: `SIGKILL` to the group, a `wait` on the leader, and the journal entry
//! removed. The group signal is what reaches a `bash()` grandchild the child
//! started; `Child::kill` would reach only the leader.

use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ExitStatus, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;

use crate::replen_kernel::deadline::Deadline;
use crate::replen_kernel::journal::{KernelIdentity, OrphanJournal};
use crate::replen_kernel::process::{self, EnvPolicy, Launcher, ProcessError, SpawnSpec};

use crate::replen_delegates::error::ChildError;

/// How to start a delegate: the program, its working directory and its logs.
///
/// It wraps [`SpawnSpec`] rather than copying its fields, so the launcher, the
/// environment allowlist and the process-group setup stay one implementation.
/// The only field this type adds is the stdout file that carries the summary.
#[derive(Debug, Clone)]
pub struct ChildSpec {
    spawn: SpawnSpec,
    stdout_log: PathBuf,
    journal: Option<OrphanJournal>,
}

impl ChildSpec {
    /// A spec for `program`, run in `cwd`, with a summary at `stdout_log`.
    ///
    /// The environment starts from [`EnvPolicy::interpreter`], which passes
    /// `PATH`, `HOME`, `TMPDIR`, `LANG` and `LC_ALL` and nothing else. A
    /// provider key or a parent variable is absent by construction, not by an
    /// instruction to the child.
    #[must_use]
    pub fn new(
        program: impl Into<PathBuf>,
        cwd: impl Into<PathBuf>,
        stdout_log: impl Into<PathBuf>,
        stderr_log: impl Into<PathBuf>,
    ) -> Self {
        let mut spawn = SpawnSpec::new(program);
        spawn.cwd = cwd.into();
        spawn.stderr_log = stderr_log.into();
        Self {
            spawn,
            stdout_log: stdout_log.into(),
            journal: None,
        }
    }

    /// Reuse a kernel [`SpawnSpec`] and add the summary file.
    #[must_use]
    pub fn from_spawn(spawn: SpawnSpec, stdout_log: impl Into<PathBuf>) -> Self {
        Self {
            spawn,
            stdout_log: stdout_log.into(),
            journal: None,
        }
    }

    /// Add one argument.
    #[must_use]
    pub fn arg(mut self, arg: impl Into<std::ffi::OsString>) -> Self {
        self.spawn.args.push(arg.into());
        self
    }

    /// Set one environment variable on the child.
    #[must_use]
    pub fn env_var(
        mut self,
        name: impl Into<std::ffi::OsString>,
        value: impl Into<std::ffi::OsString>,
    ) -> Self {
        self.spawn.env_set.push((name.into(), value.into()));
        self
    }

    /// Replace the environment allowlist.
    #[must_use]
    pub fn env(mut self, env: EnvPolicy) -> Self {
        self.spawn.env = env;
        self
    }

    /// Put a launcher in front of the program, such as a sandbox.
    #[must_use]
    pub fn launcher(mut self, launcher: Launcher) -> Self {
        self.spawn.launcher = Some(launcher);
        self
    }

    /// Record the child in `journal` before it serves.
    ///
    /// The journal decides what this host and the next daemon reconcile, so it
    /// must live outside the root the child runs in: [`start`] refuses a
    /// journal whose file is inside that root rather than accepting a record
    /// the worker can rewrite.
    #[must_use]
    pub fn journal(mut self, journal: OrphanJournal) -> Self {
        self.journal = Some(journal);
        self
    }

    /// The kernel spec this delegate starts.
    #[must_use]
    pub const fn spawn_spec(&self) -> &SpawnSpec {
        &self.spawn
    }

    /// Where the child's summary lands.
    #[must_use]
    pub fn stdout_log(&self) -> &Path {
        &self.stdout_log
    }

    /// Where the child's stderr lands.
    #[must_use]
    pub fn stderr_log(&self) -> &Path {
        &self.spawn.stderr_log
    }
}

/// Start a delegate process, in its own process group.
///
/// The child's stdin is a pipe for the brief, its stdout is the summary file,
/// and its stderr is the log the spec names. The start fails before a process
/// exists when the journal is inside the root the child writes or when a log
/// cannot be created, and it kills the process it just started when the orphan
/// journal cannot record it.
///
/// # Errors
///
/// [`ChildError::JournalInRoot`] when the journal is inside the child's root,
/// [`ChildError::Spawn`] when the program cannot start,
/// [`ChildError::Journal`] when the journal cannot record it, and
/// [`ChildError::Io`] when a log or pipe cannot be prepared.
pub fn start(spec: &ChildSpec) -> Result<ChildProcess, ChildError> {
    ensure_journal_outside_root(spec)?;
    let stdout = File::create(&spec.stdout_log).map_err(|source| ChildError::Io {
        what: "create the delegate summary file",
        path: spec.stdout_log.clone(),
        source,
    })?;
    let mut command = spec
        .spawn
        .command()
        .map_err(|source| ChildError::Spawn { source })?;
    command.stdin(Stdio::piped()).stdout(Stdio::from(stdout));
    let mut child = command.spawn().map_err(|source| ChildError::Spawn {
        source: ProcessError::Io {
            what: "spawn the delegate",
            path: spec.spawn.program.clone(),
            source,
        },
    })?;
    let pid = child.id();
    let Some(stdin) = child.stdin.take() else {
        let _ = process::kill_group(pid);
        let _ = child.wait();
        return Err(ChildError::Io {
            what: "take the delegate's stdin",
            path: spec.stdout_log.clone(),
            source: io::Error::other("the child has no stdin pipe"),
        });
    };
    if let Some(journal) = &spec.journal
        && let Err(source) = journal.record(KernelIdentity::of(pid))
    {
        let _ = process::kill_group(pid);
        let _ = child.wait();
        return Err(ChildError::Journal { source });
    }
    Ok(ChildProcess {
        child: Some(child),
        stdin: Some(stdin),
        pid,
        pgid: pid,
        stdout_log: spec.stdout_log.clone(),
        stderr_log: spec.spawn.stderr_log.clone(),
        journal: spec.journal.clone(),
        status: None,
    })
}

/// Refuse a journal whose file is inside the root the child's worker writes.
///
/// A delegate's `cwd` is the root its worker inherits and can write. An
/// [`OrphanJournal`] pins the inode and the name, not the bytes, so a worker
/// that writes the file through a path in its own root changes what this host
/// and the next daemon read, and the identity check cannot see the difference
/// because the identity still matches. The journal is a record about processes,
/// so its content is a decision input; a directory the worker can write must
/// not hold it. The paths are canonicalized so a symlinked parent cannot
/// smuggle one in.
fn ensure_journal_outside_root(spec: &ChildSpec) -> Result<(), ChildError> {
    let Some(journal) = &spec.journal else {
        return Ok(());
    };
    let root = spec
        .spawn
        .cwd
        .canonicalize()
        .unwrap_or_else(|_| spec.spawn.cwd.clone());
    let path = journal.path();
    let resolved = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    if resolved.starts_with(&root) || path.starts_with(&root) {
        return Err(ChildError::JournalInRoot {
            path: resolved,
            root,
        });
    }
    Ok(())
}

/// A running delegate: its process, its pipes and the journal entry.
#[derive(Debug)]
pub struct ChildProcess {
    child: Option<Child>,
    stdin: Option<ChildStdin>,
    pid: u32,
    pgid: u32,
    stdout_log: PathBuf,
    stderr_log: PathBuf,
    journal: Option<OrphanJournal>,
    status: Option<ExitStatus>,
}

impl ChildProcess {
    /// The child's process id, which is also its process group id.
    #[must_use]
    pub const fn pid(&self) -> u32 {
        self.pid
    }

    /// Write the brief to the child and close its stdin.
    ///
    /// A broken pipe is not an error here: the child may have exited before it
    /// read, and [`Self::wait`] is where that exit becomes a typed crash. Any
    /// other write failure is a refusal, because the child would otherwise run
    /// with a context it never received.
    ///
    /// # Errors
    ///
    /// [`ChildError::BriefNotDelivered`] when the brief was already delivered
    /// or the pipe refused it for a reason other than the child exiting.
    pub fn deliver(&mut self, text: &str) -> Result<(), ChildError> {
        let Some(mut stdin) = self.stdin.take() else {
            return Err(ChildError::BriefNotDelivered {
                source: io::Error::other("the brief was already delivered"),
            });
        };
        match stdin
            .write_all(text.as_bytes())
            .and_then(|()| stdin.flush())
        {
            Ok(()) => Ok(()),
            Err(source) if source.kind() == io::ErrorKind::BrokenPipe => Ok(()),
            Err(source) => Err(ChildError::BriefNotDelivered { source }),
        }
    }

    /// Wait for the child, bounded by `deadline`.
    ///
    /// On a passed deadline the process group is signalled and the child is
    /// reaped before [`ChildError::Timeout`] is returned, so a timeout is never
    /// a live process with nobody waiting for it.
    ///
    /// # Errors
    ///
    /// [`ChildError::Timeout`], [`ChildError::Wait`], [`ChildError::WaitThread`]
    /// and [`ChildError::Journal`].
    pub fn wait(&mut self, deadline: Deadline) -> Result<ExitStatus, ChildError> {
        if let Some(status) = self.status {
            return Ok(status);
        }
        let mut child = self.child.take().ok_or_else(|| ChildError::Wait {
            detail: String::from("the child was already reaped"),
        })?;
        let (sender, receiver) = mpsc::channel();
        let handle = thread::spawn(move || {
            let result = child.wait();
            let summary = match &result {
                Ok(status) => Ok(*status),
                Err(error) => Err(error.to_string()),
            };
            let _ = sender.send(summary);
            result
        });
        match receiver.recv_timeout(deadline.remaining()) {
            Ok(Ok(status)) => {
                if handle.join().is_err() {
                    return Err(ChildError::WaitThread);
                }
                self.status = Some(status);
                self.forget()?;
                Ok(status)
            }
            Ok(Err(detail)) => {
                if handle.join().is_err() {
                    return Err(ChildError::WaitThread);
                }
                Err(ChildError::Wait { detail })
            }
            Err(RecvTimeoutError::Timeout) => {
                let _ = process::kill_group(self.pgid);
                match handle.join() {
                    Ok(Ok(status)) => self.status = Some(status),
                    Ok(Err(_)) => {}
                    Err(_) => return Err(ChildError::WaitThread),
                }
                self.forget()?;
                Err(ChildError::Timeout)
            }
            Err(RecvTimeoutError::Disconnected) => {
                let _ = process::kill_group(self.pgid);
                match handle.join() {
                    Ok(Ok(status)) => self.status = Some(status),
                    Ok(Err(_)) => {}
                    Err(_) => return Err(ChildError::WaitThread),
                }
                self.forget()?;
                Err(ChildError::Wait {
                    detail: String::from("the wait thread stopped without a status"),
                })
            }
        }
    }

    /// Signal the process group, if the child is still running.
    ///
    /// Returns whether a signal was sent. A child that exited between the
    /// caller's decision and the signal is reported as `false` and reaped here,
    /// so the caller's cancellation does not turn a completed run into a
    /// cancelled one.
    ///
    /// # Errors
    ///
    /// [`ChildError::Wait`] when the child exists and the group cannot be
    /// signalled, and [`ChildError::Journal`] when the reaped entry cannot be
    /// cleared.
    pub fn cancel(&mut self) -> Result<bool, ChildError> {
        if self.status.is_some() {
            return Ok(false);
        }
        if let Some(child) = self.child.as_mut()
            && let Some(status) = child.try_wait().map_err(|source| ChildError::Wait {
                detail: source.to_string(),
            })?
        {
            self.status = Some(status);
            self.forget()?;
            return Ok(false);
        }
        match process::kill_group(self.pgid) {
            Ok(()) => Ok(true),
            Err(error) => {
                if let Some(child) = self.child.as_mut()
                    && let Some(status) = child.try_wait().map_err(|source| ChildError::Wait {
                        detail: source.to_string(),
                    })?
                {
                    self.status = Some(status);
                    self.forget()?;
                    return Ok(false);
                }
                Err(ChildError::Wait {
                    detail: format!("cannot signal process group {}: {error}", self.pgid),
                })
            }
        }
    }

    /// Read the summary the child wrote, bounded and non-empty.
    ///
    /// # Errors
    ///
    /// [`SummaryError`] when the file is gone, empty, unreadable or over
    /// `limit`.
    pub fn summary(&self, limit: usize) -> Result<String, SummaryError> {
        let metadata = fs::metadata(&self.stdout_log).map_err(|source| SummaryError::Missing {
            path: self.stdout_log.clone(),
            source,
        })?;
        if metadata.len() > limit as u64 {
            return Err(SummaryError::TooLarge {
                bytes: metadata.len(),
                limit,
            });
        }
        let text = fs::read_to_string(&self.stdout_log).map_err(|source| SummaryError::Io {
            path: self.stdout_log.clone(),
            source,
        })?;
        let text = text.trim_end_matches(['\n', '\r']).to_owned();
        if text.is_empty() {
            return Err(SummaryError::Empty);
        }
        Ok(text)
    }

    /// The last `limit` bytes of the child's stderr, for a crash report.
    ///
    /// A failure to read it yields an empty tail rather than replacing the
    /// crash: the exit code is the fact, and the tail is context. The failure
    /// is not silent to a reader of the code because the signature says so.
    #[must_use]
    pub fn stderr_tail(&self, limit: usize) -> String {
        let Ok(metadata) = fs::metadata(&self.stderr_log) else {
            return String::new();
        };
        let Ok(mut file) = File::open(&self.stderr_log) else {
            return String::new();
        };
        let start = metadata.len().saturating_sub(limit as u64);
        if file.seek(SeekFrom::Start(start)).is_err() {
            return String::new();
        }
        let mut bytes = Vec::new();
        if file.take(limit as u64).read_to_end(&mut bytes).is_err() {
            return String::new();
        }
        String::from_utf8_lossy(&bytes).trim().to_owned()
    }

    /// Remove the journal entry for a process that has been reaped.
    fn forget(&self) -> Result<(), ChildError> {
        if let Some(journal) = &self.journal {
            journal
                .forget(self.pid)
                .map_err(|source| ChildError::Journal { source })?;
        }
        Ok(())
    }
}

impl Drop for ChildProcess {
    fn drop(&mut self) {
        if self.status.is_none() {
            if let Some(mut child) = self.child.take() {
                if let Err(error) = process::kill_group(self.pgid) {
                    eprintln!(
                        "replen-delegates: cannot signal the child group {} on drop: {error}",
                        self.pgid
                    );
                }
                if let Err(error) = child.wait() {
                    eprintln!(
                        "replen-delegates: cannot reap the child {} on drop: {error}",
                        self.pid
                    );
                }
            }
            if let Some(journal) = &self.journal
                && let Err(error) = journal.forget(self.pid)
            {
                eprintln!(
                    "replen-delegates: cannot clear the orphan journal for {}: {error}",
                    self.pid
                );
            }
        }
    }
}

/// Why a summary could not be handed to the parent.
#[derive(Debug)]
pub enum SummaryError {
    /// The summary file is gone.
    Missing {
        /// The path that should hold it.
        path: PathBuf,
        /// What the operating system said.
        source: io::Error,
    },
    /// The child wrote more than the limit.
    TooLarge {
        /// The bytes on disk.
        bytes: u64,
        /// The limit.
        limit: usize,
    },
    /// The child exited zero and wrote nothing.
    Empty,
    /// The file could not be read as text.
    Io {
        /// The file.
        path: PathBuf,
        /// What the operating system said.
        source: io::Error,
    },
}

impl std::fmt::Display for SummaryError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Missing { path, source } => {
                write!(
                    formatter,
                    "the summary at {} is missing: {source}",
                    path.display()
                )
            }
            Self::TooLarge { bytes, limit } => write!(
                formatter,
                "the summary is {bytes} bytes and the limit is {limit}; the child must report \
                 a summary, not a transcript"
            ),
            Self::Empty => formatter.write_str("the child wrote an empty summary"),
            Self::Io { path, source } => {
                write!(
                    formatter,
                    "cannot read the summary at {}: {source}",
                    path.display()
                )
            }
        }
    }
}

impl std::error::Error for SummaryError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Missing { source, .. } | Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}
