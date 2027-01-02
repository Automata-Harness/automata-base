//! Where a cell's bytes live: `out/<n>/`, and the rules that keep a frame from
//! naming a file it does not own.
//!
//! A cell's output never travels inside a frame. `SPEC.md` section 6 mechanism
//! 4 is explicit about why: bytes go to disk and the model reads the slice it
//! needs, so a cell that prints a megabyte costs a path rather than a megabyte
//! of context. The store therefore owns three things.
//!
//! - **A directory per cell.** `out/<n>/` with `stdout.txt`, `stderr.txt` and,
//!   when the result was too large to travel inline, `result.txt`. The number
//!   is the cell's ordinal in this kernel's lifetime and it is never reused, so
//!   a path a model saw in one turn cannot be rewritten by the next.
//! - **The spill rule.** A result above [`RESULT_INLINE_CAP_CHARS`] becomes
//!   `result.txt` and the frame names it. The runtime enforces the cap when it
//!   builds the frame; the host enforces it again when it receives one,
//!   because a frame that broke the rule is a runtime bug the session should
//!   hear about rather than a value the model should read.
//! - **Containment.** A frame carries a *claim*: a path and a length. The host
//!   resolves the claim against the cell's own directory and refuses anything
//!   outside it. Path containment is on the deterministic side of the
//!   determinism boundary (`SPEC.md` section 4), so it is a rule with a test,
//!   not a comment.
//! - **The name is not the file.** The `out/` tree sits inside the workspace the
//!   cell can write with `bash()`, so every name under it belongs to the cell.
//!   The store creates `stdout.txt` and `stderr.txt` with `O_EXCL | O_NOFOLLOW`,
//!   keeps the descriptors for the life of the cell, and reads every digest
//!   through them. A cell that swaps its own `stdout.txt` for a symlink or a
//!   hardlink gets the bytes it wrote back, never the target's.
//! - **The session path is walked from the workspace.** The tree lives at
//!   `<workspace>/<marker>/sessions/<id>/out`, and every one of those directories is
//!   inside the workspace a cell's `bash()` can write, so one run can leave a
//!   symlink at any of them for the next run to find. [`ArtifactStore::open_in`]
//!   therefore takes the workspace root as its trust anchor and the path below
//!   it, opens the marker, `sessions`, the session id and `out` one component at a
//!   time from the descriptor of the component before with
//!   `O_DIRECTORY | O_NOFOLLOW`, and creates a missing component from that
//!   descriptor rather than by name. A symlink on the way is
//!   [`ArtifactError::AncestorSymlink`], a plain file or FIFO in the way is
//!   [`ArtifactError::NotADirectory`]; a symlink at `out` itself is
//!   [`ArtifactError::RootMoved`]. Neither is adopted, and the root's descriptor
//!   is pinned before the canonical path is asked for, so the walk
//!   [`ArtifactStore::collect`] makes goes through the descriptor, never the
//!   name.
//!
//!   What is *assumed* is the workspace root itself: the operator names that
//!   directory, so its own name and its ancestors are the operator's path
//!   rather than a cell's. Every component below it - `.replen` included - is
//!   walked.
//! - **The session directory holds more than `out/`, and it is pinned too.**
//!   The kernel's stderr log and the event log sit beside `out/` in the same
//!   cell-writable directory. [`SessionDir`] is the descriptor the walk above
//!   opened, and its create and open methods work through that descriptor,
//!   dropping a non-directory entry and creating with `O_EXCL | O_NOFOLLOW`, so
//!   a link a previous run left at either name is dropped rather than followed.
//!   A name opened by a caller that does not go through this descriptor is a
//!   name this module cannot speak for.
//!
//! # The digest, and `out(n)`
//!
//! A cell that prints forty megabytes must cost a transcript forty megabytes of
//! nothing. Three accessors make that true, and they are the whole of the
//! model-facing surface for a cell's bytes.
//!
//! - [`ArtifactStore::out`] is `out(n)`: the files cell `n` produced, with their
//!   lengths. It is how a model names an artifact it saw a digest of.
//! - [`CellArtifacts::digest`] is the bounded tail of each of those files:
//!   at most [`TAIL_CAP_BYTES`] of the end of the output, plus the file's real
//!   length, so "there is more" is a number rather than a feeling.
//! - [`ArtifactStore::read_range`] is how a caller gets *more* than the digest:
//!   a bounded slice at a named offset, refusing a request larger than one
//!   chunk. There is no method that reads a whole file, because a whole file is
//!   the thing this module exists to keep out of a context window.
//!
//! # Retention
//!
//! The tree is one directory per cell under one root per session, and it grows
//! without bound unless something removes it. [`ArtifactStore::collect`] is that
//! something: it keeps the newest `keep` cells and removes the rest, reporting
//! what went and how many bytes it freed. It is a policy the caller schedules,
//! not a timer hidden here (`PROTOCOL.md`: "who deletes them is the session's
//! policy, not the wire's"), and a removal that fails is an error rather than a
//! directory nobody hears about again.
//!
//! # Retention of the per-run files beside `out/`
//!
//! A session directory holds run-named entries beside the cell tree - the
//! daemon's `kernel-<run>.stderr.log` file and the CLI's `<run>/` response-body
//! directory are two - and they grow without bound for the same reason.
//! [`collect_run_logs`] is the one walk that applies the rule to them: it keeps
//! the newest [`RETAINED_RUN_LOGS`] runs, counts the current run as one of
//! them, and removes the rest by the name it listed. It lives here rather than
//! in each writer's crate because the count, the ordering and "the current run
//! is never a candidate" are one rule, and a copy of it in a second crate is a
//! second owner that drifts. For the same reason the walk reads the count from
//! [`RETAINED_RUN_LOGS`] itself rather than taking it as a parameter: a count a
//! caller passes is a count a second caller can pass differently, which is
//! exactly how the CLI grew a retention count of its own beside this one.
//!
//! A run-named entry is a file for one writer and a directory for another, so
//! the walk takes a [`RunLogKind`] rather than assuming either shape. What it
//! does not take is the shape's *policy*: which names are its own is the
//! [`RunLogName`] the caller passes, and everything else - how many survive,
//! which one is "oldest", what a removal does with a name that is already gone -
//! is the one rule here.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use crate::replen_core::RunId;

use crate::replen_kernel::protocol::{ArtifactClaim, FileReport, RESULT_INLINE_CAP_CHARS};

/// The three files one cell may produce.
pub const STDOUT_FILE: &str = "stdout.txt";
/// The cell's stderr.
pub const STDERR_FILE: &str = "stderr.txt";
/// The cell's result, when it was too large to travel inline.
pub const RESULT_FILE: &str = "result.txt";
/// The file, beside the cell directories, that names the process groups the
/// runtime has started and not yet seen end.
///
/// A `bash()` command leads a group of its own, so `handle.kill()` can reach what
/// the command started; a group of its own is a group the kernel's signal does
/// not reach, so the runtime lists the live ones here and the host signals them
/// when it tears the kernel down. The Python side writes it
/// (`python/replen_runtime/bash.py`), and this crate reads it and removes it.
pub const GROUPS_FILE: &str = "groups.txt";

/// The session's durable audit record, one JSON object per line.
///
/// The runtime appends every watched event the guardrails saw here through the
/// descriptor it opens from `REPLEN_AUDIT_LOG` before the first cell (H8.13). The
/// daemon owns the directory and the file: it creates the session's state
/// directory outside the workspace the cell can write, grants that directory to
/// the sandbox, and hands this name to the kernel. The ring in
/// `python/replen_runtime/policy/audit.py` is what a cell reads in-process; this
/// file is the copy that survives the process that wrote it.
///
/// One session id owns one file and it is never truncated. That is the rotation
/// rule rather than an omission: a new session is a new path, so there is no
/// in-place rotation to lose a record to. It is the exception under
/// `[workspace] state_dir`: not derived and not rebuildable, so it is backed up
/// and retained like a record rather than deleted with a cache.
pub const AUDIT_LOG: &str = "audit.jsonl";

/// The most bytes one digest tail, or one [`ArtifactStore::read_range`] slice,
/// carries.
///
/// Four KiB is about a thousand tokens, which is the same order as a short file
/// excerpt and a quarter of [`RESULT_INLINE_CAP_CHARS`] - so a digest never
/// competes with an inline result for the budget the frame has. The
/// number is what makes "a forty-megabyte cell costs a thousand tokens" a
/// property rather than an intention, and it is the one place to change it: the
/// Python runtime mirrors it (`python/replen_runtime/bash.py`), and the Rust
/// conformance suite holds the mirror to this value.
pub const TAIL_CAP_BYTES: usize = 4096;

/// How many cells a kernel keeps artifacts for, unless the caller says otherwise.
///
/// A session is tens to hundreds of cells; sixty-four is enough that `out(n)`
/// reaches back over the turn the model is working in and short enough that a
/// long session does not fill a disk with output nobody read. It is a default,
/// not a decision: [`crate::replen_kernel::Kernel::retain`] changes it and
/// [`ArtifactStore::collect`] is the operation either way.
pub const RETAINED_CELLS: usize = 64;

/// How many runs of a run-named entry a session keeps, the current one included.
///
/// Three is enough that a reader compares a run with the two before it, which
/// is what a person looks for when a provider's answer changed between runs. It
/// is a count rather than an age because the names are run ids, which sort by
/// the millisecond they were minted: a count is what a directory of run-named
/// entries can answer without reading a timestamp, and a rule a test can
/// predict.
///
/// It is the only count. [`collect_run_logs`] reads it rather than taking a
/// `keep` argument, because the CLI's response bodies and the daemon's kernel
/// stderr logs are the same rule over two shapes, and the CLI had grown a
/// second constant of its own for the first: two numbers, one rule, and no
/// reason for them to stay equal.
pub const RETAINED_RUN_LOGS: usize = 3;

/// Whether one run's entry in a session directory is a file or a directory.
///
/// The daemon's per-run kernel stderr log is a file; the CLI's per-run set of
/// provider response bodies is a directory. The difference is two things: what
/// a removal is, [`std::fs::remove_file`] against
/// [`std::fs::remove_dir_all`], and what an entry has to be before it is one of
/// this walk's own. A file-shaped name skips a directory, because
/// `remove_file` cannot drop one, and a directory-shaped name skips everything
/// that is not a directory, because a writer that makes directories did not
/// make a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunLogKind {
    /// One file per run, removed with [`std::fs::remove_file`]. A symlink at
    /// such a name is removed as the link it is, never followed.
    File,
    /// One directory per run, removed with [`std::fs::remove_dir_all`]. A
    /// symlink at such a name is skipped: it is not the set the writer made.
    Directory,
}

/// The shape of a run-named entry in a session directory: a fixed prefix, a run
/// id, and a fixed suffix.
///
/// The daemon's per-run kernel stderr log is `kernel-<run>.stderr.log`: a
/// prefix of `kernel-`, a run id, and a suffix of `.stderr.log`. The prefix and
/// the suffix are what tell a name a writer wrote from a name a cell left in
/// the same directory, so [`collect_run_logs`] takes them rather than guessing
/// which entries are its own: the session directory also holds `out/`, the
/// event log and the run lock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunLogName<'shape> {
    /// What the name starts with, for example `kernel-`.
    pub prefix: &'shape str,
    /// What the name ends with, for example `.stderr.log`.
    pub suffix: &'shape str,
}

impl<'shape> RunLogName<'shape> {
    /// The shape `prefix` and `suffix` describe.
    #[must_use]
    pub const fn new(prefix: &'shape str, suffix: &'shape str) -> Self {
        Self { prefix, suffix }
    }

    /// The name one run's entry has.
    #[must_use]
    pub fn name(self, run: RunId) -> String {
        format!("{}{run}{}", self.prefix, self.suffix)
    }

    /// The run `name` belongs to, or `None` when `name` is not this shape.
    ///
    /// The middle is parsed with [`RunId::parse`], which accepts a respelled
    /// identifier - an uppercased prefix, a Crockford alias - as well as the
    /// canonical form. That leniency is why [`collect_run_logs`] removes the
    /// name it listed and never [`RunLogName::name`]'s rendering of the run: a
    /// name a cell wrote can parse to a run whose canonical name is a different
    /// file, and only the listed one is there.
    fn run(self, name: &str) -> Option<RunId> {
        let rest = name.strip_prefix(self.prefix)?;
        let encoded = rest.strip_suffix(self.suffix)?;
        RunId::parse(encoded).ok()
    }
}

/// What one collection of run-named entries removed.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CollectedRuns {
    /// The runs whose entry is gone, oldest first.
    pub removed: Vec<RunId>,
}

/// Remove every older run's entry from a session directory, keeping the newest
/// [`RETAINED_RUN_LOGS`] runs with the current one counted among them.
///
/// A run-named entry beside `out/` outlives the run that wrote it, so without
/// this the log of every run a session ever served stays beside the event log
/// for good. The rule is [`RETAINED_RUN_LOGS`]: the current run plus the two
/// before it, which is the window a reader compares when a run's output changed.
/// The count is read here rather than passed in, so the walk has one owner and a
/// caller cannot state a second.
///
/// `dir` is the session directory held open by [`ArtifactStore::open_in`]: the
/// listing and every removal go through its descriptor, so a cell that renamed
/// the directory between the pin and this call cannot aim either. The caller
/// runs this at the start of a run, under the session's cross-entry run lock, so
/// no other run is live and every entry this can see belongs to a finished one.
///
/// `current` is the run being started, and it is never a candidate, whatever
/// its id says: its log may already be on disk - a resumed run, a log a failed
/// attempt left - and a sort alone would drop it first when its id is the
/// oldest. [`RETAINED_RUN_LOGS`] counts it, so the survivors are the current run
/// and the two newest others.
///
/// `kind` is the shape one run's entry has: [`RunLogKind::File`] for the
/// daemon's `kernel-<run>.stderr.log`, [`RunLogKind::Directory`] for the CLI's
/// `<run>/` response-body set. The shape is all it changes: the count, the
/// ordering, the exclusion and the tolerance below are one rule for both.
///
/// Only a name that is `shape`'s prefix, a [`RunId`], and its suffix is an entry
/// this function wrote. Every other entry stays: a cell can write the session
/// directory, and a name this function did not create is not one it may remove.
/// An entry of the wrong kind at such a name is skipped rather than refused - a
/// directory where a file was expected is not one `remove_file` can drop, and a
/// file where a directory was expected is not a set the writer made.
///
/// The removal targets the entry's own file name, not the canonical rendering
/// of the run id: `RunId::parse` accepts a respelled identifier, and removing
/// `kernel-<canonical>.stderr.log` when the entry is `kernel-<respelled>.stderr.log`
/// misses it and fails. An entry that is already gone - a cell can remove one
/// between the listing and the removal - is collected, not an error: a cleanup
/// that a cell can turn into a refusal of the next run is a self-DoS, and "the
/// entry is already gone" is the state this function wants.
///
/// # Errors
///
/// Returns [`ArtifactError::Io`] when the directory cannot be listed, an entry
/// cannot be inspected, or an entry cannot be removed for any reason other than
/// already being absent. A cleanup that failed silently is how a disk fills, so
/// the caller refuses the run instead of printing a warning and carrying on.
pub fn collect_run_logs(
    dir: &SessionDir,
    shape: RunLogName<'_>,
    kind: RunLogKind,
    current: RunId,
) -> Result<CollectedRuns, ArtifactError> {
    let listed = fs::read_dir(dir.anchored_path()).map_err(|source| ArtifactError::Io {
        what: "list a session directory for its run-named entries",
        path: dir.path().to_path_buf(),
        source,
    })?;
    // The name is carried beside the run because the two answer different
    // questions: the run id is what the rule sorts by, and the name is what is
    // on disk. `RunId::parse` accepts more spellings than `Display` writes, so
    // the name cannot be re-derived from the run.
    let mut entries: Vec<(RunId, String)> = Vec::new();
    for entry in listed {
        let entry = entry.map_err(|source| ArtifactError::Io {
            what: "read a session directory entry",
            path: dir.path().to_path_buf(),
            source,
        })?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            // A name that is not UTF-8 is not one this shape describes: the
            // prefix, the suffix and a run id are ASCII.
            continue;
        };
        let Some(run) = shape.run(name) else {
            continue;
        };
        // `file_type` does not follow, so a symlink is neither a file nor a
        // directory here. A file-shaped name takes everything that is not a
        // directory - a link at a log's name is removed as the name it is,
        // which is what the daemon's walk has always done - and a
        // directory-shaped name takes only a directory.
        let file_type = entry.file_type().map_err(|source| ArtifactError::Io {
            what: "inspect a session directory entry",
            path: dir.path().join(name),
            source,
        })?;
        let ours = match kind {
            RunLogKind::File => !file_type.is_dir(),
            RunLogKind::Directory => file_type.is_dir(),
        };
        if !ours {
            continue;
        }
        entries.push((run, name.to_owned()));
    }

    // The current run is not a candidate, whatever the clock says about its id:
    // it is the run this collection is making room for.
    entries.retain(|(run, _)| *run != current);
    // A run id sorts by the millisecond it was minted and its encoded form is
    // fixed width, so sorting the ids sorts the runs oldest first. The name is
    // the tie-break, so two spellings of one run go in one order.
    entries.sort_by(|(left_run, left_name), (right_run, right_name)| {
        left_run
            .cmp(right_run)
            .then_with(|| left_name.cmp(right_name))
    });
    // `RETAINED_RUN_LOGS` counts the current run, and the current run is not in
    // `entries`.
    let excess = entries
        .len()
        .saturating_sub(RETAINED_RUN_LOGS.saturating_sub(1));
    let mut collected = CollectedRuns::default();
    for (run, name) in entries.into_iter().take(excess) {
        remove_run_entry(dir, &name, kind)?;
        collected.removed.push(run);
    }
    Ok(collected)
}

/// Remove one run-named entry by the name that is on disk, tolerating a name
/// that is already gone.
///
/// `name` is the listing's own spelling, never a re-rendering of the run id:
/// `RunId::parse` accepts more spellings than `Display` writes, so a respelled
/// name parses to a run whose canonical name is a different entry - or no entry
/// at all. Removing the canonical form misses the entry that is there, and a
/// `NotFound` is then the only thing the removal reports.
///
/// [`std::io::ErrorKind::NotFound`] is success here rather than an error: the
/// state this function wants is "the entry is not there", and a cell can reach
/// it between the listing and the removal by removing the entry itself.
fn remove_run_entry(dir: &SessionDir, name: &str, kind: RunLogKind) -> Result<(), ArtifactError> {
    let target = anchored(&dir.file, name);
    let removed = match kind {
        RunLogKind::File => fs::remove_file(target),
        RunLogKind::Directory => fs::remove_dir_all(target),
    };
    match removed {
        Ok(()) => Ok(()),
        Err(source) if source.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(ArtifactError::Io {
            what: "remove an older run's entry",
            path: dir.path().join(name),
            source,
        }),
    }
}

/// A file the store wrote, and how long it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtifactRef {
    /// Where it is.
    pub path: PathBuf,
    /// How many bytes it holds.
    pub bytes: u64,
}

impl ArtifactRef {
    /// The path as a frame spells it.
    #[must_use]
    pub fn path_text(&self) -> String {
        self.path.to_string_lossy().into_owned()
    }
}

/// The paths one cell writes to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CellPaths {
    /// `out/<n>/`.
    pub dir: PathBuf,
    /// `out/<n>/stdout.txt`.
    pub stdout: PathBuf,
    /// `out/<n>/stderr.txt`.
    pub stderr: PathBuf,
}

/// The bounded end of one file: what a model reads instead of the bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tail {
    /// The last [`TAIL_CAP_BYTES`] of the file, decoded lossily so a binary cell
    /// still yields something a reader can look at rather than a refusal.
    pub text: String,
    /// The file's whole length, which is not the length of `text`.
    pub bytes: u64,
    /// Whether `text` is shorter than the file, so "there is more" is a fact.
    pub truncated: bool,
}

impl Tail {
    /// The bytes of this file that travel with the digest instead of the file.
    ///
    /// `text` is the bounded end a model reads, so this is the delivered part of
    /// the file; `bytes` is the whole file. The two are the same number when the
    /// tail was not truncated, which is why a whole delivery saves exactly `0`.
    ///
    /// The tail is decoded lossily, so a binary file's text can be **longer**
    /// than the bytes it came from: [`Self::saved`] then saturates at zero
    /// rather than wrapping, and a reader that needs to tell "nothing stayed"
    /// from "the text grew" reads [`Self::truncated`].
    #[must_use]
    pub fn delivered(&self) -> u64 {
        u64::try_from(self.text.len()).unwrap_or(u64::MAX)
    }

    /// The bytes of this file that stay on disk.
    ///
    /// [`Self::delivered`] less [`Self::bytes`], saturating at zero. A caller
    /// with **no** tail at all has an unknown, not this zero: the absent case is
    /// the `None` of an `Option<Tail>`, and a zero here would claim the whole
    /// file travelled.
    #[must_use]
    pub fn saved(&self) -> u64 {
        self.bytes.saturating_sub(self.delivered())
    }
}

/// The digest of one cell: a bounded tail of each file it wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Digest {
    /// The end of `stdout.txt`.
    pub stdout: Tail,
    /// The end of `stderr.txt`.
    pub stderr: Tail,
}

impl Digest {
    /// The bytes the cell's two files hold: how much it produced.
    ///
    /// The result value is the frame's, not a file's, so a caller accounting for
    /// a cell's whole output adds it to this number.
    #[must_use]
    pub const fn produced(&self) -> u64 {
        self.stdout.bytes.saturating_add(self.stderr.bytes)
    }

    /// The bytes of those two files that travel with the digest.
    #[must_use]
    pub fn delivered(&self) -> u64 {
        self.stdout
            .delivered()
            .saturating_add(self.stderr.delivered())
    }

    /// The bytes of those two files that stay on disk.
    ///
    /// `0` for a digest whose two files fitted whole, which is a measurement. A
    /// cell whose digest was never read is an `Option<Digest>`'s `None`, not
    /// this zero.
    #[must_use]
    pub fn saved(&self) -> u64 {
        self.produced().saturating_sub(self.delivered())
    }
}

/// The artifacts one cell produced: what `out(n)` answers with.
#[derive(Debug, Clone)]
pub struct CellArtifacts {
    /// The cell's ordinal.
    pub n: u64,
    /// `out/<n>/`.
    pub dir: PathBuf,
    /// `out/<n>/stdout.txt`.
    pub stdout: ArtifactRef,
    /// `out/<n>/stderr.txt`.
    pub stderr: ArtifactRef,
    /// `out/<n>/result.txt`, when the value was too large to travel inline.
    pub result: Option<ArtifactRef>,
    /// The descriptor `stdout.txt` was created as. `digest` reads it here rather
    /// than reopening the name the cell owns.
    stdout_pin: Arc<PinnedFile>,
    /// The descriptor `stderr.txt` was created as.
    stderr_pin: Arc<PinnedFile>,
}

impl PartialEq for CellArtifacts {
    fn eq(&self, other: &Self) -> bool {
        self.n == other.n
            && self.dir == other.dir
            && self.stdout == other.stdout
            && self.stderr == other.stderr
            && self.result == other.result
    }
}

impl Eq for CellArtifacts {}

impl CellArtifacts {
    /// The bounded tails of the cell's two output files.
    ///
    /// Both are read through the descriptors `prepare_cell` created, so a cell
    /// that replaced its own name after the runtime wrote still gets its own
    /// bytes here.
    ///
    /// # Errors
    ///
    /// Returns [`ArtifactError::Io`] when a pinned output file cannot be
    /// stat'ed, seeked or read.
    pub fn digest(&self) -> Result<Digest, ArtifactError> {
        Ok(Digest {
            stdout: self.stdout_pin.tail(TAIL_CAP_BYTES)?,
            stderr: self.stderr_pin.tail(TAIL_CAP_BYTES)?,
        })
    }
}

/// What one collection removed.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Collected {
    /// The cells whose directories are gone, oldest first.
    pub removed: Vec<u64>,
    /// How many bytes those directories held.
    pub bytes: u64,
}

/// The last `cap` bytes of `path`, as text, with the file's real length.
///
/// The read is bounded before it happens: the file is opened once without
/// following the final name, its length is taken from that descriptor, and the
/// read starts at `len - cap` for at most `cap` bytes. A forty-megabyte file
/// costs four kilobytes of allocation, which is the property that keeps a digest
/// out of the context window. A name that is not a regular file - a FIFO a cell
/// left behind, say - is a typed refusal rather than a blocking open.
///
/// A tail that begins mid-character would begin with UTF-8 continuation bytes,
/// so those are dropped; the rest is decoded lossily, because a cell may write
/// bytes that are not text at all and the digest of a binary output should be
/// readable rather than a refusal.
///
/// A caller that holds the descriptor should use it instead: see
/// [`ArtifactStore::tail`], which never resolves a name at all.
///
/// # Errors
///
/// Returns [`ArtifactError::Io`] when `path` cannot be opened, when it is not a
/// regular file, or when the stat, seek or read fails.
pub fn read_tail(path: &Path, cap: usize) -> Result<Tail, ArtifactError> {
    let handle = OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_CLOEXEC | nix::libc::O_NONBLOCK)
        .open(path)
        .map_err(|source| ArtifactError::Io {
            what: "open an artifact",
            path: path.to_path_buf(),
            source,
        })?;
    let metadata = handle.metadata().map_err(|source| ArtifactError::Io {
        what: "stat an artifact",
        path: path.to_path_buf(),
        source,
    })?;
    if !metadata.file_type().is_file() {
        return Err(ArtifactError::Io {
            what: "read a tail from a file that is not a regular file",
            path: path.to_path_buf(),
            source: std::io::Error::from(std::io::ErrorKind::InvalidInput),
        });
    }
    tail_of(&handle, metadata.len(), cap, path)
}

/// The bounded end of `handle`, whose length is `bytes`.
fn tail_of(handle: &File, bytes: u64, cap: usize, path: &Path) -> Result<Tail, ArtifactError> {
    let start = bytes.saturating_sub(cap as u64);
    let mut handle = handle;
    handle
        .seek(SeekFrom::Start(start))
        .map_err(|source| ArtifactError::Io {
            what: "seek an artifact",
            path: path.to_path_buf(),
            source,
        })?;
    let mut buffer = Vec::with_capacity(cap);
    handle
        .take(cap as u64)
        .read_to_end(&mut buffer)
        .map_err(|source| ArtifactError::Io {
            what: "read an artifact tail",
            path: path.to_path_buf(),
            source,
        })?;
    let boundary = buffer
        .iter()
        .position(|byte| byte & 0xC0 != 0x80)
        .unwrap_or(buffer.len());
    Ok(Tail {
        text: String::from_utf8_lossy(&buffer[boundary..]).into_owned(),
        bytes,
        truncated: start > 0,
    })
}

/// One file the store created, held open for the life of the cell.
///
/// The name of a file under `out/<n>/` belongs to the cell: its own `bash()` can
/// unlink the entry and put anything there. The descriptor does not. It is the
/// inode this store created before the runtime was told the name, and every read
/// of a cell's output goes through it, so a cell that swaps the name changes what
/// the name means and cannot change what the tail says.
#[derive(Debug)]
struct PinnedFile {
    /// Where a frame spells the file.
    path: PathBuf,
    /// The inode created at that path, held open.
    file: File,
}

impl PinnedFile {
    /// Create `name` inside the directory `dir` and pin the inode.
    ///
    /// The entry is removed first, and the removal drops a name rather than
    /// following it: a symlink or hardlink a previous cell left loses the entry
    /// and its target is untouched. The create then uses `O_EXCL | O_NOFOLLOW`,
    /// so a name that reappears between the two is a typed failure rather than a
    /// write through somebody else's inode.
    fn create(dir: &File, name: &str, path: PathBuf) -> Result<Self, ArtifactError> {
        clear_entry(dir, name, &path, "clear a cell output name", |path| {
            ArtifactError::CellFileOccupied { path }
        })?;
        let file = create_exclusive(dir, name, &path, "create a cell output file")?;
        Ok(Self { path, file })
    }

    /// How many bytes the pinned inode holds.
    fn bytes(&self) -> Result<u64, ArtifactError> {
        self.file
            .metadata()
            .map(|metadata| metadata.len())
            .map_err(|source| ArtifactError::Io {
                what: "stat a cell output file",
                path: self.path.clone(),
                source,
            })
    }

    /// The file as `out(n)` names it.
    fn describe(&self) -> Result<ArtifactRef, ArtifactError> {
        Ok(ArtifactRef {
            path: self.path.clone(),
            bytes: self.bytes()?,
        })
    }

    /// The bounded end of the pinned inode.
    fn tail(&self, cap: usize) -> Result<Tail, ArtifactError> {
        tail_of(&self.file, self.bytes()?, cap, &self.path)
    }
}

/// Drop the entry `name` beneath `dir`, never the target it points at.
///
/// A missing entry is already the state the caller wants. A directory is the
/// one entry `unlink` cannot drop, so it is the caller's typed refusal rather
/// than a wrapped `EISDIR`: "the name is occupied" is the fact, and a caller
/// asking for a log should not have to read an errno to learn it.
fn clear_entry(
    dir: &File,
    name: &str,
    path: &Path,
    what: &'static str,
    occupied: impl FnOnce(PathBuf) -> ArtifactError,
) -> Result<(), ArtifactError> {
    match fs::remove_file(anchored(dir, name)) {
        Ok(()) => Ok(()),
        Err(source) if source.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(source) if source.raw_os_error() == Some(nix::libc::EISDIR) => {
            Err(occupied(path.to_path_buf()))
        }
        Err(source) => Err(ArtifactError::Io {
            what,
            path: path.to_path_buf(),
            source,
        }),
    }
}

/// Create `name` beneath `dir` with `O_EXCL | O_NOFOLLOW` and pin the inode.
///
/// The caller has cleared the name first, so `O_EXCL` is what refuses a name
/// that reappears between the two calls. `O_NOFOLLOW` is the second half: the
/// final component is a name a cell can write, and a create must not become a
/// write through somebody else's inode.
fn create_exclusive(
    dir: &File,
    name: &str,
    path: &Path,
    what: &'static str,
) -> Result<File, ArtifactError> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_CLOEXEC)
        .open(anchored(dir, name))
        .map_err(|source| ArtifactError::Io {
            what,
            path: path.to_path_buf(),
            source,
        })
}

/// The path an entry is opened by, under a descriptor the store holds.
///
/// This spells `openat` without a second dependency: `/proc/self/fd/<fd>` is
/// the directory the descriptor names, so the create lands in the inode the
/// store made even if the cell has renamed or replaced `out/<n>` since. The
/// crate is Linux-only (`lib.rs` says so) and already reads `/proc` for a
/// process identity.
fn anchored(dir: &File, name: impl AsRef<Path>) -> PathBuf {
    pinned(dir).join(name)
}

/// The directory `dir` names, as a path that re-enters the descriptor.
///
/// Reading this path resolves the descriptor, not the name the directory was
/// opened by, which is what makes a walk of the artifact tree safe after the
/// cell has renamed the tree.
fn pinned(dir: &File) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd()))
}

/// Open `relative` under `dir`, refusing a symlink at every component.
///
/// This is `openat` walked one component at a time with `O_NOFOLLOW`: each
/// component is opened from the descriptor of the one before it, so a name a
/// cell swaps after a containment check cannot redirect the open, and a symlink
/// anywhere on the path is a typed `ELOOP` rather than a following.
///
/// A hardlink cannot be caught this way: it has no target to resolve, and an
/// entry inside the cell that shares an inode with a file outside it is
/// indistinguishable from a file the cell wrote. See
/// [`ArtifactStore::read_range`] for where that residual is recorded.
fn open_beneath(dir: &File, relative: &Path) -> std::io::Result<File> {
    let components: Vec<_> = relative.components().collect();
    let Some((last, parents)) = components.split_last() else {
        return Err(std::io::Error::from(std::io::ErrorKind::InvalidInput));
    };
    let mut current = dir.try_clone()?;
    for parent in parents {
        current = OpenOptions::new()
            .read(true)
            .custom_flags(nix::libc::O_DIRECTORY | nix::libc::O_NOFOLLOW | nix::libc::O_CLOEXEC)
            .open(anchored(&current, parent.as_os_str()))?;
    }
    OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_CLOEXEC)
        .open(anchored(&current, last.as_os_str()))
}

/// Open the directory `name` beneath `dir`, with a symlink at the name refused.
fn open_directory(dir: &File, name: &OsStr) -> std::io::Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_DIRECTORY | nix::libc::O_NOFOLLOW | nix::libc::O_CLOEXEC)
        .open(anchored(dir, name))
}

/// Open the directory `name` beneath `dir`, creating it only when it is absent.
///
/// Both halves go through the parent's descriptor: the open is
/// `O_DIRECTORY | O_NOFOLLOW`, so a symlink at the name is refused (`ELOOP`, or
/// `ENOTDIR` when the directory bit is asked for as well) rather than followed,
/// and the create is `mkdirat`-by-descriptor, so a name swapped between the
/// open and the create cannot aim either. A create that loses a race to a
/// directory is joined by the retry; a create that loses it to a symlink is
/// refused by the same retrying open.
fn pin_created(dir: &File, name: &OsStr, path: &Path) -> Result<File, ArtifactError> {
    match open_directory(dir, name) {
        Ok(file) => Ok(file),
        Err(source) if source.kind() == std::io::ErrorKind::NotFound => {
            match fs::create_dir(anchored(dir, name)) {
                Ok(()) => {}
                Err(source) if source.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(source) => {
                    return Err(ArtifactError::Io {
                        what: "create a directory on the way to the artifact root",
                        path: path.to_path_buf(),
                        source,
                    });
                }
            }
            open_directory(dir, name).map_err(|source| directory_refusal(source, dir, name, path))
        }
        Err(source) => Err(directory_refusal(source, dir, name, path)),
    }
}

/// The typed refusal for a directory that will not open.
///
/// `ELOOP` is the fact worth a variant of its own: it says a symlink was
/// planted where the walk needs a directory, which is the difference between
/// "this session is broken" and "somebody aimed this session at another tree".
/// With `O_DIRECTORY | O_NOFOLLOW` Linux reports `ENOTDIR` for a symlink as
/// well as for a plain file, so the metadata is asked rather than guessed. The
/// open has already failed either way: this check only decides which refusal
/// the caller reads, so a race that changes the answer changes no outcome.
fn directory_refusal(
    source: std::io::Error,
    dir: &File,
    name: &OsStr,
    path: &Path,
) -> ArtifactError {
    if source.raw_os_error() == Some(nix::libc::ELOOP) || is_symlink(dir, name) {
        ArtifactError::AncestorSymlink {
            path: path.to_path_buf(),
        }
    } else if is_not_a_directory(dir, name) {
        ArtifactError::NotADirectory {
            path: path.to_path_buf(),
        }
    } else {
        ArtifactError::Io {
            what: "open a directory on the way to the artifact root",
            path: path.to_path_buf(),
            source,
        }
    }
}

/// Whether `name` beneath `dir` is a symlink, without following it.
fn is_symlink(dir: &File, name: &OsStr) -> bool {
    fs::symlink_metadata(anchored(dir, name))
        .is_ok_and(|metadata| metadata.file_type().is_symlink())
}

/// Whether `name` beneath `dir` is an entry that is not a directory.
fn is_not_a_directory(dir: &File, name: &OsStr) -> bool {
    fs::symlink_metadata(anchored(dir, name))
        .is_ok_and(|metadata| !metadata.file_type().is_dir() && !metadata.file_type().is_symlink())
}

/// The name `component` is, when it is a plain one.
///
/// An artifact path is relative and below the workspace, so `..`, `.` and a
/// root are refused before any filesystem call rather than resolved: the walk
/// exists to keep a named component from reaching outside the trust anchor, and
/// a `..` is that escape spelled out.
fn plain_component<'component>(
    component: &'component Component<'_>,
    path: &Path,
) -> Result<&'component OsStr, ArtifactError> {
    match component {
        Component::Normal(name) => Ok(name),
        _ => Err(ArtifactError::Io {
            what: "walk an artifact path that is not a plain relative path",
            path: path.to_path_buf(),
            source: std::io::Error::from(std::io::ErrorKind::InvalidInput),
        }),
    }
}

/// `len` bytes at `offset` in `handle`, read by position.
///
/// `read_at` leaves the descriptor's own offset alone: the digest and a slice of
/// the same pinned file may be asked for in either order, and a seek would make
/// one depend on the other.
fn slice_at(handle: &File, offset: u64, len: usize, path: &Path) -> Result<Vec<u8>, ArtifactError> {
    let mut buffer = vec![0u8; len];
    let mut filled = 0;
    while filled < buffer.len() {
        match handle.read_at(&mut buffer[filled..], offset + filled as u64) {
            Ok(0) => break,
            Ok(read) => filled += read,
            Err(source) if source.kind() == std::io::ErrorKind::Interrupted => {}
            Err(source) => {
                return Err(ArtifactError::Io {
                    what: "read an artifact slice",
                    path: path.to_path_buf(),
                    source,
                });
            }
        }
    }
    buffer.truncate(filled);
    Ok(buffer)
}

/// `resolved` relative to `cell`, or the same refusal a path outside it gets.
fn relative_to<'resolved>(
    resolved: &'resolved Path,
    cell: &Path,
) -> Result<&'resolved Path, ArtifactError> {
    resolved
        .strip_prefix(cell)
        .map_err(|_| ArtifactError::OutsideCell {
            path: resolved.to_path_buf(),
            cell: cell.to_path_buf(),
        })
}

/// The descriptors one prepared cell is pinned by.
#[derive(Debug, Clone)]
struct CellFiles {
    /// The directory `out/<n>/` was created as.
    dir: Arc<File>,
    /// The `stdout.txt` inode.
    stdout: Arc<PinnedFile>,
    /// The `stderr.txt` inode.
    stderr: Arc<PinnedFile>,
}

impl CellFiles {
    /// The pinned file `path` names, if it is one of this cell's two outputs.
    fn pinned(&self, path: &Path) -> Option<Arc<PinnedFile>> {
        if self.stdout.path == path {
            Some(Arc::clone(&self.stdout))
        } else if self.stderr.path == path {
            Some(Arc::clone(&self.stderr))
        } else {
            None
        }
    }
}

/// The session directory, held by the descriptor [`ArtifactStore::open_in`]
/// pinned rather than by its name.
///
/// `out/` is not the only thing a run writes in a session directory: the
/// kernel's stderr log and the event log sit beside it, in the same directory a
/// cell's `bash()` can write. The walk in `open_in` already opened that
/// directory with `O_DIRECTORY | O_NOFOLLOW`; this type carries the resulting
/// descriptor so a caller can create or open one of those names through it. The
/// name is only what a report spells; the create lands in the pinned inode even
/// if the directory has been renamed or replaced since.
///
/// **The hardlink residual, and where it is closed.** A hardlink has no target
/// to resolve: an entry that shares an inode with a file outside the directory
/// looks exactly like a file the run owns. [`SessionFile`] refuses one at the
/// event log's own name, but SQLite derives its `-wal` and `-shm` siblings from
/// the path it is given, and a caller that hands it [`SessionFile::anchored`]
/// trusts those names: the Unix VFS's `O_NOFOLLOW` cannot refuse a hardlink, and
/// the SQLite this tree pins did not refuse a symlink at `-wal` either. The
/// writer that closes the residual is `replen-store`'s `Store::open_verified`,
/// which resolves the log and both siblings once through a descriptor on this
/// directory, refuses a link at any of them before the first append, and hands
/// SQLite a path that re-enters that descriptor; `replen run` opens the event log
/// that way, and `replen-session` reopens a resumed log the same way. A caller that
/// opens an event log through `anchored()` alone still has the residual, which
/// is why this note stays here rather than moving to the store.
#[derive(Debug, Clone)]
pub struct SessionDir {
    /// The directory's canonical path, for the paths a caller reports.
    path: PathBuf,
    /// The directory's inode, held open.
    file: Arc<File>,
}

impl SessionDir {
    /// The session directory as the workspace spells it.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Create `name` in the session directory and pin the inode.
    ///
    /// The entry is removed first, and the removal drops a name rather than
    /// following it: a symlink, a hardlink, a FIFO or a plain file a previous
    /// run left loses the entry and its target is untouched. The create then
    /// uses `O_EXCL | O_NOFOLLOW`, so a name that reappears between the two is a
    /// typed failure rather than a write through somebody else's inode. A
    /// directory is the one entry `unlink` cannot drop, and it is
    /// [`ArtifactError::SessionFileOccupied`].
    ///
    /// # Errors
    ///
    /// Returns [`ArtifactError::SessionFileOccupied`] when a directory sits at
    /// `name`, and [`ArtifactError::Io`] when the entry cannot be cleared or
    /// the file cannot be created.
    pub fn create_file(&self, name: &str) -> Result<SessionFile, ArtifactError> {
        SessionFile::open(&self.file, name, self.path.join(name), Existing::Replace)
    }

    /// Open `name` in the session directory, creating it only when it is absent.
    ///
    /// The event log is appended to by every run, so an existing regular file
    /// with one name is kept and opened rather than replaced. Every other entry
    /// goes through [`SessionDir::create_file`]'s rule: a symlink, a FIFO, a
    /// file with a second name or a plain file a previous run left is dropped
    /// and replaced, and a directory is refused. A regular file with more than
    /// one name is dropped for the reason [`ArtifactStore::read_range`] records
    /// as the hardlink residual: the other name is not this run's, and a write
    /// through this one would reach it.
    ///
    /// # Errors
    ///
    /// Returns [`ArtifactError::SessionFileOccupied`] when a directory sits at
    /// `name`, and [`ArtifactError::Io`] when the entry cannot be stat'ed,
    /// cleared or opened, or the file cannot be created.
    pub fn open_file(&self, name: &str) -> Result<SessionFile, ArtifactError> {
        SessionFile::open(&self.file, name, self.path.join(name), Existing::Keep)
    }

    /// Open an existing directory outside a workspace as a session directory.
    ///
    /// The daemon keeps the durable audit record under `[workspace] state_dir`,
    /// which is outside the workspace a cell can write. That tree has no
    /// `ArtifactStore` to walk from, so this is the same pin without the
    /// `out/` suffix: `O_DIRECTORY | O_NOFOLLOW`, and every later create or
    /// open goes through the descriptor rather than the name.
    ///
    /// The directory is created by the caller, because the rule for where a
    /// session's state lives belongs to the caller that resolves
    /// `[workspace] state_dir`, not to this pin. A name that is a symlink is
    /// already refused here by `O_NOFOLLOW`.
    ///
    /// # Errors
    ///
    /// Returns [`ArtifactError::Io`] when the path is not a directory, is a
    /// symlink, or cannot be opened.
    pub fn open_dir(path: impl Into<PathBuf>) -> Result<Self, ArtifactError> {
        let path = path.into();
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(nix::libc::O_DIRECTORY | nix::libc::O_NOFOLLOW | nix::libc::O_CLOEXEC)
            .open(&path)
            .map_err(|source| ArtifactError::Io {
                what: "open a session directory",
                path: path.clone(),
                source,
            })?;
        Ok(Self {
            path,
            file: Arc::new(file),
        })
    }

    /// Create `name` as a directory and hand back its descriptor.
    ///
    /// A missing component is created from this directory's descriptor, and an
    /// existing one is opened with `O_DIRECTORY | O_NOFOLLOW`, so a symlink at
    /// the name is [`ArtifactError::AncestorSymlink`] rather than an adopted
    /// tree.
    ///
    /// # Errors
    ///
    /// Returns [`ArtifactError::AncestorSymlink`] when `name` is a symlink,
    /// [`ArtifactError::NotADirectory`] when it is an entry that is not a
    /// directory, and [`ArtifactError::Io`] when it cannot be created or
    /// opened.
    pub fn create_dir(&self, name: &str) -> Result<Self, ArtifactError> {
        let path = self.path.join(name);
        let file = pin_created(&self.file, OsStr::new(name), &path)?;
        Ok(Self {
            path,
            file: Arc::new(file),
        })
    }

    /// This directory as a path that re-enters its descriptor.
    ///
    /// A consumer that needs a path rather than a descriptor gets one that
    /// re-enters the descriptor: the HTTP client joins `body-0.bin` to it, so
    /// the body lands in the pinned directory rather than under a name that may
    /// have moved. SQLite needs the same shape for a different reason - it
    /// derives its `-wal` and `-shm` siblings from the file path - and
    /// [`SessionFile::anchored`] gives it that shape. That path is **not** a
    /// verification: the siblings it names are whatever the names mean at the
    /// moment SQLite opens them, so the event-log writer reopens through
    /// `replen-store`'s `Store::open_verified` instead (see the note on
    /// [`SessionDir`]).
    #[must_use]
    pub fn anchored_path(&self) -> PathBuf {
        pinned(&self.file)
    }

    /// Refuse a name that no longer names the directory this pin opened.
    ///
    /// This is a preflight, not the safety property: every create and open
    /// above goes through the descriptor. It answers a caller that is about to
    /// report a path with a typed refusal instead of a path that has become a
    /// lie - a cell that renames the session directory during its run and
    /// leaves a link at the old name.
    ///
    /// # Errors
    ///
    /// Returns [`ArtifactError::Io`] when either the name or the pinned
    /// descriptor cannot be stat'ed, and [`ArtifactError::SessionMoved`] when
    /// the name no longer resolves to the pinned directory.
    pub fn check(&self) -> Result<(), ArtifactError> {
        let named = fs::symlink_metadata(&self.path).map_err(|source| ArtifactError::Io {
            what: "stat the session directory",
            path: self.path.clone(),
            source,
        })?;
        let pinned = self.file.metadata().map_err(|source| ArtifactError::Io {
            what: "stat the pinned session directory",
            path: self.path.clone(),
            source,
        })?;
        if !named.file_type().is_dir() || named.dev() != pinned.dev() || named.ino() != pinned.ino()
        {
            return Err(ArtifactError::SessionMoved {
                path: self.path.clone(),
            });
        }
        Ok(())
    }
}

/// One file in the session directory, created or opened through its descriptor.
#[derive(Debug)]
pub struct SessionFile {
    /// Where a caller reports it.
    path: PathBuf,
    /// The path that re-enters the session directory's descriptor.
    anchored: PathBuf,
    /// The inode, held open.
    file: File,
}

/// Whether an existing regular file at a session name is kept or replaced.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Existing {
    /// A file with one name is opened in place; every other entry is replaced.
    Keep,
    /// Every non-directory entry is dropped before the create.
    Replace,
}

impl SessionFile {
    /// Open or create `name` beneath `dir`, never following a link at the name.
    fn open(
        dir: &File,
        name: &str,
        path: PathBuf,
        existing: Existing,
    ) -> Result<Self, ArtifactError> {
        let anchored_path = anchored(dir, name);
        match fs::symlink_metadata(&anchored_path) {
            Ok(metadata) if metadata.file_type().is_dir() => {
                return Err(ArtifactError::SessionFileOccupied { path });
            }
            Ok(metadata)
                if existing == Existing::Keep
                    && metadata.file_type().is_file()
                    && metadata.nlink() == 1 =>
            {
                // The event log of a session is opened by every run. A regular
                // file with a single name is that log; it is opened, not
                // recreated, and the open is `O_NOFOLLOW` because the name is
                // still a name a previous run could have planted a link at.
                let file = OpenOptions::new()
                    .read(true)
                    .write(true)
                    .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_CLOEXEC)
                    .open(&anchored_path)
                    .map_err(|source| ArtifactError::Io {
                        what: "open a session file",
                        path: path.clone(),
                        source,
                    })?;
                return Ok(Self {
                    path,
                    anchored: anchored_path,
                    file,
                });
            }
            Ok(_) => {
                clear_entry(dir, name, &path, "clear a session file name", |path| {
                    ArtifactError::SessionFileOccupied { path }
                })?;
            }
            Err(source) if source.kind() == std::io::ErrorKind::NotFound => {}
            Err(source) => {
                return Err(ArtifactError::Io {
                    what: "stat a session file",
                    path,
                    source,
                });
            }
        }
        let file = create_exclusive(dir, name, &path, "create a session file")?;
        Ok(Self {
            path,
            anchored: anchored_path,
            file,
        })
    }

    /// Where a caller reports the file.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The path that re-enters the session directory's descriptor.
    #[must_use]
    pub fn anchored(&self) -> &Path {
        &self.anchored
    }

    /// The pinned inode.
    #[must_use]
    pub const fn file(&self) -> &File {
        &self.file
    }

    /// The pinned inode, owned by the caller.
    #[must_use]
    pub fn into_file(self) -> File {
        self.file
    }
}

/// The `out/` tree of one kernel.
#[derive(Debug)]
pub struct ArtifactStore {
    /// The canonical root, for the paths a frame spells.
    root: PathBuf,
    /// The root's inode, held open so a cell cannot aim a create by renaming the
    /// root and leaving a symlink at its name.
    root_file: File,
    /// The session directory's canonical path.
    session: PathBuf,
    /// The session directory's inode, pinned before `out` was opened.
    session_file: Arc<File>,
    /// The descriptors of every prepared cell the store still retains.
    cells: Mutex<HashMap<u64, CellFiles>>,
}

impl ArtifactStore {
    /// Open, creating, the `out/` tree at `relative` below `workspace`.
    ///
    /// `workspace` is the trust anchor: the directory the operator named, whose
    /// own ancestors are theirs. Everything below it is inside what a cell's
    /// `bash()` can write, and the session's `out/` directory outlives a run, so
    /// a symlink one run leaves at any component is the next run's tree if that
    /// component is followed. So each component - `.replen`, `sessions`, the session
    /// id, `out` - is opened from the descriptor of the component before it with
    /// `O_DIRECTORY | O_NOFOLLOW`, and a missing one is created from that same
    /// descriptor rather than by name. A symlink on the way is
    /// [`ArtifactError::AncestorSymlink`], a non-directory entry in the way is
    /// [`ArtifactError::NotADirectory`], a symlink at `out` itself is
    /// [`ArtifactError::RootMoved`], and none is adopted: nothing is created
    /// through the entry.
    ///
    /// The final descriptor is pinned *before* the canonical path is asked for,
    /// so the path a frame spells comes from the directory that was opened, not
    /// from the name that was used to reach it.
    ///
    /// # Errors
    ///
    /// Returns [`ArtifactError::Io`] when the workspace cannot be opened, a
    /// component is not a plain relative name, a component cannot be created,
    /// or a pinned path cannot be resolved; [`ArtifactError::AncestorSymlink`]
    /// when a component below the workspace is a symlink;
    /// [`ArtifactError::NotADirectory`] when a component is an entry that is
    /// not a directory; and [`ArtifactError::RootMoved`] when `out` itself is a
    /// symlink.
    pub fn open_in(
        workspace: impl AsRef<Path>,
        relative: impl AsRef<Path>,
    ) -> Result<Self, ArtifactError> {
        let workspace = workspace.as_ref();
        let relative = relative.as_ref();
        // The trust anchor is opened, not walked: a symlink at the workspace
        // root is the operator's path, and refusing it would refuse a perfectly
        // ordinary checkout reached through one. Every component below it is
        // the cell's to write, and every one is walked with `O_NOFOLLOW`.
        let mut current = OpenOptions::new()
            .read(true)
            .custom_flags(nix::libc::O_DIRECTORY | nix::libc::O_CLOEXEC)
            .open(workspace)
            .map_err(|source| ArtifactError::Io {
                what: "open the workspace the artifact tree lives in",
                path: workspace.to_path_buf(),
                source,
            })?;
        let components: Vec<_> = relative.components().collect();
        let Some((last, parents)) = components.split_last() else {
            return Err(ArtifactError::Io {
                what: "open an artifact path that names no directory",
                path: workspace.join(relative),
                source: std::io::Error::from(std::io::ErrorKind::InvalidInput),
            });
        };
        let mut spelled = workspace.to_path_buf();
        for parent in parents {
            let name = plain_component(parent, &spelled)?;
            spelled.push(name);
            current = pin_created(&current, name, &spelled)?;
        }
        // `current` is the session directory: everything the caller named below
        // the workspace has been walked, and `out` is the one component left.
        // Its path is taken from the descriptor rather than from `spelled`, so
        // the path this struct reports is the directory it actually holds even
        // if the name has been replaced since the open.
        let session = fs::read_link(pinned(&current)).map_err(|source| ArtifactError::Io {
            what: "resolve the pinned session directory",
            path: spelled.clone(),
            source,
        })?;
        let name = plain_component(last, &spelled)?;
        spelled.push(name);
        // The root is the one component whose symlink keeps its old name: the
        // refusal a caller has always seen for "`out/` is a link" is
        // `RootMoved`, and it still is.
        let root_file = pin_created(&current, name, &spelled).map_err(|error| match error {
            ArtifactError::AncestorSymlink { path } => ArtifactError::RootMoved { path },
            other => other,
        })?;
        // The pinned descriptor is the root; this path is only how a frame
        // spells the tree. Taking it from the descriptor means the path cannot
        // name something the open did not: the same reason every other read in
        // this module goes through a pin.
        let root = fs::read_link(pinned(&root_file)).map_err(|source| ArtifactError::Io {
            what: "resolve the pinned artifact root",
            path: spelled,
            source,
        })?;
        Ok(Self {
            root,
            root_file,
            session,
            session_file: Arc::new(current),
            cells: Mutex::new(HashMap::new()),
        })
    }

    /// The `out/` tree.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The session directory the tree was opened under, pinned.
    ///
    /// The kernel's stderr log and the event log live there, beside `out/`, and
    /// that directory is as writable by a cell as the tree is. This hands back
    /// the descriptor the walk above opened, so those names can be created
    /// through it rather than by a path that may point somewhere else by the
    /// time the run writes. The clone is independent of this store: it survives
    /// the store being moved into a [`crate::replen_kernel::Kernel`].
    #[must_use]
    pub fn session(&self) -> SessionDir {
        SessionDir {
            path: self.session.clone(),
            file: Arc::clone(&self.session_file),
        }
    }

    /// The descriptors of the prepared cells.
    fn cell_table(&self) -> MutexGuard<'_, HashMap<u64, CellFiles>> {
        self.cells
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Refuse a root name that no longer names the directory [`Self::open_in`]
    /// pinned.
    ///
    /// This is a preflight, not the safety property: it answers the caller with
    /// [`ArtifactError::RootMoved`] instead of a partial collection, while the
    /// walk itself goes through [`pinned`] so a name swapped after this check
    /// cannot aim it.
    fn check_root(&self) -> Result<(), ArtifactError> {
        let named = fs::symlink_metadata(&self.root).map_err(|source| ArtifactError::Io {
            what: "stat the artifact root",
            path: self.root.clone(),
            source,
        })?;
        let pinned = self
            .root_file
            .metadata()
            .map_err(|source| ArtifactError::Io {
                what: "stat the pinned artifact root",
                path: self.root.clone(),
                source,
            })?;
        if !named.file_type().is_dir() || named.dev() != pinned.dev() || named.ino() != pinned.ino()
        {
            return Err(ArtifactError::RootMoved {
                path: self.root.clone(),
            });
        }
        Ok(())
    }

    /// Prepare `out/<n>/` and the two files a cell always has.
    ///
    /// Created before the `execute` frame is written, because the runtime's fd
    /// redirect has to land on a file that exists. The directory is pinned
    /// before the files are made, and both files are created with
    /// `O_EXCL | O_NOFOLLOW` after any entry at *their* names is removed (the
    /// entry, never its target): a cell can write under `out/`, so a symlink or
    /// hardlink it left at the next cell's `stdout.txt` must not be the file the
    /// store truncates. The cell directory itself is never removed: an entry
    /// that is not a directory where it must go is
    /// [`ArtifactError::CellPathOccupied`], and a directory at one of the file
    /// names is [`ArtifactError::CellFileOccupied`], because `unlink` cannot
    /// drop it. The descriptors stay in the store, and every later read of the
    /// cell's output goes through them.
    ///
    /// **The names in [`CellPaths`] are names.** The supervisor sends them and
    /// the runtime opens the parent when it installs the redirect, before the
    /// cell's first line. A background command an *earlier* cell left running
    /// can rename `out/<n>` and leave a link at the name in that window. The
    /// profile refuses an outside target and the reads here go through the
    /// descriptors, so the outcome is a cell whose report does not match what
    /// it wrote - a self-DoS - rather than a write outside the grant. Passing
    /// the descriptor over the wire would close it; the protocol carries no
    /// descriptors.
    ///
    /// # Errors
    ///
    /// Returns [`ArtifactError::CellPathOccupied`] when a non-directory entry
    /// sits at `out/<n>`, [`ArtifactError::CellFileOccupied`] when a directory
    /// sits at `stdout.txt` or `stderr.txt`, and [`ArtifactError::Io`] when a
    /// directory cannot be made or opened, a name cannot be cleared, or an
    /// output file cannot be created.
    pub fn prepare_cell(&self, n: u64) -> Result<CellPaths, ArtifactError> {
        let name = n.to_string();
        let dir = self.root.join(&name);
        let anchored_dir = anchored(&self.root_file, &name);
        match fs::symlink_metadata(&anchored_dir) {
            Ok(metadata) if metadata.file_type().is_dir() => {}
            Ok(_) => {
                // A symlink or a plain file sits where the directory must go.
                // It is refused rather than removed: the store did not put it
                // there, and a cell that made it a symlink must not get a write
                // through the name it points at.
                return Err(ArtifactError::CellPathOccupied { path: dir });
            }
            Err(source) if source.kind() == std::io::ErrorKind::NotFound => {
                fs::create_dir(&anchored_dir).map_err(|source| ArtifactError::Io {
                    what: "create a cell directory",
                    path: dir.clone(),
                    source,
                })?;
            }
            Err(source) => {
                return Err(ArtifactError::Io {
                    what: "stat a cell directory",
                    path: dir,
                    source,
                });
            }
        }
        // The directory may be one a previous kernel left, or one a cell made
        // ahead of time; either way it is pinned now, and a name swapped for a
        // symlink between the check above and this open is refused rather than
        // followed.
        let dir_file = OpenOptions::new()
            .read(true)
            .custom_flags(nix::libc::O_DIRECTORY | nix::libc::O_NOFOLLOW | nix::libc::O_CLOEXEC)
            .open(&anchored_dir)
            .map_err(|source| ArtifactError::Io {
                what: "open a cell directory",
                path: dir.clone(),
                source,
            })?;
        let stdout = dir.join(STDOUT_FILE);
        let stderr = dir.join(STDERR_FILE);
        let stdout_pin = Arc::new(PinnedFile::create(&dir_file, STDOUT_FILE, stdout.clone())?);
        let stderr_pin = Arc::new(PinnedFile::create(&dir_file, STDERR_FILE, stderr.clone())?);
        self.cell_table().insert(
            n,
            CellFiles {
                dir: Arc::new(dir_file),
                stdout: stdout_pin,
                stderr: stderr_pin,
            },
        );
        Ok(CellPaths {
            dir,
            stdout,
            stderr,
        })
    }

    /// Resolve a claim from a frame against the cell's own directory.
    ///
    /// Three refusals, in the order a lie would be told: a path outside the
    /// cell's directory, a path that is not there, and a length that does not
    /// match the file. The last one matters because the frame's `bytes` is what
    /// the model is told the file holds; a runtime that reports a length it did
    /// not write is reporting a file the model will misread.
    ///
    /// # Errors
    ///
    /// Returns [`ArtifactError::Io`] when the claimed path cannot be resolved
    /// or stat'ed, [`ArtifactError::OutsideCell`] when it resolves outside the
    /// cell's directory, and [`ArtifactError::LengthMismatch`] when the file's
    /// length differs from `claim.bytes`.
    pub fn resolve_claim(
        &self,
        n: u64,
        claim: &ArtifactClaim,
    ) -> Result<ArtifactRef, ArtifactError> {
        let cell = self.root.join(n.to_string());
        let claimed = PathBuf::from(&claim.path);
        let resolved = if claimed.is_absolute() {
            claimed
        } else {
            self.root.join(claimed)
        };
        let resolved = fs::canonicalize(&resolved).map_err(|source| ArtifactError::Io {
            what: "resolve a claimed artifact",
            path: resolved.clone(),
            source,
        })?;
        if !resolved.starts_with(&cell) {
            return Err(ArtifactError::OutsideCell {
                path: resolved,
                cell,
            });
        }
        let metadata = fs::metadata(&resolved).map_err(|source| ArtifactError::Io {
            what: "stat a claimed artifact",
            path: resolved.clone(),
            source,
        })?;
        if metadata.len() != claim.bytes {
            return Err(ArtifactError::LengthMismatch {
                path: resolved,
                claimed: claim.bytes,
                actual: metadata.len(),
            });
        }
        Ok(ArtifactRef {
            path: resolved,
            bytes: metadata.len(),
        })
    }

    /// Check a `FileReport` against the file it names.
    ///
    /// A cell's `stdout` is a file the store created, so the report is checked
    /// against the cell's own path rather than resolved freely: the runtime
    /// names a path, the store knows which one it made. The length is read from
    /// the descriptor `prepare_cell` pinned, not from the name: a cell that
    /// replaced its own `stdout.txt` after the runtime wrote cannot make the
    /// report match some other file.
    ///
    /// # Errors
    ///
    /// Returns [`ArtifactError::UnexpectedPath`] when `report` names a path
    /// other than `expected`, [`ArtifactError::NoSuchCell`] when `n` has no
    /// prepared cell, [`ArtifactError::Io`] when the pinned file cannot be
    /// stat'ed, and [`ArtifactError::LengthMismatch`] when the file's length
    /// differs from `report.bytes`.
    pub fn check_report(
        &self,
        n: u64,
        report: &FileReport,
        expected: &Path,
    ) -> Result<ArtifactRef, ArtifactError> {
        let named = PathBuf::from(&report.path);
        if named != expected {
            return Err(ArtifactError::UnexpectedPath {
                named,
                expected: expected.to_path_buf(),
                cell: self.root.join(n.to_string()),
            });
        }
        let pinned = self.pinned(n, expected)?;
        let actual = pinned.bytes()?;
        if actual != report.bytes {
            return Err(ArtifactError::LengthMismatch {
                path: expected.to_path_buf(),
                claimed: report.bytes,
                actual,
            });
        }
        Ok(ArtifactRef {
            path: expected.to_path_buf(),
            bytes: actual,
        })
    }

    /// The bounded tail of one of a cell's output files.
    ///
    /// `file` selects a descriptor, it is never opened: the bytes are read from
    /// the inode `prepare_cell` created. A cell that swapped its own `stdout.txt`
    /// for a symlink or a hardlink gets the bytes it wrote back, not the
    /// target's.
    ///
    /// # Errors
    ///
    /// Returns [`ArtifactError::NoSuchCell`] when `n` has no prepared cell,
    /// [`ArtifactError::UnexpectedPath`] when `file` is not one of its two
    /// output files, and [`ArtifactError::Io`] when the pinned file cannot be
    /// stat'ed, seeked or read.
    pub fn tail(&self, n: u64, file: &Path, cap: usize) -> Result<Tail, ArtifactError> {
        self.pinned(n, file)?.tail(cap)
    }

    /// The pinned file at `path`, or a typed refusal.
    fn pinned(&self, n: u64, path: &Path) -> Result<Arc<PinnedFile>, ArtifactError> {
        let cell = self.cell_files(n)?;
        cell.pinned(path)
            .ok_or_else(|| ArtifactError::UnexpectedPath {
                named: path.to_path_buf(),
                expected: cell.stdout.path.clone(),
                cell: self.root.join(n.to_string()),
            })
    }

    /// The descriptors of cell `n`, or a typed refusal.
    fn cell_files(&self, n: u64) -> Result<CellFiles, ArtifactError> {
        let cells = self.cell_table();
        cells
            .get(&n)
            .cloned()
            .ok_or_else(|| ArtifactError::NoSuchCell {
                n,
                dir: self.root.join(n.to_string()),
            })
    }

    /// Read a spilled result back, refusing a path outside the cell.
    ///
    /// The file is opened from the pinned cell directory rather than by its
    /// name, for the same reason [`ArtifactStore::read_range`] is: a background
    /// command the cell started outlives the cell and can swap a name between
    /// the claim's resolution and the read.
    ///
    /// # Errors
    ///
    /// Returns [`ArtifactError::Io`] when the path cannot be resolved, opened
    /// or read, [`ArtifactError::OutsideCell`] when it resolves outside the
    /// cell, [`ArtifactError::NoSuchCell`] when `n` has no prepared cell,
    /// [`ArtifactError::LengthMismatch`] when the file's length differs from
    /// `artifact.bytes`, and [`ArtifactError::NotUtf8`] when the bytes are not
    /// UTF-8.
    pub fn read_artifact(&self, n: u64, artifact: &ArtifactRef) -> Result<String, ArtifactError> {
        let claim = ArtifactClaim {
            path: artifact.path_text(),
            bytes: artifact.bytes,
        };
        let resolved = self.resolve_claim(n, &claim)?;
        let cell_files = self.cell_files(n)?;
        let relative = relative_to(&resolved.path, &self.root.join(n.to_string()))?;
        let handle =
            open_beneath(&cell_files.dir, relative).map_err(|source| ArtifactError::Io {
                what: "open an artifact",
                path: resolved.path.clone(),
                source,
            })?;
        let mut bytes = Vec::new();
        let mut handle = handle;
        handle
            .read_to_end(&mut bytes)
            .map_err(|source| ArtifactError::Io {
                what: "read an artifact",
                path: resolved.path.clone(),
                source,
            })?;
        String::from_utf8(bytes).map_err(|error| ArtifactError::NotUtf8 {
            path: resolved.path,
            detail: error.to_string(),
        })
    }

    /// `out(n)`: the artifacts cell `n` produced.
    ///
    /// The accessor a model uses after it has seen a digest and wants the file.
    /// A cell whose directory is gone - never run, or collected by
    /// [`ArtifactStore::collect`] - is [`ArtifactError::NoSuchCell`] rather than
    /// an empty answer, because "the bytes are gone" and "the bytes are empty"
    /// are different facts and a model that cannot tell them apart will retry a
    /// cell it did not need to run.
    ///
    /// # Errors
    ///
    /// Returns [`ArtifactError::NoSuchCell`] when `n` has no prepared cell, and
    /// [`ArtifactError::Io`] when the spilled result cannot be opened, stat'ed
    /// or read, or an output file cannot be described.
    pub fn out(&self, n: u64) -> Result<CellArtifacts, ArtifactError> {
        let dir = self.root.join(n.to_string());
        let cell = {
            let cells = self.cell_table();
            cells
                .get(&n)
                .cloned()
                .ok_or_else(|| ArtifactError::NoSuchCell {
                    n,
                    dir: dir.clone(),
                })?
        };
        let result = describe_result(&anchored(&cell.dir, RESULT_FILE), &dir.join(RESULT_FILE))?;
        Ok(CellArtifacts {
            n,
            dir,
            stdout: cell.stdout.describe()?,
            stderr: cell.stderr.describe()?,
            result,
            stdout_pin: Arc::clone(&cell.stdout),
            stderr_pin: Arc::clone(&cell.stderr),
        })
    }

    /// A bounded slice of one of a cell's files.
    ///
    /// This is how a caller reads past the digest. Two refusals, and both are the
    /// point of the method: a file outside the cell's own directory, and a slice
    /// larger than [`TAIL_CAP_BYTES`]. There is deliberately no whole-file read:
    /// the one thing this module exists to prevent is a large result entering a
    /// context window by accident, and a method that could do it would be that
    /// accident with a name.
    ///
    /// The slice is read from the descriptor the store pinned, never from the
    /// name it resolved: for `stdout.txt` and `stderr.txt` that is the file
    /// [`ArtifactStore::prepare_cell`] created, and for anything else under the
    /// cell it is opened one component at a time beneath the pinned cell
    /// directory. A background command the cell started outlives the cell, so a
    /// name can be swapped between this method's containment check and its read;
    /// the descriptor makes that swap change nothing.
    ///
    /// # The residual
    ///
    /// A hard link is not a name that resolves elsewhere: an entry *inside* the
    /// cell can share an inode with a file the cell could not otherwise open,
    /// and no path check can tell it from a file the cell wrote. Under R2.8 the
    /// kernel's landlock ruleset is the boundary for that, and a cell's own
    /// `bash()` already reaches every byte in the workspace; this method's
    /// containment is a guardrail for the host's own reads, not a second
    /// boundary. Closing it would mean reading only the three pinned inodes,
    /// which would refuse the `bash/<m>/stdout.txt` files a model legitimately
    /// reads by name.
    ///
    /// # Errors
    ///
    /// Returns [`ArtifactError::SliceTooLarge`] when `len` is past
    /// [`TAIL_CAP_BYTES`], [`ArtifactError::Io`] when `file` cannot be
    /// resolved, opened or read, [`ArtifactError::OutsideCell`] when it
    /// resolves outside the cell, and [`ArtifactError::NoSuchCell`] when `n`
    /// has no prepared cell.
    pub fn read_range(
        &self,
        n: u64,
        file: &Path,
        offset: u64,
        len: usize,
    ) -> Result<Vec<u8>, ArtifactError> {
        if len > TAIL_CAP_BYTES {
            return Err(ArtifactError::SliceTooLarge {
                requested: len,
                cap: TAIL_CAP_BYTES,
            });
        }
        let cell = self.root.join(n.to_string());
        let resolved = fs::canonicalize(file).map_err(|source| ArtifactError::Io {
            what: "resolve an artifact slice",
            path: file.to_path_buf(),
            source,
        })?;
        if !resolved.starts_with(&cell) {
            return Err(ArtifactError::OutsideCell {
                path: resolved,
                cell,
            });
        }
        let cell_files = self.cell_files(n)?;
        if let Some(pin) = cell_files.pinned(&resolved) {
            return slice_at(&pin.file, offset, len, &resolved);
        }
        let relative = relative_to(&resolved, &cell)?;
        let handle =
            open_beneath(&cell_files.dir, relative).map_err(|source| ArtifactError::Io {
                what: "open an artifact slice",
                path: resolved.clone(),
                source,
            })?;
        slice_at(&handle, offset, len, &resolved)
    }

    /// Keep the newest `keep` cells and remove the rest.
    ///
    /// The caller schedules this; the store does not decide when. Only numeric
    /// directory names are cells, so anything else under the root is left alone,
    /// and the newest cells are always the ones kept, which is what makes it
    /// safe to call between cells: the cell about to run is the one that does not
    /// exist yet.
    ///
    /// A directory that cannot be removed is an error, not a line in a log: the
    /// repository has already paid for one cleanup that failed silently.
    ///
    /// # Errors
    ///
    /// Returns [`ArtifactError::RootMoved`] when the root's name no longer
    /// names the pinned directory, and [`ArtifactError::Io`] when the root or a
    /// cell directory cannot be listed, walked or removed.
    pub fn collect(&self, keep: usize) -> Result<Collected, ArtifactError> {
        // The root is a name in a directory the cell can write, so a renamed
        // root with a symlink in its place would aim the walk and the removals
        // at somebody else's tree. The check answers `RootMoved`; the walk is
        // anchored to the descriptor so a swap after the check cannot redirect
        // it either.
        self.check_root()?;
        let entries =
            fs::read_dir(pinned(&self.root_file)).map_err(|source| ArtifactError::Io {
                what: "list the artifact root",
                path: self.root.clone(),
                source,
            })?;
        let mut cells = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|source| ArtifactError::Io {
                what: "read an artifact entry",
                path: self.root.clone(),
                source,
            })?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            let Ok(n) = name.parse::<u64>() else {
                continue;
            };
            // `file_type` does not follow: a cell that left a symlink named like
            // a cell is not a cell, and the collector must not walk its target.
            let file_type = match entry.file_type() {
                Ok(file_type) => file_type,
                Err(source) => {
                    return Err(ArtifactError::Io {
                        what: "read an artifact entry",
                        path: self.root.join(name),
                        source,
                    });
                }
            };
            if file_type.is_dir() {
                cells.push(n);
            }
        }
        cells.sort_unstable();
        let excess = cells.len().saturating_sub(keep);
        let mut collected = Collected::default();
        for n in cells.into_iter().take(excess) {
            let name = n.to_string();
            // The name is how the frame spells it; the descriptor is what is
            // walked and removed, so a cell that renames the root cannot aim
            // either at a tree the store did not open.
            let dir = self.root.join(&name);
            let anchored_dir = anchored(&self.root_file, &name);
            collected.bytes += directory_bytes(&anchored_dir)?;
            fs::remove_dir_all(&anchored_dir).map_err(|source| ArtifactError::Io {
                what: "remove a collected cell directory",
                path: dir.clone(),
                source,
            })?;
            collected.removed.push(n);
        }
        if !collected.removed.is_empty() {
            // The directory is gone, so `out(n)` is `NoSuchCell` again: a pinned
            // descriptor is not a retained artifact.
            let mut table = self.cell_table();
            for n in &collected.removed {
                table.remove(n);
            }
        }
        Ok(collected)
    }
}

/// The spilled result, if the cell produced one, opened without following a name.
///
/// `anchored` is where the descriptor of the cell's directory reads the entry
/// and `path` is where a frame spells it. The open never follows the final name,
/// and a FIFO is refused without blocking; a cell that left a symlink where the
/// runtime had put `result.txt` gets a typed refusal rather than the target.
fn describe_result(anchored: &Path, path: &Path) -> Result<Option<ArtifactRef>, ArtifactError> {
    let handle = match OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_CLOEXEC | nix::libc::O_NONBLOCK)
        .open(anchored)
    {
        Ok(handle) => handle,
        Err(source) if source.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(source) => {
            return Err(ArtifactError::Io {
                what: "open a spilled result",
                path: path.to_path_buf(),
                source,
            });
        }
    };
    let metadata = handle.metadata().map_err(|source| ArtifactError::Io {
        what: "stat a spilled result",
        path: path.to_path_buf(),
        source,
    })?;
    if !metadata.file_type().is_file() {
        return Err(ArtifactError::Io {
            what: "read a spilled result that is not a regular file",
            path: path.to_path_buf(),
            source: std::io::Error::from(std::io::ErrorKind::InvalidInput),
        });
    }
    Ok(Some(ArtifactRef {
        path: path.to_path_buf(),
        bytes: metadata.len(),
    }))
}

/// How many bytes a directory holds, without following a symlink.
///
/// A collected cell holds three flat files, so this is a walk of one level plus
/// whatever a cell's own `bash()` left behind. A symlink is counted as nothing
/// and not descended into: a cell can create one, and a collector that followed
/// it would walk out of the tree it is emptying.
fn directory_bytes(dir: &Path) -> Result<u64, ArtifactError> {
    let entries = fs::read_dir(dir).map_err(|source| ArtifactError::Io {
        what: "list a cell directory",
        path: dir.to_path_buf(),
        source,
    })?;
    let mut total = 0u64;
    for entry in entries {
        let entry = entry.map_err(|source| ArtifactError::Io {
            what: "read a cell directory entry",
            path: dir.to_path_buf(),
            source,
        })?;
        let path = entry.path();
        let file_type = entry.file_type().map_err(|source| ArtifactError::Io {
            what: "read a cell directory entry",
            path: path.clone(),
            source,
        })?;
        if file_type.is_symlink() {
            continue;
        }
        if file_type.is_dir() {
            total += directory_bytes(&path)?;
        } else {
            let metadata = entry.metadata().map_err(|source| ArtifactError::Io {
                what: "stat a cell directory entry",
                path: path.clone(),
                source,
            })?;
            total += metadata.len();
        }
    }
    Ok(total)
}

/// Decide where a result belongs: inline, or on disk.
///
/// The rule is one function so the runtime and the host cannot disagree about
/// it. The host only uses the decision to *validate*; the runtime uses it to
/// choose the frame it writes.
#[must_use]
pub fn result_is_inline(text: &str) -> bool {
    text.chars().count() <= RESULT_INLINE_CAP_CHARS
}

/// Why an artifact could not be written or resolved.
#[derive(Debug)]
pub enum ArtifactError {
    /// A filesystem call failed.
    Io {
        /// What was being attempted.
        what: &'static str,
        /// The path involved.
        path: PathBuf,
        /// What the system said.
        source: std::io::Error,
    },
    /// A claimed path is outside the cell's own directory.
    OutsideCell {
        /// The path claimed.
        path: PathBuf,
        /// The directory it had to be under.
        cell: PathBuf,
    },
    /// A report named a file the store did not create.
    UnexpectedPath {
        /// The path the frame named.
        named: PathBuf,
        /// The path the store created.
        expected: PathBuf,
        /// The cell.
        cell: PathBuf,
    },
    /// A frame's length does not match the file's.
    LengthMismatch {
        /// The file.
        path: PathBuf,
        /// The length the frame claimed.
        claimed: u64,
        /// The length on disk.
        actual: u64,
    },
    /// An artifact is not UTF-8.
    NotUtf8 {
        /// The file.
        path: PathBuf,
        /// What the decoder said.
        detail: String,
    },
    /// `out(n)` named a cell whose directory is not there.
    NoSuchCell {
        /// The ordinal.
        n: u64,
        /// Where it would have been.
        dir: PathBuf,
    },
    /// A read asked for more than one bounded slice.
    SliceTooLarge {
        /// How many bytes were asked for.
        requested: usize,
        /// The cap.
        cap: usize,
    },
    /// A non-directory entry sits where a cell's output directory must go.
    CellPathOccupied {
        /// The entry in the way.
        path: PathBuf,
    },
    /// A directory sits where one of a cell's output files must go.
    ///
    /// `unlink` cannot drop a directory, so unlike a symlink, hardlink, FIFO or
    /// plain file at the same name, this entry cannot be cleared and replaced.
    CellFileOccupied {
        /// The entry in the way.
        path: PathBuf,
    },
    /// A directory sits where a session file must go.
    ///
    /// The session's stderr log and event log are names `unlink` can clear, but
    /// a directory is not a name: it cannot be dropped, and creating a file at
    /// it would replace a tree with a file.
    SessionFileOccupied {
        /// The entry in the way.
        path: PathBuf,
    },
    /// A non-directory entry sits where the path to the artifact tree needs a
    /// directory.
    ///
    /// The plain-file and FIFO case, distinct from [`ArtifactError::AncestorSymlink`]:
    /// nothing is being followed, and the entry is simply in the way.
    NotADirectory {
        /// The entry in the way.
        path: PathBuf,
    },
    /// A directory on the way to the artifact root is a symlink.
    ///
    /// The session path is inside the workspace a cell can write, so a link at
    /// `.replen`, `sessions` or the session id is a link some earlier cell left.
    /// The store does not follow it: the resolved tree would be outside the
    /// workspace the host may write.
    AncestorSymlink {
        /// The component that is a link.
        path: PathBuf,
    },
    /// The artifact root's name no longer names the directory the store opened.
    RootMoved {
        /// The root path whose entry was replaced.
        path: PathBuf,
    },
    /// The session directory's name no longer names the directory the run
    /// pinned.
    ///
    /// The creates themselves go through the descriptor, so this is not a
    /// write aimed elsewhere: it is a refusal to report a path that has stopped
    /// naming what the run wrote. A cell that renames the session directory
    /// during its run and leaves a link at the old name is the case.
    SessionMoved {
        /// The session path whose entry was replaced.
        path: PathBuf,
    },
}

impl std::fmt::Display for ArtifactError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io { what, path, source } => {
                write!(f, "{what} at {}: {source}", path.display())
            }
            Self::OutsideCell { path, cell } => write!(
                f,
                "{} is outside the cell directory {}",
                path.display(),
                cell.display()
            ),
            Self::UnexpectedPath {
                named,
                expected,
                cell,
            } => write!(
                f,
                "a frame named {} where the cell {} has {}",
                named.display(),
                cell.display(),
                expected.display()
            ),
            Self::LengthMismatch {
                path,
                claimed,
                actual,
            } => write!(
                f,
                "a frame claims {} bytes for {} which holds {actual}",
                claimed,
                path.display()
            ),
            Self::NotUtf8 { path, detail } => {
                write!(f, "{} is not UTF-8: {detail}", path.display())
            }
            Self::NoSuchCell { n, dir } => {
                write!(
                    f,
                    "out({n}) has no artifacts: {} is not there",
                    dir.display()
                )
            }
            Self::SliceTooLarge { requested, cap } => write!(
                f,
                "a read of {requested} bytes is past the {cap}-byte slice cap"
            ),
            Self::CellPathOccupied { path } => write!(
                f,
                "{} is not a directory, so a cell's output directory cannot be made there",
                path.display()
            ),
            Self::CellFileOccupied { path } => write!(
                f,
                "{} is a directory, so a cell's output file cannot be created there",
                path.display()
            ),
            Self::SessionFileOccupied { path } => write!(
                f,
                "{} is a directory, so a session file cannot be created there",
                path.display()
            ),
            Self::NotADirectory { path } => write!(
                f,
                "{} is not a directory, so the path to the artifact tree cannot continue \
                 through it",
                path.display()
            ),
            Self::AncestorSymlink { path } => write!(
                f,
                "{} is a symlink where the path to the artifact tree must hold a directory",
                path.display()
            ),
            Self::RootMoved { path } => write!(
                f,
                "{} no longer names the artifact root the store opened",
                path.display()
            ),
            Self::SessionMoved { path } => write!(
                f,
                "{} no longer names the session directory the run pinned",
                path.display()
            ),
        }
    }
}

impl std::error::Error for ArtifactError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_small_result_stays_inline_and_a_large_one_does_not() {
        assert!(result_is_inline("3"));
        assert!(!result_is_inline(&"x".repeat(RESULT_INLINE_CAP_CHARS + 1)));
        assert!(result_is_inline(&"x".repeat(RESULT_INLINE_CAP_CHARS)));
    }

    #[test]
    fn a_session_directory_outside_the_workspace_is_pinned_and_a_link_is_refused()
    -> Result<(), Box<dyn std::error::Error>> {
        // The audit record lives under `state_dir`, outside the workspace, and
        // its directory is the daemon's name. The pin is the same one
        // `open_in` uses: a symlink at the name is a refusal rather than an
        // adopted tree.
        let root = crate::replen_testkit::TempDir::new("kernel-open-dir")?;
        let real = root.path().join("state");
        std::fs::create_dir(&real)?;
        let pinned = SessionDir::open_dir(&real)?;
        assert_eq!(pinned.path(), real);

        let link = root.path().join("state-link");
        std::os::unix::fs::symlink(&real, &link)?;
        let refused = SessionDir::open_dir(&link)
            .err()
            .ok_or("a symlinked session directory must be refused")?;
        assert!(
            matches!(&refused, ArtifactError::Io { path, .. } if path == &link),
            "the refusal names the link: {refused}"
        );
        Ok(())
    }

    #[test]
    fn a_run_log_name_parses_only_its_own_shape() -> Result<(), crate::replen_core::IdError> {
        let shape = RunLogName::new("kernel-", ".stderr.log");
        let run = RunId::parse("run_00000000000000000000000001")?;
        assert_eq!(shape.run(&shape.name(run)), Some(run));
        // `RunId::parse` is lenient, so a respelled name is the same run: the
        // collector removes the name it listed, and this is why.
        let respelled = format!("kernel-{}.stderr.log", run.to_string().to_uppercase());
        assert_ne!(respelled, shape.name(run));
        assert_eq!(shape.run(&respelled), Some(run));
        // Everything the session directory holds that this walk did not write.
        assert_eq!(shape.run("notes.txt"), None);
        assert_eq!(shape.run("kernel-not-a-run.stderr.log"), None);
        assert_eq!(shape.run("kernel-.stderr.log"), None);
        assert_eq!(
            shape.run("kernel-run_00000000000000000000000001.stderr"),
            None
        );
        Ok(())
    }

    #[test]
    fn a_run_named_entry_that_is_already_gone_is_collected()
    -> Result<(), Box<dyn std::error::Error>> {
        // The walk lists, then removes. Between the two a cell can remove an
        // entry itself - the session directory is inside the workspace - and
        // the state the removal wants is "the entry is not there". Treating
        // that as a failure is a self-DoS: a cleanup a cell can turn into a
        // refusal of the next run, on a name the walk did not write.
        let root = crate::replen_testkit::TempDir::new("kernel-run-log-gone")?;
        let store = ArtifactStore::open_in(
            root.path(),
            Path::new(crate::replen_core::WORKSPACE_MARKER)
                .join("sessions")
                .join("gone")
                .join("out"),
        )?;
        let session = store.session();
        let name = RunId::parse("run_00000000000000000000000001")?.to_string();
        assert!(!session.path().join(&name).exists());
        remove_run_entry(&session, &name, RunLogKind::File)?;
        remove_run_entry(&session, &name, RunLogKind::Directory)?;

        // A removal that fails for any other reason is still an error: a
        // cleanup that failed silently is how a disk fills. `remove_file`
        // cannot drop a non-empty directory, so the walk reports the entry.
        std::fs::create_dir(session.path().join(&name))?;
        std::fs::write(session.path().join(&name).join("body-0.bin"), b"a body")?;
        let error = remove_run_entry(&session, &name, RunLogKind::File)
            .err()
            .ok_or("a removal that cannot drop the entry must be an error")?;
        assert!(
            matches!(&error, ArtifactError::Io { path, .. } if path.ends_with(&name)),
            "the error names the entry: {error}"
        );
        Ok(())
    }

    #[test]
    fn a_tail_that_fitted_delivered_every_byte_and_saved_none() {
        // The file is exactly what the text holds: nothing stayed behind, and
        // the saving is a measured zero rather than an unknown.
        let tail = Tail {
            text: String::from("done\n"),
            bytes: 5,
            truncated: false,
        };
        assert_eq!(tail.delivered(), 5);
        assert_eq!(tail.saved(), 0);
    }

    #[test]
    fn a_truncated_tail_delivers_its_text_and_saves_the_rest() {
        let tail = Tail {
            text: String::from("tail"),
            bytes: 10,
            truncated: true,
        };
        assert_eq!(tail.delivered(), 4);
        assert_eq!(tail.saved(), 6);
    }

    #[test]
    fn a_digest_adds_both_streams_and_keeps_the_value_out_of_it() {
        let digest = Digest {
            stdout: Tail {
                text: String::from("out"),
                bytes: 9,
                truncated: true,
            },
            stderr: Tail {
                text: String::from("err"),
                bytes: 3,
                truncated: false,
            },
        };
        assert_eq!(digest.produced(), 12);
        assert_eq!(digest.delivered(), 6);
        assert_eq!(digest.saved(), 6);
    }
}
