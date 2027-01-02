//! What a finished run leaves behind.
//!
//! "Every stop reason is typed and recorded" is `P1.5`'s evidence sentence, and
//! a returned [`StopReason`] is only half of it. A report
//! that says a run stopped at its token limit, and cannot say how many turns
//! were billed, on which attempts, at what price, is a report an operator cannot
//! act on. [`Run`] is the record: the stop reason, one [`TurnRecord`] per model
//! call attempt, and the totals.
//!
//! # What is deliberately not here
//!
//! No event log and no projection. `replen-store` owns the log and is not a
//! dependency of this crate, so the loop produces the facts and the caller
//! appends them. [`TurnRecord::settlement`] is `replen-budget`'s own
//! [`Settlement`], field for field what `BudgetSettled` wants, so appending one
//! is a copy rather than a translation - which is the arrangement `replen-budget`
//! documents on its side too. [`CompactionRecord::boundary`] is the same
//! arrangement for `context.compacted`: `replen-context`'s [`Boundary`] carries the
//! numbers, the identifiers and the withheld counts the event names, so the
//! writer copies rather than reinterprets them.
//!
//! Both appends happen, and both happen in the caller: `replen-cli`'s
//! `run::record` turns every [`TurnRecord`] into a model-call pair and every
//! [`CompactionRecord`] into a `context.compacted`. What this crate refuses is
//! the dependency, not the write.
//!
//! No clock read either. `started` and `ended` are [`Millis`] the loop read from
//! the injected [`crate::replen_agent::Clock`], so a replay of the same run reports the same
//! elapsed time.

use crate::replen_budget::Settlement;
use crate::replen_context::Boundary;
use crate::replen_provider::{TurnEnd, Usage};

use crate::replen_agent::clock::Millis;
use crate::replen_agent::limits::StopReason;

/// One model call attempt, as the record keeps it.
///
/// The record is named by its `(call, attempt)` pair: `call` counts the model
/// calls of the run from one, and `attempt` counts the tries at that call, so a
/// retry is a second record of the same call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnRecord {
    pub(crate) call: u32,
    pub(crate) attempt: u32,
    pub(crate) end: Option<TurnEnd>,
    pub(crate) usage: Usage,
    pub(crate) settlement: Option<Settlement>,
}

impl TurnRecord {
    /// Which model call of the run this was, counting from one.
    ///
    /// A run of three calls where the second was retried records four attempts -
    /// `(1, 1)`, `(2, 1)`, `(2, 2)` and `(3, 1)`: the call ordinal says where in
    /// the conversation it sits, and the attempt says how many tries it took.
    #[must_use]
    pub const fn call(&self) -> u32 {
        self.call
    }

    /// Which attempt at that call this was, counting from one.
    #[must_use]
    pub const fn attempt(&self) -> u32 {
        self.attempt
    }

    /// How the attempt ended, when the stream got that far.
    ///
    /// `None` means the stream failed before it ended: a retryable failure
    /// mid-turn, which is the case the budget cares about, because the tokens
    /// that arrived were already billed.
    #[must_use]
    pub const fn end(&self) -> Option<TurnEnd> {
        self.end
    }

    /// What the provider reported for this attempt.
    #[must_use]
    pub const fn usage(&self) -> Usage {
        self.usage
    }

    /// What the ledger did with this attempt's reservation.
    ///
    /// `None` means the reservation was released: the request never reached the
    /// provider, so nothing was spent and the pool got everything back.
    #[must_use]
    pub const fn settlement(&self) -> Option<&Settlement> {
        self.settlement.as_ref()
    }

    /// The weighted tokens this attempt was charged, zero when nothing was settled.
    #[must_use]
    pub fn charged(&self) -> u64 {
        self.settlement
            .as_ref()
            .map_or(0, |settlement| settlement.actual)
    }
}

/// A compaction, as the run records it.
///
/// A compaction is a fact, not a silent truncation: what left the transcript,
/// what was elided, how many bytes that withheld and which identifiers survived
/// are all in [`CompactionRecord::boundary`], and that value is field for field
/// what `crate::replen_events::Payload::ContextCompacted` carries. This crate does not
/// depend on `replen-store`, so it does not append; the writer copies the boundary
/// into the payload, which is what `replen-cli`'s `run::record` does, and it copies
/// a [`TurnRecord`] into a model-call pair the same way. The two are one
/// arrangement, not an analogy between different ones.
///
/// The summary call is a model call and therefore a spend. Its usage is kept
/// here rather than as a [`TurnRecord`], because it is not a call the record
/// lists: it is the repair that made the next turn possible. The totals
/// are not computed from this field: `Run::note_summary_spend` books the call
/// the moment it returns, so a compaction that is refused afterwards still
/// counts. [`Run::summary_spends`] is where those bookings are listed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompactionRecord {
    call: u32,
    boundary: Boundary,
    summary_usage: Option<Usage>,
    summary_charged: u64,
}

impl CompactionRecord {
    /// A record of one compaction, and of the summary call when there was one.
    ///
    /// `call` is the model call the repair made possible: the compaction
    /// happened before it, so a log that draws the boundary before that call's
    /// `model_call.started` is in the order the run happened in.
    pub(crate) const fn new(boundary: Boundary, summary: Option<(Usage, u64)>, call: u32) -> Self {
        let (summary_usage, summary_charged) = match summary {
            Some((usage, charged)) => (Some(usage), charged),
            None => (None, 0),
        };
        Self {
            call,
            boundary,
            summary_usage,
            summary_charged,
        }
    }

    /// Which model call the repair made possible, counting from one.
    #[must_use]
    pub const fn call(&self) -> u32 {
        self.call
    }

    /// What was forgotten, and what was kept.
    ///
    /// The `kept` and `dropped` a transcript draws are on it, and so is
    /// everything the log needs that a pane does not show.
    #[must_use]
    pub const fn boundary(&self) -> &Boundary {
        &self.boundary
    }

    /// What the summary call reported, when the plan needed a summary.
    #[must_use]
    pub const fn summary_usage(&self) -> Option<Usage> {
        self.summary_usage
    }

    /// The weighted tokens the summary call was charged.
    #[must_use]
    pub const fn summary_charged(&self) -> u64 {
        self.summary_charged
    }
}

/// What one turn's compile did, kept so a cut section is not invisible.
///
/// [`whole`](crate::replen_agent::agent) only treats a cut of the transcript or of the tool
/// results as a reason to compact: a cut of `tools`, `skills`, `plan`,
/// `retrieval` or `artifacts` is a budget the operator set, and forgetting a
/// turn would not change it. That is the right decision for the repair, and it
/// left the loss unreported - an operator could not tell a request whose plan
/// section was truncated from one that was whole. So the report is kept, one per
/// model call, the way [`CompactionRecord`] keeps a boundary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompileRecord {
    call: u32,
    report: crate::replen_context::CompileReport,
}

impl CompileRecord {
    /// Which model call this request was compiled for, counting from one.
    #[must_use]
    pub const fn call(&self) -> u32 {
        self.call
    }

    /// What the budget did to each section of the request that was sent.
    #[must_use]
    pub const fn report(&self) -> &crate::replen_context::CompileReport {
        &self.report
    }

    /// Whether the request lost nothing.
    #[must_use]
    pub fn whole(&self) -> bool {
        self.report.fits()
    }
}

/// One model call's context report beside what the provider charged for it.
///
/// The context side is the compiler's pre-flight estimate, broken down by
/// section and module; the usage side is the provider's own count, summed over
/// the attempts of that call. They measure different things and are kept as two
/// fields rather than reconciled into one, because a difference between them is
/// the information an operator needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RequestUsage<'a> {
    call: u32,
    report: &'a crate::replen_context::CompileReport,
    usage: Usage,
}

impl<'a> RequestUsage<'a> {
    /// Which model call this is, counting from one.
    #[must_use]
    pub const fn call(&self) -> u32 {
        self.call
    }

    /// What the context compiler reported for the request.
    #[must_use]
    pub const fn report(&self) -> &'a crate::replen_context::CompileReport {
        self.report
    }

    /// Provider-reported usage over every attempt of this call.
    #[must_use]
    pub const fn usage(&self) -> Usage {
        self.usage
    }
}

/// A summary call that was bought and did not become a compaction.
///
/// The one path that produces one is a cancel that arrives while the summary
/// streams: [`crate::replen_budget::Ledger::settle`] has already charged the reservation,
/// and there is no boundary to record because nothing was compacted. Keeping the
/// spend here is what makes [`Run::weighted`] reconcile with the ledger instead
/// of quietly under-reporting a call the operator paid for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SummarySpend {
    usage: Usage,
    charged: u64,
}

impl SummarySpend {
    /// What the provider reported for the call.
    #[must_use]
    pub const fn usage(&self) -> Usage {
        self.usage
    }

    /// What the ledger settled at.
    #[must_use]
    pub const fn charged(&self) -> u64 {
        self.charged
    }
}

/// A run: why it stopped, what it cost, and what the model said.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Run {
    stop: StopReason,
    turns: Vec<TurnRecord>,
    compactions: Vec<CompactionRecord>,
    compiles: Vec<CompileRecord>,
    summary_spends: Vec<SummarySpend>,
    usage: Usage,
    weighted: u64,
    text: String,
    tool_calls: u32,
    started: Millis,
    ended: Millis,
}

impl Run {
    /// A run that has not started.
    pub(crate) const fn new(started: Millis) -> Self {
        Self {
            stop: StopReason::Cancelled,
            turns: Vec::new(),
            compactions: Vec::new(),
            compiles: Vec::new(),
            summary_spends: Vec::new(),
            usage: Usage::ZERO,
            weighted: 0,
            text: String::new(),
            tool_calls: 0,
            started,
            ended: started,
        }
    }

    /// Record one model call attempt.
    pub(crate) fn record(&mut self, turn: TurnRecord) {
        self.usage.merge(&turn.usage);
        self.weighted = self.weighted.saturating_add(turn.charged());
        self.turns.push(turn);
    }

    /// Record one compaction, and the boundary it left.
    ///
    /// The summary's cost is **not** added to the totals here: [`Run::note_summary_spend`]
    /// books it when the call returns, so a compaction that is refused after
    /// the summary was bought still appears in [`Run::weighted`]. This method
    /// records the fact, not the arithmetic.
    pub(crate) fn record_compaction(&mut self, record: CompactionRecord) {
        self.compactions.push(record);
    }

    /// Record a summary call that did not become a compaction.
    ///
    /// The ledger settled it, so the run's totals carry it; there is no boundary
    /// to hang it on, so it is kept on its own rather than in
    /// [`Run::compactions`].
    pub(crate) fn note_summary_spend(&mut self, usage: Usage, charged: u64) {
        self.usage.merge(&usage);
        self.weighted = self.weighted.saturating_add(charged);
        self.summary_spends.push(SummarySpend { usage, charged });
    }

    /// Record what the budget did to the request one call was sent.
    pub(crate) fn note_compile(&mut self, call: u32, report: crate::replen_context::CompileReport) {
        self.compiles.push(CompileRecord { call, report });
    }

    /// Keep what the model said.
    pub(crate) fn note_text(&mut self, fragment: &str) {
        self.text.push_str(fragment);
    }

    /// Count one dispatched tool call.
    pub(crate) const fn note_tool_call(&mut self) {
        self.tool_calls = self.tool_calls.saturating_add(1);
    }

    /// Close the run with its reason and the instant it ended.
    pub(crate) const fn finish(&mut self, stop: StopReason, ended: Millis) {
        self.stop = stop;
        self.ended = ended;
    }

    /// Close the run's clock without naming a stop.
    ///
    /// The failure path never reaches a [`StopReason`], but the run still took
    /// time and the record says so: [`Run::finish`] would have to invent a stop
    /// reason, and a run that could not be carried out did not stop for one.
    /// `stop` keeps the placeholder it started with; a caller that reports a
    /// failed run says "failed" and does not read [`Run::stop`].
    pub(crate) const fn close(&mut self, ended: Millis) {
        self.ended = ended;
    }

    /// Why the run ended.
    #[must_use]
    pub const fn stop(&self) -> StopReason {
        self.stop
    }

    /// The stop reason's dotted name, which is what a report prints.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        self.stop.code()
    }

    /// One record per model call attempt, in the order they happened.
    ///
    /// Each record is named by its `(call, attempt)` pair: a retry is a second
    /// attempt at the same call, so it is a second record. A summarization call
    /// is a model call that is not recorded here: it is the repair that let the
    /// next turn happen, and [`Run::compactions`] records it.
    #[must_use]
    pub fn turns(&self) -> &[TurnRecord] {
        &self.turns
    }

    /// How many model call attempts the run recorded, retries included.
    #[must_use]
    pub const fn turn_count(&self) -> usize {
        self.turns.len()
    }

    /// One record per compaction, in the order they happened.
    ///
    /// Empty for a run that never outgrew its budget, which is the ordinary
    /// case: compaction is a repair, and a repair that ran when nothing was
    /// broken would be a loss with a receipt.
    #[must_use]
    pub fn compactions(&self) -> &[CompactionRecord] {
        &self.compactions
    }

    /// How many times the context was compacted.
    #[must_use]
    pub const fn compaction_count(&self) -> usize {
        self.compactions.len()
    }

    /// What the budget did to the request each model call was sent.
    ///
    /// One record per call, in call order. A section the budget cut is on the
    /// report even when it was not a reason to compact, so a request whose plan
    /// section was truncated is a fact an operator can read rather than a
    /// difference between two digests.
    #[must_use]
    pub fn compiles(&self) -> &[CompileRecord] {
        &self.compiles
    }

    /// Every compiled call with its provider usage, in call order.
    ///
    /// A call with retries has one compile and several [`TurnRecord`]s; the
    /// usage here is their sum. A call that was compiled but never announced to
    /// the provider has zero usage rather than being omitted, because the
    /// request was still built and its context cost is still a fact.
    #[must_use]
    pub fn requests(&self) -> Vec<RequestUsage<'_>> {
        self.compiles
            .iter()
            .map(|compiled| {
                let mut usage = Usage::ZERO;
                for turn in self.turns.iter().filter(|turn| turn.call == compiled.call) {
                    usage.merge(&turn.usage);
                }
                RequestUsage {
                    call: compiled.call,
                    report: &compiled.report,
                    usage,
                }
            })
            .collect()
    }

    /// The summary calls that were bought and did not become compactions.
    ///
    /// Empty unless a cancel cut a summary short. Their usage is already in
    /// [`Run::usage`] and their charge in [`Run::weighted`]; this is where those
    /// totals can be reconciled with something.
    #[must_use]
    pub fn summary_spends(&self) -> &[SummarySpend] {
        &self.summary_spends
    }

    /// The provider usage over every turn.
    #[must_use]
    pub const fn usage(&self) -> Usage {
        self.usage
    }

    /// The weighted tokens the run was charged, the budget's unit.
    #[must_use]
    pub const fn weighted(&self) -> u64 {
        self.weighted
    }

    /// Everything the model said, over every turn.
    ///
    /// Concatenated rather than replaced: a turn that narrated before calling a
    /// tool said something, and a record that dropped it would lose the only
    /// explanation of why the tool was called. The answer is the last turn's
    /// text, which a caller reads from [`Run::turns`] or from the tail of this.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// How many tool calls were dispatched.
    #[must_use]
    pub const fn tool_calls(&self) -> u32 {
        self.tool_calls
    }

    /// The instant the run started, on the injected clock.
    #[must_use]
    pub const fn started(&self) -> Millis {
        self.started
    }

    /// The instant the run ended, on the injected clock.
    #[must_use]
    pub const fn ended(&self) -> Millis {
        self.ended
    }

    /// How long the run took, on the injected clock.
    #[must_use]
    pub const fn elapsed(&self) -> Millis {
        self.ended.saturating_sub(self.started)
    }
}

#[cfg(test)]
mod tests {
    use crate::replen_budget::Settlement;
    use crate::replen_provider::{TurnEnd, Usage};

    use super::{Run, TurnRecord};
    use crate::replen_agent::clock::Millis;
    use crate::replen_agent::limits::StopReason;

    type Fallible = Result<(), Box<dyn std::error::Error>>;

    fn settlement(actual: u64) -> Result<Settlement, Box<dyn std::error::Error>> {
        Ok(Settlement {
            reservation: crate::replen_budget::ReservationId::new(0),
            attribution: crate::replen_budget::Attribution::new(
                crate::replen_core::SessionId::parse("sess_0000000000000000000000000a")?,
                "implementer",
            )?,
            reserved: 100,
            actual,
            returned: 100_u64.saturating_sub(actual),
            overrun: actual.saturating_sub(100),
        })
    }

    /// The record is one per attempt, so the turns doc must not send a reader
    /// back to the per-call description it used to carry, and the call doc's
    /// example must count every attempt a retried call makes.
    ///
    /// `include_str!` is resolved by the compiler, so the test reads no file at
    /// run time. The comment prefixes are stripped and the words joined before
    /// the search, because a sentence does not stop existing when it wraps; the
    /// forbidden sentences and numbers are reassembled from parts so this test
    /// does not carry them.
    #[test]
    fn the_turns_doc_says_one_record_per_attempt() {
        const SOURCE: &str = include_str!("run.rs");
        let prose = SOURCE
            .lines()
            .filter_map(|line| {
                let line = line.trim_start();
                line.strip_prefix("//!")
                    .or_else(|| line.strip_prefix("///"))
                    .or_else(|| line.strip_prefix("//"))
            })
            .flat_map(|line| line.split_whitespace())
            .collect::<Vec<_>>()
            .join(" ");
        let old = [
            "One record per turn",
            "of the conversation,",
            "in the order they happened.",
        ]
        .join(" ");
        assert!(
            !prose.contains(&old),
            "the doc still assigns one record to a conversation turn"
        );
        let now = [
            "One record per model call attempt,",
            "in the order they happened.",
        ]
        .join(" ");
        assert!(
            prose.contains(&now),
            "the turns doc does not say one record per model call attempt"
        );
        let pair = ["`(call,", "attempt)`"].join(" ");
        assert!(
            prose.contains(&pair),
            "the turns doc does not name the (call, attempt) pair"
        );
        let short = ["calls 1, 2", "and 2"].join(" ");
        assert!(
            !prose.contains(&short),
            "the call doc still counts three records for a four-attempt run"
        );
        let four = [
            "records four attempts -",
            "`(1, 1)`, `(2, 1)`, `(2, 2)` and `(3, 1)`",
        ]
        .join(" ");
        assert!(
            prose.contains(&four),
            "the call doc does not list the four (call, attempt) pairs"
        );
    }

    #[test]
    fn a_run_records_every_turn_and_totals_them() -> Fallible {
        let mut run = Run::new(Millis::ZERO);
        run.record(TurnRecord {
            call: 1,
            attempt: 1,
            end: Some(TurnEnd::ToolCalls),
            usage: Usage {
                input: 10,
                output: 5,
                ..Usage::ZERO
            },
            settlement: Some(settlement(40)?),
        });
        run.record(TurnRecord {
            call: 2,
            attempt: 1,
            end: Some(TurnEnd::Answer),
            usage: Usage {
                input: 4,
                output: 1,
                ..Usage::ZERO
            },
            settlement: Some(settlement(20)?),
        });
        run.note_text("hello");
        run.note_tool_call();

        assert_eq!(run.turn_count(), 2);
        assert_eq!(run.usage().input, 10);
        assert_eq!(run.usage().output, 5);
        assert_eq!(run.weighted(), 60);
        assert_eq!(run.text(), "hello");
        assert_eq!(run.tool_calls(), 1);
        assert_eq!(run.turns()[0].charged(), 40);
        assert_eq!(run.turns()[1].call(), 2);
        assert_eq!(run.turns()[1].attempt(), 1);
        assert_eq!(run.turns()[1].end(), Some(TurnEnd::Answer));
        Ok(())
    }

    #[test]
    fn a_released_reservation_charges_nothing() -> Fallible {
        let mut run = Run::new(Millis::ZERO);
        run.record(TurnRecord {
            call: 1,
            attempt: 2,
            end: None,
            usage: Usage::ZERO,
            settlement: None,
        });
        assert_eq!(run.weighted(), 0);
        assert_eq!(run.turns()[0].settlement(), None);
        assert_eq!(run.turns()[0].end(), None);
        assert_eq!(run.turns()[0].attempt(), 2);
        Ok(())
    }

    #[test]
    fn finishing_sets_the_reason_and_the_elapsed_time() -> Fallible {
        let mut run = Run::new(Millis::from_millis(1_000));
        run.finish(
            StopReason::Limit {
                which: crate::replen_agent::limits::Limit::Turns,
                reached: 1,
                allowed: 1,
            },
            Millis::from_millis(1_250),
        );
        assert_eq!(run.elapsed(), Millis::from_millis(250));
        assert_eq!(run.code(), "stop.limit.turns");
        assert!(run.stop().is_limit());
        Ok(())
    }
}
