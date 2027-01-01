//! The typed refusals the indexer produces.
//!
//! Every variant names what was refused in terms the caller can act on: the
//! path, the file, the project, the operation that is not available. A refusal
//! is never a bare string, because a caller that has to match on prose is a
//! caller that will one day match the wrong prose.
//!
//! `Display` and `Error` are written out rather than derived, following
//! `replen-graph`: this crate does not depend on a derive macro for four variants.

use core::fmt;
use std::io;
use std::path::PathBuf;

use crate::replen_graph::{GraphError, ProjectionError};
use crate::replen_workspace::WorkspaceError;

/// Why an indexing operation was refused.
#[derive(Debug)]
pub enum IndexError {
    /// A file could not be read or a directory could not be walked.
    Io {
        /// The path the operation named.
        path: PathBuf,
        /// What the filesystem said.
        source: io::Error,
    },
    /// The graph refused a batch.
    Graph(GraphError),
    /// The label projection could not render the vocabulary it must write.
    ///
    /// A node whose columns the vocabulary cannot name is reported on the pass,
    /// not raised here: one missing language term must not stop the index. This
    /// variant is the other case - a projection that cannot produce its own
    /// label rows at all, which means the registry is not usable.
    Projection(ProjectionError),
    /// The workspace registry refused to load.
    Workspace(WorkspaceError),
    /// The walker refused an entry.
    ///
    /// `ignore` reports a directory it could not enter or a `.gitignore` it
    /// could not parse; either way the path is what a caller needs to know, and
    /// the reason is the library's own words.
    Walk {
        /// The root being walked.
        path: PathBuf,
        /// What the walker said.
        reason: String,
    },
    /// An extractor refused a file.
    Extract {
        /// The project-relative path.
        path: String,
        /// What the extractor said.
        reason: String,
    },
    /// A file belongs to a project the registry does not declare.
    ///
    /// A watcher event outside every project root is normal and is dropped
    /// before it reaches a pass. One that arrives with a key the registry cannot
    /// resolve is a defect in the caller, and it is refused by name rather than
    /// guessed at.
    UnknownProject {
        /// The project the file claimed to belong to.
        project: String,
    },
    /// The graph cannot remove the rows a file contributed.
    ///
    /// Not produced by [`crate::replen_graph::Graph`], which implements the prune; kept as
    /// a variant because [`GraphSink`](crate::replen_index::GraphSink) is a trait and a sink
    /// that cannot remove rows must say so rather than silently upserting over
    /// them.
    PruneUnsupported {
        /// The project the file belonged to.
        project: String,
        /// The project-relative path.
        path: String,
    },
}

impl fmt::Display for IndexError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => {
                write!(f, "{} could not be read: {source}", path.display())
            }
            Self::Graph(error) => write!(f, "the graph refused the batch: {error}"),
            Self::Projection(error) => write!(f, "the label projection refused: {error}"),
            Self::Workspace(error) => write!(f, "the workspace registry is not usable: {error}"),
            Self::Walk { path, reason } => {
                write!(f, "{} could not be walked: {reason}", path.display())
            }
            Self::Extract { path, reason } => {
                write!(f, "{path} could not be extracted: {reason}")
            }
            Self::UnknownProject { project } => {
                write!(f, "no project `{project}` is declared in the registry")
            }
            Self::PruneUnsupported { project, path } => write!(
                f,
                "{project}:{path} cannot be pruned: this graph sink has no per-file prune, and \
                 a rebuild would clear the notes, labels and claims the indexer does not own"
            ),
        }
    }
}

impl std::error::Error for IndexError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Graph(error) => Some(error),
            Self::Projection(error) => Some(error),
            Self::Workspace(error) => Some(error),
            Self::Walk { .. }
            | Self::Extract { .. }
            | Self::UnknownProject { .. }
            | Self::PruneUnsupported { .. } => None,
        }
    }
}

impl From<GraphError> for IndexError {
    fn from(error: GraphError) -> Self {
        Self::Graph(error)
    }
}

impl From<WorkspaceError> for IndexError {
    fn from(error: WorkspaceError) -> Self {
        Self::Workspace(error)
    }
}

impl From<ProjectionError> for IndexError {
    fn from(error: ProjectionError) -> Self {
        Self::Projection(error)
    }
}
