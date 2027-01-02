//! The typed refusals this crate produces.
//!
//! Every failure is a named variant carrying what it was looking at, because the
//! caller of this crate is an indexer that must report why a package has no
//! document. A swallowed error would leave a package out of the report, and a
//! package missing from the report is indistinguishable from one the lockfile
//! never held.

use std::path::PathBuf;

use crate::replen_docs::lockfile::PackageId;

/// Why a lockfile could not be read.
#[derive(Debug)]
pub enum LockError {
    /// The file could not be read.
    Read {
        /// The file.
        path: PathBuf,
        /// The operating system's reason.
        source: std::io::Error,
    },
    /// The document is not TOML.
    Toml {
        /// The parser's message, with its line and column.
        message: String,
    },
    /// The document declares a format this reader does not read.
    UnsupportedFormat {
        /// The declared version, or `None` when the document declares none.
        found: Option<u32>,
    },
    /// A `[[package]]` block is missing a required field.
    MissingPackageField {
        /// The block's zero-based position in the document.
        index: usize,
        /// The missing field.
        field: &'static str,
    },
    /// A package name or version cannot be an identity.
    InvalidPackage {
        /// Which field.
        field: &'static str,
        /// The value as written.
        found: String,
    },
    /// Two `[[package]]` blocks claim one identity.
    Duplicate {
        /// The identity.
        package: PackageId,
    },
    /// A dependency string has a shape this reader does not understand.
    UnreadableDependency {
        /// The package that wrote it.
        from: PackageId,
        /// The string as written.
        reference: String,
    },
    /// A dependency reference names no package in the graph.
    UnknownDependency {
        /// The package that wrote it.
        from: PackageId,
        /// The reference as written.
        reference: String,
    },
    /// A name-only reference matches more than one version.
    AmbiguousDependency {
        /// The package that wrote it.
        from: PackageId,
        /// The name it referred to.
        name: String,
        /// The versions that matched.
        versions: Vec<String>,
    },
    /// A reference names a source the package does not have.
    SourceMismatch {
        /// The package that wrote it.
        from: PackageId,
        /// The reference as written.
        reference: String,
        /// The source the package actually declares.
        found: Option<String>,
    },
}

impl std::fmt::Display for LockError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Read { path, source } => {
                write!(formatter, "cannot read {}: {source}", path.display())
            }
            Self::Toml { message } => write!(formatter, "lockfile is not TOML: {message}"),
            Self::UnsupportedFormat { found: None } => formatter.write_str(
                "the lockfile declares no format; this reader accepts Cargo.lock v3 and v4",
            ),
            Self::UnsupportedFormat { found: Some(found) } => write!(
                formatter,
                "the lockfile is format v{found}; this reader accepts v3 and v4"
            ),
            Self::MissingPackageField { index, field } => write!(
                formatter,
                "package block {index} has no {field}; a package entry this reader cannot read is refused, not skipped"
            ),
            Self::InvalidPackage { field, found } => {
                write!(formatter, "{field} {found:?} is not a package identity")
            }
            Self::Duplicate { package } => {
                write!(formatter, "two package blocks claim {package}")
            }
            Self::UnreadableDependency { from, reference } => write!(
                formatter,
                "{from} has a dependency string this reader does not understand: {reference:?}"
            ),
            Self::UnknownDependency { from, reference } => {
                write!(
                    formatter,
                    "{from} depends on {reference}, which is not in the lockfile"
                )
            }
            Self::AmbiguousDependency {
                from,
                name,
                versions,
            } => write!(
                formatter,
                "{from} depends on {name} with no version, and the lockfile holds {} versions: {}",
                versions.len(),
                versions.join(", ")
            ),
            Self::SourceMismatch {
                from,
                reference,
                found,
            } => write!(
                formatter,
                "{from} refers to {reference} with a source it does not have: {found:?}"
            ),
        }
    }
}

impl std::error::Error for LockError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Read { source, .. } => Some(source),
            _ => None,
        }
    }
}

/// Why a document could not be read as rustdoc JSON.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DocError {
    /// The bytes are a zstd frame, and it cannot be decoded.
    ///
    /// docs.rs serves rustdoc JSON compressed, so a truncated or corrupt frame
    /// is a failed read, not a document with no symbols.
    Decompression {
        /// The decoder's message.
        message: String,
    },
    /// The decoded bytes are not JSON.
    Json {
        /// The parser's message.
        message: String,
    },
    /// The document has no `format_version`: it is not a rustdoc JSON document.
    MissingFormatVersion,
    /// The document has no `paths` table, which every rustdoc JSON document
    /// carries even when it holds no public item.
    MissingPaths,
    /// A `paths` entry has an empty path, so it cannot name a symbol.
    EmptyPath {
        /// The entry's key in the document.
        id: String,
    },
    /// A `paths` entry names a segment that cannot be a Rust path segment.
    InvalidPath {
        /// The entry's key in the document.
        id: String,
        /// The path as written.
        path: Vec<String>,
    },
}

impl std::fmt::Display for DocError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Decompression { message } => {
                write!(
                    formatter,
                    "the document is not a decodable zstd frame: {message}"
                )
            }
            Self::Json { message } => write!(formatter, "the document is not JSON: {message}"),
            Self::MissingFormatVersion => {
                formatter.write_str("the document has no format_version: it is not rustdoc JSON")
            }
            Self::MissingPaths => formatter
                .write_str("the document has no paths table: an error page is not an empty crate"),
            Self::EmptyPath { id } => write!(formatter, "paths entry {id} has no segments"),
            Self::InvalidPath { id, path } => {
                write!(formatter, "paths entry {id} is not a Rust path: {path:?}")
            }
        }
    }
}

impl std::error::Error for DocError {}

/// Why a documentation source could not produce a document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceError {
    /// The package identity cannot be put into a URL.
    InvalidPackage {
        /// The package as written.
        package: String,
        /// Why it was refused.
        reason: String,
    },
    /// The source has no document for this package and version.
    NoDocumentation {
        /// The package.
        package: String,
        /// What the source said, when it said anything.
        reason: String,
    },
    /// The source could not be reached.
    Unreachable {
        /// The package.
        package: String,
        /// The transport's reason.
        reason: String,
    },
    /// The source answered, and the answer is not rustdoc JSON.
    Malformed {
        /// The package.
        package: String,
        /// Why the answer was refused.
        reason: String,
    },
}

impl std::fmt::Display for SourceError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidPackage { package, reason } => {
                write!(
                    formatter,
                    "cannot build a documentation URL for {package}: {reason}"
                )
            }
            Self::NoDocumentation { package, reason } => {
                write!(formatter, "no documentation for {package}: {reason}")
            }
            Self::Unreachable { package, reason } => {
                write!(
                    formatter,
                    "the documentation source is unreachable for {package}: {reason}"
                )
            }
            Self::Malformed { package, reason } => {
                write!(
                    formatter,
                    "the documentation for {package} is malformed: {reason}"
                )
            }
        }
    }
}

impl std::error::Error for SourceError {}

/// Why use sites could not be read out of the code graph.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UsageError {
    /// The graph could not be opened: it is missing, foreign or at another
    /// schema version.
    Graph {
        /// The graph's reason.
        reason: String,
    },
    /// The graph opened and the query failed.
    Sqlite {
        /// SQLite's message.
        message: String,
    },
}

impl std::fmt::Display for UsageError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Graph { reason } => write!(formatter, "cannot read the code graph: {reason}"),
            Self::Sqlite { message } => write!(formatter, "the code graph query failed: {message}"),
        }
    }
}

impl std::error::Error for UsageError {}

impl From<crate::replen_graph::GraphError> for UsageError {
    fn from(error: crate::replen_graph::GraphError) -> Self {
        Self::Graph {
            reason: error.to_string(),
        }
    }
}

impl From<rusqlite::Error> for UsageError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Sqlite {
            message: error.to_string(),
        }
    }
}

/// Why the derived index could not be read or written.
#[derive(Debug)]
pub enum IndexError {
    /// The file could not be read.
    Read {
        /// The file.
        path: PathBuf,
        /// The operating system's reason.
        source: std::io::Error,
    },
    /// The file could not be written.
    Write {
        /// The file.
        path: PathBuf,
        /// The operating system's reason.
        source: std::io::Error,
    },
    /// The file is not the JSON this crate writes.
    Json {
        /// The file.
        path: PathBuf,
        /// The parser's message.
        message: String,
    },
    /// The index declares a schema this build does not read.
    Schema {
        /// The file.
        path: PathBuf,
        /// The version as written.
        found: u32,
        /// The version this build writes.
        supported: u32,
    },
    /// Two entries name one package at one version.
    Duplicate {
        /// The identity.
        package: PackageId,
    },
}

impl std::fmt::Display for IndexError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Read { path, source } => {
                write!(formatter, "cannot read {}: {source}", path.display())
            }
            Self::Write { path, source } => {
                write!(formatter, "cannot write {}: {source}", path.display())
            }
            Self::Json { path, message } => {
                write!(
                    formatter,
                    "{} is not a dependency index: {message}",
                    path.display()
                )
            }
            Self::Schema {
                path,
                found,
                supported,
            } => write!(
                formatter,
                "{} is schema {found}; this build writes and reads schema {supported}",
                path.display()
            ),
            Self::Duplicate { package } => {
                write!(formatter, "the index holds {package} twice")
            }
        }
    }
}

impl std::error::Error for IndexError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Read { source, .. } | Self::Write { source, .. } => Some(source),
            _ => None,
        }
    }
}

/// Why an ingest could not produce a report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IngestError {
    /// A use-site lookup failed. The code graph is an input to every row, so a
    /// failed read is a failed run rather than a package silently without
    /// `used_at`.
    Usage {
        /// The package whose uses could not be read.
        package: PackageId,
        /// The graph's reason.
        reason: String,
    },
}

impl std::fmt::Display for IngestError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Usage { package, reason } => {
                write!(
                    formatter,
                    "cannot read the use sites for {package}: {reason}"
                )
            }
        }
    }
}

impl std::error::Error for IngestError {}
