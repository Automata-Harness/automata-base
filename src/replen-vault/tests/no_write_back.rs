//! Rule one: nothing is written back into a note.
//!
//! # Three ways to prove it, and why all three
//!
//! 1. **By the bytes.** Read the whole vault, generate the full report, render
//!    every note in both forms, then read the files again and compare bytes.
//!    A hash, a status, a timestamp or a trailing newline added to a note shows
//!    up here as a difference.
//! 2. **By the modification time.** A write that produced identical bytes would
//!    still be a write, and a tool that touches every note on every read makes
//!    `git status` dirty for no reason. The mtimes must be unchanged too.
//! 3. **By the source.** The crate is scanned for the calls that can write:
//!    `fs::create_dir_all`, `fs::write`, `File::create`, `OpenOptions`,
//!    `fs::remove`, `fs::rename` and `fs::hard_link`. The list is exact rather
//!    than a count: a later "cache" on the read path fails the test in the file
//!    that added it, and a new write path has to be named here to pass. The
//!    named files are the note writers (`src/note.rs`), `DiskStore`
//!    (`src/store.rs`), the vault layout that `replen init` creates
//!    (`src/layout.rs`), the export writer that materialises the artifact under
//!    a directory it refuses to place inside the vault (`src/export.rs`), and
//!    the test fixtures in `src/hygiene.rs` and `src/store.rs` that create the
//!    folders their notes land in. The parser may not contain a filesystem call
//!    at all.
//!
//! # Why the report is part of the read
//!
//! `Vault::report` is the operation most likely to want a cache: it parses
//! every note, resolves every link, and could plausibly record "last checked"
//! somewhere convenient. That is exactly the shape ADR-0006 forbids, so the
//! test exercises it in the middle of the read rather than beside it.

#[path = "common/no_write_back.rs"]
mod common;

use std::collections::BTreeMap;
use std::error::Error;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use replen_base::replen_vault::Vault;

/// What a file holds, and when it was last written.
type Snapshot = BTreeMap<PathBuf, (Vec<u8>, Option<SystemTime>)>;

#[test]
fn reading_a_vault_changes_no_byte_and_no_timestamp() -> Result<(), Box<dyn Error>> {
    let vault = Vault::open(&common::fixture_vault())?;
    let before = snapshot(&common::fixture_vault())?;

    // Everything a read can do, in one place.
    let report = vault.report()?;
    let notes = vault.load()?;
    for note in &notes {
        let _ = note.render();
        let _ = note.render_normalized();
        let _ = note.document().headings();
        let _ = note.document().links();
        let _ = note.document().tags();
    }
    let _ = vault.note_paths()?;

    let after = snapshot(&common::fixture_vault())?;

    assert_eq!(report.note_count(), common::NOTES.len());
    assert_eq!(notes.len(), common::NOTES.len());
    assert_eq!(before.len(), after.len(), "a note appeared or disappeared");
    for (path, (bytes, modified)) in &before {
        let (after_bytes, after_modified) = after
            .get(path)
            .ok_or_else(|| format!("{} is gone", path.display()))?;
        assert_eq!(
            bytes,
            after_bytes,
            "{}: a read rewrote the note",
            path.display()
        );
        assert_eq!(
            modified,
            after_modified,
            "{}: a read touched the note",
            path.display()
        );
    }

    Ok(())
}

#[test]
fn reading_a_vault_a_second_time_is_the_same_answer() -> Result<(), Box<dyn Error>> {
    let vault = Vault::open(&common::fixture_vault())?;
    let first = vault.report()?;
    let second = vault.report()?;
    assert_eq!(first, second);
    Ok(())
}

#[test]
fn the_crate_has_exactly_the_named_write_paths() -> Result<(), Box<dyn Error>> {
    let source = common::crate_source();
    let mut offenders: Vec<String> = Vec::new();

    for file in rust_files(&source)? {
        let text = std::fs::read_to_string(&file)?;
        let relative = file
            .strip_prefix(&source)
            .unwrap_or(&file)
            .display()
            .to_string();

        for call in [
            "fs::create_dir_all",
            "fs::write",
            "File::create",
            "OpenOptions",
            "fs::hard_link",
            "fs::remove",
            "fs::rename",
        ] {
            if text.contains(call) {
                offenders.push(format!("{relative}: {call}"));
            }
        }
    }

    assert_eq!(
        offenders,
        vec![
            String::from("export.rs: fs::create_dir_all"),
            String::from("export.rs: fs::write"),
            String::from("hygiene.rs: fs::create_dir_all"),
            String::from("layout.rs: fs::create_dir_all"),
            String::from("note.rs: fs::write"),
            String::from("store.rs: fs::create_dir_all"),
            String::from("store.rs: OpenOptions"),
            String::from("store.rs: fs::hard_link"),
            String::from("store.rs: fs::remove"),
            String::from("store.rs: fs::rename"),
        ],
        "a write path appeared in replen-vault or one went away; the writers are \
         Note::write_normalized, Note::write_raw, Vault::init, DiskStore and \
         PublicExport::write, plus the test fixtures that create their folders, \
         and a new one has to be named here deliberately"
    );

    Ok(())
}

#[test]
fn the_parser_never_touches_the_filesystem() -> Result<(), Box<dyn Error>> {
    let parse = common::crate_source().join("parse");
    let files = rust_files(&parse)?;
    assert!(files.len() >= 5, "the parse module is missing files");

    // The names a filesystem call can be made through, spelled so that a doc
    // comment mentioning "file" does not trip the check. Every one of these is
    // a way to read or write; a parser holds none of them.
    for file in files {
        let text = std::fs::read_to_string(&file)?;
        for forbidden in [
            "std::fs",
            "fs::",
            "File::",
            "OpenOptions",
            "read_dir",
            "Path::new",
            "std::path",
        ] {
            assert!(
                !text.contains(forbidden),
                "{}: the parser mentions `{forbidden}`, so a read could write",
                file.display()
            );
        }
    }

    Ok(())
}

/// Every `.rs` file under `root`, recursively.
fn rust_files(root: &Path) -> Result<Vec<PathBuf>, Box<dyn Error>> {
    let mut found = Vec::new();
    let mut stack = vec![root.to_path_buf()];

    while let Some(directory) = stack.pop() {
        for entry in std::fs::read_dir(&directory)? {
            let entry = entry?;
            let path = entry.path();
            let kind = entry.file_type()?;
            if kind.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|extension| extension == "rs") {
                found.push(path);
            }
        }
    }
    found.sort();
    Ok(found)
}

/// The bytes and modification time of every file under `root`.
fn snapshot(root: &Path) -> Result<Snapshot, Box<dyn Error>> {
    let mut found = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];

    while let Some(directory) = stack.pop() {
        for entry in std::fs::read_dir(&directory)? {
            let entry = entry?;
            let path = entry.path();
            let kind = entry.file_type()?;
            if kind.is_dir() {
                stack.push(path);
                continue;
            }
            let metadata = entry.metadata()?;
            found.insert(
                path.clone(),
                (std::fs::read(&path)?, metadata.modified().ok()),
            );
        }
    }

    Ok(found)
}
