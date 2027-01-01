//! What a compile did, in a form a caller can act on.
//!
//! # A cut is reported, never silent
//!
//! The one thing this module exists to prevent is a request that is quietly
//! smaller than the caller thinks. `P1.6`'s review checklist says a section
//! that does not fit is *reported*; [`PassReport`](crate::replen_index::PassReport) in
//! the indexer says the same thing about a file the extractor refused, and for
//! the same reason: a loss nobody can see is a loss nobody can fix.
//!
//! So every section gets a [`SectionReport`] whether it was cut or not, and the
//! ones that lost something say three things: which section, which policy was
//! configured, and which policy actually ran. The last one is not decoration -
//! a `summarize` policy over a list of messages cannot summarise a message
//! without changing what the model said, so it drops whole messages and says
//! so. A report that printed only the configured policy would describe a plan
//! rather than an outcome.
//!
//! # The numbers are the bytes
//!
//! `allowance` is what the pool left for the section after the sections before
//! it, `share` is the section's own ceiling, and `used` is what it actually
//! spent. For a section that rendered lines, `used` is exactly
//! [`Meter::text`](crate::replen_context::Meter::text) of the lines it emitted, so a reader can
//! add the sections up and get the request's cost. `tests/budget.rs` holds the
//! report to that arithmetic.

use std::fmt;

use crate::replen_context::limits::{OverflowPolicy, SectionKind};
use crate::replen_context::tokens::Tokens;

/// Why a section contributed nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropReason {
    /// The section's own share is zero, so its limit refused it before the pool
    /// was consulted.
    NoShare,
    /// The pool, or the section's own share, was too small even for its header.
    NoRoom,
}

impl DropReason {
    /// The word a report uses for it.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::NoShare => "no share",
            Self::NoRoom => "no room",
        }
    }
}

/// What became of one section.
///
/// `kept` and `dropped` count the section's own units: blocks of lines for a
/// rendered section, messages for the transcript and the tool results. A block
/// is one tool doc, one skill, one retrieved item, one artifact, or the whole
/// body of a text section.
///
/// A section is never both cut and summarized: [`Outcome::Summarized`] means the
/// tail was reduced, [`Outcome::Cut`] means blocks were dropped whole.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Everything the section was given was included.
    Fitted,
    /// The section was cut and the cut was at a boundary.
    ///
    /// `lines_withheld` is every line the section did not emit: the rest of a
    /// block that was cut inside, plus every block after it, or the lines of
    /// every message that was dropped. `Drop` never cuts inside a block, so its
    /// withheld lines are exactly the dropped blocks'. A message is never cut
    /// inside either, so a message section's withheld lines are whole messages'.
    Cut {
        /// Blocks with at least one line included.
        kept: usize,
        /// Blocks with nothing included.
        dropped: usize,
        /// Lines the section did not emit.
        lines_withheld: usize,
    },
    /// The section kept whole blocks while they fitted and reduced the rest to
    /// their first line.
    Summarized {
        /// How many blocks were reduced to their first line.
        blocks: usize,
        /// How many blocks are represented in the request, whole or reduced.
        kept: usize,
        /// How many blocks are not represented at all.
        dropped: usize,
    },
    /// Nothing was included.
    Dropped(DropReason),
    /// There was nothing to include.
    Empty,
}

impl Outcome {
    /// Whether the section lost anything.
    #[must_use]
    pub const fn lost(self) -> bool {
        matches!(
            self,
            Self::Cut { .. } | Self::Summarized { .. } | Self::Dropped(_)
        )
    }
}

impl fmt::Display for Outcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Fitted => f.write_str("fitted"),
            Self::Cut {
                kept,
                dropped,
                lines_withheld,
            } => write!(
                f,
                "cut: kept {kept}, dropped {dropped}, {lines_withheld} lines withheld"
            ),
            Self::Summarized {
                blocks,
                kept,
                dropped,
            } => write!(
                f,
                "summarized {blocks} blocks: kept {kept}, dropped {dropped}"
            ),
            Self::Dropped(reason) => write!(f, "dropped: {}", reason.label()),
            Self::Empty => f.write_str("empty"),
        }
    }
}

/// One section, and what the budget did to it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SectionReport {
    /// Which section.
    pub kind: SectionKind,
    /// The policy the limits configured.
    pub policy: OverflowPolicy,
    /// The policy that actually ran, when the section lost something.
    ///
    /// `None` means nothing was cut, so no policy was applied. `Some` is what a
    /// caller reads to explain a loss, and it can differ from [`Self::policy`]:
    /// a message section cannot be summarised without changing what the model
    /// said, so `summarize` there drops whole messages and reports `drop`.
    pub applied: Option<OverflowPolicy>,
    /// Whether a cut here would have been a refusal.
    pub required: bool,
    /// The section's own ceiling.
    pub share: Tokens,
    /// What the pool left for it once the sections before it were placed.
    pub allowance: Tokens,
    /// What it actually cost.
    pub used: Tokens,
    /// SHA-256 of the section content that was sent, as lowercase hex.
    ///
    /// Empty when the section sent nothing. For message sections the digest
    /// covers the message texts in order; for line sections it covers the
    /// rendered text exactly.
    pub digest: String,
    /// What became of it.
    pub outcome: Outcome,
}

impl SectionReport {
    /// Whether this section lost content.
    #[must_use]
    pub const fn lost(&self) -> bool {
        self.outcome.lost()
    }
}

impl fmt::Display for SectionReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}: policy {}, share {}, allowance {}, used {}, {}",
            self.kind, self.policy, self.share, self.allowance, self.used, self.outcome
        )?;
        if let Some(applied) = self.applied {
            write!(f, ", applied {applied}")?;
        }
        Ok(())
    }
}

/// One REPL module prompt, and whether it reached the request.
///
/// The REPL section is fitted as a whole, so the entries in this list share
/// one inclusion decision. The per-module entries make that decision visible
/// by name instead of leaving an operator to infer it from the section.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModuleReport {
    /// The module namespace, such as `ai.fs`.
    pub namespace: String,
    /// Estimated tokens in this module's prompt text.
    pub tokens: Tokens,
    /// SHA-256 of the module's normalised prompt text, as lowercase hex.
    pub digest: String,
    /// Whether the module prompt was part of the request that was sent.
    pub included: bool,
}

/// The whole compile, section by section.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompileReport {
    /// The request's budget.
    pub total: Tokens,
    /// What the request costs: the sum of every section's `used`.
    pub used: Tokens,
    /// One report per section, in [`SectionKind::ALL`] order.
    pub sections: Vec<SectionReport>,
    /// One entry per REPL module prompt, in rendered order.
    pub modules: Vec<ModuleReport>,
    /// How many cache boundaries the request carries.
    pub breakpoints: usize,
}

impl CompileReport {
    /// One section's report.
    ///
    /// # Panics
    ///
    /// Never in practice: a report carries one entry per section, in
    /// [`SectionKind::ALL`] order, because [`crate::replen_context::Compiler`] builds it from
    /// that list. The index is a [`SectionKind`], so it is always in range.
    #[must_use]
    pub fn section(&self, kind: SectionKind) -> &SectionReport {
        &self.sections[kind.index()]
    }

    /// What the budget has left.
    #[must_use]
    pub const fn remaining(&self) -> Tokens {
        self.total.saturating_sub(self.used)
    }

    /// Whether every section fitted.
    pub fn fits(&self) -> bool {
        !self.sections.iter().any(SectionReport::lost)
    }

    /// The sections that lost content, in request order.
    pub fn cut(&self) -> impl Iterator<Item = &SectionReport> {
        self.sections.iter().filter(|section| section.lost())
    }
}

impl fmt::Display for CompileReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let cut = self.cut().count();
        write!(
            f,
            "context: {} of {} tokens used, {} left, {} sections, {} breakpoint{}, {} cut",
            self.used,
            self.total,
            self.remaining(),
            self.sections.len(),
            self.breakpoints,
            if self.breakpoints == 1 { "" } else { "s" },
            cut
        )?;
        for section in self.cut() {
            write!(f, "\n  {section}")?;
        }
        Ok(())
    }
}
