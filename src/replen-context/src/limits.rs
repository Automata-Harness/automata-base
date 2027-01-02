//! The sections a request is made of, and the budget each one gets.
//!
//! # The order is the stability order
//!
//! [`SectionKind::ALL`] is the order sections are rendered and allocated in,
//! and it is ordered by how long each one stays the same, not by how important
//! it is:
//!
//! | # | section | changes |
//! |---|---|---|
//! | 1 | system | when the operator edits the instructions |
//! | 2 | tool docs | when the tool surface changes |
//! | 3 | repl module prompts | when a REPL module set changes |
//! | 4 | skills catalog | when a skill is installed |
//! | 5 | plan summary | when the plan moves |
//! | 6 | retrieval | every turn, sometimes |
//! | 7 | activated skills | when a skill activates |
//! | 8 | history | every turn, by appending |
//! | 9 | tool results | every turn |
//! | 10 | artifacts | every turn |
//! | 11 | context | when the model shows a context part |
//!
//! That is `SPEC.md` section 6 mechanism 5, "stable prefix ordering and
//! per-provider cache markers", expressed as the order of an array. A section
//! that moved one place earlier in *this* list would be allocated before the
//! section above it, which is the order that decides who spends a tight pool;
//! it is not the order the messages are assembled in.
//!
//! The assembly order is the compiler's: the stable five, then the transcript
//! (`history` and `tool results`), then the volatile tail (`retrieval`,
//! `activated skills`, `context` and `artifacts`). The transcript has to follow the stable
//! prefix directly, because it is the part every turn extends and a boundary
//! after its last message is what turns a cache write on one turn into a read on
//! the next. Retrieval, the activated bodies and artifacts change every turn, so
//! they belong after it: placed before, the longest common prefix between two
//! turns would end at the first of them. Allocation deliberately keeps this list
//! rather than the assembly order, so reordering the messages for the cache does
//! not change what the budget does to a tight request.
//!
//! # A share is a ceiling, the pool is the budget
//!
//! Every section has a share, and no section may exceed it even when the pool
//! has room: "no section can grow without a budget" is a claim about the
//! section, not only about the request. The pool is what the whole request may
//! cost, and a section's share may exceed the pool's remainder, in which case
//! the pool binds.
//!
//! The two bounds explain every cut in a report, and [`crate::replen_context::SectionReport`]
//! carries both numbers so a reader never has to work out which one applied.
//!
//! # The shares are the priority; the order decides only the last of the pool
//!
//! Optional sections are allocated in [`SectionKind::ALL`] order, which is the
//! stability order rather than the assembly order. That order matters only when
//! the pool is smaller than the sum of the shares, and it is not the priority
//! mechanism: the shares are. An operator who wants retrieval to lose first
//! lowers its share, and the report names the share when a cut happens. A
//! second order, written down as priority, would be a second answer to "what
//! matters most" that no test measures.
//!
//! # Required sections
//!
//! Two sections are required by default: the system prompt and the current
//! turn's tool results. Neither can be cut into a valid request - a system
//! prompt truncated mid-sentence is not the instructions, and a tool result
//! truncated mid-line is not the answer the model asked for - so a required
//! section that does not fit is [`crate::replen_context::ContextError::DoesNotFit`] rather than
//! a cut. The repair is compaction (`P1.7`), which is a caller's decision about
//! what to forget, not a budget's decision about where to stop reading.

use crate::replen_context::error::ContextError;
use crate::replen_context::tokens::Tokens;

/// One part of a request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SectionKind {
    /// The operator's instructions.
    System,
    /// What the model may call, as a name and one line each.
    Tools,
    /// The activated REPL modules' hand-written prompts, one per namespace.
    Repl,
    /// The installed skills, as a name and one line each.
    Skills,
    /// Where the work stands, in the plan's words.
    Plan,
    /// Code and prose retrieved for this turn.
    Retrieval,
    /// The bodies of the skills this turn activated.
    ///
    /// A skill's level-1 line is the catalog (`skills`), which every turn
    /// carries; the body is disclosed only when a description, `/skill`,
    /// task-name or manual trigger activates it, and it is per-turn material
    /// like retrieval. It is here rather than in `system` because a body that
    /// changed the system message would move the stable prefix and miss the
    /// cache on every activating turn.
    Activated,
    /// The conversation so far.
    History,
    /// What the tools answered this turn.
    ToolResults,
    /// File slices the agent asked for with `out(n)`.
    Artifacts,
    /// Parts a cell added with `show(..., to=Target.CONTEXT)`.
    Context,
}

impl SectionKind {
    /// How many sections a request has.
    ///
    /// The length of [`SectionKind::ALL`], named once so the arrays that index
    /// by [`SectionKind::index`] cannot disagree with it.
    pub const COUNT: usize = 11;

    /// Every section, in the order they are rendered and allocated.
    ///
    /// The order is the stability order documented at the top of this module,
    /// and it is the order of allocation. It is *not* the order the messages are
    /// assembled in: the compiler puts the transcript after the stable five and
    /// the volatile tail last, which is the order the cache needs. Allocation
    /// keeps this list so the budget arithmetic does not move when the cache
    /// order does.
    pub const ALL: [Self; Self::COUNT] = [
        Self::System,
        Self::Tools,
        Self::Repl,
        Self::Skills,
        Self::Plan,
        Self::Retrieval,
        Self::Activated,
        Self::History,
        Self::ToolResults,
        Self::Artifacts,
        Self::Context,
    ];

    /// The name a header line and a report use.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Tools => "tools",
            Self::Repl => "repl",
            Self::Skills => "skills",
            Self::Plan => "plan",
            Self::Retrieval => "retrieval",
            Self::Activated => "activated skills",
            Self::History => "history",
            Self::ToolResults => "tool results",
            Self::Artifacts => "artifacts",
            Self::Context => "context",
        }
    }

    /// Where this section sits in [`SectionKind::ALL`].
    #[must_use]
    pub const fn index(self) -> usize {
        match self {
            Self::System => 0,
            Self::Tools => 1,
            Self::Repl => 2,
            Self::Skills => 3,
            Self::Plan => 4,
            Self::Retrieval => 5,
            Self::Activated => 6,
            Self::History => 7,
            Self::ToolResults => 8,
            Self::Artifacts => 9,
            Self::Context => 10,
        }
    }

    /// Whether the section carries data rather than instructions.
    ///
    /// Data is fenced and indented so that nothing inside it can look like a
    /// header, a role tag or a marker. Instructions are not fenced: they are
    /// the operator's words and the operator may format them.
    ///
    /// An activated body is a skill's instructions, but it arrives through the
    /// volatile tail and is fenced with the rest of that tail: one fence, one
    /// rule, so the tail is uniform and no section can open a header.
    #[must_use]
    pub const fn is_data(self) -> bool {
        matches!(
            self,
            Self::Retrieval | Self::Activated | Self::Artifacts | Self::Context
        )
    }
}

impl std::fmt::Display for SectionKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.label())
    }
}

/// What a section does when it does not fit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OverflowPolicy {
    /// Keep the beginning, cut the tail.
    ///
    /// The right policy for content whose order carries meaning: the oldest
    /// history is the least relevant, and a retrieval list is ranked, so its
    /// tail is what a budget should lose first.
    Truncate,
    /// Reduce every entry to its first line, then fit what is left.
    ///
    /// Provenance survives a tight budget and the bodies do not: a reader
    /// learns that nine items were retrieved and which, without reading them.
    Summarize,
    /// Include whole entries or none.
    ///
    /// The right policy for content that is meaningless cut in half. A file
    /// slice that ends mid-function is not a smaller file slice, it is a wrong
    /// one, and `out(n)` can ask again for a range that fits.
    Drop,
}

impl OverflowPolicy {
    /// The word a report uses for it.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Truncate => "truncate",
            Self::Summarize => "summarize",
            Self::Drop => "drop",
        }
    }
}

impl std::fmt::Display for OverflowPolicy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.label())
    }
}

/// How one section is bounded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SectionLimit {
    /// The most this section may occupy, even when the pool has room.
    pub share: Tokens,
    /// What to do when it does not fit.
    pub policy: OverflowPolicy,
    /// Whether a cut is a refusal rather than an outcome.
    pub required: bool,
}

impl SectionLimit {
    /// A bounded, optional section.
    #[must_use]
    pub const fn new(share: u64, policy: OverflowPolicy) -> Self {
        Self {
            share: Tokens::new(share),
            policy,
            required: false,
        }
    }

    /// The same section, required.
    ///
    /// A required section that does not fit is refused, so its share must be
    /// large enough for it and its policy never applies. The policy is kept
    /// rather than removed because a limit is data and a `required` flag that
    /// silently erased its neighbour would make the struct's shape depend on
    /// one field's value.
    #[must_use]
    pub const fn required(self) -> Self {
        Self {
            required: true,
            ..self
        }
    }
}

/// The request budget and every section's share of it.
///
/// # The default
///
/// [`Limits::default`] is a starting point, not a measurement: 120k tokens for
/// the request, with shares that add up to more than that so the pool binds and
/// sections are cut rather than the request growing. The numbers follow
/// `SPEC.md` section 6 - retrieval is the largest single section because
/// mechanism 10 spends tokens on symbols and excerpts instead of whole files,
/// and the skills catalog is small because mechanism 12 keeps it to a name and
/// a description.
///
/// A deployment changes these in the workspace configuration under the marker (layer 1 of
/// `SPEC.md`
/// section 5); the type is data so that a settings layer can carry it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    total: Tokens,
    sections: [SectionLimit; SectionKind::COUNT],
}

/// The request budget the crate ships with.
pub const DEFAULT_TOTAL: Tokens = Tokens::new(120_000);

impl Default for Limits {
    fn default() -> Self {
        let mut sections = [SectionLimit::new(1, OverflowPolicy::Truncate); SectionKind::COUNT];
        sections[SectionKind::System.index()] =
            SectionLimit::new(8_000, OverflowPolicy::Truncate).required();
        sections[SectionKind::Tools.index()] = SectionLimit::new(6_000, OverflowPolicy::Truncate);
        sections[SectionKind::Repl.index()] = SectionLimit::new(16_000, OverflowPolicy::Drop);
        sections[SectionKind::Skills.index()] = SectionLimit::new(4_000, OverflowPolicy::Truncate);
        sections[SectionKind::Plan.index()] = SectionLimit::new(6_000, OverflowPolicy::Truncate);
        sections[SectionKind::Retrieval.index()] =
            SectionLimit::new(30_000, OverflowPolicy::Summarize);
        // The activated bodies are the one part a budget must not cut: an
        // activation is a request for the body, so it is dropped whole and
        // reported rather than truncated mid-instruction.
        sections[SectionKind::Activated.index()] = SectionLimit::new(20_000, OverflowPolicy::Drop);
        sections[SectionKind::History.index()] =
            SectionLimit::new(50_000, OverflowPolicy::Truncate);
        sections[SectionKind::ToolResults.index()] =
            SectionLimit::new(40_000, OverflowPolicy::Truncate).required();
        sections[SectionKind::Artifacts.index()] = SectionLimit::new(20_000, OverflowPolicy::Drop);
        // Context parts are whole entries by nature: a scratch value cut in
        // half is a wrong value, so the section drops whole blocks and prefers
        // evicting the oldest unpinned ones.
        sections[SectionKind::Context.index()] = SectionLimit::new(20_000, OverflowPolicy::Drop);
        Self {
            total: DEFAULT_TOTAL,
            sections,
        }
    }
}

impl Limits {
    /// The default shares under a different total.
    #[must_use]
    pub fn with_total(total: Tokens) -> Self {
        Self {
            total,
            ..Self::default()
        }
    }

    /// A budget with every section named explicitly.
    #[must_use]
    pub const fn explicit(total: Tokens, sections: [SectionLimit; SectionKind::COUNT]) -> Self {
        Self { total, sections }
    }

    /// The same budget with one section replaced.
    #[must_use]
    pub const fn with_section(mut self, kind: SectionKind, limit: SectionLimit) -> Self {
        self.sections[kind.index()] = limit;
        self
    }

    /// The whole request's budget.
    #[must_use]
    pub const fn total(&self) -> Tokens {
        self.total
    }

    /// One section's limit.
    #[must_use]
    pub const fn section(&self, kind: SectionKind) -> SectionLimit {
        self.sections[kind.index()]
    }

    /// The shares, in [`SectionKind::ALL`] order.
    #[must_use]
    pub const fn sections(&self) -> &[SectionLimit; SectionKind::COUNT] {
        &self.sections
    }

    /// Refuse a budget that could never produce a request.
    ///
    /// Two refusals: a zero total, which admits nothing, and a required section
    /// with a zero share, which can never be included. Both are configuration
    /// mistakes and both are cheaper to answer here than at compile time.
    ///
    /// # Errors
    ///
    /// [`ContextError::ZeroBudget`] when the total is zero, and
    /// [`ContextError::ZeroShare`] when a required section's share is zero.
    pub fn validate(&self) -> Result<(), ContextError> {
        if self.total.is_zero() {
            return Err(ContextError::ZeroBudget);
        }
        for kind in SectionKind::ALL {
            let limit = self.section(kind);
            if limit.required && limit.share.is_zero() {
                return Err(ContextError::ZeroShare { kind });
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_section_order_is_the_stability_order() {
        // The order is what keeps the cached prefix stable, so it is asserted
        // rather than trusted: a section that moved would still compile.
        let labels: Vec<&str> = SectionKind::ALL.iter().map(|kind| kind.label()).collect();
        assert_eq!(
            labels,
            vec![
                "system",
                "tools",
                "repl",
                "skills",
                "plan",
                "retrieval",
                "activated skills",
                "history",
                "tool results",
                "artifacts",
                "context"
            ]
        );
    }

    #[test]
    fn index_matches_the_position_in_all() {
        for (position, kind) in SectionKind::ALL.iter().enumerate() {
            assert_eq!(kind.index(), position, "{kind} is in the wrong slot");
        }
    }

    #[test]
    fn the_default_budget_is_valid() {
        assert_eq!(Limits::default().validate(), Ok(()));
    }

    #[test]
    fn the_default_shares_exceed_the_pool() {
        // The pool is meant to bind: a default whose shares fit inside it would
        // never cut anything, and the cut path would be untested in practice.
        let sum: u64 = Limits::default()
            .sections()
            .iter()
            .map(|limit| limit.share.get())
            .sum();
        assert!(sum > Limits::default().total().get());
    }

    #[test]
    fn a_zero_budget_is_refused() {
        assert_eq!(
            Limits::with_total(Tokens::ZERO).validate(),
            Err(ContextError::ZeroBudget)
        );
    }

    #[test]
    fn a_required_section_with_no_share_is_refused() {
        let limits = Limits::default().with_section(
            SectionKind::System,
            SectionLimit::new(0, OverflowPolicy::Truncate).required(),
        );
        assert_eq!(
            limits.validate(),
            Err(ContextError::ZeroShare {
                kind: SectionKind::System
            })
        );
    }

    #[test]
    fn data_sections_are_the_fenced_ones() {
        let data: Vec<SectionKind> = SectionKind::ALL
            .into_iter()
            .filter(|kind| kind.is_data())
            .collect();
        assert_eq!(
            data,
            vec![
                SectionKind::Retrieval,
                SectionKind::Activated,
                SectionKind::Artifacts,
                SectionKind::Context
            ]
        );
    }
}
