//! The staleness vocabulary, and the one comparison that decides it.
//!
//! The three states are the coverage compiler's words, spelled the same way:
//! `current`, `version-mismatch`, `symbol-absent`. `unavailable` is the fourth
//! answer, for a package with no document at all; it is a package-level outcome
//! with a reason, not a guess about a row.
//!
//! # The precedence is part of the rule
//!
//! A version mismatch is decided **first**. If the document came from a version
//! other than the pin, a missing symbol says nothing: the symbol may be absent
//! from that version and present in the pinned one. Reporting `symbol-absent`
//! there would be a claim about a document nobody read. So the classifier is
//! ordered, and the order is asserted by a test rather than left to the reader.

use serde::{Deserialize, Serialize};

/// The staleness of one documented item.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Status {
    /// The document came from the pinned version.
    Current,
    /// The document came from another version; the row carries both.
    VersionMismatch,
    /// The versions agree and the symbol is not in the document.
    SymbolAbsent,
    /// No document was obtained, so there is nothing to compare. Carried by a
    /// package entry with a reason, never by a row.
    Unavailable,
}

impl Status {
    /// Every state, in the order the coverage compiler lists them.
    pub const ALL: &'static [Self] = &[
        Self::Current,
        Self::VersionMismatch,
        Self::SymbolAbsent,
        Self::Unavailable,
    ];

    /// The text stored in the index and compared by a caller.
    #[must_use]
    pub const fn tag(self) -> &'static str {
        match self {
            Self::Current => "current",
            Self::VersionMismatch => "version-mismatch",
            Self::SymbolAbsent => "symbol-absent",
            Self::Unavailable => "unavailable",
        }
    }

    /// Read a tag back, refusing one this crate does not write.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|status| status.tag() == text)
    }

    /// Classify one item from the two versions and whether the symbol is in the
    /// document.
    ///
    /// `present` is only consulted when the versions agree; see the module
    /// header for why.
    #[must_use]
    pub fn classify(documented: &str, pinned: &str, presence: Presence) -> Self {
        if documented != pinned {
            Self::VersionMismatch
        } else if matches!(presence, Presence::Present) {
            Self::Current
        } else {
            Self::SymbolAbsent
        }
    }
}

/// Whether a documented symbol is present in the document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Presence {
    /// The symbol is present.
    Present,
    /// The symbol is absent from the document.
    Absent,
}

impl std::fmt::Display for Status {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.tag())
    }
}
