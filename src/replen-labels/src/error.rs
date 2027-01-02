//! The typed refusals the registry produces.
//!
//! Every variant is terminal: the registry either holds a term or it does not,
//! and reading the same input twice cannot change the answer. The runtime
//! action each code prescribes is "name the one thing to fix", which is why
//! [`Display`](fmt::Display) always carries the term, the key or the line.
//!
//! Nothing here is a warning. A vocabulary that is silently widened is worse
//! than one that is missing a word: every query and every model annotation
//! downstream reads the vocabulary as if it were governed, and a term nobody
//! defined is a claim nobody can defend.

use core::fmt;

use crate::replen_labels::entry::Status;
use crate::replen_labels::key::Key;

/// The code a label refusal carries, from `docs/errors.md`.
pub const CODE: &str = "label.invalid";

/// What a canonical entry is missing.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Missing {
    /// No definition was given.
    Definition,
    /// Fewer than two examples were given.
    Examples {
        /// How many were given.
        have: usize,
        /// How many a canonical label needs.
        need: usize,
    },
}

impl fmt::Display for Missing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Definition => f.write_str("it has no definition"),
            Self::Examples { have, need } => write!(
                f,
                "it has {have} example{}; a canonical label needs at least {need}",
                if *have == 1 { "" } else { "s" }
            ),
        }
    }
}

/// Why a label was refused, an entry was not created, or a merge did not run.
#[derive(Debug)]
pub enum LabelError {
    /// A model-facing value named a core facet.
    ///
    /// This is the explanation a model receives. It is not the boundary: the
    /// model-facing type cannot hold a facet at all, so the only way to see
    /// this variant is to hand the model path a *string* that spells one.
    ProtectedFacet {
        /// The facet as written.
        found: String,
    },
    /// A key is not one of the eight core facets, the four curated keys, or
    /// `tag`.
    UnknownKey {
        /// The key as written.
        found: String,
    },
    /// A term name, key or value is not spelled the way the format requires.
    InvalidName {
        /// What was written.
        found: String,
        /// Why it was refused, in one clause.
        reason: &'static str,
    },
    /// A required field is empty.
    Empty {
        /// The field's name.
        field: &'static str,
    },
    /// No registered term has this name.
    UnknownTerm {
        /// The full name, `key/value`.
        name: String,
    },
    /// A term is already registered under this exact name.
    AlreadyDefined {
        /// The full name, `key/value`.
        name: String,
        /// The id it already has.
        id: crate::replen_labels::entry::TermId,
    },
    /// Another term of the same key already owns this value or alias.
    Duplicate {
        /// The full name the value or alias belongs to.
        name: String,
        /// The id it already has.
        id: crate::replen_labels::entry::TermId,
    },
    /// A term cannot be canonical, because it has not earned it.
    InvalidCanonical {
        /// The full name, `key/value`.
        name: String,
        /// What is missing.
        missing: Missing,
    },
    /// A status change that the lifecycle does not allow.
    Status {
        /// The full name, `key/value`.
        name: String,
        /// The status it had.
        had: Status,
        /// The status it was asked to take.
        wanted: Status,
    },
    /// Two entries of one key disagree about a property of the key.
    KeyConflict {
        /// The key.
        key: Key,
        /// The field they disagree about.
        field: &'static str,
        /// What the key already declared.
        had: String,
        /// What this entry declares.
        found: String,
    },
    /// A parent or replacement edge that joins two different keys.
    ///
    /// An edge lives inside one layer: a category's parent is a category, and a
    /// category is not replaced by a domain. A cross-key edge would make the
    /// hierarchy a graph of everything, which is the one thing a controlled
    /// vocabulary must not be.
    KeyMismatch {
        /// The term that declared the edge.
        name: String,
        /// The term the edge points at.
        other: String,
        /// The edge: `parent`, `replaced_by` or `merge`.
        edge: &'static str,
    },
    /// A term names a parent that is not registered.
    UnknownParent {
        /// The full name, `key/value`.
        name: String,
        /// The parent as written.
        parent: String,
    },
    /// A parent or replacement edge would close a cycle.
    Cycle {
        /// The full name, `key/value`.
        name: String,
        /// The edge that closes it: `parent` or `replaced_by`.
        edge: &'static str,
    },
    /// A term is retired, so it cannot be assigned or promoted.
    Retired {
        /// The full name, `key/value`.
        name: String,
        /// The replacement, when there is one.
        replaced_by: Option<String>,
    },
    /// A merge cannot run.
    Merge {
        /// The term merged away.
        from: String,
        /// The term merged into.
        into: String,
        /// Why not, in one clause.
        reason: &'static str,
    },
    /// A confidence is outside `0..=1000` permille.
    Confidence {
        /// The value as written.
        permille: u16,
    },
    /// A model choice named a key the assignment cycle does not judge.
    ///
    /// The three judged facets are `category`, `domain` and `subsystem`. A
    /// `doc_kind` is curated but not judged here, and a `tag` is the open layer
    /// a model creates directly. Neither is an assignment this cycle may make.
    NotJudged {
        /// The key the choice named.
        key: Key,
    },
    /// A score a candidate carried is not a number in `[0, 1]`.
    Score {
        /// The value as written.
        value: f64,
    },
    /// A proposal's candidate list is not bounded the way the suggester is.
    Palette {
        /// Why the list was refused, in one clause.
        reason: &'static str,
    },
    /// A line of a registry file is not valid in the format's TOML subset.
    Syntax {
        /// The one-based line.
        line: usize,
        /// The parser's message.
        message: String,
    },
    /// A line of a registry file is valid syntax but outside the subset the
    /// registry understands.
    Unsupported {
        /// The one-based line.
        line: usize,
        /// What was found, and what the format accepts instead.
        message: String,
    },
    /// The graph refused a row built from a term.
    Graph {
        /// The refusal, which names the row.
        source: crate::replen_graph::GraphError,
    },
}

impl LabelError {
    /// The stable, machine-readable code.
    ///
    /// The model branches on this and never on [`Display`](fmt::Display).
    #[must_use]
    pub const fn code(&self) -> &'static str {
        CODE
    }

    /// The error class, as `docs/errors.md` defines it.
    #[must_use]
    pub const fn class(&self) -> &'static str {
        "terminal"
    }

    /// The core facet a model-facing value tried to name, when that is why.
    ///
    /// A caller uses this to report the refusal to the model without parsing
    /// the message.
    #[must_use]
    pub fn protected_facet(&self) -> Option<&str> {
        match self {
            Self::ProtectedFacet { found } => Some(found),
            _ => None,
        }
    }
}

impl fmt::Display for LabelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ProtectedFacet { found } => write!(
                f,
                "`{found}` is a core facet: it is derived or set by a human, and a model \
                 cannot assign it"
            ),
            Self::UnknownKey { found } => write!(
                f,
                "`{found}` is not a key: a key is one of the eight core facets, one of \
                 category, domain, subsystem or doc_kind, or `tag`"
            ),
            Self::InvalidName { found, reason } => write!(f, "`{found}` is not a name: {reason}"),
            Self::Empty { field } => write!(f, "the {field} is empty"),
            Self::UnknownTerm { name } => write!(
                f,
                "`{name}` is not a registered term: propose it, or select from the candidates"
            ),
            Self::AlreadyDefined { name, id } => {
                write!(f, "`{name}` is already defined as term {}", id.value())
            }
            Self::Duplicate { name, id } => write!(
                f,
                "the value belongs to `{name}` (term {}): a duplicate becomes an alias, never a \
                 second label",
                id.value()
            ),
            Self::InvalidCanonical { name, missing } => {
                write!(f, "`{name}` cannot be canonical: {missing}")
            }
            Self::Status { name, had, wanted } => {
                write!(f, "`{name}` is {had} and cannot become {wanted}")
            }
            Self::KeyConflict {
                key,
                field,
                had,
                found,
            } => write!(
                f,
                "the key `{key}` already declares `{field} = {had}`, so an entry cannot declare \
                 `{field} = {found}`: {field} belongs to the key"
            ),
            Self::UnknownParent { name, parent } => {
                write!(
                    f,
                    "`{name}` names the parent `{parent}`, which is not registered"
                )
            }
            Self::KeyMismatch { name, other, edge } => write!(
                f,
                "`{name}` and `{other}` belong to different keys, so no `{edge}` edge can join \
                 them: an edge lives inside one layer"
            ),
            Self::Cycle { name, edge } => write!(
                f,
                "`{name}` would close a `{edge}` cycle: an edge is a link, and a link back to \
                 itself is not a hierarchy"
            ),
            Self::Retired { name, replaced_by } => match replaced_by {
                Some(replacement) => write!(f, "`{name}` is retired: use `{replacement}`"),
                None => write!(f, "`{name}` is retired and has no replacement"),
            },
            Self::Merge { from, into, reason } => {
                write!(f, "cannot merge `{from}` into `{into}`: {reason}")
            }
            Self::Confidence { permille } => write!(
                f,
                "confidence {permille} is outside 0..=1000 permille: a confidence is a fraction \
                 of a whole"
            ),
            Self::NotJudged { key } => write!(
                f,
                "`{key}` is not a judged facet: a model may answer for category, domain or \
                 subsystem, and nothing else"
            ),
            Self::Score { value } => write!(
                f,
                "candidate score {value} is outside 0..=1: a score is the suggester's own \
                 fraction, not a count"
            ),
            Self::Palette { reason } => {
                write!(f, "the proposal's palette is not bounded: {reason}")
            }
            Self::Syntax { line, message } | Self::Unsupported { line, message } => {
                write!(f, "line {line}: {message}")
            }
            Self::Graph { source } => write!(f, "{source}"),
        }
    }
}

impl std::error::Error for LabelError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Graph { source } => Some(source),
            _ => None,
        }
    }
}
