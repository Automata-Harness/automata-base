//! What a session's requests cost, section by section.
//!
//! One [`CompileReport`] answers "what did this request cost": its `used` is the
//! sum of the sections and exactly the meter's count of the bytes it emitted.
//! A session is many requests, so the question the owner's "total context size
//! of the REPL session" asks is a fold over those reports, and [`ContextUsage`]
//! is that fold: the budgets, the spend and the sections summed over every
//! request the session compiled.
//!
//! # A sum is not a second measurement
//!
//! Every number here is the compiler's own. A section's `used` and `share` are
//! the [`SectionReport`]'s values added over the requests that carried it, and
//! the total `used` is [`CompileReport::used`] added the same way - so the
//! section sums add back up to the total, which `tests/usage.rs` asserts. The
//! fold reads no clock and no configuration beyond the reports it is given: the
//! same reports produce the same usage however long after the run it is read.
//!
//! # An absent request is zero, not unknown
//!
//! A session with no compiled request made no request: its usage is `0` calls,
//! `0` budget and `0` per section, which is a real zero rather than a missing
//! measurement. Every one of [`SectionKind::ALL`] is present in the fold, in
//! that order, so a renderer never has to ask whether a section is missing. A
//! *field* the compiler cannot report is a different case and is not invented
//! here: the sections carry only values every [`CompileReport`] carries.
//!
//! # Which section ate the window
//!
//! The session says it two ways, and both are needed. `used` is the tokens the
//! section actually spent over the session, so the largest `used` names the
//! biggest consumer. `share` is the ceiling it was offered over the same
//! requests, so `used / share` says whether that spend was the section
//! saturating its allowance or just being the one with content. A section that
//! was cut still reports the bytes it kept, not the bytes it wanted: the cut is
//! in the [`SectionReport`]'s `outcome`, and this fold does not restate it as a
//! number.
//!
//! # What this is not
//!
//! It is not the provider's token count. [`Tokens`] is the compiler's pre-flight
//! bound (`tokens.rs` says why), so a session's `used` is what the compiler
//! spent against its budget, not what the provider billed; `replen-telemetry`'s
//! cost report answers the latter. It is also not a second log: the reports it
//! folds are the ones [`crate::replen_context::CompileReport`] already returns, and nothing here
//! writes a new event.

use crate::replen_context::limits::SectionKind;
use crate::replen_context::report::CompileReport;
use crate::replen_context::tokens::Tokens;

/// One section's spend over every request a session compiled.
///
/// `share` and `used` are sums, not the last request's values: a session of ten
/// requests offered retrieval 30k tokens each has a 300k share here, and a
/// section that spent 280k of it took 93% of what it was allowed. Summing both
/// keeps the ratio meaningful; taking the last request's share beside a summed
/// spend would mix two different questions in one row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SectionUsage {
    /// Which section these numbers describe.
    pub kind: SectionKind,
    /// How many of the session's requests carried this section.
    ///
    /// Every [`CompileReport`] carries one entry per section, so this equals the
    /// session's call count for every section today. It is kept because it is
    /// the count the sums were taken over, and a report that ever omitted a
    /// section would make the difference visible rather than silent.
    pub calls: u64,
    /// The section's ceilings, summed over those requests.
    pub share: Tokens,
    /// What the section actually spent, summed.
    pub used: Tokens,
}

/// The session's compiled requests, summed.
///
/// Every one of [`SectionKind::ALL`] is present, in that order. An empty session
/// is `0` calls and zeroes, not an empty vector and not an unknown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContextUsage {
    calls: u64,
    budget: Tokens,
    used: Tokens,
    sections: [SectionUsage; SectionKind::COUNT],
}

impl ContextUsage {
    /// Fold a session's compile reports into its totals.
    ///
    /// The slice is read in order and nothing else is consulted. `reports` is a
    /// slice of references because the caller owns the reports - `replen-agent`'s
    /// run record keeps one per call, and cloning them to ask their totals would
    /// copy every section of every request.
    #[must_use]
    pub fn project(reports: &[&CompileReport]) -> Self {
        let calls = u64::try_from(reports.len()).unwrap_or(u64::MAX);
        let mut budget = Tokens::ZERO;
        let mut used = Tokens::ZERO;
        let mut sections = SectionKind::ALL.map(|kind| SectionUsage {
            kind,
            calls: 0,
            share: Tokens::ZERO,
            used: Tokens::ZERO,
        });

        for report in reports {
            budget = budget + report.total;
            used = used + report.used;
            for section in &mut sections {
                let reported = report.section(section.kind);
                section.calls = section.calls.saturating_add(1);
                section.share = section.share + reported.share;
                section.used = section.used + reported.used;
            }
        }

        Self {
            calls,
            budget,
            used,
            sections,
        }
    }

    /// How many requests the session compiled.
    #[must_use]
    pub const fn calls(&self) -> u64 {
        self.calls
    }

    /// The request budgets, summed over the session.
    #[must_use]
    pub const fn budget(&self) -> Tokens {
        self.budget
    }

    /// What the requests spent, summed: the session's total context.
    #[must_use]
    pub const fn used(&self) -> Tokens {
        self.used
    }

    /// What the budgets left unused, summed.
    ///
    /// Saturating per the whole session rather than per request: a request that
    /// overran cannot happen - the compiler respects its budget - so this is the
    /// sum of the remainders.
    #[must_use]
    pub const fn remaining(&self) -> Tokens {
        self.budget.saturating_sub(self.used)
    }

    /// Every section, in [`SectionKind::ALL`] order.
    #[must_use]
    pub const fn sections(&self) -> &[SectionUsage; SectionKind::COUNT] {
        &self.sections
    }

    /// One section's usage.
    ///
    /// # Panics
    ///
    /// Never in practice: the fold builds one entry per [`SectionKind::ALL`],
    /// so the index is always in range.
    #[must_use]
    pub const fn section(&self, kind: SectionKind) -> &SectionUsage {
        &self.sections[kind.index()]
    }
}

#[cfg(test)]
mod tests {
    use super::ContextUsage;
    use crate::replen_context::compile::Compiler;
    use crate::replen_context::limits::{Limits, OverflowPolicy, SectionKind, SectionLimit};
    use crate::replen_context::report::CompileReport;
    use crate::replen_context::section::{DataBlock, Input};
    use crate::replen_context::tokens::Tokens;
    use crate::replen_provider::{Content, Message, Role, ToolDefinition};

    type Fallible = Result<(), Box<dyn std::error::Error>>;

    /// The state of a session after `turn` exchanges.
    ///
    /// The same fixture `tests/support` builds, kept local because a unit test
    /// cannot see the integration tests' module. It is a builder over `Input`
    /// and nothing else: no clock, no filesystem, no environment.
    fn session(turn: usize) -> Input {
        let mut history = Vec::new();
        for index in 0..turn {
            history.push(Message::user(format!("request {index}")));
            history.push(Message {
                role: Role::Assistant,
                content: Content::Text(format!("answer {index}")),
                tool_calls: Vec::new(),
                tool_call_id: None,
                name: None,
                reasoning: Vec::new(),
            });
        }
        Input::new()
            .with_system("You are the implementer for H9.2c.")
            .with_tools(vec![ToolDefinition::new("repl", "Run Python.")])
            .with_plan("M8 / H9.2c / context accounting")
            .with_history(history)
            .with_tool_results(vec![Message::tool_result(
                "call_0001",
                Some("repl".to_owned()),
                "ok",
            )])
    }

    /// `count` retrieved blocks bulky enough that a tight share cuts them.
    fn bulky_retrieval(count: usize) -> Vec<DataBlock> {
        (0..count)
            .map(|index| {
                DataBlock::new(
                    format!("core:src/file{index}.rs#Symbol{index}"),
                    format!(
                        "pub fn symbol_{index}(input: &str) -> Result<Vec<String>> {{ \
                         let mut out = Vec::new(); for line in input.lines() {{ \
                         out.push(line.to_owned()); }} Ok(out) }}"
                    ),
                )
            })
            .collect()
    }

    /// A compiler with the default limits.
    fn compiler() -> Result<Compiler, crate::replen_context::ContextError> {
        Compiler::new(Limits::default())
    }

    #[test]
    fn session_usage_sums_the_total_and_each_section() -> Fallible {
        let compiler = compiler()?;
        let first = compiler.compile(&session(1))?;
        let second = compiler.compile(&session(2))?;
        let reports = [first.report(), second.report()];
        let usage = ContextUsage::project(&reports);

        assert_eq!(usage.calls(), 2);
        assert_eq!(
            usage.budget(),
            first.report().total + second.report().total,
            "the budget is the reports' own total, summed"
        );
        assert_eq!(
            usage.used(),
            first.report().used + second.report().used,
            "the context total is the reports' own used, summed"
        );
        assert_eq!(
            usage.remaining(),
            usage.budget().saturating_sub(usage.used())
        );

        // The section sums add back up to the total: the same arithmetic the
        // compiler's report holds, carried one level up.
        let summed: Tokens = usage.sections().iter().map(|section| section.used).sum();
        assert_eq!(summed, usage.used());

        for (position, kind) in SectionKind::ALL.into_iter().enumerate() {
            let section = usage.section(kind);
            assert_eq!(section.kind, kind);
            assert_eq!(usage.sections()[position].kind, kind, "the ALL order");
            assert_eq!(section.calls, 2, "every report carries every section");
            assert_eq!(
                section.share,
                first.report().section(kind).share + second.report().section(kind).share,
                "share is summed over the requests that carried it"
            );
            assert_eq!(
                section.used,
                first.report().section(kind).used + second.report().section(kind).used,
                "used is summed over the requests that carried it"
            );
        }
        Ok(())
    }

    #[test]
    fn a_session_with_no_request_is_zero_not_unknown() -> Fallible {
        let usage = ContextUsage::project(&[]);

        assert_eq!(usage.calls(), 0);
        assert_eq!(usage.budget(), Tokens::ZERO);
        assert_eq!(usage.used(), Tokens::ZERO);
        assert_eq!(usage.remaining(), Tokens::ZERO);
        // Every section is present, in ALL order, at zero: an absent request is
        // a real zero that a renderer can draw, not a missing row.
        assert_eq!(usage.sections().len(), SectionKind::ALL.len());
        for kind in SectionKind::ALL {
            let section = usage.section(kind);
            assert_eq!(section.kind, kind);
            assert_eq!(section.calls, 0);
            assert_eq!(section.share, Tokens::ZERO);
            assert_eq!(section.used, Tokens::ZERO);
        }
        Ok(())
    }

    #[test]
    fn a_cut_section_carries_the_used_and_share_the_compiler_reported() -> Fallible {
        // Retrieval is the section a tight budget cuts first in this fixture:
        // its policy truncates, and its share is the ceiling the report explains
        // the cut with. The usage must carry those numbers unchanged, not an
        // estimate of what the section would have cost.
        let limits = Limits::with_total(Tokens::new(20_000)).with_section(
            SectionKind::Retrieval,
            SectionLimit::new(200, OverflowPolicy::Truncate),
        );
        let compiler = Compiler::new(limits)?;
        let request = compiler.compile(&session(1).with_retrieval(bulky_retrieval(50)))?;
        let report: &CompileReport = request.report();
        let reported = report.section(SectionKind::Retrieval);
        assert!(reported.lost(), "the fixture must force a retrieval cut");

        let usage = ContextUsage::project(&[report]);
        let section = usage.section(SectionKind::Retrieval);

        assert_eq!(section.calls, 1);
        assert_eq!(section.share, reported.share);
        assert_eq!(section.share, Tokens::new(200));
        assert_eq!(section.used, reported.used);
        assert!(
            section.used > Tokens::ZERO,
            "a truncated section kept bytes"
        );
        assert!(section.used <= section.share, "the share is a ceiling");
        Ok(())
    }

    #[test]
    fn the_fold_is_stable_and_reports_the_same_numbers_twice() -> Fallible {
        let compiler = compiler()?;
        let request = compiler.compile(&session(1))?;
        let reports = [request.report()];

        assert_eq!(
            ContextUsage::project(&reports),
            ContextUsage::project(&reports)
        );
        Ok(())
    }
}
