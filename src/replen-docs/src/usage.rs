//! Where a dependency symbol is used in this repository, read from the code graph.
//!
//! `used_at` is the fact that makes this index different from a documentation
//! service: the same symbol path, at the pinned version, with the site in this
//! tree that mentions it. It comes from the existing code graph - `replen-graph`
//! opens it and the same `symbols`/`occurrences` rows answer - never from a
//! second walk of the source. A second scan would be a second opinion about what
//! the repository contains, and it would disagree with the graph exactly when the
//! graph is stale, which is when the disagreement matters.
//!
//! # What the graph actually holds, stated here rather than claimed in a row
//!
//! A SCIP symbol carries its package: `rust-analyzer cargo nix 0.31.4
//! sys/signal/kill().` names the crate and version. The adapter matches the
//! prefix through the `symbols(scip_id)` index and parses the symbol string with
//! `replen-scip` rather than slicing it. The `scip_id` is the identity; the path this
//! module returns is `nix::sys::signal::kill`, which is how rustdoc spells the
//! same item.
//!
//! K3.5's importer currently counts a reference to an external package and
//! **drops** it rather than writing a symbol row (its module header says so).
//! So at this commit the graph has no use site for a registry dependency's
//! symbol, and [`UsedSymbol`] comes back empty for one. The row says
//! `used_at: None`; this module does not invent a site, and it does not fall
//! back to scanning the tree. Its test builds the precise row the adapter is
//! specified to read, so the adapter is proved against the graph it reads, and
//! the upstream gap is a report item rather than a silent `None`.

use std::collections::{BTreeMap, BTreeSet};

use crate::replen_graph::queries;
use crate::replen_scip::ScipSymbol;
use rusqlite::Connection;

use crate::replen_docs::error::UsageError;
use crate::replen_docs::lockfile::PackageId;

/// A site the graph recorded, with the graph's zero-based line.
#[derive(
    Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, serde::Serialize, serde::Deserialize,
)]
pub struct UseSite {
    /// The project-relative path.
    pub file: String,
    /// The zero-based line, as `replen-graph` stores it.
    pub line: u32,
}

impl UseSite {
    /// The site as a reader writes it: `crates/x.rs:272`, one-based.
    ///
    /// The graph stores zero-based lines, and a human does not. The conversion
    /// happens here, once, rather than in every caller that prints a row.
    #[must_use]
    pub fn label(&self) -> String {
        format!("{}:{}", self.file, u64::from(self.line) + 1)
    }
}

impl From<crate::replen_graph::Site> for UseSite {
    fn from(site: crate::replen_graph::Site) -> Self {
        Self {
            file: site.file,
            line: site.line,
        }
    }
}

/// Whether the code graph measured a row's `used_at`.
///
/// A registry dependency's symbols have no precise occurrence at this commit:
/// K3.5's importer counts an external reference and drops it (see the module
/// header). So when [`crate::replen_docs::DocRow::used_at`] is `None`, the reader must be able
/// to tell "the graph looked and found nothing" from "the graph does not record
/// this kind of reference at all". The status is that distinction: a row whose
/// `used_at` is `None` carries [`UsageStatus::NotMeasured`] until the importer
/// records external references, and `None` can never be read as a measured
/// absence.
#[derive(
    Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "kebab-case")]
pub enum UsageStatus {
    /// The graph yielded a site, or it tracks this package's external references
    /// and found none for this symbol.
    Measured,
    /// The graph does not record external references for this package, so
    /// `used_at: None` means "not measured", never "not used".
    NotMeasured,
}

impl UsageStatus {
    /// The text stored in the index.
    #[must_use]
    pub const fn tag(self) -> &'static str {
        match self {
            Self::Measured => "measured",
            Self::NotMeasured => "not-measured",
        }
    }
}

impl std::fmt::Display for UsageStatus {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.tag())
    }
}

/// One symbol of a dependency, and where this repository uses it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct UsedSymbol {
    /// The crate-qualified path, spelled as rustdoc spells it.
    pub path: String,
    /// The first site, in file and line order.
    pub site: UseSite,
}

/// The use sites of one pinned package.
pub trait UsageLookup {
    /// Every symbol of `package` the repository uses, sorted by path, with its
    /// first site.
    ///
    /// # Errors
    ///
    /// A graph that cannot be read is an error, not an empty answer: an empty
    /// answer would turn a broken index into "nothing uses this dependency".
    fn used(&self, package: &PackageId) -> Result<Vec<UsedSymbol>, UsageError>;
}

/// The code graph, read through `replen-graph`'s reader.
pub struct GraphUsage {
    connection: Connection,
}

impl GraphUsage {
    /// Open the graph a workspace keeps at `index/graph.db` under the marker.
    ///
    /// # Errors
    ///
    /// [`UsageError::Graph`] when the graph is missing, foreign or at a schema
    /// this build cannot answer from.
    pub fn open(workspace_root: impl AsRef<std::path::Path>) -> Result<Self, UsageError> {
        Ok(Self {
            connection: queries::reader(workspace_root)?,
        })
    }

    /// Read a connection the caller already opened.
    ///
    /// The caller is expected to have gone through [`queries::reader`], which is
    /// what enforces the schema version; this constructor exists so a test can
    /// hand in the reader for its own fixture.
    #[must_use]
    pub const fn from_connection(connection: Connection) -> Self {
        Self { connection }
    }
}

/// The prefix a rust-analyzer Cargo symbol shares: the indexer, the manager, the
/// package and its version. The trailing space is what keeps `nix` from matching
/// `nix-extra`.
fn scip_prefix(package: &PackageId) -> String {
    format!("rust-analyzer cargo {} {} ", package.name, package.version)
}

/// Escape a literal for a `LIKE` pattern with `ESCAPE '\'`.
///
/// Cargo package names routinely contain `_`, which is a single-character
/// wildcard in `LIKE`. Without this a lookup for `foo_bar` would also match
/// `fooxbar`.
fn like_escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        if matches!(character, '\\' | '%' | '_') {
            escaped.push('\\');
        }
        escaped.push(character);
    }
    escaped
}

/// The statement [`GraphUsage::used`] runs, exposed so a test can assert its
/// query plan rather than a comment.
///
/// `INDEXED BY symbols_scip_id` is deliberate: left to itself the planner starts
/// from `occurrences` (its covering index is cheaper for an unfiltered read) and
/// applies the `LIKE` as a filter over every precise symbol. Naming the index
/// turns the package prefix into a range search. The test asserts both plans,
/// because a comment claiming an index is not a query plan.
pub const USES: &str = "SELECT s.scip_id, f.path, o.start_line
     FROM symbols s INDEXED BY symbols_scip_id
     JOIN occurrences o ON o.symbol_id = s.id
     JOIN files f ON f.id = o.file_id
     WHERE s.scip_id LIKE ?1 ESCAPE '\\' AND s.scip_id IS NOT NULL
     ORDER BY f.path, o.start_line, s.id";

impl UsageLookup for GraphUsage {
    fn used(&self, package: &PackageId) -> Result<Vec<UsedSymbol>, UsageError> {
        let pattern = format!("{}%", like_escape(&scip_prefix(package)));
        let mut statement = self.connection.prepare(USES)?;
        let mut rows = statement.query([pattern])?;

        let mut found: BTreeMap<String, UseSite> = BTreeMap::new();
        let mut seen: BTreeSet<String> = BTreeSet::new();
        while let Some(row) = rows.next()? {
            let scip_id: String = row.get(0)?;
            if !seen.insert(scip_id.clone()) {
                continue;
            }
            let symbol = ScipSymbol::parse(&scip_id).map_err(|error| UsageError::Graph {
                reason: format!(
                    "the graph holds a scip_id that is not a SCIP symbol ({scip_id:?}): {error}"
                ),
            })?;
            let Some(owner) = symbol.package() else {
                continue;
            };
            if owner.name != package.name || owner.version != package.version {
                continue;
            }
            let qualified = symbol.qualified("::");
            let path = if qualified.is_empty() {
                owner.name.clone()
            } else {
                format!("{}::{qualified}", owner.name)
            };
            let site = UseSite {
                file: row.get(1)?,
                line: row.get(2)?,
            };
            found.entry(path).or_insert(site);
        }
        Ok(found
            .into_iter()
            .map(|(path, site)| UsedSymbol { path, site })
            .collect())
    }
}
