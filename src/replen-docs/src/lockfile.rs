//! Reading a lockfile as the pinned dependency graph.
//!
//! `Cargo.lock` is the only place this repository records which version of a
//! dependency is actually resolved, and nothing in the tree reads it: every
//! cargo invocation only checks it with `--locked`. This module reads it.
//!
//! The parser is total in the only sense that matters here: a `[[package]]`
//! entry that cannot be read is a typed refusal naming the entry, and a
//! dependency string that cannot be resolved is a refusal naming both ends. A
//! reader that skipped a block it did not understand would report a smaller
//! graph and call it the truth, which is the defect this crate exists to avoid.
//!
//! [`Lockfile`] is the ecosystem-neutral model the ingester consumes.
//! [`CargoLock`] is the first [`LockfileReader`]; `uv.lock` and
//! `package-lock.json` are later implementations of the same trait rather than
//! rewrites of the ingester.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::replen_docs::error::LockError;

/// A resolved package identity: its name and the version that is pinned.
///
/// `Ord` is name first and version second, so a sorted report names every
/// version of a crate together even when the graph holds several.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
pub struct PackageId {
    /// The package name, as the lockfile spells it.
    pub name: String,
    /// The exact resolved version.
    pub version: String,
}

impl PackageId {
    /// An identity, refused when either half is empty or contains whitespace.
    ///
    /// # Errors
    ///
    /// Returns [`LockError::InvalidPackage`] when the name or the version is
    /// empty after trimming, or contains a whitespace character.
    pub fn new(name: impl Into<String>, version: impl Into<String>) -> Result<Self, LockError> {
        let name = name.into();
        let version = version.into();
        for (field, value) in [
            ("package name", name.as_str()),
            ("package version", version.as_str()),
        ] {
            if value.trim().is_empty() {
                return Err(LockError::InvalidPackage {
                    field,
                    found: value.to_owned(),
                });
            }
            if value.chars().any(char::is_whitespace) {
                return Err(LockError::InvalidPackage {
                    field,
                    found: value.to_owned(),
                });
            }
        }
        Ok(Self { name, version })
    }
}

impl std::fmt::Display for PackageId {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{} {}", self.name, self.version)
    }
}

/// Where a resolved package came from.
///
/// The distinction decides whether docs.rs can have a document at all: it hosts
/// crates.io releases and nothing else. A git dependency or an alternate
/// registry is `unavailable` with that fact as its reason, never an attempt.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum SourceKind {
    /// A workspace member or a path dependency: there is no registry document.
    Local,
    /// A crates.io registry release: the only source docs.rs serves.
    CratesIo,
    /// An alternate registry: a document may exist, but not at docs.rs.
    Registry,
    /// A git dependency: the version is a commit, not a release.
    Git,
    /// A source string this reader does not classify.
    Other,
}

impl SourceKind {
    /// Classify a Cargo.lock `source` value.
    #[must_use]
    pub fn of(source: Option<&str>) -> Self {
        let Some(source) = source else {
            return Self::Local;
        };
        if source.starts_with("registry+") || source.starts_with("sparse+") {
            // The canonical crates.io index URL, and the sparse index's own
            // spelling. A future Cargo may write either; both mean the same
            // registry, and docs.rs serves it.
            if source.contains("github.com/rust-lang/crates.io-index")
                || source.contains("index.crates.io")
            {
                return Self::CratesIo;
            }
            return Self::Registry;
        }
        if source.starts_with("git+") {
            return Self::Git;
        }
        Self::Other
    }

    /// A short tag for a report or a reason string.
    #[must_use]
    pub const fn tag(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::CratesIo => "crates.io",
            Self::Registry => "alternate-registry",
            Self::Git => "git",
            Self::Other => "other",
        }
    }
}

/// One resolved package: its identity and the metadata the lockfile records.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Package {
    /// The identity.
    pub id: PackageId,
    /// The registry checksum, present for every registry package and absent for
    /// a local or git one.
    pub checksum: Option<String>,
    /// Cargo's `source` string, or `None` for a local package.
    pub source: Option<String>,
}

impl Package {
    /// Where this package came from.
    #[must_use]
    pub fn source_kind(&self) -> SourceKind {
        SourceKind::of(self.source.as_deref())
    }

    /// Whether the package is a local (workspace or path) package.
    #[must_use]
    pub const fn is_local(&self) -> bool {
        self.source.is_none()
    }
}

/// One resolved dependency edge, from a package to a package.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub struct LockEdge {
    /// The package that depends.
    pub from: PackageId,
    /// The package it resolves to.
    pub to: PackageId,
}

/// A lockfile, read as a graph of pinned packages.
///
/// Every package has one identity, every dependency edge has two resolved ends,
/// and the packages are held in identity order so two reads of the same document
/// produce the same report.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Lockfile {
    format: String,
    packages: BTreeMap<PackageId, Package>,
    edges: Vec<LockEdge>,
}

impl Lockfile {
    /// The reader that produced this graph, recorded so a report can name it.
    #[must_use]
    pub fn format(&self) -> &str {
        &self.format
    }

    /// How many packages the lockfile resolves.
    #[must_use]
    pub fn len(&self) -> usize {
        self.packages.len()
    }

    /// Whether the lockfile resolved no package at all.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.packages.is_empty()
    }

    /// Every package, in identity order.
    pub fn packages(&self) -> impl Iterator<Item = &Package> {
        self.packages.values()
    }

    /// One package by identity.
    #[must_use]
    pub fn package(&self, id: &PackageId) -> Option<&Package> {
        self.packages.get(id)
    }

    /// Every resolved edge, sorted by both ends.
    #[must_use]
    pub fn edges(&self) -> &[LockEdge] {
        &self.edges
    }

    /// Every local package: a workspace member or a path dependency.
    pub fn locals(&self) -> impl Iterator<Item = &Package> {
        self.packages.values().filter(|package| package.is_local())
    }

    /// The direct dependencies of the local packages.
    ///
    /// This is the set the ingester documents. A dependency of a dependency is
    /// resolved in the graph and deliberately left transitive: fetching the
    /// whole tree is a different decision, and the report names that reason
    /// rather than dropping the package.
    #[must_use]
    pub fn direct(&self) -> BTreeSet<PackageId> {
        let mut direct = BTreeSet::new();
        for package in self.locals() {
            for edge in self.edges.iter().filter(|edge| edge.from == package.id) {
                if !self.packages.get(&edge.to).is_some_and(Package::is_local) {
                    direct.insert(edge.to.clone());
                }
            }
        }
        direct
    }

    /// Whether `id` is a direct dependency of a local package.
    #[must_use]
    pub fn is_direct(&self, id: &PackageId) -> bool {
        self.direct().contains(id)
    }
}

/// A reader for one lockfile ecosystem.
///
/// The trait exists so the ingester never learns a lockfile syntax: a second
/// ecosystem implements [`LockfileReader`] and hands back the same graph.
pub trait LockfileReader {
    /// The format tag recorded in the index and in reports.
    fn format(&self) -> &'static str;

    /// Read a lock document into the pinned graph.
    ///
    /// # Errors
    ///
    /// A typed refusal: the document is not TOML, its format is not read by this
    /// reader, a package entry is incomplete or duplicated, or a dependency
    /// reference resolves to nothing or to more than one package.
    fn read(&self, document: &str) -> Result<Lockfile, LockError>;
}

/// The `Cargo.lock` reader.
///
/// Accepts formats 3 and 4. Format 1 and 2 are refused rather than guessed:
/// their dependency blocks are tables where later formats use strings, and an
/// old lock in a workspace this size is a rebuild, not a migration.
#[derive(Clone, Copy, Debug, Default)]
pub struct CargoLock;

impl CargoLock {
    /// Read a lockfile from disk.
    ///
    /// # Errors
    ///
    /// [`LockError::Read`] when the file cannot be read, plus every refusal
    /// [`LockfileReader::read`] makes.
    pub fn read_file(path: impl AsRef<Path>) -> Result<Lockfile, LockError> {
        let path = path.as_ref();
        let document = std::fs::read_to_string(path).map_err(|source| LockError::Read {
            path: path.to_path_buf(),
            source,
        })?;
        Self.read(&document)
    }
}

/// The shape of a `Cargo.lock` document, before validation.
#[derive(Deserialize)]
struct RawLock {
    version: Option<u32>,
    package: Option<Vec<RawPackage>>,
}

/// One `[[package]]` block.
#[derive(Deserialize)]
struct RawPackage {
    name: Option<String>,
    version: Option<String>,
    source: Option<String>,
    checksum: Option<String>,
    dependencies: Option<Vec<String>>,
}

/// One dependency string: `name`, `name version`, or `name version (source)`.
struct Reference {
    name: String,
    version: Option<String>,
    source: Option<String>,
}

impl Reference {
    /// Parse Cargo's dependency spelling. A shape this reader does not know is
    /// refused where it is used, with the package that wrote it.
    fn parse(text: &str) -> Option<Self> {
        let mut parts = text.split_whitespace();
        let name = parts.next()?.to_owned();
        if name.is_empty() || name.starts_with('(') {
            return None;
        }
        let mut version = None;
        let mut source = None;
        let second = parts.next();
        let third = parts.next();
        if parts.next().is_some() {
            return None;
        }
        if let Some(second) = second {
            if second.starts_with('(') {
                return None;
            }
            version = Some(second.to_owned());
        }
        if let Some(third) = third {
            if !(third.starts_with('(') && third.ends_with(')') && third.len() > 2) {
                return None;
            }
            source = Some(third[1..third.len() - 1].to_owned());
        }
        if version.is_none() && source.is_some() {
            return None;
        }
        Some(Self {
            name,
            version,
            source,
        })
    }
}

impl LockfileReader for CargoLock {
    fn format(&self) -> &'static str {
        "cargo-lock"
    }

    fn read(&self, document: &str) -> Result<Lockfile, LockError> {
        let raw: RawLock = toml::from_str(document).map_err(|error| LockError::Toml {
            message: error.to_string(),
        })?;
        let format = raw
            .version
            .ok_or(LockError::UnsupportedFormat { found: None })?;
        if !(3..=4).contains(&format) {
            return Err(LockError::UnsupportedFormat {
                found: Some(format),
            });
        }

        let mut packages: BTreeMap<PackageId, Package> = BTreeMap::new();
        // Kept beside the validated packages because the parser's input is moved
        // into them: the dependency lists are resolved after every package is
        // known, so a block may name a package that appears later in the file.
        let mut references: BTreeMap<PackageId, Vec<String>> = BTreeMap::new();
        for (index, entry) in raw.package.unwrap_or_default().into_iter().enumerate() {
            let name = entry.name.ok_or(LockError::MissingPackageField {
                index,
                field: "name",
            })?;
            let version = entry.version.ok_or(LockError::MissingPackageField {
                index,
                field: "version",
            })?;
            let id = PackageId::new(name, version)?;
            let package = Package {
                id: id.clone(),
                checksum: entry.checksum,
                source: entry.source,
            };
            if packages.insert(id.clone(), package).is_some() {
                return Err(LockError::Duplicate { package: id });
            }
            references.insert(id, entry.dependencies.unwrap_or_default());
        }

        let by_name = by_name(&packages);
        let mut edges = Vec::new();
        for (from, list) in &references {
            for text in list {
                let reference =
                    Reference::parse(text).ok_or_else(|| LockError::UnreadableDependency {
                        from: from.clone(),
                        reference: text.clone(),
                    })?;
                let target = resolve(from, &reference, &by_name, &packages)?;
                edges.push(LockEdge {
                    from: from.clone(),
                    to: target,
                });
            }
        }
        edges.sort();

        Ok(Lockfile {
            format: format!("{}-v{format}", self.format()),
            packages,
            edges,
        })
    }
}

fn by_name(packages: &BTreeMap<PackageId, Package>) -> BTreeMap<&str, Vec<&PackageId>> {
    let mut by_name: BTreeMap<&str, Vec<&PackageId>> = BTreeMap::new();
    for id in packages.keys() {
        by_name.entry(id.name.as_str()).or_default().push(id);
    }
    by_name
}

/// Resolve one dependency reference to exactly one package.
///
/// A name with no version is accepted only when exactly one version of that name
/// is in the graph. Cargo writes the version whenever more than one is present,
/// so an ambiguous name-only reference is a corrupted document, not a choice
/// this reader may make.
fn resolve(
    from: &PackageId,
    reference: &Reference,
    by_name: &BTreeMap<&str, Vec<&PackageId>>,
    packages: &BTreeMap<PackageId, Package>,
) -> Result<PackageId, LockError> {
    let candidates = by_name.get(reference.name.as_str());
    let Some(candidates) = candidates else {
        return Err(LockError::UnknownDependency {
            from: from.clone(),
            reference: reference.name.clone(),
        });
    };
    let found = match &reference.version {
        Some(version) => candidates
            .iter()
            .find(|id| &id.version == version)
            .copied()
            .ok_or_else(|| LockError::UnknownDependency {
                from: from.clone(),
                reference: format!("{} {}", reference.name, version),
            })?,
        None => match candidates.as_slice() {
            [only] => *only,
            many => {
                return Err(LockError::AmbiguousDependency {
                    from: from.clone(),
                    name: reference.name.clone(),
                    versions: many.iter().map(|id| id.version.clone()).collect(),
                });
            }
        },
    };
    if let Some(source) = &reference.source {
        let package = packages
            .get(found)
            .ok_or_else(|| LockError::UnknownDependency {
                from: from.clone(),
                reference: found.to_string(),
            })?;
        if package.source.as_deref() != Some(source.as_str()) {
            return Err(LockError::SourceMismatch {
                from: from.clone(),
                reference: found.to_string(),
                found: package.source.clone(),
            });
        }
    }
    Ok(found.clone())
}
