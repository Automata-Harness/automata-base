//! The verified open of an event log: the reader that copies it, and the
//! writer that reopens it.
//!
//! # What is verified
//!
//! A reader that hands SQLite a path lets SQLite resolve the name, and the
//! name sits in a session directory a cell can write. A cell that leaves a
//! symlink at `events.sqlite`, or at the `-wal` and `-shm` siblings SQLite
//! derives from it, aims the read at an inode the host did not create. This
//! module resolves those three names once, relative to a descriptor on the
//! session directory, whose own name is opened with `O_NOFOLLOW`:
//!
//! - a symlink is refused with [`StoreError::Symlink`], by `lstat` and again by
//!   `O_NOFOLLOW` if the entry is swapped between the two;
//! - a non-regular file is refused with [`StoreError::NotAFile`]; the open is
//!   `O_NONBLOCK`, so a FIFO planted after the `lstat` fails the type check
//!   instead of blocking the reader;
//! - a file with more than one name is refused with [`StoreError::Linked`].
//!
//! The descriptors are kept for the duration of the copy, so the reader reads
//! the inodes it verified even if the names move afterwards.
//!
//! The session directory is held to the same rule as the three names: a
//! symlink at it is refused. A link can be re-pointed between the fold and the
//! first append, and the writer cannot tell a stable link from one that was
//! moved, so both paths refuse it rather than let a session be read and then
//! refuse its first append.
//!
//! # Why the reader reads a copy, and what the WAL costs
//!
//! SQLite derives the WAL name by appending `-wal` to the database path it was
//! given. A pinned descriptor has no such sibling: `/proc/self/fd/N-wal` does
//! not exist, and SQLite on `/proc/self/fd/N` therefore either reads a log that
//! was checkpointed or fails outright when an un-checkpointed WAL is present.
//! A resumed session after a crash is exactly the case that needs the WAL, so
//! reading the descriptor alone is not an option.
//!
//! The reader therefore copies the pinned log and the pinned `-wal` bytes into
//! a private directory under the scratch root its caller names, and SQLite
//! opens that copy read-only. The store reads no environment variable to pick
//! the root: a production reader passes the workspace state directory, and a
//! test passes its fixture. The consequence is stated rather than hidden:
//! SQLite recovers the copied WAL into the copy, and the host's WAL is left
//! un-checkpointed. The next writer recovers it from the real log as it always
//! did. The read is a snapshot as of the copy; a commit that lands after the
//! copy is not in it. Nothing SQLite does touches the host log: no migration,
//! no WAL creation, no write on an old schema.
//!
//! The copy is checked against the pinned files' metadata before and after, and
//! retried a bounded number of times. A checkpoint that lands mid-copy moves
//! the main file's timestamp and a writer's commit moves the WAL's, so a pair
//! copied across one is discarded rather than replayed over a newer log.
//!
//! A scratch that cannot be removed is reported on stderr and left behind; it
//! is never a panic. A caller that wants the typed refusal asks the store to
//! close instead of dropping it.
//!
//! # Why the writer resolves the three names through a directory descriptor
//!
//! A resumed session's log is folded through the read-only copy above, and the
//! first append reopens the log **for writing**. That open has to hand SQLite a
//! path, because the `-wal` and `-shm` it writes are derived from it, so the
//! copy is not available and a descriptor is not enough. What is available is
//! the directory: [`VerifiedWriter`] resolves the log and both siblings once
//! through a descriptor on the session directory, refuses the same three
//! shapes the reader refuses, and hands SQLite a path that re-enters that
//! descriptor. A link at a sibling is therefore refused before the open, and
//! the siblings SQLite creates land beside the verified log rather than under a
//! path a rename could have re-pointed. The names are confirmed after SQLite
//! opened them and before `prepare` writes, and the siblings again once
//! `prepare` has created the ones it will write through, so a permanent swap
//! between the resolve and the open is a refusal rather than a decoy SQLite
//! initializes. The residual - a name that moves away and back across the open
//! itself, and a regular forged sibling created inside the window - is stated
//! on [`VerifiedWriter`] rather than hidden.

use std::ffi::{OsStr, OsString};
use std::fs::{File, Metadata, OpenOptions};
use std::io::{self, Seek, SeekFrom};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::os::unix::io::AsRawFd as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::replen_store::error::StoreError;
use crate::replen_store::store::LogIdentity;

/// `O_NOFOLLOW` on Linux: refuse a symlink at the last component.
///
/// `nix` is not a dependency of this crate and a manifest change is outside
/// this item, so the Linux value is named here with the two other flags this
/// module needs. The crate is Linux-only, like the rest of the harness.
const O_NOFOLLOW: i32 = 0o400_000;

/// `O_CLOEXEC`: the descriptor does not follow this process into a child.
const O_CLOEXEC: i32 = 0o2_000_000;

/// `O_NONBLOCK`: a FIFO opened as a database does not wait for a writer.
const O_NONBLOCK: i32 = 0o4_000;

/// `O_DIRECTORY`: the open names a directory, and a file at the name fails it.
const O_DIRECTORY: i32 = 0o200_000;

/// `ELOOP` on Linux: the open met a symlink where `O_NOFOLLOW` refuses one.
const ELOOP: i32 = 40;

/// `ENOTDIR` on Linux: a component of the path is not a directory.
const ENOTDIR: i32 = 20;

/// The log's file name inside a session directory.
pub const LOG_FILE: &str = "events.sqlite";

/// The WAL sibling SQLite derives from the log's name.
const WAL_SUFFIX: &str = "-wal";

/// The shared-memory sibling SQLite derives from the log's name.
const SHM_SUFFIX: &str = "-shm";

/// How many times a copy is retried when the source moved underneath it.
///
/// The retry exists for a checkpoint or a commit that lands during the copy:
/// the copy is discarded and taken again. Eight attempts is far more than a
/// checkpoint takes to settle, and a log still moving after eight is reported
/// rather than read torn.
const COPY_ATTEMPTS: usize = 8;

/// The serial number that keeps two scratch directories in one process apart.
static COUNTER: AtomicU64 = AtomicU64::new(0);

/// A source log and its siblings, pinned and verified.
///
/// The three descriptors stay alive while the bytes are copied; the names may
/// move afterwards and this reader does not care, because it no longer reads
/// them.
pub struct VerifiedLog {
    /// The pinned log descriptor.
    log: File,
    /// The pinned WAL descriptor, when the name exists.
    wal: Option<File>,
    /// The pinned shared-memory descriptor, when the name exists.
    ///
    /// The copy does not include it; the file is verified because a reader that
    /// refuses a link at the log must refuse one at every sibling SQLite would
    /// otherwise touch, and because the type check is what refuses a FIFO
    /// planted at `-shm`.
    _shm: Option<File>,
    /// The identity of the pinned log, for a writer that reopens by name.
    identity: LogIdentity,
    /// The path a refusal names.
    path: PathBuf,
}

impl VerifiedLog {
    /// Resolve the log and its siblings once, refusing anything but a regular
    /// file with one name.
    ///
    /// The session directory is pinned with `O_NOFOLLOW` too, so a symlink at
    /// it is [`StoreError::Symlink`]: the writer refuses the same shape, and a
    /// session directory is either pinned on both paths or refused on both.
    pub(crate) fn open(path: &Path) -> Result<Self, StoreError> {
        let (name, parent) = split(path)?;
        let directory = pin_directory(parent)?;

        let log_path = path.to_path_buf();
        let log = pin(&directory, name, &log_path)?.ok_or_else(|| StoreError::Io {
            path: log_path.clone(),
            error: io::Error::from(io::ErrorKind::NotFound),
        })?;
        let wal = pin_sibling(&directory, name, WAL_SUFFIX, path)?;
        let shm = pin_sibling(&directory, name, SHM_SUFFIX, path)?;

        let metadata = log.metadata().map_err(|error| StoreError::Io {
            path: log_path.clone(),
            error,
        })?;
        Ok(Self {
            identity: LogIdentity {
                device: metadata.dev(),
                inode: metadata.ino(),
            },
            log,
            wal,
            _shm: shm,
            path: path.to_path_buf(),
        })
    }

    /// The identity of the pinned log.
    pub(crate) const fn identity(&self) -> LogIdentity {
        self.identity
    }

    /// Copy the pinned log and WAL into `destination`.
    ///
    /// The destination is this reader's own directory. The copy is discarded
    /// and retried when the pinned files change while it is taken.
    pub(crate) fn copy_into(&self, destination: &Path) -> Result<(), StoreError> {
        let log_copy = destination.join(LOG_FILE);
        let wal_copy = destination.join(format!("{LOG_FILE}{WAL_SUFFIX}"));

        for _ in 0..COPY_ATTEMPTS {
            let before = self.stamp()?;
            copy_file(&self.log, &log_copy, &self.path)?;
            match &self.wal {
                Some(wal) => {
                    let wal_path = sibling(&self.path, WAL_SUFFIX);
                    copy_file(wal, &wal_copy, &wal_path)?;
                }
                None => {
                    if wal_copy.exists() {
                        std::fs::remove_file(&wal_copy).map_err(|error| StoreError::Io {
                            path: wal_copy.clone(),
                            error,
                        })?;
                    }
                }
            }
            let after = self.stamp()?;
            if before == after {
                return Ok(());
            }
        }
        Err(StoreError::Moved {
            path: self.path.clone(),
        })
    }

    /// The metadata that says whether the pinned files moved.
    fn stamp(&self) -> Result<Stamp, StoreError> {
        Ok(Stamp {
            log: stamp_of(&self.log, &self.path)?,
            wal: match &self.wal {
                Some(wal) => Some(stamp_of(wal, &sibling(&self.path, WAL_SUFFIX))?),
                None => None,
            },
        })
    }
}

/// The three names a writer may open, resolved through one directory
/// descriptor.
///
/// SQLite needs a path, not a descriptor: it derives the `-wal` and `-shm`
/// siblings it writes from the name it was given, and a descriptor has no such
/// siblings - the reason the read path copies rather than opening the log it
/// pinned. The writer therefore resolves the log and both siblings **once**,
/// through a descriptor on the directory that holds them, and hands SQLite the
/// path that re-enters that descriptor:
///
/// - a symlink, a non-regular file and a file with more than one name at any of
///   the three is refused with the store's typed refusal, naming the path, and
///   refused **before** SQLite is handed anything;
/// - the log has to be the inode the verified read folded ([`LogIdentity`]), so
///   a name swapped since the fold is [`StoreError::Moved`];
/// - the `-wal` and `-shm` SQLite creates land inside the directory this
///   descriptor pins, because the path it is given re-enters it.
///
/// The check and the open are still two trips through a name, so the writer is
/// confirmed again as soon as SQLite has opened the file: [`Self::confirm_log`]
/// before anything is written through the connection, then
/// [`Self::confirm_siblings`] immediately - a permanent swap is refused before
/// `prepare` can initialize the decoy - and once more after `prepare`, when the
/// siblings SQLite writes through exist. A rename that lands between the
/// resolve and the open is a refusal rather than an adopted log.
///
/// What no by-name open can see is a name that moves away and back across the
/// open itself; SQLite offers no way to hand it a descriptor, so that residual
/// is stated rather than hidden. The sibling confirmation is a link-and-type
/// check, not a content check: a **regular**, single-link `-wal` or `-shm`
/// created inside the window, on the log's filesystem, is accepted, because
/// SQLite's file format is not this module's to validate. A cell that can write
/// the sibling can write the log beside it; what the confirmation refuses is a
/// name aimed at an inode the verified directory does not own. That limit sits
/// beside the rename residual rather than behind a second reader.
///
/// The descriptor is needed only while SQLite resolves the path it is handed:
/// the unix VFS examines each element with `lstat` and substitutes a symlink's
/// target, so `/proc/self/fd/<n>` becomes the real path of the directory the
/// descriptor pins - the current one, even if the directory was renamed - and
/// the connection holds that path from then on.
pub struct VerifiedWriter {
    /// The directory the three names are resolved inside.
    directory: File,
    /// The log's name inside it.
    name: OsString,
    /// The path a refusal names, as the caller spelled it.
    path: PathBuf,
    /// The inode the verified read folded.
    identity: LogIdentity,
    /// The `-wal` inode, when the name existed before the open.
    wal: Option<LogIdentity>,
    /// The `-shm` inode, when the name existed before the open.
    shm: Option<LogIdentity>,
}

impl VerifiedWriter {
    /// Resolve the log and both siblings through one directory descriptor.
    ///
    /// A directory that is a symlink is refused: a link can be re-pointed
    /// between the fold and the append, and the path SQLite is handed would
    /// then write in a directory the fold never read. The reader refuses the
    /// same shape, so a session directory that can be folded can also be
    /// reopened. A link at any of the three names is refused by [`pin`], and a
    /// log that is not the folded inode is [`StoreError::Moved`].
    pub(crate) fn open(path: &Path, identity: LogIdentity) -> Result<Self, StoreError> {
        let (name, parent) = split(path)?;
        let directory = pin_directory(parent)?;
        let log = pin(&directory, name, path)?.ok_or_else(|| StoreError::Io {
            path: path.to_path_buf(),
            error: io::Error::from(io::ErrorKind::NotFound),
        })?;
        if identity_of(&log, path)? != identity {
            return Err(StoreError::Moved {
                path: path.to_path_buf(),
            });
        }
        let wal = pin_sibling(&directory, name, WAL_SUFFIX, path)?;
        let shm = pin_sibling(&directory, name, SHM_SUFFIX, path)?;
        Ok(Self {
            directory,
            name: name.to_os_string(),
            path: path.to_path_buf(),
            identity,
            wal: identity_of_opt(wal, &sibling(path, WAL_SUFFIX))?,
            shm: identity_of_opt(shm, &sibling(path, SHM_SUFFIX))?,
        })
    }

    /// The path SQLite is handed: it re-enters the pinned directory.
    pub(crate) fn anchored(&self) -> PathBuf {
        anchored(&self.directory, &self.name)
    }

    /// Confirm the log after SQLite opened it, before anything is written.
    ///
    /// `prepare` is the first thing that writes - a migration, a journal-mode
    /// change - so this runs before it: a name that moved must be a refusal
    /// rather than a write through whatever the name now means.
    pub(crate) fn confirm_log(&self) -> Result<(), StoreError> {
        let log =
            pin(&self.directory, &self.name, &self.path)?.ok_or_else(|| StoreError::Moved {
                path: self.path.clone(),
            })?;
        if identity_of(&log, &self.path)? != self.identity {
            return Err(StoreError::Moved {
                path: self.path.clone(),
            });
        }
        Ok(())
    }

    /// Confirm the siblings after SQLite opened the database, and again once
    /// it created the ones it will write through.
    ///
    /// A sibling that existed before the open must still be the inode that was
    /// verified; one that did not exist is SQLite's to create, and all this can
    /// say about it is that it is a regular file with one name on the log's
    /// filesystem. A sibling that existed and is now gone is a rename, and a
    /// rename is a refusal. The first call catches a permanent swap before
    /// `prepare` initializes the decoy; the second catches the honest creation
    /// and anything that moved while `prepare` ran.
    pub(crate) fn confirm_siblings(&self) -> Result<(), StoreError> {
        self.confirm_sibling(WAL_SUFFIX, self.wal)?;
        self.confirm_sibling(SHM_SUFFIX, self.shm)
    }

    /// Confirm one sibling. This is a link-and-type check, not a content check.
    ///
    /// A **regular**, single-link `-wal` or `-shm` created between the resolve
    /// and this call, on the log's filesystem, is accepted: SQLite's file format
    /// is not this module's to validate, and a cell that can write the sibling
    /// can write the log beside it. What the confirmation refuses is a name
    /// aimed at an inode the verified directory does not own.
    fn confirm_sibling(&self, suffix: &str, pinned: Option<LogIdentity>) -> Result<(), StoreError> {
        let name = with_suffix(&self.name, suffix);
        let path = sibling(&self.path, suffix);
        let Some(found) = pin(&self.directory, &name, &path)? else {
            return match pinned {
                Some(_) => Err(StoreError::Moved { path }),
                None => Ok(()),
            };
        };
        let found = identity_of(&found, &path)?;
        // The sibling SQLite created lives beside the log, so a name on another
        // filesystem is not SQLite's.
        if found.device != self.identity.device {
            return Err(StoreError::Moved { path });
        }
        if let Some(pinned) = pinned
            && pinned != found
        {
            return Err(StoreError::Moved { path });
        }
        Ok(())
    }
}

/// Split a log path into the name inside its directory and the directory.
fn split(path: &Path) -> Result<(&OsStr, &Path), StoreError> {
    let name = path.file_name().ok_or_else(|| StoreError::Io {
        path: path.to_path_buf(),
        error: io::Error::new(io::ErrorKind::InvalidInput, "the log path has no file name"),
    })?;
    let parent = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    Ok((name, parent))
}

/// Open the directory that holds the log, refusing a symlink at its name.
///
/// Both paths pin the session directory. The reader refuses a link because a
/// stable one can be re-pointed between the fold and the first append; the
/// writer additionally hands SQLite a path that re-enters this descriptor, so a
/// followed link would decide where `-wal` and `-shm` land. Refusing the same
/// shape on both sides is what keeps a foldable session reopenable.
fn pin_directory(parent: &Path) -> Result<File, StoreError> {
    // The same two steps `pin` takes: the entry is inspected, then opened with
    // `O_NOFOLLOW`, so an entry swapped between the two is still refused. Linux
    // reports `ENOTDIR` rather than `ELOOP` for `O_DIRECTORY` on a symlink,
    // which is why the inspection comes first: the refusal should say link, not
    // "not a directory", when the name is one.
    match std::fs::symlink_metadata(parent) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            return Err(StoreError::Symlink {
                path: parent.to_path_buf(),
            });
        }
        Ok(metadata) if !metadata.is_dir() => {
            return Err(StoreError::NotADirectory {
                path: parent.to_path_buf(),
            });
        }
        Ok(_) => {}
        Err(error) => {
            return Err(StoreError::Io {
                path: parent.to_path_buf(),
                error,
            });
        }
    }
    let directory = OpenOptions::new()
        .read(true)
        .custom_flags(O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC)
        .open(parent)
        .map_err(|error| match error.raw_os_error() {
            Some(ELOOP) => StoreError::Symlink {
                path: parent.to_path_buf(),
            },
            Some(ENOTDIR) => StoreError::NotADirectory {
                path: parent.to_path_buf(),
            },
            _ => StoreError::Io {
                path: parent.to_path_buf(),
                error,
            },
        })?;
    if !directory
        .metadata()
        .map_err(|error| StoreError::Io {
            path: parent.to_path_buf(),
            error,
        })?
        .is_dir()
    {
        return Err(StoreError::NotADirectory {
            path: parent.to_path_buf(),
        });
    }
    Ok(directory)
}

/// The identity of a pinned file.
fn identity_of(file: &File, path: &Path) -> Result<LogIdentity, StoreError> {
    let metadata = file.metadata().map_err(|error| StoreError::Io {
        path: path.to_path_buf(),
        error,
    })?;
    Ok(LogIdentity {
        device: metadata.dev(),
        inode: metadata.ino(),
    })
}

/// The identity of an optional pinned file.
fn identity_of_opt(file: Option<File>, path: &Path) -> Result<Option<LogIdentity>, StoreError> {
    match file {
        Some(file) => Ok(Some(identity_of(&file, path)?)),
        None => Ok(None),
    }
}

/// The metadata compared before and after a copy.
#[derive(PartialEq, Eq)]
struct Stamp {
    log: FileStamp,
    wal: Option<FileStamp>,
}

/// One file's size and timestamps.
#[derive(PartialEq, Eq)]
struct FileStamp {
    length: u64,
    modified: i64,
    modified_nanos: i64,
    changed: i64,
    changed_nanos: i64,
}

/// Read one descriptor's metadata as a [`FileStamp`].
fn stamp_of(file: &File, path: &Path) -> Result<FileStamp, StoreError> {
    let metadata = file.metadata().map_err(|error| StoreError::Io {
        path: path.to_path_buf(),
        error,
    })?;
    Ok(stamp(&metadata))
}

/// The parts of a metadata record a copy cares about.
fn stamp(metadata: &Metadata) -> FileStamp {
    FileStamp {
        length: metadata.len(),
        modified: metadata.mtime(),
        modified_nanos: metadata.mtime_nsec(),
        changed: metadata.ctime(),
        changed_nanos: metadata.ctime_nsec(),
    }
}

/// Copy one pinned file to `destination`, resetting the shared offset first.
fn copy_file(source: &File, destination: &Path, path: &Path) -> Result<(), StoreError> {
    let mut reader = source;
    reader
        .seek(SeekFrom::Start(0))
        .map_err(|error| StoreError::Io {
            path: path.to_path_buf(),
            error,
        })?;
    let mut writer = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(destination)
        .map_err(|error| StoreError::Io {
            path: destination.to_path_buf(),
            error,
        })?;
    io::copy(&mut reader, &mut writer).map_err(|error| StoreError::Io {
        path: path.to_path_buf(),
        error,
    })?;
    Ok(())
}

/// Open one entry beneath `directory`, or say why it is not a log entry.
///
/// `None` means the name does not exist, which is only allowed for a sibling.
fn pin(directory: &File, name: &OsStr, path: &Path) -> Result<Option<File>, StoreError> {
    let anchored = anchored(directory, name);
    match std::fs::symlink_metadata(&anchored) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            return Err(StoreError::Symlink {
                path: path.to_path_buf(),
            });
        }
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(StoreError::Io {
                path: path.to_path_buf(),
                error,
            });
        }
    }

    let file = OpenOptions::new()
        .read(true)
        .custom_flags(O_NOFOLLOW | O_CLOEXEC | O_NONBLOCK)
        .open(&anchored)
        .map_err(|error| {
            if error.raw_os_error() == Some(ELOOP) {
                StoreError::Symlink {
                    path: path.to_path_buf(),
                }
            } else {
                StoreError::Io {
                    path: path.to_path_buf(),
                    error,
                }
            }
        })?;

    let metadata = file.metadata().map_err(|error| StoreError::Io {
        path: path.to_path_buf(),
        error,
    })?;
    if !metadata.file_type().is_file() {
        return Err(StoreError::NotAFile {
            path: path.to_path_buf(),
        });
    }
    if metadata.nlink() != 1 {
        return Err(StoreError::Linked {
            path: path.to_path_buf(),
            links: metadata.nlink(),
        });
    }
    Ok(Some(file))
}

/// Pin a sibling if the name exists, and refuse a link at it.
fn pin_sibling(
    directory: &File,
    name: &OsStr,
    suffix: &str,
    path: &Path,
) -> Result<Option<File>, StoreError> {
    let sibling_name = with_suffix(name, suffix);
    let sibling_path = sibling(path, suffix);
    pin(directory, &sibling_name, &sibling_path)
}

/// A sibling's name, as an `OsString` rather than a formatted lossy string.
fn with_suffix(name: &OsStr, suffix: &str) -> OsString {
    let mut sibling = name.to_os_string();
    sibling.push(suffix);
    sibling
}

/// The path a sibling refusal names.
fn sibling(path: &Path, suffix: &str) -> PathBuf {
    path.file_name().map_or_else(
        || path.to_path_buf(),
        |name| path.with_file_name(with_suffix(name, suffix)),
    )
}

/// The path that re-enters a directory descriptor.
///
/// This is `openat` spelled through `/proc/self/fd`: the entry is resolved
/// inside the inode the descriptor names, not the directory the path named.
fn anchored(directory: &File, name: &OsStr) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", directory.as_raw_fd())).join(name)
}

/// A private directory holding the copy SQLite reads.
pub struct Scratch {
    path: PathBuf,
}

impl Scratch {
    /// Create a directory only this process can read, under `root`.
    ///
    /// The root is the caller's: the workspace state directory, or a temporary
    /// directory the caller configured. The store does not read the process
    /// environment to choose one, so a production read never lands in a test
    /// fixture root and a test hook has no way into the read path.
    pub(crate) fn new(root: &Path) -> Result<Self, StoreError> {
        std::fs::create_dir_all(root).map_err(|error| StoreError::Scratch {
            path: root.to_path_buf(),
            error,
        })?;
        let sequence = COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        let path = root.join(format!(
            "replen-store-read-{}-{sequence}-{nanos}",
            std::process::id()
        ));
        let mut builder = std::fs::DirBuilder::new();
        builder.mode(0o700);
        builder.create(&path).map_err(|error| StoreError::Scratch {
            path: path.clone(),
            error,
        })?;
        Ok(Self { path })
    }

    /// The directory the copy lives in.
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// Remove the copy and return the host's refusal when it cannot.
    ///
    /// The guard is suppressed before the removal is attempted: `mem::forget`
    /// keeps the `Drop` below from running a second, untyped removal over the
    /// same path, so the typed `ScratchRemove` here is the one report the
    /// caller gets. On failure the directory remains where it is - this call
    /// does not retry, and there is no guard left to try again - and it is the
    /// caller's to report or to remove. The `Drop` path stays the best-effort
    /// one for a caller that did not ask.
    pub(crate) fn remove(self) -> Result<(), StoreError> {
        let path = self.path.clone();
        core::mem::forget(self);
        std::fs::remove_dir_all(&path).map_err(|error| StoreError::ScratchRemove { path, error })
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        #[cfg(test)]
        drop_probe::record();
        // A cleanup failure is reported, not raised: the read has already
        // succeeded, and a full or unwritable state directory must not turn a
        // successful read into a panic.
        if let Err(error) = std::fs::remove_dir_all(&self.path) {
            eprintln!(
                "replen-store: left the read-only copy at {} behind: {error}",
                self.path.display()
            );
        }
    }
}

/// A test-only count of the `Drop` path running.
///
/// `remove` suppresses the guard with `mem::forget`; without a way to see the
/// guard run, a test could not tell "the typed failure was the only report"
/// from "the guard ran a second removal that also failed". The count is
/// thread-local, so a test reads its own drops while other tests run.
#[cfg(test)]
mod drop_probe {
    use core::cell::Cell;

    thread_local! {
        /// The number of `Scratch` drops on this thread.
        static DROPS: Cell<usize> = const { Cell::new(0) };
    }

    /// Count one drop on this thread.
    pub(super) fn record() {
        DROPS.with(|drops| drops.set(drops.get() + 1));
    }

    /// Forget the drops this thread has seen.
    pub(super) fn reset() {
        DROPS.with(|drops| drops.set(0));
    }

    /// How many drops this thread has seen.
    pub(super) fn count() -> usize {
        DROPS.with(Cell::get)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replen_core::SessionId;
    use crate::replen_events::{Actor, EventDraft, Payload, Timestamp};
    use crate::replen_store::store::Store;

    type Fallible = Result<(), Box<dyn std::error::Error>>;

    /// The identity a path resolves to now.
    fn identity_at(path: &Path) -> Result<LogIdentity, Box<dyn std::error::Error>> {
        let metadata = std::fs::metadata(path)?;
        Ok(LogIdentity {
            device: metadata.dev(),
            inode: metadata.ino(),
        })
    }

    /// Write one session creation, which is the least a log can hold.
    fn create_session(store: &mut Store) -> Fallible {
        let draft = EventDraft::new(
            Timestamp::from_millis(1_700_000_000_000),
            Actor::User,
            Payload::SessionCreated {
                session: SessionId::parse("sess_0000000000000000000000000a")?,
                title: String::from("a session"),
            },
        );
        store.append(&draft)?;
        Ok(())
    }

    #[test]
    fn a_log_that_moved_between_the_check_and_the_open_is_refused() -> Fallible {
        // A rename between the resolve and SQLite's open leaves the name on a
        // different inode. The confirmation is the only thing that sees it, so
        // this is the test that fails when the confirmation is deleted.
        let fixture = crate::replen_testkit::TempDir::new("writer-confirm-log")?;
        let log = fixture.path().join(LOG_FILE);
        create_session(&mut Store::open(&log)?)?;
        let folded = identity_at(&log)?;
        let writer = VerifiedWriter::open(&log, folded)?;

        let aside = fixture.path().join("moved.sqlite");
        std::fs::rename(&log, &aside)?;
        std::fs::copy(&aside, &log)?;

        let refused = writer.confirm_log();
        assert!(
            matches!(&refused, Err(StoreError::Moved { path }) if path == &log),
            "unexpected: {refused:?}"
        );
        Ok(())
    }

    #[test]
    fn a_sibling_that_moved_before_the_open_is_refused() -> Fallible {
        // The WAL exists because a writer is still open on this log, which is
        // the shape a process killed inside a turn leaves. The name is swapped
        // after the resolve, so the confirmation is what refuses the write.
        let fixture = crate::replen_testkit::TempDir::new("writer-confirm-wal")?;
        let log = fixture.path().join(LOG_FILE);
        let mut keeper = Store::open(&log)?;
        create_session(&mut keeper)?;
        let wal = sibling(&log, WAL_SUFFIX);
        assert!(wal.exists(), "the sibling the probe swaps must exist");
        let writer = VerifiedWriter::open(&log, identity_at(&log)?)?;

        std::fs::rename(&wal, fixture.path().join("stolen-wal"))?;
        std::fs::write(&wal, b"")?;

        let refused = writer.confirm_siblings();
        assert!(
            matches!(&refused, Err(StoreError::Moved { path }) if path == &wal),
            "unexpected: {refused:?}"
        );
        drop(keeper);
        Ok(())
    }

    #[test]
    fn a_failed_removal_is_reported_once_and_leaves_the_directory() -> Fallible {
        use std::os::unix::fs::PermissionsExt as _;

        let fixture = crate::replen_testkit::TempDir::new("scratch-remove-failure")?;
        // A real directory holding a copy, under a root that cannot be
        // written. The removal empties the copy and then fails on the unlink
        // of the scratch itself: the partial failure the typed error has to
        // describe, and the shape a second, untyped attempt would repeat.
        let root = fixture.path().join("root");
        std::fs::create_dir(&root)?;
        let path = root.join("replen-store-read-probe");
        std::fs::create_dir(&path)?;
        std::fs::write(path.join(LOG_FILE), b"a copy")?;
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o500))?;

        drop_probe::reset();
        let refused = Scratch { path: path.clone() }.remove();
        let Err(StoreError::ScratchRemove { path: named, .. }) = refused else {
            return Err(format!("a removal under a read-only root must fail: {refused:?}").into());
        };
        assert_eq!(
            named, path,
            "the refusal names the copy it could not remove"
        );
        assert_eq!(
            drop_probe::count(),
            0,
            "the guard ran a second removal after the typed one"
        );
        assert!(
            path.is_dir(),
            "the directory a failed removal leaves is gone"
        );

        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700))?;
        std::fs::remove_dir_all(&root)?;

        // The control: a guard that is not suppressed does count, so the zero
        // above is a fact about `remove`, not about an inert probe.
        let other = fixture.path().join("dropped");
        std::fs::create_dir(&other)?;
        drop(Scratch {
            path: other.clone(),
        });
        assert_eq!(
            drop_probe::count(),
            1,
            "the probe did not see the guard run"
        );
        assert!(!other.exists(), "the guard left the copy it removed");
        Ok(())
    }
}
