//! The lockfile reader: pinned versions, resolved edges, typed refusals.

#[path = "support/lock.rs"]
mod lock;
mod support;

use std::error::Error;
use std::path::Path;

use replen_base::replen_docs::{CargoLock, LockError, LockfileReader, PackageId, SourceKind};

#[test]
fn lockfile_reader_yields_pinned_versions() -> Result<(), Box<dyn Error>> {
    let lock = lock::read(lock::LOCK)?;
    assert_eq!(lock.format(), "cargo-lock-v4");
    assert_eq!(lock.len(), 7, "every [[package]] block is a package");

    let nix = support::id("nix", "0.31.4")?;
    let package = lock
        .package(&nix)
        .ok_or("the reader dropped the nix package")?;
    assert_eq!(package.checksum.as_deref(), Some("nix-checksum"));
    assert_eq!(package.source_kind(), SourceKind::CratesIo);
    assert!(!package.is_local());

    let helper = support::id("helper", "0.1.0")?;
    let package = lock
        .package(&helper)
        .ok_or("the reader dropped the local package")?;
    assert!(package.is_local(), "a source-less package is local");
    assert_eq!(package.checksum, None, "a local package has no checksum");
    Ok(())
}

#[test]
fn lockfile_reader_resolves_every_edge_to_one_version() -> Result<(), Box<dyn Error>> {
    let lock = lock::read(lock::LOCK)?;
    let root = support::id("root", "0.1.0")?;
    let serde_new = support::id("serde", "1.0.229")?;
    let serde_old = support::id("serde", "0.9.0")?;
    let nix = support::id("nix", "0.31.4")?;
    let bitflags = support::id("bitflags", "2.6.0")?;

    let from_root: Vec<&PackageId> = lock
        .edges()
        .iter()
        .filter(|edge| edge.from == root)
        .map(|edge| &edge.to)
        .collect();
    assert!(
        from_root.contains(&&nix),
        "the versioned reference resolved to {from_root:?}"
    );
    let from_nix: Vec<&PackageId> = lock
        .edges()
        .iter()
        .filter(|edge| edge.from == nix)
        .map(|edge| &edge.to)
        .collect();
    assert!(
        from_nix.contains(&&serde_new),
        "the versioned reference resolved to {from_nix:?}"
    );
    assert!(
        !from_nix.contains(&&serde_old),
        "a name-only match chose the wrong version: {from_nix:?}"
    );
    assert!(
        from_nix.contains(&&bitflags),
        "the transitive edge is missing"
    );
    Ok(())
}

#[test]
fn lockfile_reader_yields_the_direct_dependencies() -> Result<(), Box<dyn Error>> {
    let lock = lock::read(lock::LOCK)?;
    let direct = lock.direct();
    let expected: std::collections::BTreeSet<PackageId> = [
        support::id("nix", "0.31.4")?,
        support::id("gitdep", "0.2.0")?,
    ]
    .into_iter()
    .collect();
    assert_eq!(direct, expected, "direct = the deps of the local packages");

    // A dependency of a dependency is resolved, and not direct.
    assert!(!direct.contains(&support::id("bitflags", "2.6.0")?));
    assert!(!direct.contains(&support::id("serde", "1.0.229")?));
    assert!(!direct.contains(&support::id("serde", "0.9.0")?));
    // A local package is not a dependency of itself.
    assert!(!direct.contains(&support::id("helper", "0.1.0")?));
    Ok(())
}

#[test]
fn lockfile_reader_refuses_a_duplicate_package() {
    let document = r#"
version = 4

[[package]]
name = "same"
version = "1.0.0"

[[package]]
name = "same"
version = "1.0.0"
"#;
    match CargoLock.read(document) {
        Err(LockError::Duplicate { package }) => {
            assert_eq!(package.version, "1.0.0");
        }
        other => panic!("expected a duplicate refusal, got {other:?}"),
    }
}

#[test]
fn lockfile_reader_refuses_an_ambiguous_dependency() {
    let document = r#"
version = 4

[[package]]
name = "root"
version = "0.1.0"
dependencies = ["dep"]

[[package]]
name = "dep"
version = "1.0.0"

[[package]]
name = "dep"
version = "2.0.0"
"#;
    match CargoLock.read(document) {
        Err(LockError::AmbiguousDependency { name, versions, .. }) => {
            assert_eq!(name, "dep");
            assert_eq!(versions, vec!["1.0.0".to_owned(), "2.0.0".to_owned()]);
        }
        other => panic!("expected an ambiguous refusal, got {other:?}"),
    }
}

#[test]
fn lockfile_reader_refuses_an_unknown_dependency() {
    let document = r#"
version = 4

[[package]]
name = "root"
version = "0.1.0"
dependencies = ["absent"]
"#;
    match CargoLock.read(document) {
        Err(LockError::UnknownDependency { reference, .. }) => assert_eq!(reference, "absent"),
        other => panic!("expected an unknown-dependency refusal, got {other:?}"),
    }
}

#[test]
fn lockfile_reader_refuses_an_old_format() {
    let document = "version = 2\n\n[[package]]\nname = \"a\"\nversion = \"1.0.0\"\n";
    match CargoLock.read(document) {
        Err(LockError::UnsupportedFormat { found }) => assert_eq!(found, Some(2)),
        other => panic!("expected a format refusal, got {other:?}"),
    }
}

#[test]
fn lockfile_reader_refuses_a_package_without_a_version() {
    let document = "version = 4\n\n[[package]]\nname = \"a\"\n";
    match CargoLock.read(document) {
        Err(LockError::MissingPackageField { field, .. }) => assert_eq!(field, "version"),
        other => panic!("expected a missing-field refusal, got {other:?}"),
    }
}

#[test]
fn lockfile_reader_reads_this_repository() -> Result<(), Box<dyn Error>> {
    let path =
        Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-docs")).join("../../Cargo.lock");
    let lock = CargoLock::read_file(&path)?;
    // The count is compared against the file itself, not a threshold: a reader
    // that dropped a `[[package]]` would still clear `> 50` against this tree.
    let document = std::fs::read_to_string(&path)?;
    let blocks = document
        .lines()
        .filter(|line| line.trim() == "[[package]]")
        .count();
    assert_eq!(
        lock.len(),
        blocks,
        "the reader resolved {} packages for {blocks} [[package]] blocks",
        lock.len()
    );
    assert!(
        lock.package(&support::id("replen-base", "0.1.0")?)
            .is_some(),
        "the reader did not see this crate in the lockfile"
    );
    assert!(
        !lock.direct().is_empty(),
        "a workspace with no direct dependency is a parse that lost the edges"
    );
    Ok(())
}
