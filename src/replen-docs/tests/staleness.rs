//! Versioned staleness: both directions of the cache rule, and the three states.

#[path = "support/fixtures.rs"]
mod fixtures;
#[path = "support/lock.rs"]
mod lock;
mod support;

use std::error::Error;

use replen_base::replen_docs::{
    Account, DocIndex, Document, Ingester, PackageId, SkipReason, SourceError, Status, UsageStatus,
};

fn ingest(
    lock: &replen_base::replen_docs::Lockfile,
    previous: &DocIndex,
    source: &fixtures::FakeSource,
    usage: &fixtures::FakeUsage,
) -> Result<replen_base::replen_docs::IngestReport, Box<dyn Error>> {
    Ok(Ingester::new(lock, previous, source, usage).run()?)
}

fn account<'a>(
    report: &'a replen_base::replen_docs::IngestReport,
    package: &PackageId,
) -> Result<&'a Account, Box<dyn Error>> {
    report
        .account(package)
        .ok_or_else(|| format!("no account for {package}").into())
}

#[test]
fn a_version_mismatch_is_stated() -> Result<(), Box<dyn Error>> {
    let lock = lock::read(lock::LOCK)?;
    let nix = support::id("nix", "0.31.4")?;
    // The source says the document came from 0.30.0 even though the lock pins
    // 0.31.4. That is the case ADR-0010 decision 5 refuses to present as
    // authoritative.
    let source = fixtures::FakeSource::new().with(
        nix.clone(),
        fixtures::document("0.30.0", &[("nix::sys::signal::kill", "fn kill(pid: Pid)")]),
    );
    let usage = fixtures::FakeUsage::new();
    let report = ingest(&lock, &DocIndex::new(), &source, &usage)?;

    let Account::Documented(documented) = account(&report, &nix)? else {
        return Err("nix was not documented".into());
    };
    let row = documented
        .document
        .rows
        .iter()
        .find(|row| row.symbol == "nix::sys::signal::kill")
        .ok_or("the documented row is missing")?;
    assert_eq!(row.status, Status::VersionMismatch);
    assert_eq!(row.pinned_version, "0.31.4");
    assert_eq!(row.documented_version, "0.30.0");
    let rendered = serde_json::to_string(row)?;
    assert!(
        rendered.contains("version-mismatch")
            && rendered.contains("0.31.4")
            && rendered.contains("0.30.0"),
        "the row does not state both versions: {rendered}"
    );
    Ok(())
}

#[test]
fn a_symbol_absent_is_not_an_empty_row() -> Result<(), Box<dyn Error>> {
    let lock = lock::read(lock::LOCK)?;
    let nix = support::id("nix", "0.31.4")?;
    let source = fixtures::FakeSource::new().with(
        nix.clone(),
        fixtures::document("0.31.4", &[("nix::sys::signal::kill", "fn kill(pid: Pid)")]),
    );
    // The code graph says this repository calls a symbol the document does not
    // contain.
    let usage = fixtures::FakeUsage::new().with(
        nix.clone(),
        "nix::unistd::getpid",
        "crates/consumer/src/lib.rs",
        41,
    );
    let report = ingest(&lock, &DocIndex::new(), &source, &usage)?;

    let Account::Documented(documented) = account(&report, &nix)? else {
        return Err("nix was not documented".into());
    };
    let row = documented
        .document
        .rows
        .iter()
        .find(|row| row.symbol == "nix::unistd::getpid")
        .ok_or("the absent symbol has no row: an empty answer is the defect")?;
    assert_eq!(row.status, Status::SymbolAbsent);
    assert_eq!(row.pinned_version, "0.31.4");
    assert_eq!(row.documented_version, "0.31.4");
    assert_eq!(
        row.used_at
            .as_ref()
            .map(replen_base::replen_docs::UseSite::label)
            .as_deref(),
        Some("crates/consumer/src/lib.rs:42"),
        "the row lost its use site"
    );
    assert_eq!(
        row.used_at_status,
        UsageStatus::Measured,
        "an observed site is not marked observed"
    );
    Ok(())
}

#[test]
fn an_absent_use_site_is_not_measured() -> Result<(), Box<dyn Error>> {
    let lock = lock::read(lock::LOCK)?;
    let nix = support::id("nix", "0.31.4")?;
    let source = fixtures::FakeSource::new().with(
        nix.clone(),
        fixtures::document("0.31.4", &[("nix::sys::signal::kill", "fn kill")]),
    );
    let usage = fixtures::FakeUsage::new().with(
        nix.clone(),
        "nix::unistd::getpid",
        "crates/consumer/src/lib.rs",
        41,
    );
    let report = ingest(&lock, &DocIndex::new(), &source, &usage)?;
    let Account::Documented(documented) = account(&report, &nix)? else {
        return Err("nix was not documented".into());
    };
    let kill = documented
        .document
        .rows
        .iter()
        .find(|row| row.symbol == "nix::sys::signal::kill")
        .ok_or("the documented row is missing")?;
    assert_eq!(kill.used_at, None);
    assert_eq!(
        kill.used_at_status,
        UsageStatus::NotMeasured,
        "an empty used_at was presented as a measured absence"
    );
    let rendered = serde_json::to_string(kill)?;
    assert!(
        rendered.contains("\"used_at_status\":\"not-measured\""),
        "the index cannot tell an unmeasured absence from a measured one: {rendered}"
    );
    Ok(())
}

#[test]
fn an_unchanged_version_reuses_the_cached_document() -> Result<(), Box<dyn Error>> {
    let lock = lock::read(lock::LOCK)?;
    let nix = support::id("nix", "0.31.4")?;
    let source = fixtures::FakeSource::new().with(
        nix.clone(),
        fixtures::document("0.31.4", &[("nix::sys::signal::kill", "fn kill")]),
    );
    let usage = fixtures::FakeUsage::new();

    let first = ingest(&lock, &DocIndex::new(), &source, &usage)?;
    assert_eq!(source.calls().len(), 1, "the first run must fetch");
    let second = ingest(&lock, &first.index, &source, &usage)?;
    assert_eq!(
        source.calls().len(),
        1,
        "an unchanged pin was fetched again"
    );
    let Account::Documented(documented) = account(&second, &nix)? else {
        return Err("nix was not documented on the second run".into());
    };
    assert!(documented.reused, "the second run did not reuse the cache");
    assert!(
        documented.stale_versions.is_empty(),
        "an unchanged pin reported a stale version"
    );
    Ok(())
}

#[test]
fn a_changed_version_makes_the_cached_document_stale_and_drops_it() -> Result<(), Box<dyn Error>> {
    let lock_v1 = lock::read(lock::LOCK)?;
    let nix_v1 = support::id("nix", "0.31.4")?;
    let source_v1 = fixtures::FakeSource::new().with(
        nix_v1.clone(),
        fixtures::document("0.31.4", &[("nix::sys::signal::kill", "fn kill")]),
    );
    let usage = fixtures::FakeUsage::new();
    let first = ingest(&lock_v1, &DocIndex::new(), &source_v1, &usage)?;

    // The same lockfile with nix moved from 0.31.4 to 0.32.0.
    let lock_v2 = lock::read(&lock::LOCK.replace("0.31.4", "0.32.0"))?;
    let nix_v2 = support::id("nix", "0.32.0")?;
    let source_v2 = fixtures::FakeSource::new().with(
        nix_v2.clone(),
        fixtures::document("0.32.0", &[("nix::sys::signal::kill", "fn kill")]),
    );
    let second = ingest(&lock_v2, &first.index, &source_v2, &usage)?;

    assert_eq!(
        source_v2.calls(),
        vec![nix_v2.clone()],
        "the new pin was not fetched"
    );
    let Account::Documented(documented) = account(&second, &nix_v2)? else {
        return Err("nix 0.32.0 was not documented".into());
    };
    assert!(
        !documented.reused,
        "a changed pin was served from the cache"
    );
    assert_eq!(
        documented.stale_versions,
        vec![nix_v1.clone()],
        "the stale version is not named"
    );
    assert_eq!(
        second.index.versions_of("nix"),
        vec![nix_v2],
        "the index still holds a document for a version the lock no longer pins"
    );
    assert!(
        second.index.documented(&nix_v1).is_none(),
        "the old document survived the version change"
    );
    Ok(())
}

#[test]
fn an_unreachable_source_is_unavailable_with_its_reason() -> Result<(), Box<dyn Error>> {
    // Two direct registry dependencies, so the failure of one can be shown not
    // to empty the index.
    let lock = lock::read(
        r#"
version = 4

[[package]]
name = "root"
version = "0.1.0"
dependencies = ["nix", "serde"]

[[package]]
name = "nix"
version = "0.31.4"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "nix-checksum"

[[package]]
name = "serde"
version = "1.0.229"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "serde-checksum"
"#,
    )?;
    let nix = support::id("nix", "0.31.4")?;
    let serde = support::id("serde", "1.0.229")?;
    let source = fixtures::FakeSource::new()
        .with(
            serde.clone(),
            fixtures::document(
                "1.0.229",
                &[("serde::de::Deserialize", "trait Deserialize")],
            ),
        )
        .failing(
            nix.clone(),
            SourceError::Unreachable {
                package: nix.to_string(),
                reason: "connection reset by peer".to_owned(),
            },
        );
    let usage = fixtures::FakeUsage::new();
    let report = ingest(&lock, &DocIndex::new(), &source, &usage)?;

    match account(&report, &nix)? {
        Account::Unavailable { reason, .. } => assert!(
            reason.contains("connection reset by peer"),
            "the reason was dropped: {reason}"
        ),
        other => return Err(format!("expected unavailable, got {other:?}").into()),
    }
    assert_eq!(
        report.index.unavailable().len(),
        1,
        "the index does not record the package it could not document"
    );
    assert_eq!(
        report.index.packages().len(),
        1,
        "one unreachable package emptied the rest of the index"
    );
    assert!(
        report.index.documented(&serde).is_some(),
        "the reachable package was lost"
    );
    Ok(())
}

#[test]
fn a_git_dependency_is_unavailable_with_a_reason() -> Result<(), Box<dyn Error>> {
    let lock = lock::read(lock::LOCK)?;
    let git = support::id("gitdep", "0.2.0")?;
    let source = fixtures::FakeSource::new();
    let usage = fixtures::FakeUsage::new();
    let report = ingest(&lock, &DocIndex::new(), &source, &usage)?;
    match account(&report, &git)? {
        Account::Unavailable { reason, .. } => assert!(
            reason.contains("git"),
            "the reason does not say why docs.rs cannot serve it: {reason}"
        ),
        other => return Err(format!("expected unavailable, got {other:?}").into()),
    }
    assert!(
        !source.calls().contains(&git),
        "a git dependency was sent to docs.rs"
    );
    Ok(())
}

#[test]
fn every_lockfile_package_is_accounted_for() -> Result<(), Box<dyn Error>> {
    let lock = lock::read(lock::LOCK)?;
    let source = fixtures::FakeSource::new().with(
        support::id("nix", "0.31.4")?,
        fixtures::document("0.31.4", &[("nix::sys::signal::kill", "fn kill")]),
    );
    let usage = fixtures::FakeUsage::new();
    let report = ingest(&lock, &DocIndex::new(), &source, &usage)?;

    assert_eq!(
        report.accounts.len(),
        lock.len(),
        "the report has {} accounts for {} packages",
        report.accounts.len(),
        lock.len()
    );
    let accounted: std::collections::BTreeSet<PackageId> = report
        .accounts
        .iter()
        .map(|account| account.package().clone())
        .collect();
    assert_eq!(
        accounted.len(),
        report.accounts.len(),
        "a package is in two accounts"
    );
    let expected: std::collections::BTreeSet<PackageId> =
        lock.packages().map(|package| package.id.clone()).collect();
    assert_eq!(
        accounted, expected,
        "a package in the lockfile was not accounted for"
    );

    // The skip reasons are typed, not a silent `continue`: the local package is
    // a workspace member, and both transitive packages say so.
    let reason = |package: &PackageId| -> Result<SkipReason, Box<dyn Error>> {
        match account(&report, package)? {
            Account::Skipped { reason, .. } => Ok(*reason),
            other => Err(format!("{} was not skipped: {other:?}", package.name).into()),
        }
    };
    assert_eq!(
        reason(&support::id("helper", "0.1.0")?)?,
        SkipReason::WorkspaceMember
    );
    assert_eq!(
        reason(&support::id("bitflags", "2.6.0")?)?,
        SkipReason::Transitive
    );
    assert_eq!(
        reason(&support::id("serde", "0.9.0")?)?,
        SkipReason::Transitive
    );
    Ok(())
}

#[test]
fn the_index_round_trips_with_its_versions_and_hashes() -> Result<(), Box<dyn Error>> {
    let dir = replen_base::replen_testkit::TempDir::new("docs-index")?;
    let lock = lock::read(lock::LOCK)?;
    let nix = support::id("nix", "0.31.4")?;
    let source = fixtures::FakeSource::new().with(
        nix.clone(),
        fixtures::document("0.31.4", &[("nix::sys::signal::kill", "fn kill")]),
    );
    let usage = fixtures::FakeUsage::new();
    let report = ingest(&lock, &DocIndex::new(), &source, &usage)?;
    report.index.save(dir.path())?;

    assert!(
        dir.path()
            .join(replen_base::replen_docs::index_dir())
            .join("index.json")
            .is_file(),
        "the index is not under the marker's index/docs/"
    );
    let loaded = DocIndex::load(dir.path())?;
    assert_eq!(
        loaded, report.index,
        "the index did not survive a save and load"
    );
    let package = loaded
        .documented(&nix)
        .ok_or("the loaded index lost the package")?;
    assert_eq!(package.documented_version, "0.31.4");
    assert!(
        !package.content_hash.is_empty(),
        "the document was stored without a content hash"
    );
    Ok(())
}

#[test]
fn a_reused_document_rebuilds_used_at_from_the_graph() -> Result<(), Box<dyn Error>> {
    let lock = lock::read(lock::LOCK)?;
    let nix = support::id("nix", "0.31.4")?;
    let source = fixtures::FakeSource::new().with(
        nix.clone(),
        fixtures::document("0.31.4", &[("nix::sys::signal::kill", "fn kill")]),
    );
    let before =
        fixtures::FakeUsage::new().with(nix.clone(), "nix::sys::signal::kill", "crates/old.rs", 9);
    let first = ingest(&lock, &DocIndex::new(), &source, &before)?;

    let after =
        fixtures::FakeUsage::new().with(nix.clone(), "nix::sys::signal::kill", "crates/new.rs", 19);
    let second = ingest(&lock, &first.index, &source, &after)?;
    let Account::Documented(documented) = account(&second, &nix)? else {
        return Err("the reused package is missing".into());
    };
    assert!(documented.reused);
    let row = documented
        .document
        .rows
        .iter()
        .find(|row| row.symbol == "nix::sys::signal::kill")
        .ok_or("the reused document lost its row")?;
    assert_eq!(
        row.used_at
            .as_ref()
            .map(replen_base::replen_docs::UseSite::label)
            .as_deref(),
        Some("crates/new.rs:20"),
        "a cached row kept a used_at the graph no longer agrees with"
    );
    Ok(())
}

#[test]
fn a_changed_document_changes_its_hash() -> Result<(), Box<dyn Error>> {
    let first_json = br#"{
        "format_version": 61,
        "crate_version": "1.0.0",
        "paths": {"0": {"path": ["demo", "run"], "crate_id": 0, "kind": "function"}},
        "index": {"0": {"name": "run", "inner": {"function": {"sig": {"inputs": [], "output": null}}}}}
    }"#;
    let second_json = br#"{
        "format_version": 61,
        "crate_version": "1.0.0",
        "paths": {
            "0": {"path": ["demo", "run"], "crate_id": 0, "kind": "function"},
            "1": {"path": ["demo", "stop"], "crate_id": 0, "kind": "function"},
            "2": {"path": ["core", "option", "Option"], "crate_id": 2, "kind": "enum"}
        },
        "index": {"0": {"name": "run", "inner": {"function": {"sig": {"inputs": [], "output": null}}}}}
    }"#;
    let first = Document::from_bytes("1.0.0", first_json)?;
    let second = Document::from_bytes("1.0.0", second_json)?;
    assert_ne!(
        first.content_hash, second.content_hash,
        "a changed document produced the same content hash"
    );
    assert_eq!(first.entries.len(), 1);
    assert_eq!(
        second.entries.len(),
        2,
        "a foreign path was counted as the documented crate's"
    );
    assert!(
        second
            .entries
            .iter()
            .all(|entry| entry.path.starts_with("demo::")),
        "a path from another crate entered the document: {:?}",
        second.entries
    );
    Ok(())
}
