//! Produced against delivered: what a session's cells wrote and what reached
//! the model.
//!
//! `SPEC.md` section 6 mechanism 4 puts a cell's bytes on disk and hands the
//! model a digest: the value, a bounded tail of stdout, the stderr notices and
//! three byte counts. The two numbers a reader wants from that arrangement are
//! therefore different by construction.
//!
//! - **Produced** is what a cell emitted: `stdout.txt`, `stderr.txt` and the
//!   result value, in bytes.
//! - **Delivered** is what travelled to the model inline: the bounded tail of
//!   each output stream, the notices and the value when it fit. It is the tail,
//!   never the file.
//! - **Saved** is produced less delivered, per cell and summed over the session.
//!   It is the number that justifies batching and artifacts: bytes the session
//!   wrote and the model did not pay for.
//!
//! # Zero and unknown are different answers
//!
//! A cell whose output was delivered whole reports `saved == 0`. That is a
//! measurement: every byte the cell wrote also travelled. A cell whose artifact
//! tail was **not recorded** reports `saved == None`, which is unknown, and the
//! session's total is unknown the moment one cell is - a partial sum printed as
//! a total would be smaller than the session's real saving with no warning. The
//! two cases are kept apart by [`CellOutput::delivered`] being [`None`], and
//! [`OutputReport::unmeasured`] counts the cells on the unknown side.
//!
//! The cache follows the same rule for its ratio: a session that reported no
//! prompt has `0` cache reads, a real zero, but its read ratio is [`None`]
//! because a ratio with no denominator is not an answer.
//!
//! # Where the numbers come from, and what is not wired yet
//!
//! This module is a fold over facts the session already holds, not a second log:
//! the kernel's `Tail` reports a file's whole length and the inline text it
//! handed over, and the ledger's usage carries the provider's prompt and cache
//! counts. Nothing here writes an event, and no artifact cap or meter is
//! changed. The compiler's sections are the third fact of the same report and
//! `replen_context`'s `ContextUsage` carries them, rather than this module
//! restating the compiler's vocabulary.
//!
//! **The run dispatchers do not assemble this report yet.** The facts are in
//! their hands - `crate::replen_kernel::artifact::Tail` per cell and `crate::replen_budget::Usage`
//! per call - but `crates/replen-cli/src/run.rs` and
//! `crates/replen-daemon/src/turn.rs` are outside this item's scope, and the
//! statistics view that reads the report is `H9.2f`. The types and the fold are
//! the shape that view reads; a test that folds a recorded fixture is the proof
//! the arithmetic is right, not a claim that a log contains it.

use std::fmt;

/// The bytes one cell produced, and how many of them reached the model.
///
/// `produced` is the whole output and `delivered` the inline part; the
/// difference is [`Self::saved`]. The fields are public because the kernel's
/// facts are the caller's: `produced` is the sum of two artifact lengths and the
/// result value, and `delivered` is the tail the digest carried.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct CellOutput {
    /// The kernel's cell id, as its `done` frame named it.
    pub cell: String,
    /// The bytes the cell emitted: stdout, stderr and the result value.
    pub produced: u64,
    /// The bytes of those that travelled to the model inline: the bounded tail
    /// of stdout, the stderr notices and the value when it fit.
    ///
    /// [`None`] means the cell's artifact tail was not recorded. That is
    /// unknown, not a zero - a cell that saved everything and a cell whose tail
    /// nobody kept are different facts, and only the first is `Some(0)`.
    pub delivered: Option<u64>,
}

impl CellOutput {
    /// A cell whose artifact tail was recorded.
    ///
    /// `produced` and `delivered` are the same unit - bytes - and `delivered` is
    /// the part that travelled. A cell delivered whole passes the same number
    /// twice and reports `0` saved.
    #[must_use]
    pub fn recorded(cell: impl Into<String>, produced: u64, delivered: u64) -> Self {
        Self {
            cell: cell.into(),
            produced,
            delivered: Some(delivered),
        }
    }

    /// A cell whose artifact tail is missing.
    ///
    /// `produced` is still known - the files carry their lengths - but the
    /// inline part is not, so the saving is unknown rather than the whole
    /// output.
    #[must_use]
    pub fn unmeasured(cell: impl Into<String>, produced: u64) -> Self {
        Self {
            cell: cell.into(),
            produced,
            delivered: None,
        }
    }

    /// The bytes that did not reach the model, when they are known.
    ///
    /// [`Some(0)`](Some) is a whole delivery; [`None`] is a missing tail. A
    /// record where `delivered` exceeds `produced` is a producer defect, and the
    /// saturating subtraction keeps it a zero here rather than a wrapped number
    /// about nothing.
    #[must_use]
    pub fn saved(&self) -> Option<u64> {
        self.delivered
            .map(|delivered| self.produced.saturating_sub(delivered))
    }
}

/// The session's cells, produced against delivered.
///
/// Empty is a real zero: a session that ran no cell produced `0` bytes and
/// delivered `0`, so its saving is `0` rather than unknown.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct OutputReport {
    cells: Vec<CellOutput>,
}

impl OutputReport {
    /// Fold a session's per-cell facts, in the order the cells ran.
    #[must_use]
    pub fn project(cells: &[CellOutput]) -> Self {
        Self {
            cells: cells.to_vec(),
        }
    }

    /// The cells the report holds, in order.
    #[must_use]
    pub fn cells(&self) -> &[CellOutput] {
        &self.cells
    }

    /// Every byte the recorded cells produced.
    ///
    /// This is a sum over the cells the report holds. It stays known when a
    /// tail is missing, because a file's length is a fact the artifact records
    /// have; what the missing tail makes unknown is the split, not the total.
    #[must_use]
    pub fn produced(&self) -> u64 {
        self.cells
            .iter()
            .fold(0_u64, |total, cell| total.saturating_add(cell.produced))
    }

    /// Every byte the recorded cells delivered, or [`None`] if one cell's tail
    /// was not recorded.
    #[must_use]
    pub fn delivered(&self) -> Option<u64> {
        let mut total = 0_u64;
        for cell in &self.cells {
            total = total.saturating_add(cell.delivered?);
        }
        Some(total)
    }

    /// The session's saving: produced less delivered, summed per cell.
    ///
    /// [`None`] the moment one cell's saving is unknown. A total that silently
    /// skipped the cell would be a smaller number than the session saved, which
    /// is the one error this report exists to prevent.
    #[must_use]
    pub fn saved(&self) -> Option<u64> {
        let mut total = 0_u64;
        for cell in &self.cells {
            total = total.saturating_add(cell.saved()?);
        }
        Some(total)
    }

    /// How many cells had no artifact tail, so their saving is unknown.
    #[must_use]
    pub fn unmeasured(&self) -> u64 {
        let unknown = self
            .cells
            .iter()
            .filter(|cell| cell.delivered.is_none())
            .count();
        u64::try_from(unknown).unwrap_or(u64::MAX)
    }

    /// How many cells were delivered whole, so their saving is exactly zero.
    #[must_use]
    pub fn whole(&self) -> u64 {
        let whole = self
            .cells
            .iter()
            .filter(|cell| cell.saved() == Some(0))
            .count();
        u64::try_from(whole).unwrap_or(u64::MAX)
    }
}

impl fmt::Display for OutputReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let delivered = self
            .delivered()
            .map_or_else(|| String::from("unknown"), |bytes| bytes.to_string());
        let saved = self
            .saved()
            .map_or_else(|| String::from("unknown"), |bytes| bytes.to_string());
        write!(
            f,
            "output: {} produced, {delivered} delivered, {saved} saved, {} cells ({} unmeasured)",
            self.produced(),
            self.cells.len(),
            self.unmeasured()
        )
    }
}

/// One model call's prompt and cache tokens, as the provider reported them.
///
/// The three counts are the provider's own, and the cache fields are subsets of
/// `input`: see `crate::replen_provider::Usage`. A provider that reports no cache fields
/// contributes zero to both, which is how the ledger records it.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct CacheUsage {
    /// The whole prompt, cache reads and writes included.
    pub input: u64,
    /// Prompt tokens served from a cache.
    pub read: u64,
    /// Prompt tokens written to a cache.
    pub write: u64,
}

impl CacheUsage {
    /// No prompt and no cache: the counts a session with no call has.
    pub const ZERO: Self = Self {
        input: 0,
        read: 0,
        write: 0,
    };

    /// A call's counts.
    #[must_use]
    pub const fn new(input: u64, read: u64, write: u64) -> Self {
        Self { input, read, write }
    }
}

/// The session's prompt-cache counts.
///
/// A session that made no model call is `0` calls and `0` tokens, a real zero.
/// The **ratio** is [`None`] without a prompt: it has no denominator.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct CacheReport {
    calls: u64,
    input: u64,
    read: u64,
    write: u64,
}

impl CacheReport {
    /// Fold a session's per-call cache counts, in call order.
    #[must_use]
    pub fn project(usage: &[CacheUsage]) -> Self {
        let count = u64::try_from(usage.len()).unwrap_or(u64::MAX);
        let mut input = 0_u64;
        let mut read = 0_u64;
        let mut write = 0_u64;
        for call in usage {
            input = input.saturating_add(call.input);
            read = read.saturating_add(call.read);
            write = write.saturating_add(call.write);
        }
        Self {
            calls: count,
            input,
            read,
            write,
        }
    }

    /// How many model calls the report covers.
    #[must_use]
    pub const fn calls(&self) -> u64 {
        self.calls
    }

    /// Prompt tokens over every call, cache reads and writes included.
    #[must_use]
    pub const fn input(&self) -> u64 {
        self.input
    }

    /// Prompt tokens served from a cache.
    #[must_use]
    pub const fn read(&self) -> u64 {
        self.read
    }

    /// Prompt tokens written to a cache.
    #[must_use]
    pub const fn write(&self) -> u64 {
        self.write
    }

    /// The share of the prompt served from a cache, in whole percent, floored.
    ///
    /// [`None`] when `input` is zero: a session with no prompt has no cache
    /// ratio, and printing `0%` there would be a measurement nobody took. The
    /// denominator is the provider's whole prompt, which includes both cache
    /// reads and writes.
    #[must_use]
    pub const fn read_percent(&self) -> Option<u64> {
        if self.input == 0 {
            return None;
        }
        Some(self.read.saturating_mul(100) / self.input)
    }
}

/// What a session's context cost: its cells' bytes and its cache tokens.
///
/// The two halves are one report because a reader asks both questions at once -
/// "how much did the session produce and how much did the model read, and how
/// much of the prompt was cached" - and the fields are the session's own facts,
/// not a new log.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct ContextReport {
    outputs: OutputReport,
    cache: CacheReport,
}

impl ContextReport {
    /// Fold a session's cell bytes and per-call cache counts.
    #[must_use]
    pub fn project(cells: &[CellOutput], usage: &[CacheUsage]) -> Self {
        Self {
            outputs: OutputReport::project(cells),
            cache: CacheReport::project(usage),
        }
    }

    /// The cells' produced, delivered and saved bytes.
    #[must_use]
    pub const fn outputs(&self) -> &OutputReport {
        &self.outputs
    }

    /// The prompt-cache counts.
    #[must_use]
    pub const fn cache(&self) -> &CacheReport {
        &self.cache
    }
}

impl fmt::Display for ContextReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}; ", self.outputs)?;
        match self.cache.read_percent() {
            Some(percent) => write!(
                f,
                "cache: {} of {} prompt tokens read ({percent}%), {} written",
                self.cache.read(),
                self.cache.input(),
                self.cache.write()
            ),
            None => write!(
                f,
                "cache: {} read, {} written, no prompt reported",
                self.cache.read(),
                self.cache.write()
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{CacheReport, CacheUsage, CellOutput, ContextReport, OutputReport};

    #[test]
    fn context_produced_delivered_and_saved_are_summed_per_cell_and_session() {
        let cells = [
            // A truncated cell: 1,000 bytes written, 400 inline.
            CellOutput::recorded("cell-1", 1_000, 400),
            // A cell delivered whole: the same number twice.
            CellOutput::recorded("cell-2", 200, 200),
        ];
        let report = OutputReport::project(&cells);

        assert_eq!(cells[0].saved(), Some(600), "produced - delivered");
        assert_eq!(cells[1].saved(), Some(0), "a whole delivery is a zero");
        assert_eq!(report.produced(), 1_200);
        assert_eq!(report.delivered(), Some(600));
        assert_eq!(report.saved(), Some(600));
        assert_eq!(report.cells().len(), 2);
        assert_eq!(report.unmeasured(), 0);
    }

    #[test]
    fn context_a_cell_delivered_whole_saves_zero_not_unknown() {
        let cell = CellOutput::recorded("cell-1", 42, 42);
        let report = OutputReport::project(&[cell]);

        assert_eq!(report.saved(), Some(0));
        assert_eq!(report.delivered(), Some(42));
        assert_eq!(report.produced(), 42);
        assert_eq!(report.whole(), 1);
        assert_eq!(report.unmeasured(), 0);
    }

    #[test]
    fn context_a_missing_tail_is_unknown_not_zero() {
        let cells = [
            CellOutput::recorded("cell-1", 100, 40),
            // The artifact tail was not recorded: produced is known, delivered is not.
            CellOutput::unmeasured("cell-2", 900),
        ];
        let report = OutputReport::project(&cells);

        assert_eq!(cells[1].delivered, None);
        assert_eq!(cells[1].saved(), None, "unknown is not the whole output");
        // The produced total is still the files' own lengths.
        assert_eq!(report.produced(), 1_000);
        // One unknown cell makes the session's delivered and saved unknown: a sum
        // that skipped it would be smaller than the session's real numbers.
        assert_eq!(report.delivered(), None);
        assert_eq!(report.saved(), None);
        assert_eq!(report.unmeasured(), 1);
        assert_eq!(report.whole(), 0);
    }

    #[test]
    fn context_a_session_with_no_cell_is_a_real_zero() {
        let report = OutputReport::project(&[]);

        assert_eq!(report.produced(), 0);
        assert_eq!(report.delivered(), Some(0));
        assert_eq!(report.saved(), Some(0));
        assert_eq!(report.unmeasured(), 0);
        assert_eq!(report.whole(), 0);
    }

    #[test]
    fn context_cache_read_and_write_are_per_session() {
        let usage = [
            CacheUsage::new(1_000, 600, 100),
            CacheUsage::new(500, 200, 0),
        ];
        let cache = CacheReport::project(&usage);

        assert_eq!(cache.calls(), 2);
        assert_eq!(cache.input(), 1_500);
        assert_eq!(cache.read(), 800);
        assert_eq!(cache.write(), 100);
        // 800 * 100 / 1,500 = 53.33, floored.
        assert_eq!(cache.read_percent(), Some(53));
    }

    #[test]
    fn context_cache_ratio_without_a_prompt_is_unknown() {
        let cache = CacheReport::project(&[CacheUsage::new(0, 0, 0)]);
        assert_eq!(cache.calls(), 1);
        assert_eq!(cache.read(), 0, "no tokens read is a real zero");
        assert_eq!(
            cache.read_percent(),
            None,
            "but a ratio needs a denominator"
        );

        let empty = CacheReport::project(&[]);
        assert_eq!(empty.calls(), 0);
        assert_eq!(empty.read(), 0);
        assert_eq!(empty.read_percent(), None);
    }

    #[test]
    fn context_report_carries_the_bytes_and_the_cache() {
        let cells = [CellOutput::recorded("cell-1", 1_000, 250)];
        let usage = [CacheUsage::new(2_000, 400, 0)];
        let report = ContextReport::project(&cells, &usage);

        assert_eq!(report.outputs().produced(), 1_000);
        assert_eq!(report.outputs().delivered(), Some(250));
        assert_eq!(report.outputs().saved(), Some(750));
        assert_eq!(report.cache().read(), 400);
        assert_eq!(report.cache().write(), 0);
        assert_eq!(report.cache().read_percent(), Some(20));
    }

    #[test]
    fn context_report_renders_an_unknown_as_the_word() {
        let report = ContextReport::project(&[CellOutput::unmeasured("cell-1", 10)], &[]);
        let rendered = report.to_string();
        assert!(
            rendered.contains("unknown"),
            "a missing tail is rendered as unknown, not zero: {rendered}"
        );
        assert!(
            rendered.contains("no prompt reported"),
            "a ratio without a denominator says why: {rendered}"
        );
    }
}
