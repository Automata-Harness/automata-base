//! What this crate refuses.

use core::fmt;

/// Why a definition, a reference or an import cannot be built.
///
/// The list is short on purpose. Everything else a caller can hand over is a
/// fact about a symbol whose identity the graph already validated, and
/// re-validating it here would be a second opinion nobody asked for. What is
/// refused is a value that names nothing: a nameless definition can never be
/// found, and a nameless reference can never be resolved, so both would be a
/// silent hole rather than a typed failure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResolveError {
    /// A field that has to name something is empty.
    Empty {
        /// Which field.
        field: &'static str,
    },
}

impl fmt::Display for ResolveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty { field } => write!(f, "{field} is empty, and names nothing"),
        }
    }
}

impl std::error::Error for ResolveError {}
