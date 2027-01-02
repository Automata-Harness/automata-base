//! What a session's model calls and budget settlements add up to.
//!
//! This is the money side of the same log [`crate::replen_telemetry::SessionTelemetry`] folds: it
//! reads `model_call` rows for what a model was asked and answered, and
//! `budget.settled` rows for what the pool charged. It reads no clock - a
//! call's latency is the `ts` delta between its two rows - so a recorded log
//! projects to the same numbers however long after the run it is read.
//!
//! # What the log carries, and what it does not
//!
//! [`NOT_RECORDED`] is the list, and it is part of the contract rather than a
//! footnote. Three of the Work's per-call facts are absent from the rows this
//! tree writes today:
//!
//! - **Cached input.** `model_call.finished` records `input_tokens` and
//!   `output_tokens` (`crates/replen-events/src/payload.rs`), not the cached or
//!   cache-written share, so a **cache hit rate is unknown**, never zero. The
//!   ledger holds the number (`crate::replen_budget::Usage::cache_read`) and reports it
//!   to a client through `budget.get`; it does not reach the log.
//! - **Reasoning tokens.** Counted inside `output_tokens`, not split out.
//! - **Money.** The pool charges weighted tokens and credits. The log records
//!   no currency, so a price is unknown rather than free.
//!
//! A fourth absence is about attribution, not about a token class: the budget
//! rows record the session and the run and **no item**, so a settlement is
//! grouped by the run that spent it. Calling that grouping per-item would be a
//! number whose inputs were chosen to make it come out; [`RunSpend`] is named
//! after the key it is actually grouped by.
//!
//! # What the run took, not only what it cost
//!
//! The Work asks for four per-item facts: total cost, retries, reviews and
//! human interventions. Two of them the log carries, and this fold counts them
//! rather than declaring them away:
//!
//! - **Human interventions** are `permission.answered` rows. The row names the
//!   session, the run, the tool and whether the answer was `allowed`, so a
//!   count per run and the share a person refused are both a measurement. No
//!   producer change was needed to get them.
//! - **Failures** are `error.recorded` rows, counted per run. The row's `run`
//!   is optional; one that names no run cannot be attributed, so it is counted
//!   in [`CostReport::failures_without_run`] and not silently dropped.
//!
//! Two are not counted, and [`NOT_RECORDED`] says so in the report's own
//! output: a **retry** is the second attempt after a recorded failure and the
//! log records only the failure, so the report prints failures and not a retry
//! count; a **review** has no event kind at all.
//!
//! # Zero and unknown are different answers
//!
//! A model the log never mentions is absent from [`CostReport::models`], not a
//! zero row: it was not called, and a row saying it cost nothing would claim a
//! measurement nobody made. A session with no events projects to no models, no
//! settlements and zero tokens, which is a real zero.
//!
//! A call whose two rows do not pair makes the model's latency
//! [`Elapsed::Unknown`], exactly as an unpaired command makes a kind's elapsed
//! unknown in [`crate::replen_telemetry::SessionTelemetry`]: a missing measurement is never
//! rendered as `0`.

use std::collections::{BTreeMap, VecDeque};

use crate::replen_core::RunId;
use crate::replen_events::{Event, Payload};

use crate::replen_telemetry::projection::Elapsed;

/// The facts the log does not carry, in the fold's own words.
///
/// A report prints these beside its numbers. A surface that drops them is
/// presenting an absence as a zero.
pub const NOT_RECORDED: [&str; 6] = [
    "cached input: model_call.finished records input and output tokens, so a \
     cache hit rate is unknown",
    "reasoning tokens: counted inside output_tokens, not split out",
    "money: the pool charges weighted tokens and credits, and the log records \
     no currency",
    "item: budget.settled records the session and the run, so a settlement is \
     grouped by run and not by item",
    "retries: error.recorded records a failure and not the attempt that \
     followed it, so the report prints failures and not a retry count",
    "reviews: no event kind records a review, so a review count is unknown",
];

/// The per-call and per-settlement facts a recorded session implies.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct CostReport {
    models: Vec<ModelSpend>,
    runs: Vec<RunSpend>,
    failures_without_run: u64,
}

impl CostReport {
    /// Fold a recorded log into its cost facts.
    ///
    /// One forward pass, in log order. Models are reported in the order the log
    /// first named them, so a report is stable against a re-read and does not
    /// depend on a hash. An empty slice projects to an empty report.
    #[must_use]
    pub fn project(events: &[Event]) -> Self {
        let mut builders: Vec<(String, String, ModelBuilder)> = Vec::new();
        let mut index: BTreeMap<(String, String), usize> = BTreeMap::new();
        let mut runs: BTreeMap<RunId, RunSpend> = BTreeMap::new();
        let mut failures_without_run = 0_u64;

        for event in events {
            match &event.payload {
                Payload::ModelCallStarted {
                    run,
                    provider,
                    model,
                } => {
                    let builder = builder_at(&mut builders, &mut index, provider, model);
                    builder.calls = builder.calls.saturating_add(1);
                    builder
                        .pending
                        .entry(*run)
                        .or_default()
                        .push_back(event.ts.millis());
                }
                Payload::ModelCallFinished {
                    run,
                    provider,
                    model,
                    input_tokens,
                    output_tokens,
                    ..
                } => {
                    let builder = builder_at(&mut builders, &mut index, provider, model);
                    builder.finished = builder.finished.saturating_add(1);
                    builder.input = builder.input.saturating_add(*input_tokens);
                    builder.output = builder.output.saturating_add(*output_tokens);
                    builder.close(*run, event.ts.millis());
                }
                Payload::BudgetSettled {
                    run,
                    reserved,
                    actual,
                    ..
                } => {
                    let spend = run_at(&mut runs, *run);
                    spend.settlements = spend.settlements.saturating_add(1);
                    spend.reserved = spend.reserved.saturating_add(*reserved);
                    spend.settled = spend.settled.saturating_add(*actual);
                }
                // A decision a person made is the intervention: the row carries
                // the run, so it is attributable without a producer change.
                Payload::PermissionAnswered { run, allowed, .. } => {
                    let spend = run_at(&mut runs, *run);
                    spend.interventions = spend.interventions.saturating_add(1);
                    if !allowed {
                        spend.denied = spend.denied.saturating_add(1);
                    }
                }
                Payload::ErrorRecorded { run, .. } => match run {
                    Some(run) => {
                        let spend = run_at(&mut runs, *run);
                        spend.failures = spend.failures.saturating_add(1);
                    }
                    // A failure that names no run is a real failure and is not
                    // dropped: it is counted where a reader can see it.
                    None => failures_without_run = failures_without_run.saturating_add(1),
                },
                _ => {}
            }
        }

        let models = builders
            .into_iter()
            .map(|(provider, model, builder)| builder.finish(provider, model))
            .collect();
        Self {
            models,
            runs: runs.into_values().collect(),
            failures_without_run,
        }
    }

    /// The models the log names, in the order it first named them.
    #[must_use]
    pub fn models(&self) -> &[ModelSpend] {
        &self.models
    }

    /// One model's facts, by provider and model id.
    #[must_use]
    pub fn model(&self, provider: &str, model: &str) -> Option<&ModelSpend> {
        self.models
            .iter()
            .find(|spend| spend.provider == provider && spend.model == model)
    }

    /// The runs the log settled, in run order.
    #[must_use]
    pub fn runs(&self) -> &[RunSpend] {
        &self.runs
    }

    /// Prompt tokens over every finished call.
    #[must_use]
    pub fn input(&self) -> u64 {
        self.models.iter().map(|spend| spend.input).sum()
    }

    /// Completion tokens over every finished call.
    #[must_use]
    pub fn output(&self) -> u64 {
        self.models.iter().map(|spend| spend.output).sum()
    }

    /// Weighted tokens every settlement charged.
    #[must_use]
    pub fn settled(&self) -> u64 {
        self.runs.iter().map(|spend| spend.settled).sum()
    }

    /// Weighted tokens every settlement had reserved.
    #[must_use]
    pub fn reserved(&self) -> u64 {
        self.runs.iter().map(|spend| spend.reserved).sum()
    }

    /// How many `permission.answered` rows the log holds, over every run.
    #[must_use]
    pub fn interventions(&self) -> u64 {
        self.runs.iter().map(|spend| spend.interventions).sum()
    }

    /// How many of those answers refused the request.
    #[must_use]
    pub fn denied(&self) -> u64 {
        self.runs.iter().map(|spend| spend.denied).sum()
    }

    /// How many `error.recorded` rows named a run, over every run.
    ///
    /// A failure is not a retry: the log records the failure and not the
    /// attempt that followed it, and [`NOT_RECORDED`] says so.
    #[must_use]
    pub fn failures(&self) -> u64 {
        self.runs.iter().map(|spend| spend.failures).sum()
    }

    /// How many `error.recorded` rows named no run.
    ///
    /// A failure with no run is still a failure. It cannot join a [`RunSpend`]
    /// row, so it is reported here rather than dropped, and a report that
    /// printed `0` for it without this number would be hiding it.
    #[must_use]
    pub const fn failures_without_run(&self) -> u64 {
        self.failures_without_run
    }

    /// The summed latency, or [`Elapsed::Unknown`] when a call is
    /// unmeasurable.
    ///
    /// A model with an unpaired call makes the whole figure unknown: a total
    /// that silently skipped one call would be a smaller number than the
    /// session took.
    #[must_use]
    pub fn latency(&self) -> Elapsed {
        let mut total = 0_u64;
        for spend in &self.models {
            match spend.latency {
                Elapsed::Known(millis) => total = total.saturating_add(millis),
                Elapsed::Unknown => return Elapsed::Unknown,
            }
        }
        Elapsed::Known(total)
    }
}

/// What one model was asked, answered and charged for.
///
/// The latency is the sum over the calls that paired; [`Elapsed::Unknown`] when
/// one did not. The token counts are the provider's own, summed.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ModelSpend {
    /// The provider, as configured.
    pub provider: String,
    /// The model id, as the provider spells it.
    pub model: String,
    /// How many `model_call.started` rows the log holds for it.
    pub calls: u64,
    /// How many `model_call.finished` rows the log holds for it.
    pub finished: u64,
    /// Prompt tokens the provider reported, summed over the finished calls.
    pub input: u64,
    /// Completion tokens, reasoning included, summed.
    pub output: u64,
    /// The summed time between a call's two rows.
    pub latency: Elapsed,
}

impl ModelSpend {
    /// The cache hit rate, which the log cannot answer.
    ///
    /// Always [`None`]: `model_call.finished` records no cached tokens, so the
    /// only honest figure is "unknown". The method exists so a renderer has to
    /// write the word rather than print a percentage it does not have; it
    /// becomes a number when the row carries one.
    #[must_use]
    pub const fn cache_hit_rate(&self) -> Option<u64> {
        None
    }
}

/// What one run settled, and what it took.
///
/// The key is the run because the row records no item. A reader that wants
/// per-item cost needs the budget row to name the item, which is a producer
/// change and not a fold.
///
/// The last three fields are not money: they are the work the run needed from
/// a person. They live on this row because a `permission.answered` and an
/// `error.recorded` name the same run a settlement does.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct RunSpend {
    /// The run that spent it.
    pub run: RunId,
    /// How many `budget.settled` rows named it.
    pub settlements: u64,
    /// Weighted tokens the reservations held, summed.
    pub reserved: u64,
    /// Weighted tokens the settlements charged, summed. May exceed `reserved`:
    /// an overrun is recorded, not refused.
    pub settled: u64,
    /// How many `permission.answered` rows named it: each is a decision a
    /// person made, which is what an intervention is.
    pub interventions: u64,
    /// How many of those decisions refused the request.
    pub denied: u64,
    /// How many `error.recorded` rows named it. A failure count is not a retry
    /// count, and the report says so beside the number.
    pub failures: u64,
}

impl RunSpend {
    /// An empty row for `run`, before any event adds to it.
    const fn new(run: RunId) -> Self {
        Self {
            run,
            settlements: 0,
            reserved: 0,
            settled: 0,
            interventions: 0,
            denied: 0,
            failures: 0,
        }
    }
}

/// The mutable fold for one model, turned into a [`ModelSpend`] at the end.
#[derive(Default)]
struct ModelBuilder {
    calls: u64,
    finished: u64,
    input: u64,
    output: u64,
    elapsed_millis: u64,
    elapsed_unknown: bool,
    pending: BTreeMap<RunId, VecDeque<i64>>,
}

impl ModelBuilder {
    /// Close the oldest open call for `run`, if there is one.
    ///
    /// A finish with no matching start, and a pair whose finish precedes its
    /// start, both make the elapsed total unknown: neither is a zero.
    fn close(&mut self, run: RunId, finished_at: i64) {
        let Some(started_at) = self.pending.get_mut(&run).and_then(VecDeque::pop_front) else {
            self.elapsed_unknown = true;
            return;
        };
        match finished_at.checked_sub(started_at) {
            Some(delta) if delta >= 0 => {
                self.elapsed_millis = self
                    .elapsed_millis
                    .saturating_add(u64::try_from(delta).unwrap_or_default());
            }
            _ => self.elapsed_unknown = true,
        }
    }

    /// Freeze the fold, with a start that was never closed counted as unknown.
    fn finish(self, provider: String, model: String) -> ModelSpend {
        let unclosed = self.pending.values().any(|queue| !queue.is_empty());
        let latency = if self.elapsed_unknown || unclosed {
            Elapsed::Unknown
        } else {
            Elapsed::Known(self.elapsed_millis)
        };
        ModelSpend {
            provider,
            model,
            calls: self.calls,
            finished: self.finished,
            input: self.input,
            output: self.output,
            latency,
        }
    }
}

/// The row for one run, created on first sight.
///
/// Three event kinds name a run - a settlement, a permission answer and a
/// recorded failure - so the row is looked up once here instead of three times
/// in the fold, where one of them would eventually forget a field.
fn run_at(runs: &mut BTreeMap<RunId, RunSpend>, run: RunId) -> &mut RunSpend {
    runs.entry(run).or_insert_with(|| RunSpend::new(run))
}

/// The builder for one model, created on first sight.
fn builder_at<'a>(
    builders: &'a mut Vec<(String, String, ModelBuilder)>,
    index: &mut BTreeMap<(String, String), usize>,
    provider: &str,
    model: &str,
) -> &'a mut ModelBuilder {
    let key = (provider.to_owned(), model.to_owned());
    let position = *index.entry(key).or_insert_with(|| {
        builders.push((
            provider.to_owned(),
            model.to_owned(),
            ModelBuilder::default(),
        ));
        builders.len() - 1
    });
    &mut builders[position].2
}
