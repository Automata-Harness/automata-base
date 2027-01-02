//! The ingester: every lockfile package, one account, one reason.
//!
//! # Totality is structural, not a summary
//!
//! The loop in [`Ingester::run`] walks [`Lockfile::packages`] exactly once. Each
//! package becomes exactly one [`Account`], and there is no third branch: a
//! package is documented, unavailable with a reason, or skipped with a typed
//! reason. A parser that skips a block and reports a smaller graph is the defect
//! this crate was filed against, so the skip is a value a caller can read back,
//! not a `continue`.
//!
//! What is documented is the **direct** dependencies of this repository (the
//! dependencies of its local packages). A transitive dependency is
//! [`SkipReason::Transitive`] and a workspace member is
//! [`SkipReason::WorkspaceMember`] - both stated, both countable. Fetching the
//! whole tree is a different decision with a different cost, not something this
//! ingester does quietly.
//!
//! # The staleness rule, in the order it runs
//!
//! 1. A cache entry at the exact pinned identity is reused: no fetch.
//! 2. A cache entry for the same name at another version is stale. It is not
//!    reused, and it is not carried into the new index: the document is for a
//!    version this lockfile no longer pins. The pinned version is fetched.
//! 3. If that fetch fails, the stale entry is still dropped and the package is
//!    `unavailable` with the reason. The old document is never served as
//!    current.
//!
//! The reuse in step 1 covers the document only. `rows` are rebuilt from the
//! cached entries and the current code graph on every run, because `used_at`
//! comes from the graph and the graph changes when the lockfile does not; a
//! cached row would go stale the moment a file moved, which is the defect a
//! cache must not have.

use std::collections::BTreeMap;

use crate::replen_docs::document::DocEntry;
use crate::replen_docs::error::IngestError;
use crate::replen_docs::index::{DocIndex, DocRow, DocumentedPackage, UnavailablePackage};
use crate::replen_docs::lockfile::{Lockfile, PackageId, SourceKind};
use crate::replen_docs::source::DocumentSource;
use crate::replen_docs::status::Status;
use crate::replen_docs::usage::{UsageLookup, UsageStatus, UsedSymbol};

/// Why a package was not a documentation candidate.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum SkipReason {
    /// A workspace member or path dependency: its code is this repository's, and
    /// the code graph documents it rather than a registry.
    WorkspaceMember,
    /// A dependency of a dependency: resolved, and deliberately not fetched.
    Transitive,
}

impl SkipReason {
    /// The text a report or the index uses.
    #[must_use]
    pub const fn tag(self) -> &'static str {
        match self {
            Self::WorkspaceMember => "workspace-member",
            Self::Transitive => "transitive",
        }
    }
}

impl std::fmt::Display for SkipReason {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.tag())
    }
}

/// One package that was documented in this run.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct IngestedDocument {
    /// The entry written to the index.
    pub document: DocumentedPackage,
    /// Whether the document came from the cache rather than the source.
    pub reused: bool,
    /// The versions of the same name that were dropped because the lock moved.
    /// Empty on a reused entry and on a first fetch.
    pub stale_versions: Vec<PackageId>,
}

/// What happened to one package in the lockfile.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Account {
    /// A direct dependency with a document (fetched or reused).
    Documented(IngestedDocument),
    /// A direct dependency whose document could not be obtained, and why.
    Unavailable {
        /// The identity.
        package: PackageId,
        /// The typed source refusal, rendered.
        reason: String,
    },
    /// A package that was never a documentation candidate, and why.
    Skipped {
        /// The identity.
        package: PackageId,
        /// The reason.
        reason: SkipReason,
    },
}

impl Account {
    /// The package this account is about.
    #[must_use]
    pub const fn package(&self) -> &PackageId {
        match self {
            Self::Documented(document) => &document.document.package,
            Self::Unavailable { package, .. } | Self::Skipped { package, .. } => package,
        }
    }

    /// The account's state, for a report line.
    #[must_use]
    pub const fn tag(&self) -> &'static str {
        match self {
            Self::Documented(_) => "documented",
            Self::Unavailable { .. } => "unavailable",
            Self::Skipped { .. } => "skipped",
        }
    }
}

/// Everything one ingest produced.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct IngestReport {
    /// The new index. It holds only what this run produced; an entry the cache
    /// rule dropped is gone rather than lingering beside its replacement.
    pub index: DocIndex,
    /// One account per lockfile package, in lockfile order.
    pub accounts: Vec<Account>,
}

impl IngestReport {
    /// The account for one package.
    #[must_use]
    pub fn account(&self, package: &PackageId) -> Option<&Account> {
        self.accounts
            .iter()
            .find(|account| account.package() == package)
    }
}

/// One run of the ingester over a lockfile, a previous index, a source and the
/// code graph.
pub struct Ingester<'a> {
    lock: &'a Lockfile,
    previous: &'a DocIndex,
    source: &'a dyn DocumentSource,
    usage: &'a dyn UsageLookup,
}

impl<'a> Ingester<'a> {
    /// An ingester over its four inputs.
    #[must_use]
    pub fn new(
        lock: &'a Lockfile,
        previous: &'a DocIndex,
        source: &'a dyn DocumentSource,
        usage: &'a dyn UsageLookup,
    ) -> Self {
        Self {
            lock,
            previous,
            source,
            usage,
        }
    }

    /// Walk every package in the lockfile.
    ///
    /// # Errors
    ///
    /// [`IngestError::Usage`] when a use-site lookup fails. A graph that cannot
    /// be read is a failed run, because every row's `used_at` is an input from
    /// it; reporting the package without its uses would be a claim the graph
    /// did not make.
    pub fn run(&self) -> Result<IngestReport, IngestError> {
        let direct = self.lock.direct();
        let mut index = DocIndex::new();
        let mut accounts = Vec::with_capacity(self.lock.len());

        for package in self.lock.packages() {
            let id = &package.id;
            if package.is_local() {
                accounts.push(Account::Skipped {
                    package: id.clone(),
                    reason: SkipReason::WorkspaceMember,
                });
                continue;
            }
            if !direct.contains(id) {
                accounts.push(Account::Skipped {
                    package: id.clone(),
                    reason: SkipReason::Transitive,
                });
                continue;
            }
            if package.source_kind() != SourceKind::CratesIo {
                let reason = format!(
                    "docs.rs serves crates.io releases only; {} is a {} package",
                    id,
                    package.source_kind().tag()
                );
                index.unavailable.push(UnavailablePackage {
                    package: id.clone(),
                    reason: reason.clone(),
                });
                accounts.push(Account::Unavailable {
                    package: id.clone(),
                    reason,
                });
                continue;
            }

            if let Some(cached) = self.previous.documented(id) {
                let used = self.used(id)?;
                let rows = rows(id, &cached.documented_version, &cached.entries, &used);
                let document = DocumentedPackage {
                    package: id.clone(),
                    documented_version: cached.documented_version.clone(),
                    content_hash: cached.content_hash.clone(),
                    entries: cached.entries.clone(),
                    rows,
                };
                index.packages.push(document.clone());
                accounts.push(Account::Documented(IngestedDocument {
                    document,
                    reused: true,
                    stale_versions: Vec::new(),
                }));
                continue;
            }

            let stale_versions: Vec<PackageId> = self
                .previous
                .versions_of(&id.name)
                .into_iter()
                .filter(|version| version != id)
                .collect();

            match self.source.document(id) {
                Ok(document) => {
                    let used = self.used(id)?;
                    let rows = rows(id, &document.documented_version, &document.entries, &used);
                    let entry = DocumentedPackage {
                        package: id.clone(),
                        documented_version: document.documented_version,
                        content_hash: document.content_hash,
                        entries: document.entries,
                        rows,
                    };
                    index.packages.push(entry.clone());
                    accounts.push(Account::Documented(IngestedDocument {
                        document: entry,
                        reused: false,
                        stale_versions,
                    }));
                }
                Err(error) => {
                    let reason = error.to_string();
                    index.unavailable.push(UnavailablePackage {
                        package: id.clone(),
                        reason: reason.clone(),
                    });
                    accounts.push(Account::Unavailable {
                        package: id.clone(),
                        reason,
                    });
                }
            }
        }

        Ok(IngestReport { index, accounts })
    }

    fn used(&self, package: &PackageId) -> Result<Vec<UsedSymbol>, IngestError> {
        self.usage
            .used(package)
            .map_err(|error| IngestError::Usage {
                package: package.clone(),
                reason: error.to_string(),
            })
    }
}

/// Build the rows for one document: every documented symbol, plus each used
/// symbol the document does not contain.
///
/// A used symbol absent from the document is a row with `symbol-absent`, not a
/// missing row. That is the difference between "the docs do not have it" and
/// "nobody looked" - and the row still names the version, so the reason it is
/// absent is readable.
fn rows(
    package: &PackageId,
    documented: &str,
    entries: &[DocEntry],
    used: &[UsedSymbol],
) -> Vec<DocRow> {
    let by_path: BTreeMap<&str, &UsedSymbol> =
        used.iter().map(|used| (used.path.as_str(), used)).collect();
    let mut rows: Vec<DocRow> = Vec::with_capacity(entries.len() + by_path.len());
    let mut covered: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
    for entry in entries {
        let use_site = by_path
            .get(entry.path.as_str())
            .map(|used| used.site.clone());
        let used_at_status = if use_site.is_some() {
            UsageStatus::Measured
        } else {
            UsageStatus::NotMeasured
        };
        if use_site.is_some() {
            covered.insert(entry.path.as_str());
        }
        rows.push(DocRow {
            symbol: entry.path.clone(),
            signature: entry.signature.clone(),
            pinned_version: package.version.clone(),
            documented_version: documented.to_owned(),
            used_at: use_site,
            used_at_status,
            status: Status::classify(
                documented,
                &package.version,
                crate::replen_docs::status::Presence::Present,
            ),
        });
    }
    for used in used {
        if covered.contains(used.path.as_str()) {
            continue;
        }
        rows.push(DocRow {
            symbol: used.path.clone(),
            signature: None,
            pinned_version: package.version.clone(),
            documented_version: documented.to_owned(),
            used_at: Some(used.site.clone()),
            used_at_status: UsageStatus::Measured,
            status: Status::classify(
                documented,
                &package.version,
                crate::replen_docs::status::Presence::Absent,
            ),
        });
    }
    rows.sort();
    rows
}
