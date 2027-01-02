//! The verified writer open: what it refuses, what it writes, what it keeps.
//!
//! A resumed session folds the log through a read-only copy and then reopens it
//! for writing, because SQLite derives the `-wal` and `-shm` it writes from a
//! path and a descriptor has no such siblings. `Store::open_verified` is that
//! open: it resolves the log and both siblings once through a descriptor on the
//! session directory, and hands SQLite a path that re-enters the descriptor.
//!
//! Each probe here plants one of the three shapes at a sibling, with the log's
//! own inode recorded by the verified read that folded it, and asserts: the
//! writer is refused, the refusal names the planted path, the decoy is
//! byte-for-byte the same, and the host's log did not grow. The honest case is
//! here too, because a refusal that also refused the host's own log would pass
//! every probe and write nothing at all.

use std::error::Error;
use std::fs;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use replen_base::replen_core::SessionId;
use replen_base::replen_events::{Actor, EventDraft, Payload, Seq, Timestamp};
use replen_base::replen_store::{LogIdentity, Store, StoreError};
use replen_base::replen_testkit::TempDir;

type Fallible = Result<(), Box<dyn Error>>;

/// A fixed title, so the events a probe writes are recognisable.
const TITLE: &str = "verified writer";

fn session() -> Result<SessionId, Box<dyn Error>> {
    Ok(SessionId::parse("sess_0000000000000000000000000a")?)
}

const fn ts() -> Timestamp {
    Timestamp::from_millis(1_700_000_000_000)
}

/// The first position in the log.
fn first() -> Result<Seq, Box<dyn Error>> {
    Ok(Seq::new(1)?)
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

/// The scratch root this test hands the verified read.
fn scratch_root(fixture: &TempDir) -> PathBuf {
    fixture.path().join("scratch")
}

/// The identity of `log`, recorded the way a resume records it: by folding the
/// log through the verified read-only open.
fn folded(log: &Path, scratch: &Path) -> Result<LogIdentity, Box<dyn Error>> {
    let reader = Store::open_verified_read_only(log, scratch)?;
    let identity = reader
        .source_identity()
        .ok_or("the verified read recorded no identity")?;
    reader.close()?;
    Ok(identity)
}

/// One of the three shapes a cell can leave at a name.
#[derive(Clone, Copy, Debug)]
enum Plant {
    Symlink,
    Hardlink,
    Fifo,
}

impl Plant {
    const fn name(self) -> &'static str {
        match self {
            Self::Symlink => "symlink",
            Self::Hardlink => "hardlink",
            Self::Fifo => "fifo",
        }
    }

    fn plant(self, at: &Path, decoy: &Path) -> Fallible {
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

    fn offered(self, error: &StoreError, at: &Path) -> bool {
        match (self, error) {
            (Self::Symlink, StoreError::Symlink { path: named })
            | (Self::Fifo, StoreError::NotAFile { path: named }) => named == at,
            (Self::Hardlink, StoreError::Linked { path: named, links }) => {
                named == at && *links == 2
            }
            _ => false,
        }
    }
}

/// The sibling suffixes SQLite derives from the log's name.
const SIBLINGS: [&str; 2] = ["-wal", "-shm"];

/// The path a sibling has, beside `log`.
fn sibling_of(log: &Path, suffix: &str) -> PathBuf {
    log.with_file_name(format!(
        "{}{suffix}",
        log.file_name()
            .map_or_default(|name| name.to_string_lossy().into_owned())
    ))
}

#[test]
fn a_verified_writer_writes_the_log_the_host_created() -> Fallible {
    let fixture = TempDir::new("writer-honest")?;
    let log = seeded_log(fixture.path(), "events.sqlite", TITLE)?;
    let before = fs::metadata(&log)?;
    let identity = folded(&log, &scratch_root(&fixture))?;

    let mut writer = Store::open_verified(&log, identity)?;
    assert!(!writer.is_read_only());
    assert_eq!(writer.journal_mode(), "wal");
    let draft = EventDraft::new(
        ts(),
        Actor::System,
        Payload::SessionResumed {
            session: session()?,
        },
    )
    .caused_by(first()?);
    let receipt = writer.append(&draft)?;
    assert!(!receipt.duplicate);
    assert_eq!(writer.len()?, 2);

    // The commit is in the `-wal` beside the host's log: a writer that had been
    // handed its own private copy would leave this empty and the copy elsewhere.
    let wal = sibling_of(&log, "-wal");
    assert!(
        fs::metadata(&wal)?.len() > 0,
        "the commit did not land in the host's WAL"
    );
    drop(writer);

    assert_eq!(
        (fs::metadata(&log)?.dev(), fs::metadata(&log)?.ino()),
        (before.dev(), before.ino()),
        "the writer replaced the log it was given"
    );
    let reader = Store::open(&log)?;
    assert_eq!(reader.len()?, 2, "the fact is not in the host's log");
    assert_eq!(reader.head()?, Some(receipt.seq));
    Ok(())
}

#[test]
fn a_link_at_a_sibling_is_refused_before_the_writer_opens() -> Fallible {
    for suffix in SIBLINGS {
        for plant in [Plant::Symlink, Plant::Hardlink, Plant::Fifo] {
            let fixture = TempDir::new(&format!("writer{suffix}-{}", plant.name()))?;
            let log = seeded_log(fixture.path(), "events.sqlite", TITLE)?;
            let identity = folded(&log, &scratch_root(&fixture))?;
            let decoy = seeded_log(fixture.path(), "decoy.sqlite", "the decoy")?;
            let before = fs::read(&decoy)?;
            let at = sibling_of(&log, suffix);
            assert!(
                fs::symlink_metadata(&at).is_err(),
                "{suffix} exists before the plant, so this probe proves nothing"
            );
            plant.plant(&at, &decoy)?;

            let label = format!("{suffix} {}", plant.name());
            let refused = Store::open_verified(&log, identity);
            let Err(error) = refused else {
                return Err(format!("{label}: a {} was adopted", plant.name()).into());
            };
            assert!(
                plant.offered(&error, &at),
                "{label}: expected a typed refusal naming {}, got: {error}",
                at.display()
            );
            assert!(
                error.to_string().contains(&at.display().to_string()),
                "{label}: the refusal must name the sibling: {error}"
            );
            assert_eq!(
                fs::read(&decoy)?,
                before,
                "{label}: the decoy at {} was written",
                decoy.display()
            );

            // The host's log is untouched, and the plant is removed first
            // because SQLite opens `-wal`/`-shm` by name on the next open.
            fs::remove_file(&at)?;
            assert_eq!(
                Store::open(&log)?.len()?,
                1,
                "{label}: the refused writer wrote the log"
            );
        }
    }
    Ok(())
}

#[test]
fn a_log_that_is_not_the_folded_inode_is_refused() -> Fallible {
    // The name is still a regular file with one name, so a link check alone
    // would accept it; it is a different inode, which is the whole point of
    // recording the identity the fold read.
    let fixture = TempDir::new("writer-moved")?;
    let log = seeded_log(fixture.path(), "events.sqlite", TITLE)?;
    let identity = folded(&log, &scratch_root(&fixture))?;
    let replacement = seeded_log(fixture.path(), "replacement.sqlite", "the replacement")?;
    fs::rename(&replacement, &log)?;
    let before = fs::read(&log)?;

    let refused = Store::open_verified(&log, identity);
    let Err(error) = refused else {
        return Err("a log from another inode was opened for writing".into());
    };
    assert!(
        matches!(&error, StoreError::Moved { path } if *path == log),
        "unexpected: {error}"
    );
    assert!(
        error.to_string().contains(&log.display().to_string()),
        "the refusal names the log: {error}"
    );
    assert_eq!(fs::read(&log)?, before, "the replaced log was written");
    Ok(())
}

#[test]
fn a_symlinked_session_directory_is_refused_by_the_reader_and_the_writer() -> Fallible {
    // The path SQLite is handed re-enters the directory descriptor, so a
    // followed link at the session directory would put the write in a directory
    // the fold never read. The reader refuses the same shape: a stable link can
    // be re-pointed between the fold and the first append, and a session that
    // could be folded must not be refused only when it is first written.
    let fixture = TempDir::new("writer-dir-link")?;
    let real = fixture.path().join("real");
    fs::create_dir(&real)?;
    let log = seeded_log(&real, "events.sqlite", TITLE)?;
    let identity = folded(&log, &scratch_root(&fixture))?;
    let link = fixture.path().join("link");
    std::os::unix::fs::symlink(&real, &link)?;

    let reader = Store::open_verified_read_only(link.join("events.sqlite"), scratch_root(&fixture));
    let Err(error) = reader else {
        return Err("the reader followed a symlinked session directory".into());
    };
    assert!(
        matches!(&error, StoreError::Symlink { path } if *path == link),
        "unexpected reader refusal: {error}"
    );
    assert!(
        error.to_string().contains(&link.display().to_string()),
        "the reader refusal names the link: {error}"
    );

    let refused = Store::open_verified(link.join("events.sqlite"), identity);
    let Err(error) = refused else {
        return Err("a symlinked session directory was adopted".into());
    };
    assert!(
        matches!(&error, StoreError::Symlink { path } if *path == link),
        "unexpected writer refusal: {error}"
    );
    assert_eq!(
        Store::open(real.join("events.sqlite"))?.len()?,
        1,
        "the refused paths wrote the log"
    );
    Ok(())
}
