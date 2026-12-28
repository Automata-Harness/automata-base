//! Fixtures shared by the `automata-docs` test binaries.
//!
//! Nothing here touches the network, the clock or the host filesystem outside a
//! `automata-testkit` scratch directory. The fake source records every call, so a
//! cache hit is asserted by the call count and not by a log line.
#![allow(dead_code)]

use std::cell::RefCell;
use std::collections::BTreeMap;

use automata_docs::{
    CargoLock, DocEntry, Document, DocumentSource, LockError, Lockfile, LockfileReader, PackageId,
    SourceError, UsageLookup, UsedSymbol,
};
use automata_docs::{UsageError, UseSite};

/// A package identity, or the reader's refusal.
pub fn id(name: &str, version: &str) -> Result<PackageId, LockError> {
    PackageId::new(name, version)
}

/// Read a fixture lockfile.
pub fn read(document: &str) -> Result<Lockfile, Box<dyn std::error::Error>> {
    Ok(CargoLock.read(document)?)
}

/// A document whose hash is derived from its entries, so two different documents
/// have two different hashes without a clock or a temporary file.
pub fn document(version: &str, entries: &[(&str, &str)]) -> Document {
    let mut text = String::new();
    for (path, signature) in entries {
        text.push_str(path);
        text.push('\0');
        text.push_str(signature);
        text.push('\n');
    }
    Document {
        documented_version: version.to_owned(),
        content_hash: automata_docs::content_hash(text.as_bytes()),
        entries: entries
            .iter()
            .map(|(path, signature)| DocEntry {
                path: (*path).to_owned(),
                signature: Some((*signature).to_owned()),
            })
            .collect(),
    }
}

/// A source that serves prepared documents and records every call.
#[derive(Default)]
pub struct FakeSource {
    documents: BTreeMap<PackageId, Result<Document, SourceError>>,
    calls: RefCell<Vec<PackageId>>,
}

impl FakeSource {
    /// An empty source.
    pub fn new() -> Self {
        Self::default()
    }

    /// Serve `document` for `package`.
    pub fn with(mut self, package: PackageId, document: Document) -> Self {
        self.documents.insert(package, Ok(document));
        self
    }

    /// Fail for `package` with `error`.
    pub fn failing(mut self, package: PackageId, error: SourceError) -> Self {
        self.documents.insert(package, Err(error));
        self
    }

    /// Every package this source was asked for, in call order.
    pub fn calls(&self) -> Vec<PackageId> {
        self.calls.borrow().clone()
    }
}

impl DocumentSource for FakeSource {
    fn document(&self, package: &PackageId) -> Result<Document, SourceError> {
        self.calls.borrow_mut().push(package.clone());
        match self.documents.get(package) {
            Some(Ok(document)) => Ok(document.clone()),
            Some(Err(error)) => Err(error.clone()),
            None => Err(SourceError::NoDocumentation {
                package: package.to_string(),
                reason: "the fixture has no document for this package".to_owned(),
            }),
        }
    }
}

/// A use-site lookup over prepared rows.
#[derive(Default)]
pub struct FakeUsage {
    uses: BTreeMap<PackageId, Vec<UsedSymbol>>,
}

impl FakeUsage {
    /// An empty lookup.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add one use.
    pub fn with(mut self, package: PackageId, path: &str, file: &str, line: u32) -> Self {
        self.uses.entry(package).or_default().push(UsedSymbol {
            path: path.to_owned(),
            site: UseSite {
                file: file.to_owned(),
                line,
            },
        });
        self
    }
}

impl UsageLookup for FakeUsage {
    fn used(&self, package: &PackageId) -> Result<Vec<UsedSymbol>, UsageError> {
        Ok(self.uses.get(package).cloned().unwrap_or_default())
    }
}

/// A lockfile with one local package, one direct registry dependency, one
/// direct git dependency and two transitive packages, one of them a second
/// version of a name the workspace also uses.
pub const LOCK: &str = r#"
version = 4

[[package]]
name = "root"
version = "0.1.0"
dependencies = ["nix 0.31.4", "helper", "gitdep"]

[[package]]
name = "helper"
version = "0.1.0"

[[package]]
name = "nix"
version = "0.31.4"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "nix-checksum"
dependencies = ["bitflags 2.6.0", "serde 1.0.229"]

[[package]]
name = "bitflags"
version = "2.6.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "bitflags-checksum"

[[package]]
name = "gitdep"
version = "0.2.0"
source = "git+https://example.com/gitdep#0123456789abcdef"

[[package]]
name = "serde"
version = "0.9.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "old-serde"

[[package]]
name = "serde"
version = "1.0.229"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "new-serde"
"#;
