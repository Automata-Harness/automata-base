//! The disk store: a note's bytes, a real compare-and-swap, and recovery.
//!
//! # The seam this implements
//!
//! [`Store`] is the tool layer's one seam: read a note,
//! write one if its content hash still holds, delete one under the same rule,
//! move one under the same rule. V4.4 supplied the trait and an in-memory
//! double; this module supplies the implementation that writes files.
//!
//! # The primitive behind each operation, named
//!
//! | Operation | Primitive |
//! |---|---|
//! | read | `open` then `read_to_end`; a rename by another writer yields the whole old file or the whole new one |
//! | create | inside the critical section, a temp file opened `O_EXCL`, written and synced, then `link(2)`ed onto the target; `EEXIST` is the refusal |
//! | update | a temp file written and synced, the target's digest compared **inside the critical section**, then `rename(2)` |
//! | delete | the target's digest compared inside the critical section, then `unlink(2)` |
//! | move | the source's digest compared and the destination proven absent inside the critical section, then `rename(2)` |
//!
//! The critical section is two locks held in this order: an in-process `Mutex`
//! and an advisory lock on `<vault>/.automata-vault.lock`, taken with
//! `std::fs::File::lock`. The mutex serialises two [`DiskStore`] values in one
//! process; the file lock also serialises another process that uses this store.
//! Neither lock is honoured by an editor: Obsidian writes notes with no
//! knowledge of `.automata-vault.lock`, so its write is not excluded by the critical
//! section. A write that lands before the compare is **detected** as stale,
//! because the digest is read inside the section and not from a value the
//! caller held. A write that lands between the compare and the `rename(2)` is
//! overwritten; that window is the few instructions between two syscalls, and
//! POSIX has no compare-and-rename to close it. The guarantee this store can
//! make to an external writer is detection at the next compare, not exclusion,
//! and a compare that fails changes neither the note's bytes, its mode nor its
//! mtime.
//!
//! A read does not take either lock. A whole-file read of an inode that a
//! rename replaces observes one complete version or the other, so the lock buys
//! nothing there.
//!
//! # Why a create is a link and not an `open` on the target
//!
//! `O_EXCL` on the target would reserve the name before the bytes are written,
//! and a process killed between the two leaves a partial note under a real note
//! name. The target is instead reached by `link(2)`, which is the same atomic
//! "create only if absent" (`EEXIST` when it is not) applied to bytes that are
//! already complete and synced. The temp file may survive a crash; the note
//! never does, and [`DiskStore::open`] removes the temp.
//!
//! # Recovery, and what a temp file is called
//!
//! Every temp lives beside its target, is named `.automata-vault-tmp-<pid>-<n>.tmp`,
//! and is removed by its guard on every error path. A process that is killed
//! cannot run the guard, so [`DiskStore::open`] takes the critical section and
//! removes every file with that prefix under the vault root. The prefix is the
//! store's own: a `.tmp` file a user or another program left is not touched.
//!
//! # One store, not two
//!
//! There is no second store abstraction here. The vault's only store seam is
//! [`Store`], and [`DiskStore`] and the test double in
//! `tools.rs` are its two implementations. The graph writes rows through
//! `rusqlite` in `automata-graph`, and that is deliberately not this trait: a
//! multi-row SQL transaction and a single-file rename solve different problems,
//! and a trait broad enough to cover both would be able to state neither
//! guarantee. The event log is the same case with its own `Store` type. A note
//! is one file with one digest, so the primitive is a lock, a compare and a
//! rename; a graph batch is many rows, so the primitive is `BEGIN IMMEDIATE`
//! and `COMMIT`.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

use automata_permissions::{
    Action, Broker, Consumed, Decision, Explanation, PathResource, PermissionAsker,
    PermissionOutcome, Policy, Request as PermissionRequest, Resource,
};

use crate::error::{PathDefect, VaultError};
use crate::note::NotePath;
use crate::tools::{
    Draft, Effect, Precondition, Refusal, Snapshot, StaleState, Store, VAULT_READ, VAULT_WRITE,
    WriteAuthority,
};

/// The lock file a [`DiskStore`] takes for a critical section.
///
/// A dot file so [`crate::Vault::note_paths`] skips it and Obsidian ignores it.
pub const LOCK_FILE: &str = ".automata-vault.lock";

/// The prefix every temp file carries.
///
/// Recovery removes this prefix and nothing else: a `.tmp` file another program
/// wrote is not the store's to delete.
pub const TEMP_PREFIX: &str = ".automata-vault-tmp-";

/// The suffix every temp file carries, so a leaked one is visible as debris.
pub const TEMP_SUFFIX: &str = ".tmp";

/// A note store over a vault directory.
///
/// The root is the vault root - the directory holding `public/`, `internal/`
/// and `_meta/` - and every [`NotePath`] is joined onto it. The path type
/// already refuses an absolute path, a `..` component and a backslash, so a
/// joined path stays under the root lexically; a symlink planted inside the
/// vault is the permission broker's containment check, made by the
/// [`WriteAuthority`] that [`crate::tools::Tools`] asks before it reads or
/// writes. A caller that uses this store directly has no such check.
pub struct DiskStore {
    root: PathBuf,
    serial: AtomicU64,
    in_process: Mutex<()>,
    recovered: AtomicBool,
}

impl std::fmt::Debug for DiskStore {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("DiskStore")
            .field("root", &self.root)
            .finish_non_exhaustive()
    }
}

impl DiskStore {
    /// Open the vault directory at `root`, recovering a crashed writer's temps.
    ///
    /// This is the one write a handle performs without being asked, and it is
    /// deliberate: a process killed between writing a temp and renaming it
    /// leaves debris that no other path would ever remove. Recovery takes the
    /// critical section first, so it cannot delete a live writer's temp, and
    /// removes only [`TEMP_PREFIX`] names.
    ///
    /// # Errors
    ///
    /// Returns [`VaultError::Missing`] when there is no directory at `root`,
    /// [`VaultError::NotDirectory`] when something else is there,
    /// [`VaultError::Read`] when it cannot be resolved, and
    /// [`VaultError::Layout`] when the lock file cannot be created or the
    /// recovery walk cannot list a directory.
    pub fn open(root: &Path) -> Result<Self, VaultError> {
        match fs::metadata(root) {
            Ok(metadata) if metadata.is_dir() => {}
            Ok(_) => {
                return Err(VaultError::NotDirectory {
                    path: root.to_path_buf(),
                });
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(VaultError::Missing {
                    path: root.to_path_buf(),
                });
            }
            Err(source) => {
                return Err(VaultError::Read {
                    path: root.to_path_buf(),
                    source,
                });
            }
        }
        let canonical = fs::canonicalize(root).map_err(|source| VaultError::Read {
            path: root.to_path_buf(),
            source,
        })?;
        let store = Self {
            root: canonical,
            serial: AtomicU64::new(0),
            in_process: Mutex::new(()),
            recovered: AtomicBool::new(false),
        };
        store.recover().map_err(|source| VaultError::Layout {
            path: store.root.clone(),
            source,
        })?;
        Ok(store)
    }

    /// The vault root this store writes under, canonical.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Where a note lives on disk.
    #[must_use]
    pub fn path_of(&self, note: &NotePath) -> PathBuf {
        self.root.join(note.as_str())
    }

    /// Take the critical section for one mutation.
    fn critical(&self) -> std::io::Result<Critical<'_>> {
        let mutex = self
            .in_process
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let lock_path = self.root.join(LOCK_FILE);
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock_path)?;
        file.lock()?;
        Ok(Critical {
            _mutex: mutex,
            file,
        })
    }

    /// Remove the temps a killed writer left, once per handle.
    fn recover(&self) -> std::io::Result<()> {
        if self.recovered.load(Ordering::Acquire) {
            return Ok(());
        }
        let _critical = self.critical()?;
        // The lock is ours, so no cooperating writer has a live temp under the
        // root. A second handle that opened before this one will find the flag
        // false too, take the lock after us, and sweep an already-swept tree.
        Self::sweep(&self.root)?;
        self.recovered.store(true, Ordering::Release);
        Ok(())
    }

    /// Remove every temp under `directory`, not descending into dot folders.
    fn sweep(directory: &Path) -> std::io::Result<()> {
        for entry in fs::read_dir(directory)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            if name.starts_with('.') {
                if name.starts_with(TEMP_PREFIX)
                    && name.ends_with(TEMP_SUFFIX)
                    && entry.file_type()?.is_file()
                {
                    fs::remove_file(entry.path())?;
                }
                continue;
            }
            if entry.file_type()?.is_dir() {
                Self::sweep(&entry.path())?;
            }
        }
        Ok(())
    }

    /// One note as it is now, or `None` when the file is not there.
    fn snapshot(&self, path: &NotePath) -> Result<Option<Snapshot>, Refusal> {
        let target = self.path_of(path);
        match fs::read(&target) {
            Ok(bytes) => {
                let source = String::from_utf8(bytes).map_err(|error| Refusal::Note {
                    path: path.clone(),
                    defect: crate::error::not_utf8(&error),
                })?;
                Ok(Some(Snapshot::new(path.clone(), source)))
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(Self::io(path, "read", &error)),
        }
    }

    /// Create `after` at `path` only if no file is there.
    ///
    /// The temp is created and linked inside the critical section, so a second
    /// handle's `open` cannot sweep it as debris. `link(2)` is still the atomic
    /// step: it is what refuses a target that appeared first.
    fn create(&self, path: &NotePath, after: &str) -> Result<Snapshot, Refusal> {
        let _critical = self
            .critical()
            .map_err(|error| Self::io(path, "lock", &error))?;
        let target = self.path_of(path);
        let (temp, mut file) = self.temp(path, &target)?;
        file.write_all(after.as_bytes())
            .map_err(|error| Self::io(path, "write", &error))?;
        file.sync_all()
            .map_err(|error| Self::io(path, "sync", &error))?;
        drop(file);
        match fs::hard_link(temp.path(), &target) {
            Ok(()) => {
                // The target and the temp share the inode. The guard drops with
                // the match and removes the temp name, leaving the target the
                // only link to the complete note.
                Ok(Snapshot::new(path.clone(), after.to_owned()))
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                let current = self.snapshot(path)?;
                Err(stale(
                    path,
                    &Precondition::Absent,
                    current,
                    Draft::Note(after.to_owned()),
                ))
            }
            Err(error) => Err(Self::io(path, "link", &error)),
        }
    }

    /// Replace `after` at `path` if its digest still holds.
    fn update(
        &self,
        path: &NotePath,
        expected: &Precondition,
        after: &str,
    ) -> Result<Snapshot, Refusal> {
        let _critical = self
            .critical()
            .map_err(|error| Self::io(path, "lock", &error))?;
        let current = self.snapshot(path)?;
        if !expected.matches(current.as_ref()) {
            return Err(stale(
                path,
                expected,
                current,
                Draft::Note(after.to_owned()),
            ));
        }
        let target = self.path_of(path);
        #[cfg(unix)]
        let mode = fs::metadata(&target)
            .ok()
            .map(|metadata| metadata.permissions().mode() & 0o7777);
        #[cfg(not(unix))]
        let mode: Option<u32> = None;
        let (temp, mut file) = self.temp(path, &target)?;
        file.write_all(after.as_bytes())
            .map_err(|error| Self::io(path, "write", &error))?;
        #[cfg(unix)]
        if let Some(mode) = mode {
            file.set_permissions(fs::Permissions::from_mode(mode))
                .map_err(|error| Self::io(path, "mode", &error))?;
        }
        #[cfg(not(unix))]
        let _ = mode;
        file.sync_all()
            .map_err(|error| Self::io(path, "sync", &error))?;
        drop(file);
        temp.rename_to(&target)
            .map_err(|error| Self::io(path, "rename", &error))?;
        Ok(Snapshot::new(path.clone(), after.to_owned()))
    }

    /// A temp file beside `target`, named so recovery recognises it.
    fn temp(&self, path: &NotePath, target: &Path) -> Result<(Temp, File), Refusal> {
        let parent = target.parent().unwrap_or(&self.root);
        for _ in 0..8 {
            let serial = self.serial.fetch_add(1, Ordering::Relaxed);
            let name = format!("{TEMP_PREFIX}{}-{serial}{TEMP_SUFFIX}", std::process::id());
            let temp_path = parent.join(name);
            match OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temp_path)
            {
                Ok(file) => {
                    return Ok((
                        Temp {
                            path: temp_path,
                            committed: false,
                        },
                        file,
                    ));
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(Self::io(path, "temp", &error)),
            }
        }
        Err(Self::io(
            path,
            "temp",
            &std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                "eight temp names in a row were already taken",
            ),
        ))
    }

    /// The refusal an operating-system error becomes.
    fn io(path: &NotePath, operation: &'static str, error: &std::io::Error) -> Refusal {
        Refusal::Store {
            path: path.clone(),
            operation,
            reason: error.to_string(),
        }
    }
}

impl Store for DiskStore {
    fn read(&self, path: &NotePath) -> Result<Option<Snapshot>, Refusal> {
        self.snapshot(path)
    }

    fn compare_and_write(
        &mut self,
        path: &NotePath,
        expected: &Precondition,
        after: &str,
    ) -> Result<Snapshot, Refusal> {
        match expected {
            Precondition::Absent => self.create(path, after),
            Precondition::Hash(_) => self.update(path, expected, after),
        }
    }

    fn compare_and_delete(
        &mut self,
        path: &NotePath,
        expected: &Precondition,
    ) -> Result<Snapshot, Refusal> {
        let _critical = self
            .critical()
            .map_err(|error| Self::io(path, "lock", &error))?;
        let current = self.snapshot(path)?;
        if !expected.matches(current.as_ref()) {
            return Err(stale(path, expected, current, Draft::Delete(path.clone())));
        }
        let before = current.ok_or_else(|| Refusal::Missing { path: path.clone() })?;
        match fs::remove_file(self.path_of(path)) {
            Ok(()) => Ok(before),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                Err(stale(path, expected, None, Draft::Delete(path.clone())))
            }
            Err(error) => Err(Self::io(path, "remove", &error)),
        }
    }

    fn compare_and_move(
        &mut self,
        from: &NotePath,
        expected: &Precondition,
        to: &NotePath,
    ) -> Result<Snapshot, Refusal> {
        let _critical = self
            .critical()
            .map_err(|error| Self::io(from, "lock", &error))?;
        let current = self.snapshot(from)?;
        if !expected.matches(current.as_ref()) {
            return Err(stale(
                from,
                expected,
                current,
                Draft::Move {
                    from: from.clone(),
                    to: to.clone(),
                },
            ));
        }
        let before = current.ok_or_else(|| Refusal::Missing { path: from.clone() })?;
        let destination = self.path_of(to);
        match fs::symlink_metadata(&destination) {
            Ok(_) => {
                let occupied = self.snapshot(to)?;
                return Err(stale(
                    to,
                    &Precondition::Absent,
                    occupied,
                    Draft::Move {
                        from: from.clone(),
                        to: to.clone(),
                    },
                ));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(Self::io(to, "stat", &error)),
        }
        match fs::rename(self.path_of(from), &destination) {
            Ok(()) => Ok(Snapshot::new(to.clone(), before.source().to_owned())),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                // A missing source is a precondition that stopped holding. A
                // missing destination folder is not, so the two are told apart
                // by looking at the source rather than by the error's kind.
                if self.snapshot(from)?.is_none() {
                    Err(stale(
                        from,
                        expected,
                        None,
                        Draft::Move {
                            from: from.clone(),
                            to: to.clone(),
                        },
                    ))
                } else {
                    Err(Self::io(from, "rename", &error))
                }
            }
            Err(error) => Err(Self::io(from, "rename", &error)),
        }
    }
}

/// The two locks a mutation holds, released when this guard drops.
struct Critical<'a> {
    _mutex: MutexGuard<'a, ()>,
    file: File,
}

impl Drop for Critical<'_> {
    fn drop(&mut self) {
        // Closing the file releases the lock even if the explicit unlock fails,
        // and a Drop cannot report an error to a caller. The fallback is the
        // kernel's, not a silent widening: no path continues with the lock
        // believed held but not held.
        let _ = self.file.unlock();
    }
}

/// A temp file that removes itself unless it is committed.
struct Temp {
    path: PathBuf,
    committed: bool,
}

impl Temp {
    fn path(&self) -> &Path {
        &self.path
    }

    /// The temp was renamed onto the target; the name is gone with it.
    fn rename_to(mut self, target: &Path) -> std::io::Result<()> {
        fs::rename(&self.path, target)?;
        self.committed = true;
        Ok(())
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        if !self.committed {
            // Best effort: the guard exists to clean up an error path, and a
            // failure here is recovered by `DiskStore::open`, which removes the
            // same prefix. A Drop has no caller to report to.
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// A [`WriteAuthority`] backed by the permission broker.
///
/// The broker is rooted at the vault, so the resource the policy sees is the
/// note path the document names (`public/a.md`), not a workspace-relative
/// spelling of it. The broker is pure: the instant and the used-grant set are
/// fields, set by the caller, and an `ask` with no connected client settles to
/// a refusal. The default is therefore a denial - `vault.write` is `ask` - and
/// a caller that wants a write must put a policy or a grant in force.
///
/// # Containment is checked here, before the rule
///
/// `vault.read` and `vault.write` are `Name` resources in the broker's table,
/// so `Broker::check` matches the note path without touching the filesystem.
/// A symlink planted inside the vault would therefore reach the store and be
/// followed. This authority first calls the permission crate's
/// [`PathResource::normalize`] against the same root, so a link that resolves
/// outside the vault is a denial before the rule is consulted; it is the
/// crate's resolver, not a second copy. The normalized relative path is what
/// the rule is asked about, so an inside link cannot match a rule for its
/// spelling and then read a different note. A direct [`DiskStore`] caller has
/// no such check, which is why the tool layer always asks this authority
/// first.
///
/// # A read, a write and a name
///
/// A hardlink is not a symlink: it is a second directory entry for the same
/// inode, and resolution returns the name it was given. `public/hard.md` linked
/// to `internal/b.md` passes a `public/` allow and reads the internal note's
/// bytes, so the resolved-path rule is true and not sufficient. A **read** and
/// a **byte write** the rule allowed are therefore checked with
/// [`PathResource::require_single_name`], and a note with another name is
/// [`Refusal::Path`] with [`PathDefect::Hardlinked`], carrying the note and the
/// link count. The check runs after the rule on purpose: a name the policy
/// denies still reports the rule, and the link fact only refuses an operation
/// the policy had already allowed.
///
/// The vault's one mutate action covers three calls, and [`Effect`] says which
/// one is being asked about. A write or an edit replaces the note's bytes and
/// is refused; a **rename** and a **delete** change only a directory entry, so
/// they are let through - refusing them would refuse the remedy that removes
/// the extra link. The tools call [`WriteAuthority::require_single_name`] again
/// before a stale refusal carries a snapshot, because a stale refusal is a read
/// of the current bytes and a name operation may produce one.
pub struct BrokerAuthority {
    broker: Broker,
    at_ms: u64,
    consumed: Consumed,
    has_client: bool,
    permission_asker: Option<Arc<dyn PermissionAsker>>,
}

impl std::fmt::Debug for BrokerAuthority {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("BrokerAuthority")
            .field("root", &self.broker.root())
            .field("at_ms", &self.at_ms)
            .field("has_client", &self.has_client)
            .finish_non_exhaustive()
    }
}

impl BrokerAuthority {
    /// A broker rooted at `vault_root`, with no rules.
    ///
    /// # Errors
    ///
    /// Returns [`automata_permissions::PermissionError`] when the root is relative,
    /// missing or not a directory.
    pub fn at_vault(vault_root: &Path) -> Result<Self, automata_permissions::PermissionError> {
        Ok(Self::new(Broker::new(vault_root)?))
    }

    /// The authority over an already-built broker.
    ///
    /// The broker's root is the root a note path is normalized against, so it
    /// must be the vault root: a note path is vault-relative, and a broker
    /// rooted at the workspace would resolve `public/a.md` to a file that is
    /// not the note.
    #[must_use]
    pub fn new(broker: Broker) -> Self {
        Self {
            broker,
            at_ms: 0,
            consumed: Consumed::none(),
            has_client: false,
            permission_asker: None,
        }
    }

    /// Put a scope's policy in force.
    #[must_use]
    pub fn with_policy(mut self, policy: Policy) -> Self {
        self.broker = self.broker.clone().with_policy(policy);
        self
    }

    /// Put several policies in force, in the order given.
    ///
    /// The daemon hands the vault the policy set its workspace already holds,
    /// so a rule for either vault action is written once. The vault's broker is
    /// a second `Broker` rooted at the vault, and the note path is the resource
    /// it normalises; the fs capabilities keep the workspace-rooted broker. The
    /// vault broker asks `vault.read` before a read and `vault.write` before a
    /// mutation, and both paths of a move; a rule for another action is inert
    /// here. A `vault.read` or `vault.write` rule is authored against the note
    /// path, which is the resource the document names and the resource this
    /// broker normalises.
    #[must_use]
    pub fn with_policies(mut self, policies: impl IntoIterator<Item = Policy>) -> Self {
        for policy in policies {
            self.broker = self.broker.clone().with_policy(policy);
        }
        self
    }

    /// Say at which instant decisions are made.
    #[must_use]
    pub fn with_instant(mut self, at_ms: u64) -> Self {
        self.at_ms = at_ms;
        self
    }

    /// Say which grants have already been spent.
    #[must_use]
    pub fn with_consumed(mut self, consumed: Consumed) -> Self {
        self.consumed = consumed;
        self
    }

    /// Say whether a client is connected to answer an `ask`.
    ///
    /// The default is no: a capability cannot wait for a human, and an `ask`
    /// nobody can answer is a denial.
    #[must_use]
    pub fn with_client(mut self, has_client: bool) -> Self {
        self.has_client = has_client;
        self
    }

    /// Install the host's interactive permission asker.
    #[must_use]
    pub fn with_permission_asker(mut self, asker: Arc<dyn PermissionAsker>) -> Self {
        self.permission_asker = Some(asker);
        self
    }

    /// The broker every call asks.
    #[must_use]
    pub fn broker(&self) -> &Broker {
        &self.broker
    }
}

impl WriteAuthority for BrokerAuthority {
    fn authorize(&self, action: &str, path: &NotePath, effect: Effect) -> Result<(), Refusal> {
        let denied_action = if action == VAULT_READ {
            VAULT_READ
        } else {
            VAULT_WRITE
        };
        // The broker's table classifies the vault actions as names, so this is
        // the one place the note path is resolved against the vault root. A
        // link that leaves it is a denial before a rule is read; a link that
        // stays inside is matched as the path the store will actually read, not
        // as the spelling the caller used.
        let resolved = match PathResource::normalize(path.as_str(), self.broker.root()) {
            Ok(resolved) => resolved,
            Err(error) => {
                return Err(Refusal::Denied {
                    action: denied_action,
                    path: path.clone(),
                    reason: format!("{error} ({})", error.code()),
                });
            }
        };
        let explanation =
            self.broker
                .check(action, resolved.relative(), self.at_ms, &self.consumed);
        if explanation.decision() == Decision::Ask
            && let Some(asker) = &self.permission_asker
            && let Ok(parsed) = Action::parse(action)
            && let Ok(request) =
                PermissionRequest::new(parsed, Resource::Name(resolved.relative().to_owned()))
        {
            return match asker.ask(action, resolved.relative(), &request) {
                PermissionOutcome::Once | PermissionOutcome::Session => {
                    if effect != Effect::Name {
                        single_name(&resolved, path)?;
                    }
                    Ok(())
                }
                PermissionOutcome::Deny => Err(Refusal::Denied {
                    action: denied_action,
                    path: path.clone(),
                    reason: String::from("the operator denied the permission request"),
                }),
                PermissionOutcome::Timeout => Err(Refusal::Denied {
                    action: denied_action,
                    path: path.clone(),
                    reason: String::from("the permission request timed out"),
                }),
            };
        }
        match explanation.settled(self.has_client) {
            Decision::Allow => {
                // The rule allowed the name. A read and a byte write still
                // have to name one file: a hardlink is a second directory
                // entry for the same inode, and the resolved path cannot show
                // it. A rename or a delete changes a name and not the inode,
                // so it is let through - it is the remedy. The check runs
                // after the rule so a denied name keeps the rule's answer.
                if effect != Effect::Name {
                    single_name(&resolved, path)?;
                }
                Ok(())
            }
            Decision::Ask => Err(Refusal::Denied {
                action: denied_action,
                path: path.clone(),
                reason: format!(
                    "the decision on `{action}` for `{path}` is ask and a capability \
                     cannot wait for a human; a rule or a grant must release it"
                ),
            }),
            Decision::Deny => Err(Refusal::Denied {
                action: denied_action,
                path: path.clone(),
                reason: denied_reason(&explanation, action, path),
            }),
        }
    }

    fn require_single_name(&self, path: &NotePath) -> Result<(), Refusal> {
        // The same resolver and the same check as `authorize`, used after a
        // stale refusal has read the current bytes. That read was allowed by
        // the rule, so only the inode fact is asked again; a path that no
        // longer resolves is refused rather than shown.
        let resolved =
            PathResource::normalize(path.as_str(), self.broker.root()).map_err(|error| {
                Refusal::Denied {
                    action: VAULT_WRITE,
                    path: path.clone(),
                    reason: format!("{error} ({})", error.code()),
                }
            })?;
        single_name(&resolved, path)
    }
}

/// The one mapping from the permission crate's hardlink refusal to the vault's.
///
/// A regular file with another name is a [`PathDefect::Hardlinked`], the same
/// refusal a read produces; the path and the link count are carried, the bytes
/// are not. The other arm is the permission crate's own error for a check that
/// only refuses a hardlink, kept as a denial so a new variant cannot become a
/// panic.
fn single_name(resolved: &PathResource, path: &NotePath) -> Result<(), Refusal> {
    match resolved.require_single_name() {
        Ok(()) => Ok(()),
        Err(automata_permissions::PermissionError::Hardlinked { links, .. }) => {
            Err(Refusal::Path {
                path: path.as_str().to_owned(),
                defect: PathDefect::Hardlinked { links },
            })
        }
        Err(other) => Err(Refusal::Denied {
            action: VAULT_WRITE,
            path: path.clone(),
            reason: format!("{other} ({})", other.code()),
        }),
    }
}

/// The sentence a denied `vault.write` carries.
///
/// A refusal that said only "denied" would leave the operator looking for a
/// rule that never matched. The broker's explanation has three shapes and this
/// names the one it is: a malformed request or an authority the principal
/// cannot have, a rule that won, or no rule at all with the class default
/// answering. The last is the one `.automata/permissions.toml` must fix, so it says
/// "no rule matched" and names the action and the note path.
fn denied_reason(explanation: &Explanation, action: &str, path: &NotePath) -> String {
    if let Some(refusal) = explanation.refusal() {
        return refusal.to_owned();
    }
    if let Some(winner) = explanation.winner() {
        let decision = explanation.decision();
        if decision == Decision::Deny {
            return format!("the rule `{winner}` matched and denied the call");
        }
        return format!(
            "the rule `{winner}` matched and the decision is {decision}; a capability \
             cannot wait for a human, and an ask with no client is a denial"
        );
    }
    let default = explanation
        .default_decision()
        .map_or("deny", |decision| decision.as_str());
    format!(
        "no rule matched `{action}` on `{path}`; the class default is `{default}`, \
         and an ask with no client is a denial. A workspace rule for `{action}` or a \
         grant must release the call"
    )
}

/// The state a refused compare carries, built in one place.
fn stale(
    path: &NotePath,
    expected: &Precondition,
    current: Option<Snapshot>,
    draft: Draft,
) -> Refusal {
    Refusal::Stale(Box::new(StaleState::new(
        path.clone(),
        expected.clone(),
        current,
        draft,
    )))
}

/// A note path from a string, with the defect a caller can branch on.
///
/// The tool layer names paths, so the conversion belongs with the refusal and
/// not in a daemon adapter: a malformed path is `path.invalid`, not a panic and
/// not a generic tool failure.
///
/// # Errors
///
/// Returns [`Refusal::Path`] when `spec` is not a vault-relative note path: it
/// is empty, absolute, uses a backslash, does not end in `.md`, or has an
/// empty, `.` or `..` component. The [`PathDefect`] says which.
pub fn note_path(spec: &str) -> Result<NotePath, Refusal> {
    NotePath::parse(spec).map_err(|defect| Refusal::Path {
        path: spec.to_owned(),
        defect,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::error::Error;
    use std::path::PathBuf;

    use automata_testkit::TempDir;

    /// A vault root with its three folders, under the approved fixture root.
    fn vault_fixture(label: &str) -> Result<(TempDir, PathBuf), Box<dyn Error>> {
        let fixture = TempDir::new(label)?;
        let root = fixture.join("vault");
        for folder in ["public", "internal", "_meta"] {
            fs::create_dir_all(root.join(folder))?;
        }
        Ok((fixture, root))
    }

    /// Every temp file under `root`, sorted.
    fn temp_files(root: &Path) -> Result<Vec<PathBuf>, Box<dyn Error>> {
        let mut found = Vec::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(directory) = stack.pop() {
            for entry in fs::read_dir(directory)? {
                let entry = entry?;
                let name = entry.file_name();
                let Some(name) = name.to_str() else {
                    continue;
                };
                if entry.file_type()?.is_dir() {
                    if !name.starts_with('.') {
                        stack.push(entry.path());
                    }
                    continue;
                }
                if name.starts_with(TEMP_PREFIX) && name.ends_with(TEMP_SUFFIX) {
                    found.push(entry.path());
                }
            }
        }
        found.sort();
        Ok(found)
    }

    #[cfg(unix)]
    fn mode_of(path: &Path) -> Result<u32, Box<dyn Error>> {
        Ok(fs::metadata(path)?.permissions().mode() & 0o7777)
    }

    #[test]
    fn store_create_read_and_update_round_trip() -> Result<(), Box<dyn Error>> {
        let (_fixture, root) = vault_fixture("store-round-trip")?;
        let mut store = DiskStore::open(&root)?;
        let note = note_path("public/a.md")?;

        assert_eq!(store.read(&note)?, None);
        let created = store.compare_and_write(&note, &Precondition::Absent, "first  \r\n")?;
        assert_eq!(created.source(), "first  \r\n");

        let read = store.read(&note)?.ok_or("the note was not created")?;
        assert_eq!(read.source(), "first  \r\n");
        let updated = store.compare_and_write(&note, &Precondition::of(&read), "second\n")?;
        assert_eq!(updated.source(), "second\n");
        assert_eq!(
            store.read(&note)?.ok_or("the note vanished")?.source(),
            "second\n"
        );
        Ok(())
    }

    #[test]
    fn store_create_refuses_a_note_that_appeared_first() -> Result<(), Box<dyn Error>> {
        let (_fixture, root) = vault_fixture("store-create-stale")?;
        let mut store = DiskStore::open(&root)?;
        let note = note_path("public/a.md")?;
        store.compare_and_write(&note, &Precondition::Absent, "theirs\n")?;

        let refused = store.compare_and_write(&note, &Precondition::Absent, "mine\n");
        match refused {
            Err(Refusal::Stale(stale)) => {
                assert_eq!(stale.path(), &note);
                assert_eq!(stale.expected(), &Precondition::Absent);
                assert_eq!(
                    stale.current().map(Snapshot::source),
                    Some("theirs\n"),
                    "the refusal carries the note that won"
                );
                assert_eq!(stale.draft(), &Draft::Note(String::from("mine\n")));
            }
            other => return Err(format!("the create was not refused: {other:?}").into()),
        }
        assert_eq!(
            store.read(&note)?.ok_or("the winner was deleted")?.source(),
            "theirs\n"
        );
        Ok(())
    }

    #[test]
    fn store_update_refuses_a_stale_hash_and_keeps_every_byte_mode_and_mtime()
    -> Result<(), Box<dyn Error>> {
        let (_fixture, root) = vault_fixture("store-stale")?;
        let mut store = DiskStore::open(&root)?;
        let note = note_path("public/a.md")?;
        store.compare_and_write(&note, &Precondition::Absent, "original  \r\n")?;

        let target = store.path_of(&note);
        #[cfg(unix)]
        fs::set_permissions(&target, fs::Permissions::from_mode(0o600))?;
        let before = fs::read(&target)?;
        let before_mode = {
            #[cfg(unix)]
            {
                Some(mode_of(&target)?)
            }
            #[cfg(not(unix))]
            {
                None
            }
        };
        let before_mtime = fs::metadata(&target)?.modified()?;

        let outdated = Precondition::Hash(String::from("0000000000000000"));
        match store.compare_and_write(&note, &outdated, "mine\n") {
            Err(Refusal::Stale(state)) => {
                assert_eq!(
                    state.current_hash(),
                    Some(
                        crate::tools::Snapshot::new(note.clone(), String::from("original  \r\n"),)
                            .hash()
                    )
                );
                assert_eq!(state.draft(), &Draft::Note(String::from("mine\n")));
            }
            other => return Err(format!("the write was not refused: {other:?}").into()),
        }

        assert_eq!(fs::read(&target)?, before, "the bytes changed");
        #[cfg(unix)]
        assert_eq!(Some(mode_of(&target)?), before_mode, "the mode changed");
        assert_eq!(
            fs::metadata(&target)?.modified()?,
            before_mtime,
            "the note's mtime moved"
        );
        assert_eq!(temp_files(&root)?, Vec::<PathBuf>::new(), "a temp survived");
        Ok(())
    }

    #[test]
    fn store_update_keeps_the_original_mode() -> Result<(), Box<dyn Error>> {
        let (_fixture, root) = vault_fixture("store-mode")?;
        let mut store = DiskStore::open(&root)?;
        let note = note_path("public/a.md")?;
        store.compare_and_write(&note, &Precondition::Absent, "first\n")?;
        let target = store.path_of(&note);
        #[cfg(unix)]
        fs::set_permissions(&target, fs::Permissions::from_mode(0o640))?;

        let read = store.read(&note)?.ok_or("the note vanished")?;
        store.compare_and_write(&note, &Precondition::of(&read), "second\n")?;

        #[cfg(unix)]
        assert_eq!(
            mode_of(&target)?,
            0o640,
            "the update widened or narrowed the mode"
        );
        Ok(())
    }

    #[test]
    fn store_delete_refuses_a_stale_hash_and_keeps_the_note() -> Result<(), Box<dyn Error>> {
        let (_fixture, root) = vault_fixture("store-delete-stale")?;
        let mut store = DiskStore::open(&root)?;
        let note = note_path("public/a.md")?;
        store.compare_and_write(&note, &Precondition::Absent, "keep\n")?;

        match store.compare_and_delete(&note, &Precondition::Hash(String::from("0000000000000000")))
        {
            Err(Refusal::Stale(state)) => {
                assert_eq!(state.current().map(Snapshot::source), Some("keep\n"));
                assert_eq!(state.draft(), &Draft::Delete(note.clone()));
            }
            other => return Err(format!("the delete was not refused: {other:?}").into()),
        }
        assert_eq!(
            store.read(&note)?.ok_or("the note was deleted")?.source(),
            "keep\n"
        );
        Ok(())
    }

    #[test]
    fn store_move_refuses_an_occupied_destination_and_a_stale_source() -> Result<(), Box<dyn Error>>
    {
        let (_fixture, root) = vault_fixture("store-move")?;
        let mut store = DiskStore::open(&root)?;
        let from = note_path("public/a.md")?;
        let to = note_path("internal/a.md")?;
        store.compare_and_write(&from, &Precondition::Absent, "source\n")?;
        store.compare_and_write(&to, &Precondition::Absent, "occupied\n")?;

        let read = store.read(&from)?.ok_or("the source vanished")?;
        match store.compare_and_move(&from, &Precondition::of(&read), &to) {
            Err(Refusal::Stale(state)) => {
                assert_eq!(state.path(), &to);
                assert_eq!(state.expected(), &Precondition::Absent);
                assert_eq!(state.current().map(Snapshot::source), Some("occupied\n"));
            }
            other => return Err(format!("the move was not refused: {other:?}").into()),
        }
        fs::remove_file(store.path_of(&to))?;

        match store.compare_and_move(
            &from,
            &Precondition::Hash(String::from("0000000000000000")),
            &to,
        ) {
            Err(Refusal::Stale(state)) => {
                assert_eq!(state.path(), &from);
                assert_eq!(state.current().map(Snapshot::source), Some("source\n"));
            }
            other => return Err(format!("the stale source was not refused: {other:?}").into()),
        }

        let read = store.read(&from)?.ok_or("the source vanished")?;
        store.compare_and_move(&from, &Precondition::of(&read), &to)?;
        assert_eq!(store.read(&from)?, None, "the source is still there");
        assert_eq!(
            store
                .read(&to)?
                .ok_or("the destination is missing")?
                .source(),
            "source\n"
        );
        assert_eq!(temp_files(&root)?, Vec::<PathBuf>::new());
        Ok(())
    }

    #[test]
    fn store_open_removes_a_temp_a_killed_writer_left() -> Result<(), Box<dyn Error>> {
        let (_fixture, root) = vault_fixture("store-crash")?;
        let note = note_path("public/a.md")?;
        let mut store = DiskStore::open(&root)?;
        store.compare_and_write(&note, &Precondition::Absent, "original\n")?;
        let before = store.read(&note)?.ok_or("the note vanished")?;

        // The next writer opens its temp, writes and syncs it, and is killed
        // before the rename. Forgetting the guard is the crash: no Drop runs.
        {
            let store = DiskStore::open(&root)?;
            let target = store.path_of(&note);
            let (temp, mut file) = store.temp(&note, &target)?;
            file.write_all(b"partial\n")?;
            file.sync_all()?;
            drop(file);
            std::mem::forget(temp);
        }
        let crashed = temp_files(&root)?;
        println!("after the interrupted write: {crashed:?}");
        assert_eq!(crashed.len(), 1, "the crash did not leave a temp");

        let reopened = DiskStore::open(&root)?;
        let recovered = temp_files(&root)?;
        println!("after DiskStore::open: {recovered:?}");
        assert_eq!(
            recovered,
            Vec::<PathBuf>::new(),
            "open did not remove the crashed writer's temp"
        );
        let after = reopened.read(&note)?.ok_or("the note vanished")?;
        assert_eq!(after.source(), "original\n");
        assert_eq!(after.hash(), before.hash());
        Ok(())
    }
}
