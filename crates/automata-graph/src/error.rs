//! The typed refusals the graph produces.
//!
//! Every variant names what was refused in terms the caller can act on: the
//! vocabulary word, the project, the symbol, the file. A refusal is never a
//! bare string, because a caller that has to match on prose is a caller that
//! will one day match the wrong prose.
//!
//! `Display` and `Error` are written out rather than derived: `thiserror` is
//! not a dependency of this crate, and adding one would edit `Cargo.toml` and
//! `Cargo.lock`, which no single work item owns.

use core::fmt;

/// Why a graph operation was refused.
#[derive(Debug)]
pub enum GraphError {
    /// SQLite refused the statement.
    Sqlite(rusqlite::Error),
    /// The database file or its directory could not be created or read.
    Io(std::io::Error),
    /// The database schema is newer than this build understands.
    ///
    /// Writing a graph this build cannot read is how a graph gets corrupted,
    /// so a newer database is refused rather than opened.
    SchemaTooNew {
        /// The version recorded in the database.
        found: u32,
        /// The newest version this build knows how to produce.
        supported: u32,
    },
    /// A migration already applied was edited afterwards.
    ///
    /// A migration is written once and never edited; one that needs changing
    /// is a new migration. The digest recorded at apply time is what makes the
    /// rule checkable instead of merely stated.
    MigrationEdited {
        /// The migration whose text changed.
        version: u32,
        /// The digest recorded when it was applied.
        recorded: String,
        /// The digest of the text this build carries.
        actual: String,
    },
    /// The SQLite library was built without FTS5.
    ///
    /// `rusqlite`'s `bundled` feature includes it, so this is a build defect
    /// rather than a runtime condition - but a typed refusal is still better
    /// than a panic inside a migration.
    Fts5Unavailable,
    /// The file at the graph path is a database of another format.
    ///
    /// This is the tag saying so: the file records a `format` row, and it names
    /// something this build did not write. A file with no tag at all is refused
    /// by [`GraphError::ForeignTables`] or [`GraphError::Unrecorded`] instead,
    /// because the tag cannot speak for a file that has no place to keep it.
    WrongFormat {
        /// The format tag recorded in the file.
        found: String,
    },
    /// The file at the graph path holds tables the graph schema does not
    /// create.
    ///
    /// A foreign database is the case the format tag exists for and cannot
    /// handle on its own: the tag lives in a `meta` table, and another program's
    /// database has no `meta` table to hold one. So the tables are what identify
    /// a graph, and this refusal names the ones that are not.
    ForeignTables {
        /// The tables found that no migration creates, in the order SQLite
        /// listed them.
        tables: Vec<String>,
    },
    /// The file at the graph path holds the schema's tables and no record that
    /// this build wrote them.
    ///
    /// Every table is one a migration creates, and yet there is no `format` tag
    /// and no migration recorded with the digest this build carries. Nothing in
    /// the file says a graph wrote it, so writing one into it is a guess.
    Unrecorded,
    /// A word was read that is not in a closed vocabulary.
    Vocabulary {
        /// The vocabulary, named as the type.
        field: &'static str,
        /// The word that was refused.
        found: String,
    },
    /// A project key is not a slug.
    InvalidSlug {
        /// The key that was refused.
        found: String,
    },
    /// A required field was empty or whitespace.
    Empty {
        /// Which field.
        field: &'static str,
    },
    /// A SCIP symbol names a file-local definition and cannot identify a node.
    LocalScipSymbol {
        /// The symbol string that was refused.
        symbol: String,
    },
    /// A range ends before it starts.
    InvalidRange {
        /// The first line, zero-based.
        start_line: u32,
        /// The first column, zero-based.
        start_col: u32,
        /// The last line, zero-based.
        end_line: u32,
        /// The last column, zero-based.
        end_col: u32,
    },
    /// A row named a project the graph does not hold.
    UnknownProject {
        /// The project key.
        project: String,
    },
    /// A row named a file the graph does not hold.
    UnknownFile {
        /// The project the file was looked for in.
        project: String,
        /// The project-relative path.
        path: String,
    },
    /// A row named a symbol the graph does not hold.
    UnknownSymbol {
        /// The project the symbol was looked for in.
        project: String,
        /// The project-local key.
        key: String,
    },
    /// A row named a note the graph does not hold.
    UnknownNote {
        /// The vault-relative path.
        path: String,
    },
    /// A row named a label the graph does not hold.
    UnknownLabel {
        /// The label name.
        name: String,
    },
    /// A row named a coverage claim the graph does not hold.
    UnknownClaim {
        /// The note the claim is in.
        note: String,
        /// The anchor that identifies it.
        anchor: String,
    },
    /// An integer did not fit the column it was going into.
    Number {
        /// Which column.
        field: &'static str,
    },
    /// The graph was built from a different commit than the caller's tree.
    ///
    /// Refused rather than answered: a test set read from another tree's graph
    /// is a wrong answer, and "the graph is derived, rebuild it" is a fix the
    /// caller can apply once it knows.
    StaleGraph {
        /// The commit the index recorded.
        indexed: String,
        /// The commit the caller named.
        head: String,
    },
    /// A question about a test named a symbol that is not one.
    NotATest {
        /// The symbol that was refused.
        symbol: String,
    },
    /// A scan needed every symbol and the graph holds more than one read.
    ScanCapped {
        /// The cap the scan reached.
        cap: usize,
    },
}

impl fmt::Display for GraphError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            GraphError::Sqlite(error) => write!(f, "sqlite: {error}"),
            GraphError::Io(error) => write!(f, "the graph path is unusable: {error}"),
            GraphError::SchemaTooNew { found, supported } => write!(
                f,
                "the graph schema is version {found} and this build writes {supported}"
            ),
            GraphError::MigrationEdited {
                version,
                recorded,
                actual,
            } => write!(
                f,
                "migration {version} was edited after it was applied: \
                 recorded {recorded}, this build carries {actual}"
            ),
            GraphError::Fts5Unavailable => write!(
                f,
                "this build of SQLite has no FTS5: the graph cannot be opened without it"
            ),
            GraphError::WrongFormat { found } => write!(
                f,
                "the file at the graph path is `{found}`, not `{}`",
                crate::schema::FORMAT
            ),
            GraphError::ForeignTables { tables } => write!(
                f,
                "the file at the graph path is not a graph: it holds `{}`",
                tables.join("`, `")
            ),
            GraphError::Unrecorded => write!(
                f,
                "the file at the graph path holds the graph's tables but no record \
                 of a migration, so no build of this crate wrote it"
            ),
            GraphError::Vocabulary { field, found } => {
                write!(f, "`{found}` is not a {field}")
            }
            GraphError::InvalidSlug { found } => write!(
                f,
                "`{found}` is not a project slug: a lowercase letter, then \
                 lowercase letters, digits, `-` and `_`, at most {} characters",
                crate::model::MAX_SLUG
            ),
            GraphError::Empty { field } => write!(f, "`{field}` is empty"),
            GraphError::LocalScipSymbol { symbol } => write!(
                f,
                "`{symbol}` is a file-local SCIP symbol and cannot identify a node"
            ),
            GraphError::InvalidRange {
                start_line,
                start_col,
                end_line,
                end_col,
            } => write!(
                f,
                "the range ends at {end_line}:{end_col}, before it starts at \
                 {start_line}:{start_col}"
            ),
            GraphError::UnknownProject { project } => {
                write!(f, "project `{project}` is not in the graph")
            }
            GraphError::UnknownFile { project, path } => {
                write!(f, "`{path}` is not a file of project `{project}`")
            }
            GraphError::UnknownSymbol { project, key } => {
                write!(f, "`{key}` is not a symbol of project `{project}`")
            }
            GraphError::UnknownNote { path } => write!(f, "`{path}` is not a note"),
            GraphError::UnknownLabel { name } => write!(f, "`{name}` is not a label"),
            GraphError::UnknownClaim { note, anchor } => {
                write!(f, "`{note}` has no claim at anchor `{anchor}`")
            }
            GraphError::Number { field } => {
                write!(f, "the value in `{field}` does not fit its column")
            }
            GraphError::StaleGraph { indexed, head } => write!(
                f,
                "the graph was built from commit {indexed} and the tree is at {head}; \
                 rebuild the index rather than read another tree's tests"
            ),
            GraphError::NotATest { symbol } => {
                write!(
                    f,
                    "`{symbol}` is not a test: its reach is a different question"
                )
            }
            GraphError::ScanCapped { cap } => write!(
                f,
                "the graph holds more than {cap} symbols, which is more than one scan reads"
            ),
        }
    }
}

impl std::error::Error for GraphError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            GraphError::Sqlite(error) => Some(error),
            GraphError::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<rusqlite::Error> for GraphError {
    fn from(error: rusqlite::Error) -> Self {
        GraphError::Sqlite(error)
    }
}

impl From<std::io::Error> for GraphError {
    fn from(error: std::io::Error) -> Self {
        GraphError::Io(error)
    }
}
