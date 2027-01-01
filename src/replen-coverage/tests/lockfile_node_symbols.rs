//! The lockfile reader refuses a node symbol declared twice.
//!
//! V4.7's reader refuses a duplicate claim id with a committed test, and
//! `bind_hashes` refuses a node symbol declared twice, but nothing committed
//! built the second case: deleting the check left the suite green. The two
//! fixtures here are that case and its control, identical but for the second
//! node's symbol.

use std::error::Error;
use std::path::{Path, PathBuf};

use replen_base::replen_coverage::lock::{LockDefect, Lockfile};

type Test = Result<(), Box<dyn Error>>;

/// A committed lockfile fixture under `tests/fixtures/`.
fn fixture(name: &str) -> PathBuf {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-coverage"))
        .join("tests/fixtures")
        .join(name)
}

#[test]
fn lockfile_refuses_two_nodes_declaring_the_same_symbol() -> Test {
    let defect = Lockfile::read(fixture("duplicate-node-symbol.lock.json"))
        .err()
        .ok_or("the reader accepted two nodes that declare the same symbol")?;
    assert!(
        matches!(
            &defect,
            LockDefect::DuplicateKey(key)
                if key == "symbol kernel:sources/rust/lib.rs#open"
        ),
        "the refusal did not name the duplicated symbol: {defect:?}"
    );
    assert_eq!(
        defect.to_string(),
        "`symbol kernel:sources/rust/lib.rs#open` is declared twice"
    );
    Ok(())
}

#[test]
fn lockfile_parses_the_canonical_control() -> Test {
    let lock = Lockfile::read(fixture("duplicate-node-symbol-control.lock.json"))?;
    assert_eq!(lock.len(), 1, "the control lost its claim");
    let entry = lock.entries().next().ok_or("the control has no row")?;
    let hashes = entry.hashes().ok_or("the control row is not reviewed")?;
    assert_eq!(hashes.nodes().len(), 2, "the control must carry both nodes");
    Ok(())
}
