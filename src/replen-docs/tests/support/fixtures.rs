// SPDX-License-Identifier: MIT OR Apache-2.0
//! Fake document sources and use lookups for the staleness tests.

use std::cell::RefCell;
use std::collections::BTreeMap;

use replen_base::replen_docs::{
    DocEntry, Document, DocumentSource, PackageId, SourceError, UsageError, UsageLookup, UseSite,
    UsedSymbol,
};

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
        content_hash: replen_base::replen_docs::content_hash(text.as_bytes()),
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
