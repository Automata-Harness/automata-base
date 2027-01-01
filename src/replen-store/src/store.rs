//! The append-only log: opening it, appending to it, reading it back.
//!
//! The store is the only writer. Three properties are enforced here, and each
//! one has a test that fails without it:
//!
//! - **An append is atomic.** The row is written inside an `IMMEDIATE`
//!   transaction and committed at the end. A process that dies before the
//!   commit leaves nothing: the log holds either the whole event or no event.
//! - **An append is idempotent.** A draft that carries an
//!   [`IdempotencyKey`] that is already in the log writes nothing and returns
//!   the position of the append that did. A unique partial index backs the
//!   check, so a second row cannot exist even if the check were wrong.
//! - **An append is caused.** Everything but a session creation must name the
//!   event that caused it, and that cause must already be in the log. An event
//!   nobody can explain is an event an audit cannot defend.
//!
//! WAL is on, so a reader sees a committed log while a writer appends, and
//! `synchronous = FULL`, so a committed event survives the machine losing
//! power rather than merely the process dying. Both are chosen for the crash
//! test: the property "no partial event" is worth nothing if a commit can be
//! lost.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::replen_events::{
    Actor, Correlation, Event, EventDraft, IdempotencyKey, Payload, Seq, Timestamp,
};
use rusqlite::{Connection, OpenFlags, Row, Transaction, TransactionBehavior, params};

use crate::replen_store::error::StoreError;
use crate::replen_store::projection::Projections;
use crate::replen_store::schema;
use crate::replen_store::verified::{Scratch, VerifiedLog, VerifiedWriter};

/// How long a writer waits for another writer's lock before giving up.
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);
/// Unique suffix for migration backup directories in one process.
static MIGRATION_BACKUP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// The identity of an event log on disk: the device and inode it lives at.
///
/// A verified read pins the log's descriptor and records this. A session that
/// resumes from disk and later appends reopens the log for writing through
/// [`Store::open_verified`], which refuses a name that no longer resolves to
/// this identity before the first write.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct LogIdentity {
    /// The device the inode belongs to.
    pub device: u64,
    /// The inode.
    pub inode: u64,
}

/// The result of an append.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct AppendReceipt {
    /// The position the event occupies. For a duplicate, the position of the
    /// append that actually wrote it.
    pub seq: Seq,
    /// Whether this call was a retry that wrote nothing. `true` means the key
    /// had already been used and the row is the one the original append wrote.
    pub duplicate: bool,
}

/// The append-only event log.
pub struct Store {
    conn: Connection,
    journal_mode: String,
    /// Whether this store refuses every write.
    read_only: bool,
    /// The source log's identity, when this is a verified read-only view.
    source_identity: Option<LogIdentity>,
    /// The private directory holding the copy SQLite reads.
    ///
    /// Declared after `conn` for the implicit `Drop`: field order drops the
    /// connection first, so the copy goes only once no descriptor SQLite
    /// opened still names it. [`Store::close`] does not rely on that order; it
    /// drops the connection explicitly before it removes the copy, so both
    /// paths make the same promise.
    scratch: Option<Scratch>,
}

/// Copy an older-schema log (and WAL siblings) before a schema migration.
///
/// The migration itself runs inside SQLite transactions; this backup keeps the
/// previous bytes for a documented downgrade/restore path. Fresh and already
/// current logs write no backup.
fn backup_before_migration(conn: &Connection, path: &Path) -> Result<(), StoreError> {
    let found = schema::read_version(conn)?;
    if found >= schema::supported_version() {
        return Ok(());
    }
    let metadata = match fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(StoreError::Io {
                path: path.to_path_buf(),
                error,
            });
        }
    };
    if !metadata.is_file() || metadata.len() == 0 {
        return Ok(());
    }
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let backups = parent.join("backups");
    fs::create_dir_all(&backups).map_err(|error| StoreError::Io {
        path: backups.clone(),
        error,
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&backups, fs::Permissions::from_mode(0o700));
    }
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("events.sqlite");
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos());
    let suffix = MIGRATION_BACKUP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let directory = backups.join(format!("{name}.{stamp}.{suffix}.{}", std::process::id()));
    fs::create_dir_all(&directory).map_err(|error| StoreError::Io {
        path: directory.clone(),
        error,
    })?;
    let copy = directory.join(name);
    fs::copy(path, &copy).map_err(|error| StoreError::Io { path: copy, error })?;
    for suffix in ["-wal", "-shm"] {
        let sibling = PathBuf::from(format!("{}{suffix}", path.display()));
        if sibling.is_file() {
            let destination = directory.join(format!("{name}{suffix}"));
            fs::copy(&sibling, &destination).map_err(|error| StoreError::Io {
                path: destination,
                error,
            })?;
        }
    }
    Ok(())
}

impl Store {
    /// Open the log at `path`, creating it and migrating it if needed.
    ///
    /// This is the writer's open. A reader uses
    /// [`Store::open_verified_read_only`], which resolves the name once and
    /// writes nothing.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::Sqlite`] when SQLite refuses the open or a
    /// statement, [`StoreError::SchemaTooNew`] when the database records a
    /// newer schema, [`StoreError::Integrity`] when the recorded event schema is
    /// not a version, and [`StoreError::EventSchema`] when it names a different
    /// vocabulary.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, StoreError> {
        let target = path.as_ref().to_path_buf();
        let conn = Connection::open(&target)?;
        Self::prepare(conn, Some(&target))
    }

    /// Open the log for writing after verifying the three names it implies.
    ///
    /// `identity` is the log a verified read folded. The log, the `-wal` and the
    /// `-shm` SQLite derives from its name are resolved once through a
    /// descriptor on their directory, and each is refused when it is a symlink,
    /// a non-regular file or a file with more than one name - the same three
    /// refusals [`Store::open_verified_read_only`] gives a reader, naming the
    /// path - and a log that is not `identity` is [`StoreError::Moved`].
    ///
    /// SQLite is then handed a path that re-enters that descriptor, so the
    /// siblings it creates and writes are the ones beside the verified log, and
    /// the names are confirmed again once SQLite opened them: the log before
    /// anything is written through the connection, and both siblings
    /// immediately - a permanent swap is refused before `prepare` initializes
    /// the decoy - then again after `prepare`, when the siblings SQLite will
    /// write through exist. A rename that lands between the resolve and the open
    /// is a refusal, not a write through the new name.
    ///
    /// The residual a by-name open cannot remove is stated on
    /// `VerifiedWriter`, including that a regular sibling created inside the
    /// window is accepted because the confirmation is a link-and-type check, not
    /// a content check. The descriptor is not kept past the confirmation:
    /// SQLite resolves it to the directory's real path as it opens the three
    /// files, and nothing after that names it.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::Symlink`], [`StoreError::NotAFile`],
    /// [`StoreError::Linked`] or [`StoreError::NotADirectory`] when the log, a
    /// sibling or the directory that holds them is not the shape a verified
    /// open accepts, [`StoreError::Moved`] when the log or a verified sibling
    /// is no longer the inode that was pinned, or a sibling appears on another
    /// filesystem, [`StoreError::Io`] when a name cannot be resolved,
    /// [`StoreError::Sqlite`] when SQLite refuses the open
    /// or a statement, [`StoreError::SchemaTooNew`] on a newer schema,
    /// [`StoreError::Integrity`] when the recorded event schema is not a
    /// version, and [`StoreError::EventSchema`] when it names a different
    /// vocabulary.
    pub fn open_verified(
        path: impl AsRef<Path>,
        identity: LogIdentity,
    ) -> Result<Self, StoreError> {
        let pin = VerifiedWriter::open(path.as_ref(), identity)?;
        #[cfg(test)]
        open_probe::run();
        // The database is opened through the path that re-enters the directory
        // the three names were verified in, and without `CREATE`: the log was
        // verified to exist, so a name that vanished between the resolve and
        // this open is `CannotOpen` rather than a fresh empty log where the
        // session's history used to be. SQLite has the file; it has not
        // written, and `prepare` is what writes, so the log's name is confirmed
        // first: a name that moved is a refusal before a migration or a journal
        // mode reaches the decoy. The siblings are confirmed in the same window,
        // so a permanent swap is refused before `prepare` can initialize it.
        let conn = Connection::open_with_flags(
            pin.anchored(),
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        pin.confirm_log()?;
        pin.confirm_siblings()?;
        let target = path.as_ref().to_path_buf();
        let store = Self::prepare(conn, Some(&target))?;
        // And the siblings SQLite will write through are the ones that were
        // verified, or the ones it just created beside the verified log.
        pin.confirm_siblings()?;
        Ok(store)
    }

    /// Open the log at `path` read-only, after verifying what the name is.
    ///
    /// The log and the `-wal`/`-shm` siblings SQLite would derive from its name
    /// are resolved once, relative to a descriptor on their directory. A
    /// symlink, a non-regular file and a file with more than one name are
    /// refused, naming the path. The verified inodes are copied into a private
    /// directory and SQLite reads that copy read-only, because a pinned
    /// descriptor cannot see an un-checkpointed WAL: SQLite derives `-wal` from
    /// the path it was given, and a descriptor has no such sibling. Reading the
    /// descriptor alone would therefore miss every event committed since the
    /// last checkpoint. The copy includes the verified `-wal` bytes, so the
    /// events are read; SQLite recovers the WAL into the private copy, the
    /// host's WAL is left un-checkpointed for the next writer, and the read is
    /// a snapshot as of the copy.
    ///
    /// The copy lives under `scratch_root`, which the caller names: the
    /// workspace state directory for a reader with a workspace, a configured
    /// temporary directory for one without. No environment variable is read
    /// here. Nothing in the session directory is written: no migration, no
    /// WAL, no shared-memory file.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::Symlink`], [`StoreError::NotAFile`],
    /// [`StoreError::Linked`] or [`StoreError::NotADirectory`] when the log, a
    /// sibling or the directory that holds them is not the shape a verified
    /// open accepts, [`StoreError::Io`] when a name cannot be resolved or
    /// copied, [`StoreError::Moved`] when the source moves during the copy,
    /// [`StoreError::Scratch`] when the private
    /// copy cannot be created, [`StoreError::Sqlite`] when SQLite refuses the
    /// open or a statement, [`StoreError::SchemaTooNew`] or
    /// [`StoreError::SchemaOld`] when the schema is not this build's,
    /// [`StoreError::Integrity`] when the recorded event schema is not a
    /// version, and [`StoreError::EventSchema`] when it names a different
    /// vocabulary.
    pub fn open_verified_read_only(
        path: impl AsRef<Path>,
        scratch_root: impl AsRef<Path>,
    ) -> Result<Self, StoreError> {
        let source = VerifiedLog::open(path.as_ref())?;
        let scratch = Scratch::new(scratch_root.as_ref())?;
        source.copy_into(scratch.path())?;
        let copy = scratch.path().join(crate::replen_store::verified::LOG_FILE);
        let conn = Connection::open_with_flags(
            &copy,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        Self::prepare_read_only(conn, source.identity(), scratch)
    }

    /// Open a log that lives only in memory, for a test or a dry run.
    ///
    /// WAL is not available for an in-memory database; SQLite reports
    /// `memory` and the store records what it got rather than pretending.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::Sqlite`] when SQLite refuses the open or a
    /// statement. The database is new and empty, so the schema checks a file
    /// open can fail cannot fail here.
    pub fn open_in_memory() -> Result<Self, StoreError> {
        let conn = Connection::open_in_memory()?;
        Self::prepare(conn, None)
    }

    fn prepare(mut conn: Connection, path: Option<&Path>) -> Result<Self, StoreError> {
        conn.busy_timeout(BUSY_TIMEOUT)?;
        if let Some(path) = path {
            backup_before_migration(&conn, path)?;
        }
        // WAL: a reader is never blocked by a writer, and a crash leaves a WAL
        // that recovery can discard without touching the committed log.
        let journal_mode: String =
            conn.query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))?;
        // FULL: a commit is durable across a power loss, not just a process
        // exit. The crash test is meaningless without it.
        conn.pragma_update(None, "synchronous", 2)?;
        conn.pragma_update(None, "foreign_keys", "ON")?;

        schema::apply(&mut conn)?;
        let recorded = schema::read_meta(&conn, schema::EVENT_SCHEMA_KEY)?;
        match recorded {
            Some(text) => {
                let found = crate::replen_core::Version::parse(&text).map_err(|error| {
                    StoreError::Integrity {
                        detail: format!(
                            "the recorded event schema `{text}` is not a version: {error}"
                        ),
                    }
                })?;
                found
                    .check(crate::replen_events::EVENT_SCHEMA)
                    .map_err(|mismatch| StoreError::EventSchema { mismatch })?;
            }
            None => {
                schema::write_meta(
                    &conn,
                    schema::EVENT_SCHEMA_KEY,
                    &crate::replen_events::EVENT_SCHEMA.to_string(),
                )?;
            }
        }
        Ok(Self {
            conn,
            journal_mode,
            read_only: false,
            source_identity: None,
            scratch: None,
        })
    }

    /// Open a copy read-only: the schema is checked, never migrated.
    fn prepare_read_only(
        conn: Connection,
        identity: LogIdentity,
        scratch: Scratch,
    ) -> Result<Self, StoreError> {
        conn.busy_timeout(BUSY_TIMEOUT)?;
        let found = schema::read_version(&conn)?;
        let supported = schema::supported_version();
        if found > supported {
            return Err(StoreError::SchemaTooNew { found, supported });
        }
        if found < supported {
            return Err(StoreError::SchemaOld { found, supported });
        }
        match schema::read_meta(&conn, schema::EVENT_SCHEMA_KEY)? {
            Some(text) => {
                let recorded = crate::replen_core::Version::parse(&text).map_err(|error| {
                    StoreError::Integrity {
                        detail: format!(
                            "the recorded event schema `{text}` is not a version: {error}"
                        ),
                    }
                })?;
                recorded
                    .check(crate::replen_events::EVENT_SCHEMA)
                    .map_err(|mismatch| StoreError::EventSchema { mismatch })?;
            }
            None => {
                return Err(StoreError::Integrity {
                    detail: String::from(
                        "the event schema is not recorded, and a read-only open does not write it",
                    ),
                });
            }
        }
        let journal_mode: String = conn.query_row("PRAGMA journal_mode", [], |row| row.get(0))?;
        Ok(Self {
            conn,
            journal_mode,
            read_only: true,
            source_identity: Some(identity),
            scratch: Some(scratch),
        })
    }

    /// The identity of the log this store reads, when it was opened verified.
    ///
    /// `None` for a writer's open and for an in-memory store: neither pinned a
    /// source inode to compare a later reopen against.
    #[must_use]
    pub const fn source_identity(&self) -> Option<LogIdentity> {
        self.source_identity
    }

    /// Whether this store refuses writes.
    #[must_use]
    pub const fn is_read_only(&self) -> bool {
        self.read_only
    }

    /// Remove the private copy and return the host's refusal when it cannot.
    ///
    /// The connection is dropped before the copy is removed, so no descriptor
    /// SQLite opened still names the directory when it goes. A store dropped
    /// without this call still removes its copy, by the struct's field order;
    /// a failure there is reported on stderr and the read's result is kept.
    /// This is the path for a caller that wants the cleanup outcome as a typed
    /// value.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::ScratchRemove`] when the private copy cannot be
    /// removed. A store without a copy always succeeds.
    pub fn close(self) -> Result<(), StoreError> {
        let Self { conn, scratch, .. } = self;
        // The copy is removed only once the connection that named it is gone.
        // The implicit `Drop` gets this from the field order; an explicit
        // close must not depend on a drop that has not run yet.
        drop(conn);
        #[cfg(test)]
        close_probe::run();
        scratch.map_or(Ok(()), Scratch::remove)
    }

    /// The journal mode SQLite actually selected.
    ///
    /// `wal` on a file, `memory` in memory. Exposed so a test can assert the
    /// mode rather than assume it.
    #[must_use]
    pub fn journal_mode(&self) -> &str {
        &self.journal_mode
    }

    /// The `synchronous` level SQLite is using on this connection.
    ///
    /// `2` is `FULL`, which the store sets so a commit survives a power loss;
    /// `1` is `NORMAL` and `0` is `OFF`. This is per connection rather than a
    /// property of the file, so a test reads it here rather than from a second
    /// connection: a second connection would report SQLite's default and prove
    /// nothing about the store.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::Sqlite`] when the pragma cannot be read.
    pub fn synchronous(&self) -> Result<i64, StoreError> {
        Ok(self
            .conn
            .pragma_query_value(None, "synchronous", |row| row.get(0))?)
    }

    /// The schema version recorded in the database.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::Sqlite`] when the version cannot be read.
    pub fn schema_version(&self) -> Result<u32, StoreError> {
        schema::read_version(&self.conn)
    }

    /// The event wire schema this build speaks, as recorded in the database.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::Sqlite`] when the value cannot be read, and
    /// [`StoreError::Integrity`] when the database records no event schema.
    pub fn event_schema(&self) -> Result<String, StoreError> {
        schema::read_meta(&self.conn, schema::EVENT_SCHEMA_KEY)?.ok_or_else(|| {
            StoreError::Integrity {
                detail: String::from("the event schema is not recorded"),
            }
        })
    }

    /// The last position in the log, when there is one.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::Sqlite`] when the query fails,
    /// [`StoreError::Number`] when the stored position does not fit a `u64`, and
    /// [`StoreError::Sequence`] when it is not a valid [`Seq`].
    pub fn head(&self) -> Result<Option<Seq>, StoreError> {
        head_seq(&self.conn)
    }

    /// How many events the log holds.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::Sqlite`] when the query fails.
    pub fn len(&self) -> Result<u64, StoreError> {
        let count: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM events", [], |row| row.get(0))?;
        to_u64(count, "count")
    }

    /// Whether the log holds nothing.
    ///
    /// # Errors
    ///
    /// Returns the refusals of [`Store::len`].
    pub fn is_empty(&self) -> Result<bool, StoreError> {
        Ok(self.len()? == 0)
    }

    /// Append one event.
    ///
    /// The body is encoded before the transaction opens, so a payload that
    /// cannot be encoded refuses without taking a write lock at all.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::ReadOnly`] on a store opened read-only,
    /// [`StoreError::Sqlite`] when the transaction or statement fails,
    /// [`StoreError::CausationAhead`] when the named cause is not in the log,
    /// [`StoreError::Uncaused`] when a payload that cannot start a chain names
    /// no cause, [`StoreError::Sequence`] when a stored position is not a
    /// [`Seq`], and [`StoreError::Number`] when a position does not fit its
    /// column.
    pub fn append(&mut self, draft: &EventDraft) -> Result<AppendReceipt, StoreError> {
        if self.read_only {
            return Err(StoreError::ReadOnly);
        }
        let body = draft.payload.body();
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;

        if let Some(key) = &draft.idempotency_key
            && let Some(seq) = find_by_key(&tx, key)?
        {
            // A retry of a command that already landed. The transaction is
            // read-only from here, so dropping it rolls nothing back.
            return Ok(AppendReceipt {
                seq,
                duplicate: true,
            });
        }

        let head = head_seq(&tx)?;
        if let Some(cause) = draft.causation {
            let exists = head.is_some_and(|head| cause <= head);
            if !exists {
                return Err(StoreError::CausationAhead { cause, head });
            }
        } else if !draft.payload.may_root() {
            return Err(StoreError::Uncaused {
                kind: draft.payload.kind().to_owned(),
            });
        }

        let seq = match head {
            Some(head) => head.next()?,
            None => Seq::FIRST,
        };
        insert_row(&tx, seq, draft, &body)?;
        tx.commit()?;
        Ok(AppendReceipt {
            seq,
            duplicate: false,
        })
    }

    /// Append one event's row, read it back, then end the process without
    /// committing.
    ///
    /// Test support: the only caller is `crates/replen-store/tests/crash.rs`.
    ///
    /// This is the one place in the crate that kills a process on purpose. It
    /// exists for the crash test: the row is written by the same `insert_row`
    /// that [`Store::append`] uses, inside the same kind of transaction, and
    /// the process then dies with the transaction still open. What comes back
    /// out of the file afterwards is the property under test - the event is
    /// either wholly there or not there at all.
    ///
    /// The row is read back **inside the open transaction** before the process
    /// dies. Without that check the child's exit code would only say "this
    /// function returned": a build that removed the write would still exit 70,
    /// and the parent would read "row absent after the kill" as the atomicity
    /// property when in fact nothing was ever written. The check is what makes
    /// "wrote then died" distinguishable from "never wrote", so removing the
    /// write makes the child exit 71 instead of 70.
    ///
    /// `std::process::exit` rather than `abort`, because `abort` can raise a
    /// core dump whose size depends on the host's `ulimit`, and a test must not
    /// depend on host state. Destructors do not run either way, so the
    /// transaction is abandoned exactly as a crash would abandon it.
    ///
    /// Never returns. Exits 70 when the row was written and read back, 71 when
    /// it could not be, so a test can tell "died mid-append" from "died before
    /// appending".
    pub fn append_then_die(&mut self, draft: &EventDraft) -> ! {
        let seq = match self.write_open_transaction(draft) {
            Ok(seq) => seq,
            Err(error) => {
                // The test that called this would otherwise assert nothing, so
                // say what went wrong before dying.
                eprintln!("append_then_die: {error}");
                std::process::exit(EXIT_ABANDON_FAILED)
            }
        };
        // The transaction is still open, so this read sees exactly the row the
        // append wrote. The seq, kind and key are all checked together: a
        // child that fabricated a position would not match the fixture's row
        // at that position, so a removed write cannot pass by guessing one.
        let present = match row_is_present(&self.conn, seq, draft) {
            Ok(present) => present,
            Err(error) => {
                eprintln!("append_then_die: cannot read the open transaction: {error}");
                std::process::exit(EXIT_ABANDON_FAILED)
            }
        };
        if !present {
            eprintln!("append_then_die: the row for {seq} is not in the open transaction");
            std::process::exit(EXIT_ABANDON_FAILED);
        }
        std::process::exit(EXIT_ABANDONED)
    }

    /// Write one row inside an open transaction and leak the transaction open.
    ///
    /// Returns the position the row was written at. The caller reads the row
    /// back and then ends the process; the transaction is abandoned on purpose,
    /// never rolled back.
    fn write_open_transaction(&mut self, draft: &EventDraft) -> Result<Seq, StoreError> {
        if self.read_only {
            return Err(StoreError::ReadOnly);
        }
        let body = draft.payload.body();
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let head = head_seq(&tx)?;
        let seq = match head {
            Some(head) => head.next()?,
            None => Seq::FIRST,
        };
        insert_row(&tx, seq, draft, &body)?;
        // Leaked rather than dropped: dropping would roll back, and the point
        // is to die with the transaction open.
        core::mem::forget(tx);
        Ok(seq)
    }

    /// Every event, in order.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::Sqlite`] when the query fails,
    /// [`StoreError::Number`] when a stored integer does not fit its type,
    /// [`StoreError::Sequence`] when a stored position is not a [`Seq`],
    /// [`StoreError::Actor`] when a stored actor is unknown, and
    /// [`StoreError::Payload`] when a stored body does not decode.
    pub fn read_all(&self) -> Result<Vec<Event>, StoreError> {
        self.read_after(None)
    }

    /// Every event after a position, in order.
    ///
    /// # Errors
    ///
    /// Returns the refusals of [`Store::read_all`], and
    /// [`StoreError::Number`] when `after` is above `i64::MAX`.
    pub fn read_from(&self, after: Seq) -> Result<Vec<Event>, StoreError> {
        self.read_after(Some(after))
    }

    fn read_after(&self, after: Option<Seq>) -> Result<Vec<Event>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT seq, ts, actor, kind, payload, correlation, causation, idempotency_key
             FROM events WHERE seq > ?1 ORDER BY seq",
        )?;
        let lower = after.map_or(0, Seq::get);
        let mut rows = statement.query([to_i64(lower, "seq")?])?;
        let mut events = Vec::new();
        while let Some(row) = rows.next()? {
            events.push(row_to_event(row)?);
        }
        Ok(events)
    }

    /// Every event that names one session.
    ///
    /// Filtered in Rust over the payload rather than in SQL over the text: the
    /// session a fact is about is a typed property of the vocabulary, and
    /// matching it with `LIKE` would both miss a kind that spells it
    /// differently and match a title that happens to contain an identifier.
    ///
    /// # Errors
    ///
    /// Returns the refusals of [`Store::read_all`].
    pub fn events_for_session(
        &self,
        session: crate::replen_core::SessionId,
    ) -> Result<Vec<Event>, StoreError> {
        Ok(self
            .read_all()?
            .into_iter()
            .filter(|event| event.payload.session() == Some(session))
            .collect())
    }

    /// Rebuild every projection from zero.
    ///
    /// This reads the whole log and folds it. It takes no clock, opens no
    /// socket and calls no model, and it is the path replay uses.
    ///
    /// # Errors
    ///
    /// Returns the refusals of [`Store::read_all`], and
    /// [`StoreError::Projection`] when the log does not project.
    pub fn replay(&self) -> Result<Projections, StoreError> {
        Ok(Projections::rebuild(&self.read_all()?)?)
    }

    /// Ask SQLite whether the file is intact.
    ///
    /// Returns the first line of `PRAGMA quick_check`, which is `ok` for a
    /// healthy database. The crash test asserts it after a kill.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::Sqlite`] when the pragma fails, and
    /// [`StoreError::Integrity`] when the verdict is not `ok`.
    pub fn quick_check(&self) -> Result<String, StoreError> {
        let verdict: String = self
            .conn
            .query_row("PRAGMA quick_check", [], |row| row.get(0))?;
        if verdict == "ok" {
            return Ok(verdict);
        }
        Err(StoreError::Integrity { detail: verdict })
    }
}

/// The exit code a deliberately abandoned append leaves behind.
const EXIT_ABANDONED: i32 = 70;

/// The exit code `append_then_die` leaves when it could not even write the row.
const EXIT_ABANDON_FAILED: i32 = 71;

/// The last position in the log, when there is one.
fn head_seq(conn: &Connection) -> Result<Option<Seq>, StoreError> {
    let raw: Option<i64> = conn.query_row("SELECT MAX(seq) FROM events", [], |row| row.get(0))?;
    match raw {
        Some(value) => Ok(Some(Seq::new(to_u64(value, "seq")?)?)),
        None => Ok(None),
    }
}

/// The position an idempotency key already occupies, when it does.
fn find_by_key(tx: &Transaction<'_>, key: &IdempotencyKey) -> Result<Option<Seq>, StoreError> {
    let mut statement = tx.prepare("SELECT seq FROM events WHERE idempotency_key = ?1")?;
    let mut rows = statement.query([key.as_str()])?;
    match rows.next()? {
        Some(row) => {
            let raw: i64 = row.get(0)?;
            Ok(Some(Seq::new(to_u64(raw, "seq")?)?))
        }
        None => Ok(None),
    }
}

/// Whether the row an abandoned append claims is in the still-open
/// transaction.
///
/// The seq, kind and idempotency key are checked together: a child that
/// fabricated a position would not match the fixture's row at that position, so
/// a removed write cannot pass the check by guessing one.
fn row_is_present(conn: &Connection, seq: Seq, draft: &EventDraft) -> Result<bool, StoreError> {
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM events
         WHERE seq = ?1 AND kind = ?2 AND idempotency_key IS ?3",
        params![
            to_i64(seq.get(), "seq")?,
            draft.payload.kind(),
            draft.idempotency_key.as_ref().map(IdempotencyKey::as_str),
        ],
        |row| row.get(0),
    )?;
    Ok(count == 1)
}

/// Write one row. The only place a row is written.
fn insert_row(
    tx: &Transaction<'_>,
    seq: Seq,
    draft: &EventDraft,
    body: &str,
) -> Result<(), StoreError> {
    tx.execute(
        "INSERT INTO events
            (seq, ts, actor, kind, payload, correlation, causation, idempotency_key)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            to_i64(seq.get(), "seq")?,
            draft.ts.millis(),
            draft.actor.as_wire(),
            draft.payload.kind(),
            body,
            draft.correlation.as_ref().map(Correlation::as_str),
            match draft.causation {
                Some(cause) => Some(to_i64(cause.get(), "causation")?),
                None => None,
            },
            draft.idempotency_key.as_ref().map(IdempotencyKey::as_str),
        ],
    )?;
    Ok(())
}

/// Decode one row into an event.
fn row_to_event(row: &Row<'_>) -> Result<Event, StoreError> {
    let seq: i64 = row.get(0)?;
    let ts: i64 = row.get(1)?;
    let actor: String = row.get(2)?;
    let kind: String = row.get(3)?;
    let body: String = row.get(4)?;
    let correlation: Option<String> = row.get(5)?;
    let causation: Option<i64> = row.get(6)?;
    let key: Option<String> = row.get(7)?;
    Ok(Event {
        seq: Seq::new(to_u64(seq, "seq")?)?,
        ts: Timestamp::from_millis(ts),
        actor: Actor::parse(&actor)?,
        payload: Payload::decode(&kind, &body)?,
        correlation: correlation.map(Correlation::new),
        causation: match causation {
            Some(cause) => Some(Seq::new(to_u64(cause, "causation")?)?),
            None => None,
        },
        idempotency_key: key.map(IdempotencyKey::new),
    })
}

fn to_i64(value: u64, field: &'static str) -> Result<i64, StoreError> {
    i64::try_from(value).map_err(|_| StoreError::Number { field })
}

fn to_u64(value: i64, field: &'static str) -> Result<u64, StoreError> {
    u64::try_from(value).map_err(|_| StoreError::Number { field })
}

/// A test-only window between the connection drop and the copy removal.
///
/// The order inside [`Store::close`] is a property, not a hope, but two
/// statements have no gap a test can inspect. A test installs a hook here and
/// `close` runs it in that gap, so the test can look at `/proc/self/fd` and
/// see whether SQLite still names the copy when removal starts.
#[cfg(test)]
mod close_probe {
    use core::cell::RefCell;

    thread_local! {
        /// The hook the next close on this thread runs between its two steps.
        static BETWEEN: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
    }

    /// Install the hook for the next close on this thread.
    pub(super) fn install(hook: Box<dyn FnOnce()>) {
        BETWEEN.with(|slot| *slot.borrow_mut() = Some(hook));
    }

    /// Run and clear the hook, when one is installed.
    pub(super) fn run() {
        let hook = BETWEEN.with(|slot| slot.borrow_mut().take());
        if let Some(hook) = hook {
            hook();
        }
    }
}

/// A test-only window between the verified resolve and SQLite's open.
///
/// The open is two trips through a name - one to pin the three names, one for
/// SQLite - and a test that puts a different inode at a name between them is
/// the witness that the confirmation after the open is wired. The hook runs in
/// that gap; without it, the test would need a thread racing the open, which is
/// not deterministic.
#[cfg(test)]
mod open_probe {
    use core::cell::RefCell;

    thread_local! {
        /// The hook the next verified open on this thread runs between resolve
        /// and SQLite's open.
        static BETWEEN: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
    }

    /// Install the hook for the next verified open on this thread.
    pub(super) fn install(hook: Box<dyn FnOnce()>) {
        BETWEEN.with(|slot| *slot.borrow_mut() = Some(hook));
    }

    /// Run and clear the hook, when one is installed.
    pub(super) fn run() {
        let hook = BETWEEN.with(|slot| slot.borrow_mut().take());
        if let Some(hook) = hook {
            hook();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::replen_core::SessionId;
    use std::path::PathBuf;

    type Fallible = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn a_fresh_in_memory_store_is_empty_and_has_the_schema() -> Result<(), StoreError> {
        let store = Store::open_in_memory()?;
        assert!(store.is_empty()?);
        assert_eq!(store.head()?, None);
        assert_eq!(store.schema_version()?, schema::supported_version());
        assert_eq!(
            store.event_schema()?,
            crate::replen_events::EVENT_SCHEMA.to_string()
        );
        assert_eq!(store.read_all()?, Vec::<crate::replen_events::Event>::new());
        Ok(())
    }

    #[test]
    fn an_in_memory_store_reports_the_journal_mode_it_got() -> Result<(), StoreError> {
        // WAL is unavailable in memory, and the store says so rather than
        // reporting a mode it does not have. A file store reports `wal`; the
        // integration suite asserts that, because it needs a file.
        let store = Store::open_in_memory()?;
        assert_eq!(store.journal_mode(), "memory");
        Ok(())
    }

    #[test]
    fn an_uncaused_event_is_refused() -> Result<(), StoreError> {
        let mut store = Store::open_in_memory()?;
        let draft = EventDraft::new(
            Timestamp::from_millis(0),
            Actor::System,
            Payload::SessionResumed {
                session: crate::replen_store::projection::tests::session(0),
            },
        );
        let refused = store.append(&draft);
        assert!(
            matches!(refused, Err(StoreError::Uncaused { .. })),
            "unexpected: {refused:?}"
        );
        assert!(store.is_empty()?);
        Ok(())
    }

    #[test]
    fn a_cause_that_is_not_in_the_log_is_refused() -> Result<(), StoreError> {
        let mut store = Store::open_in_memory()?;
        let draft = EventDraft::new(
            Timestamp::from_millis(0),
            Actor::System,
            Payload::SessionResumed {
                session: crate::replen_store::projection::tests::session(0),
            },
        )
        .caused_by(Seq::new(4)?);
        let refused = store.append(&draft);
        assert!(
            matches!(
                refused,
                Err(StoreError::CausationAhead {
                    cause: _,
                    head: None
                })
            ),
            "unexpected: {refused:?}"
        );
        Ok(())
    }

    /// The descriptors this process holds under `root`, as the paths they name.
    ///
    /// `/proc` is how a test sees what SQLite still has open: the connection
    /// is a set of descriptors, and each one resolves to the file it names.
    fn descriptors_under(root: &Path) -> std::io::Result<Vec<PathBuf>> {
        let canonical = root.canonicalize()?;
        let mut named = Vec::new();
        for entry in std::fs::read_dir("/proc/self/fd")? {
            let entry = entry?;
            // A descriptor can close while the directory is being listed.
            let Ok(target) = std::fs::read_link(entry.path()) else {
                continue;
            };
            if target.starts_with(root) || target.starts_with(&canonical) {
                named.push(target);
            }
        }
        Ok(named)
    }

    #[test]
    fn close_drops_the_connection_before_it_removes_the_copy() -> Fallible {
        let fixture = crate::replen_testkit::TempDir::new("store-close-order")?;
        let log = fixture.join("events.sqlite");
        let mut writer = Store::open(&log)?;
        writer.append(&EventDraft::new(
            Timestamp::from_millis(0),
            Actor::User,
            Payload::SessionCreated {
                session: SessionId::parse("sess_0000000000000000000000000a")?,
                title: String::from("close order"),
            },
        ))?;
        drop(writer);

        let scratch_root = fixture.join("scratch");
        let reader = Store::open_verified_read_only(&log, &scratch_root)?;
        let copy = reader
            .scratch
            .as_ref()
            .ok_or("a verified read has a private copy")?
            .path()
            .to_path_buf();

        // The connection really does hold the copy before the close: without
        // this the window below could be empty for an unrelated reason.
        let before = descriptors_under(&copy)?;
        assert!(
            !before.is_empty(),
            "SQLite holds no descriptor on the copy: {before:?}"
        );

        // The hook is the only place a test can stand between the two steps.
        // It records what is still open at that moment, and `close` calls it
        // after dropping the connection and before removing the directory.
        let seen = std::rc::Rc::new(std::cell::RefCell::new(None));
        let record = std::rc::Rc::clone(&seen);
        let watched = copy.clone();
        close_probe::install(Box::new(move || {
            let found = descriptors_under(&watched)
                .unwrap_or_else(|error| panic!("cannot list the descriptors: {error}"));
            *record.borrow_mut() = Some(found);
        }));
        reader.close()?;

        let during = seen
            .borrow()
            .clone()
            .ok_or("close did not reach the window")?;
        assert!(
            during.is_empty(),
            "the connection still named the copy when removal started: {during:?}"
        );
        assert!(!copy.exists(), "close removed the copy");
        Ok(())
    }

    /// The identity a path resolves to now.
    fn identity_at(path: &Path) -> Result<LogIdentity, Box<dyn std::error::Error>> {
        use std::os::unix::fs::MetadataExt as _;
        let metadata = std::fs::metadata(path)?;
        Ok(LogIdentity {
            device: metadata.dev(),
            inode: metadata.ino(),
        })
    }

    /// Write one session creation, the least a log can hold.
    fn create_session(store: &mut Store) -> Fallible {
        store.append(&EventDraft::new(
            Timestamp::from_millis(1_700_000_000_000),
            Actor::User,
            Payload::SessionCreated {
                session: SessionId::parse("sess_0000000000000000000000000a")?,
                title: String::from("a session"),
            },
        ))?;
        Ok(())
    }

    #[test]
    fn the_open_confirms_the_log_name_before_prepare() -> Fallible {
        // `confirm_log` has a direct unit test in `verified`, but its call site
        // in `open_verified` was witnessed only by the dead-code lint. The
        // hook puts a new inode at the log's name between the resolve and
        // SQLite's open; only the confirmation in the call site can refuse it.
        let fixture = crate::replen_testkit::TempDir::new("store-open-confirm-log")?;
        let log = fixture.join(crate::replen_store::verified::LOG_FILE);
        {
            let mut writer = Store::open(&log)?;
            create_session(&mut writer)?;
        }
        let scratch = fixture.join("scratch");
        let identity = {
            let reader = Store::open_verified_read_only(&log, &scratch)?;
            reader
                .source_identity()
                .ok_or("the verified read recorded no identity")?
        };

        let aside = fixture.join("moved.sqlite");
        let reached = std::rc::Rc::new(std::cell::Cell::new(false));
        let ran = std::rc::Rc::clone(&reached);
        let hook_log = log.clone();
        let hook_aside = aside;
        open_probe::install(Box::new(move || {
            std::fs::rename(&hook_log, &hook_aside)
                .unwrap_or_else(|error| panic!("the probe cannot rename the log: {error}"));
            std::fs::copy(&hook_aside, &hook_log)
                .unwrap_or_else(|error| panic!("the probe cannot restore the name: {error}"));
            ran.set(true);
        }));

        let refused = Store::open_verified(&log, identity);
        assert!(reached.get(), "the open never reached the resolve window");
        let Err(error) = refused else {
            return Err("the open adopted the log at the moved name".into());
        };
        assert!(
            matches!(&error, StoreError::Moved { path } if path == &log),
            "unexpected: {error}"
        );
        assert_ne!(
            identity_at(&log)?,
            identity,
            "the probe did not leave a different inode at the name"
        );
        Ok(())
    }

    #[test]
    fn a_sibling_swapped_between_the_resolve_and_the_open_is_refused_before_prepare() -> Fallible {
        // The keeper keeps a real `-wal` at the name, so the resolve pins an
        // inode. The hook swaps a regular forged file onto the name before
        // SQLite's open; the confirmation immediately after the open refuses
        // it, and `prepare` never gets to initialize the decoy. Without that
        // confirmation, `prepare` reads the forged WAL and fails as SQLite, not
        // as `Moved`.
        let fixture = crate::replen_testkit::TempDir::new("store-open-confirm-wal")?;
        let log = fixture.join(crate::replen_store::verified::LOG_FILE);
        let mut keeper = Store::open(&log)?;
        create_session(&mut keeper)?;
        let wal = log.with_file_name(format!("{}-wal", crate::replen_store::verified::LOG_FILE));
        assert!(wal.exists(), "the sibling the probe swaps must exist");
        let identity = identity_at(&log)?;

        let stolen = fixture.join("stolen-wal");
        let forged = fixture.join("forged-wal");
        std::fs::write(&forged, b"a regular file, not a WAL")?;
        let before = std::fs::read(&forged)?;

        let reached = std::rc::Rc::new(std::cell::Cell::new(false));
        let ran = std::rc::Rc::clone(&reached);
        let hook_wal = wal.clone();
        let hook_stolen = stolen;
        let hook_forged = forged;
        open_probe::install(Box::new(move || {
            std::fs::rename(&hook_wal, &hook_stolen)
                .unwrap_or_else(|error| panic!("the probe cannot take the real WAL away: {error}"));
            std::fs::rename(&hook_forged, &hook_wal)
                .unwrap_or_else(|error| panic!("the probe cannot plant the forge: {error}"));
            ran.set(true);
        }));

        let refused = Store::open_verified(&log, identity);
        assert!(reached.get(), "the open never reached the resolve window");
        let Err(error) = refused else {
            return Err("the open initialized the forged sibling and succeeded".into());
        };
        assert!(
            matches!(&error, StoreError::Moved { path } if path == &wal),
            "unexpected: {error}"
        );
        assert_eq!(
            std::fs::read(&wal)?,
            before,
            "SQLite initialized the forged sibling before the confirmation"
        );

        drop(keeper);
        assert_eq!(
            Store::open(&log)?.len()?,
            1,
            "the refused open wrote the log"
        );
        Ok(())
    }
    #[test]
    fn migration_of_an_older_log_writes_a_backup_before_changing_it()
    -> Result<(), Box<dyn std::error::Error>> {
        let fixture = crate::replen_testkit::TempDir::new("store-migration-backup")?;
        let path = fixture.join("events.sqlite");
        {
            let conn = Connection::open(&path)?;
            conn.execute("CREATE TABLE legacy_marker (value INTEGER)", [])?;
            conn.execute("INSERT INTO legacy_marker (value) VALUES (7)", [])?;
        }
        let store = Store::open(&path)?;
        assert_eq!(store.schema_version()?, schema::supported_version());
        let backups = fixture.join("backups");
        let mut entries: Vec<_> = fs::read_dir(&backups)?
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .collect();
        entries.sort();
        assert_eq!(
            entries.len(),
            1,
            "one pre-migration backup expected: {entries:?}"
        );
        let backup_log = entries[0].join("events.sqlite");
        assert!(backup_log.is_file());
        let old = Connection::open(&backup_log)?;
        assert_eq!(schema::read_version(&old)?, 0);
        let marker: i64 = old.query_row("SELECT value FROM legacy_marker", [], |row| row.get(0))?;
        assert_eq!(marker, 7);
        Ok(())
    }

    #[test]
    fn a_failed_migration_rolls_back_and_leaves_the_old_version()
    -> Result<(), Box<dyn std::error::Error>> {
        let fixture = crate::replen_testkit::TempDir::new("store-migration-failure")?;
        let path = fixture.join("events.sqlite");
        {
            let conn = Connection::open(&path)?;
            conn.execute("CREATE TABLE events (unexpected INTEGER)", [])?;
        }
        let error = Store::open(&path);
        assert!(error.is_err(), "conflicting schema must fail");
        let conn = Connection::open(&path)?;
        assert_eq!(schema::read_version(&conn)?, 0);
        let meta: i64 = conn.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'meta'",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(
            meta, 0,
            "the failed migration must roll back its partial DDL"
        );
        Ok(())
    }
}
