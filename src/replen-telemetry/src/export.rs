//! The cost report as one versioned JSON document.
//!
//! This module is the **decision** the census row for this crate was waiting
//! for: the crate renders its own wire shape rather than deriving one, so the
//! shape is written here once and `serde` stays out of the manifest. The
//! encoding is [`crate::replen_events::Json`] - canonical, sorted members, integers only -
//! which the event crate already owns, so a reader that can read a payload body
//! can read this document.
//!
//! # The schema is a string, and a reader looks it up by name
//!
//! [`SCHEMA`] is `replen.cost/1`. It is a member of the document like any other,
//! and a reader that must branch on the version looks it up by name rather
//! than by position: [`Json::object`] is a `BTreeMap`, so the members emit in
//! sorted order - `models`, `not_recorded`, `runs`, `schema`, `session`,
//! `totals` - and a document whose first member was the version would be a
//! document this encoder cannot produce. The rule for changing it is the event
//! schema's: a member may be **added** without a new version, because a reader
//! looks members up by name and ignores what it does not know; a member may not
//! be renamed, retyped or removed without one, because that breaks a reader
//! that exists.
//!
//! # What is in it, and what is deliberately not
//!
//! Only numbers the log recorded, plus the names of the facts it did not
//! ([`NOT_RECORDED`]). No prompt text, no tool argument, no permission reason,
//! no failure message, no file content and no credential reaches this
//! document: every member is a count, a name, an identifier, an elapsed time or
//! `null`.
//!
//! An unknown is `null`, never `0` - a latency the log could not measure and a
//! cache hit rate it cannot compute are both `null`, and a consumer that reads
//! `0` there is reading a number nobody measured.

use crate::replen_events::Json;

use crate::replen_telemetry::cost::{CostReport, NOT_RECORDED};

/// The version of the document this build writes.
///
/// `replen.cost/<major>`, in the same spirit as `crate::replen_events::EVENT_SCHEMA`: the
/// number moves when an existing member changes meaning, not when one is added.
pub const SCHEMA: &str = "replen.cost/1";

/// Render a report as its canonical JSON text.
///
/// `session` is the name the caller asked for: it is metadata the report itself
/// does not hold, and a document read months later is useless without it. The
/// text is one line and ends without a newline: a caller that prints it decides
/// how it terminates, so two consumers cannot disagree about whether the
/// trailing byte belongs to the document.
#[must_use]
pub fn render(session: &str, report: &CostReport) -> String {
    let models: Vec<Json> = report
        .models()
        .iter()
        .map(|spend| {
            Json::object([
                ("provider", Json::text(spend.provider.clone())),
                ("model", Json::text(spend.model.clone())),
                ("calls", Json::int(spend.calls)),
                ("finished", Json::int(spend.finished)),
                ("input", Json::int(spend.input)),
                ("output", Json::int(spend.output)),
                ("latency_ms", optional_int(spend.latency.millis())),
                ("cache_hit_rate", optional_int(spend.cache_hit_rate())),
            ])
        })
        .collect();

    let runs: Vec<Json> = report
        .runs()
        .iter()
        .map(|spend| {
            Json::object([
                ("run", Json::text(spend.run.to_string())),
                ("settlements", Json::int(spend.settlements)),
                ("reserved", Json::int(spend.reserved)),
                ("settled", Json::int(spend.settled)),
                ("interventions", Json::int(spend.interventions)),
                ("denied", Json::int(spend.denied)),
                ("failures", Json::int(spend.failures)),
            ])
        })
        .collect();

    let not_recorded: Vec<Json> = NOT_RECORDED.iter().map(|line| Json::text(*line)).collect();

    let document = Json::object([
        ("schema", Json::text(SCHEMA)),
        ("session", Json::text(session)),
        ("models", Json::Array(models)),
        ("runs", Json::Array(runs)),
        (
            "totals",
            Json::object([
                ("input", Json::int(report.input())),
                ("output", Json::int(report.output())),
                ("reserved", Json::int(report.reserved())),
                ("settled", Json::int(report.settled())),
                ("latency_ms", optional_int(report.latency().millis())),
                ("interventions", Json::int(report.interventions())),
                ("denied", Json::int(report.denied())),
                ("failures", Json::int(report.failures())),
                (
                    "failures_without_run",
                    Json::int(report.failures_without_run()),
                ),
            ]),
        ),
        ("not_recorded", Json::Array(not_recorded)),
    ]);
    document.to_text()
}

/// A count, or `null` when the log did not measure it.
fn optional_int(value: Option<u64>) -> Json {
    value.map_or(Json::Null, Json::int)
}
