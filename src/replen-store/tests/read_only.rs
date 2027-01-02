//! The verified read-only open: what it refuses, what it reads, what it leaves.
//!
//! The log lives in a session directory a cell can write. A cell that leaves a
//! symlink, a hardlink or a FIFO at `events.sqlite`, or at the `-wal` and
//! `-shm` siblings SQLite derives from its name, aims a reader at an inode the
//! host did not create. Each probe here plants one of those three shapes before
//! the reader opens and asserts three things: the read is refused, the refusal
//! names the planted path, and the decoy is exactly as it was.
//!
//! The probes are the evidence, but they are not the only property. A verified
//! read also has to read the host's own inode (including a committed row still
//! in the WAL), and it has to write nothing: no migration, no WAL, no
//! shared-memory file. Both are tested here because both are what a reader is
//! for.

use std::error::Error;
use std::fs;
use std::os::unix::fs::FileTypeExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use replen_base::replen_core::SessionId;
use replen_base::replen_events::{Actor, EventDraft, Payload, Timestamp};
use replen_base::replen_store::{Store, StoreError};
use replen_base::replen_testkit::TempDir;

type Fallible = Result<(), Box<dyn Error>>;

/// A fixed message, so the events a probe reads are recognisable.
const TITLE: &str = "verified read";

fn session() -> Result<SessionId, Box<dyn Error>> {
    Ok(SessionId::parse("sess_0000000000000000000000000a")?)
}

const fn ts() -> Timestamp {
    Timestamp::from_millis(1_700_000_000_000)
}

/// Write a fresh log with one session creation and return its path.
fn seeded_log(directory: &Path, name: &str, title: &str) -> Result<PathBuf, Box<dyn Error>> {
    let path = directory.join(name);
    let mut store = Store::open(&path)?;
    let draft = EventDraft::new(
        ts(),
        Actor::User,
        Payload::SessionCreated {
            session: session()?,
            title: title.to_owned(),
        },
    );
    store.append(&draft)?;
    Ok(path)
}

/// A decoy that is itself a valid log, so the old by-name open would read it
/// successfully rather than failing for an unrelated reason.
fn decoy_log(directory: &Path, name: &str) -> Result<PathBuf, Box<dyn Error>> {
    seeded_log(directory, name, "the decoy")
}

/// The scratch root this test hands the store.
///
/// It is a child of the fixture rather than the fixture itself, so a test that
/// asserts nothing appears beside the log can tell the two apart.
fn scratch_root(fixture: &TempDir) -> PathBuf {
    fixture.path().join("scratch")
}

/// The three shapes a cell can plant at a name.
#[derive(Clone, Copy, Debug)]
enum Plant {
    Symlink,
    Hardlink,
    Fifo,
}

impl Plant {
    fn plant(self, at: &Path, decoy: &Path) -> Result<(), Box<dyn Error>> {
        match self {
            Self::Symlink => std::os::unix::fs::symlink(decoy, at)?,
            Self::Hardlink => {
                fs::hard_link(decoy, at)?;
            }
            Self::Fifo => {
                let status = Command::new("mkfifo").arg(at).status()?;
                assert!(status.success(), "mkfifo is coreutils");
            }
        }
        Ok(())
    }

    fn matches(self, error: &StoreError, path: &Path) -> bool {
        match (self, error) {
            (Self::Symlink, StoreError::Symlink { path: named })
            | (Self::Fifo, StoreError::NotAFile { path: named }) => named == path,
            (Self::Hardlink, StoreError::Linked { path: named, links }) => {
                named == path && *links == 2
            }
            _ => false,
        }
    }
}

/// Assert that a verified read refuses the log, names the planted path, and
/// leaves the decoy untouched.
fn assert_refused(log: &Path, at: &Path, plant: Plant, decoy: &Path, scratch: &Path) -> Fallible {
    let before = fs::read(decoy)?;
    let refused = Store::open_verified_read_only(log, scratch);
    let Err(error) = refused else {
        return Err(format!("a {} at {} was adopted", plant_name(plant), at.display()).into());
    };
    assert!(
        plant.matches(&error, at),
        "expected {} naming {}, got: {error}",
        plant_name(plant),
        at.display()
    );
    let message = error.to_string();
    assert!(
        message.contains(&at.display().to_string()),
        "the refusal must name {}: {message}",
        at.display()
    );
    assert_eq!(
        fs::read(decoy)?,
        before,
        "the decoy at {} was written",
        decoy.display()
    );
    Ok(())
}

const fn plant_name(plant: Plant) -> &'static str {
    match plant {
        Plant::Symlink => "symlink",
        Plant::Hardlink => "hardlink",
        Plant::Fifo => "FIFO",
    }
}

/// The names a verified read must treat as one set.
#[derive(Clone, Copy, Debug)]
enum At {
    Log,
    Wal,
    Shm,
}

impl At {
    const fn suffix(self) -> &'static str {
        match self {
            Self::Log => "",
            Self::Wal => "-wal",
            Self::Shm => "-shm",
        }
    }

    fn path(self, log: &Path) -> PathBuf {
        if self.suffix().is_empty() {
            return log.to_path_buf();
        }
        log.with_file_name(format!(
            "{}{}",
            log.file_name()
                .map_or_default(|name| name.to_string_lossy().into_owned()),
            self.suffix()
        ))
    }
}

#[test]
fn a_verified_read_reads_the_log_the_host_created() -> Fallible {
    let fixture = TempDir::new("read-only-honest")?;
    let log = seeded_log(fixture.path(), "events.sqlite", TITLE)?;

    let scratch = scratch_root(&fixture);
    let reader = Store::open_verified_read_only(&log, &scratch)?;
    assert!(reader.is_read_only());
    let events = reader.read_all()?;
    assert_eq!(events.len(), 1, "the host's one event was read");
    assert_eq!(events[0].seq.get(), 1);
    let replay = reader.replay()?;
    let writer = Store::open(&log)?;
    assert_eq!(
        replay.fingerprint(),
        writer.replay()?.fingerprint(),
        "the verified read folds what the writer folds"
    );
    Ok(())
}

#[test]
fn a_committed_row_still_in_the_wal_is_read() -> Fallible {
    // The WAL is the reason the reader copies rather than opening the pinned
    // descriptor: SQLite derives `-wal` from the database path, and a
    // descriptor has no such sibling. A committed row that a checkpoint has
    // not moved into the main file is exactly what a resume after a crash
    // needs, so its absence here would be a silent stale read.
    let fixture = TempDir::new("read-only-wal")?;
    let log = fixture.path().join("events.sqlite");
    let mut writer = Store::open(&log)?;
    let draft = EventDraft::new(
        ts(),
        Actor::User,
        Payload::SessionCreated {
            session: session()?,
            title: TITLE.to_owned(),
        },
    );
    writer.append(&draft)?;
    let wal = log.with_file_name("events.sqlite-wal");
    let wal_len = fs::metadata(&wal)?.len();
    assert!(wal_len > 0, "the committed row is in the WAL");

    // The control: the main file alone does not hold the row. Without the
    // `-wal` bytes the read would be stale, and this is what proves the copy
    // is not accidentally reading a checkpointed database.
    let main_only = fixture.path().join("main-only.sqlite");
    fs::copy(&log, &main_only)?;
    let bare = rusqlite::Connection::open_with_flags(
        &main_only,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    let seen = bare.query_row("SELECT COUNT(*) FROM events", [], |row| {
        row.get::<_, i64>(0)
    });
    assert!(
        seen.is_err() || seen.as_ref().is_ok_and(|count| *count == 0),
        "the main file already held the row, so this test would not prove the WAL was read"
    );

    let scratch = scratch_root(&fixture);
    let reader = Store::open_verified_read_only(&log, &scratch)?;
    assert_eq!(reader.len()?, 1, "the row in the WAL is visible");
    reader.close()?;
    drop(writer);
    Ok(())
}

#[test]
fn a_verified_read_leaves_the_log_and_its_siblings_untouched() -> Fallible {
    let fixture = TempDir::new("read-only-quiet")?;
    let log = seeded_log(fixture.path(), "events.sqlite", TITLE)?;
    let scratch = scratch_root(&fixture);
    fs::create_dir_all(&scratch)?;
    let bytes = fs::read(&log)?;
    let mut entries: Vec<PathBuf> = fs::read_dir(fixture.path())?
        .map(|entry| Ok(entry?.path()))
        .collect::<Result<_, std::io::Error>>()?;
    entries.sort();

    let reader = Store::open_verified_read_only(&log, &scratch)?;
    assert_eq!(reader.len()?, 1);
    reader.replay()?;
    reader.close()?;

    assert_eq!(fs::read(&log)?, bytes, "the log was written");
    let mut after: Vec<PathBuf> = fs::read_dir(fixture.path())?
        .map(|entry| Ok(entry?.path()))
        .collect::<Result<_, std::io::Error>>()?;
    after.sort();
    assert_eq!(
        after, entries,
        "a read-only open created a file beside the log"
    );
    Ok(())
}

#[test]
fn a_verified_read_does_not_migrate_an_old_schema() -> Fallible {
    // A database written before this build's schema. A writer's open migrates
    // it; a read-only open must refuse and leave every byte alone.
    let fixture = TempDir::new("read-only-old")?;
    let log = fixture.path().join("events.sqlite");
    {
        let conn = rusqlite::Connection::open(&log)?;
        conn.execute_batch(
            "CREATE TABLE events (seq INTEGER PRIMARY KEY, body TEXT);
             PRAGMA user_version = 0;",
        )?;
    }
    let before = fs::read(&log)?;
    let scratch = scratch_root(&fixture);

    let refused = Store::open_verified_read_only(&log, &scratch);
    let Err(error) = refused else {
        return Err("an old schema was read without being migrated".into());
    };
    assert!(
        matches!(
            error,
            StoreError::SchemaOld {
                found: 0,
                supported: 1
            }
        ),
        "unexpected: {error}"
    );

    assert_eq!(fs::read(&log)?, before, "the old schema was written");
    let conn = rusqlite::Connection::open(&log)?;
    let version: u32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    assert_eq!(version, 0, "the read-only open migrated the log");
    Ok(())
}

#[test]
fn a_read_only_store_refuses_to_append() -> Fallible {
    let fixture = TempDir::new("read-only-append")?;
    let log = seeded_log(fixture.path(), "events.sqlite", TITLE)?;
    let scratch = scratch_root(&fixture);
    let mut reader = Store::open_verified_read_only(&log, &scratch)?;
    let before = reader.len()?;
    let draft = EventDraft::new(
        ts(),
        Actor::System,
        Payload::SessionResumed {
            session: session()?,
        },
    );
    let refused = reader.append(&draft);
    assert!(
        matches!(refused, Err(StoreError::ReadOnly)),
        "unexpected: {refused:?}"
    );
    assert_eq!(reader.len()?, before);
    Ok(())
}

#[test]
fn the_scratch_is_created_under_the_root_the_caller_named() -> Fallible {
    // The store does not choose a root. It creates its private copy inside the
    // directory the caller names, and nowhere else; the test passes a child of
    // its fixture, so a root read from a test environment variable would leave
    // this directory empty and the assertion red.
    let fixture = TempDir::new("read-only-scratch-root")?;
    let log = seeded_log(fixture.path(), "events.sqlite", TITLE)?;
    let scratch = scratch_root(&fixture);

    let reader = Store::open_verified_read_only(&log, &scratch)?;
    let entries: Vec<PathBuf> = fs::read_dir(&scratch)?
        .map(|entry| Ok(entry?.path()))
        .collect::<Result<_, std::io::Error>>()?;
    assert_eq!(entries.len(), 1, "one private copy under the caller's root");
    assert!(
        entries[0]
            .file_name()
            .is_some_and(|name| name.to_string_lossy().starts_with("replen-store-read-")),
        "unexpected copy: {}",
        entries[0].display()
    );
    reader.close()?;
    assert_eq!(
        fs::read_dir(&scratch)?.count(),
        0,
        "close removed the caller's private copy"
    );
    Ok(())
}

#[test]
fn a_cleanup_failure_is_typed_and_a_drop_does_not_panic() -> Fallible {
    use std::os::unix::fs::PermissionsExt as _;

    let fixture = TempDir::new("read-only-cleanup")?;
    let log = seeded_log(fixture.path(), "events.sqlite", TITLE)?;
    let scratch = scratch_root(&fixture);

    // `close` returns the host's refusal as a typed value, and the refusal
    // names the operation that failed: a removal that says "cannot create"
    // sends the reader to the wrong directory.
    let reader = Store::open_verified_read_only(&log, &scratch)?;
    fs::set_permissions(&scratch, fs::Permissions::from_mode(0o500))?;
    let Err(error) = reader.close() else {
        return Err("a read-only root let the copy be removed".into());
    };
    assert!(
        matches!(&error, StoreError::ScratchRemove { .. }),
        "unexpected: {error:?}"
    );
    let message = error.to_string();
    assert!(
        message.contains("cannot remove the private copy"),
        "a removal failure named the wrong operation: {message}"
    );
    assert!(
        !message.contains("cannot create"),
        "a removal failure named creation: {message}"
    );
    fs::set_permissions(&scratch, fs::Permissions::from_mode(0o700))?;
    assert_eq!(
        fs::read_dir(&scratch)?.count(),
        1,
        "the copy that could not be removed is still there"
    );
    fs::remove_dir_all(&scratch)?;

    // Dropping under the same failure reports and continues: a successful read
    // must never become a panic, and therefore an exit 101.
    let reader = Store::open_verified_read_only(&log, &scratch)?;
    fs::set_permissions(&scratch, fs::Permissions::from_mode(0o500))?;
    let dropped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(reader)));
    assert!(dropped.is_ok(), "a cleanup failure panicked");
    fs::set_permissions(&scratch, fs::Permissions::from_mode(0o700))?;
    assert_eq!(
        fs::read_dir(&scratch)?.count(),
        1,
        "the reported copy was left behind"
    );
    fs::remove_dir_all(&scratch)?;
    Ok(())
}

#[test]
fn a_symlink_a_hardlink_and_a_fifo_at_the_log_are_each_refused() -> Fallible {
    for plant in [Plant::Symlink, Plant::Hardlink, Plant::Fifo] {
        let fixture = TempDir::new(&format!("read-only-log-{}", plant_name(plant)))?;
        let log = fixture.path().join("events.sqlite");
        let decoy = decoy_log(fixture.path(), "decoy.sqlite")?;
        let at = at_path(At::Log, &log);
        plant.plant(&at, &decoy)?;
        assert_refused(&log, &at, plant, &decoy, &scratch_root(&fixture))?;
        if matches!(plant, Plant::Fifo) {
            let metadata = fs::symlink_metadata(&at)?;
            assert!(
                metadata.file_type().is_fifo(),
                "the FIFO must still be where it was planted"
            );
        }
    }
    Ok(())
}

#[test]
fn a_symlink_a_hardlink_and_a_fifo_at_the_wal_are_each_refused() -> Fallible {
    for plant in [Plant::Symlink, Plant::Hardlink, Plant::Fifo] {
        let fixture = TempDir::new(&format!("read-only-wal-{}", plant_name(plant)))?;
        let log = seeded_log(fixture.path(), "events.sqlite", TITLE)?;
        let decoy = decoy_log(fixture.path(), "decoy.sqlite")?;
        let at = at_path(At::Wal, &log);
        plant.plant(&at, &decoy)?;
        assert_refused(&log, &at, plant, &decoy, &scratch_root(&fixture))?;
    }
    Ok(())
}

#[test]
fn a_symlink_a_hardlink_and_a_fifo_at_the_shm_are_each_refused() -> Fallible {
    for plant in [Plant::Symlink, Plant::Hardlink, Plant::Fifo] {
        let fixture = TempDir::new(&format!("read-only-shm-{}", plant_name(plant)))?;
        let log = seeded_log(fixture.path(), "events.sqlite", TITLE)?;
        let decoy = decoy_log(fixture.path(), "decoy.sqlite")?;
        let at = at_path(At::Shm, &log);
        plant.plant(&at, &decoy)?;
        assert_refused(&log, &at, plant, &decoy, &scratch_root(&fixture))?;
    }
    Ok(())
}

/// The path one of the three names has, beside `log`.
fn at_path(at: At, log: &Path) -> PathBuf {
    at.path(log)
}
