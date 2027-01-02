//! H8.3: a recorded log projects to exact per-model and per-run cost facts.
//!
//! Every fixture here is a log written by hand with fixed positions and fixed
//! timestamps. Nothing in these tests starts a run, reads a clock or touches a
//! store: the input is a recording, so the expected numbers are the recording's
//! arithmetic and not whatever the host happened to measure.
//!
//! The two tests that matter most are the ones about absence. A model the log
//! never called is not a zero row, an unpaired call's latency is `unknown`
//! rather than `0`, and the export says `null` where the log has no
//! measurement - because a consumer reading `0` there would be reading a
//! number nobody took.

use replen_base::replen_core::{RunId, SessionId};
use replen_base::replen_events::{Actor, Event, EventDraft, Json, Payload, Seq, Timestamp};
use replen_base::replen_telemetry::cost::NOT_RECORDED;
use replen_base::replen_telemetry::{CostReport, Elapsed, export};

const SESSION: &str = "sess_0000000000000000000000000a";
const RUN: &str = "run_0000000000000000000000000a";
const OTHER_RUN: &str = "run_0000000000000000000000000b";
const MODEL: &str = "deepseek-v4.1-flash";
const PROVIDER: &str = "synthetic";
const OTHER_MODEL: &str = "opus";

fn session() -> SessionId {
    SessionId::parse(SESSION).unwrap_or_else(|error| panic!("{SESSION} should parse: {error}"))
}

fn run() -> RunId {
    RunId::parse(RUN).unwrap_or_else(|error| panic!("{RUN} should parse: {error}"))
}

fn other_run() -> RunId {
    RunId::parse(OTHER_RUN).unwrap_or_else(|error| panic!("{OTHER_RUN} should parse: {error}"))
}

fn position(value: u64) -> Seq {
    Seq::new(value).unwrap_or_else(|error| panic!("{value} should be a position: {error}"))
}

fn model_actor(model: &str) -> Actor {
    Actor::Model {
        model: model.to_owned(),
    }
}

/// One `model_call.started` row.
fn call_started(seq: u64, at: i64, run: RunId, model: &str) -> Event {
    EventDraft::new(
        Timestamp::from_millis(at),
        model_actor(model),
        Payload::ModelCallStarted {
            run,
            provider: PROVIDER.to_owned(),
            model: model.to_owned(),
        },
    )
    .at(position(seq))
}

/// One `model_call.finished` row.
fn call_finished(seq: u64, at: i64, run: RunId, model: &str, input: u64, output: u64) -> Event {
    EventDraft::new(
        Timestamp::from_millis(at),
        model_actor(model),
        Payload::ModelCallFinished {
            run,
            provider: PROVIDER.to_owned(),
            model: model.to_owned(),
            input_tokens: input,
            output_tokens: output,
            stop_reason: String::from("stop"),
        },
    )
    .at(position(seq))
}

/// One `budget.settled` row.
fn settled(seq: u64, at: i64, run: RunId, reserved: u64, actual: u64) -> Event {
    EventDraft::new(
        Timestamp::from_millis(at),
        Actor::System,
        Payload::BudgetSettled {
            session: session(),
            run,
            reserved,
            actual,
        },
    )
    .at(position(seq))
}

/// One `permission.answered` row: a decision a person made.
#[derive(Clone, Copy)]
enum PermissionDecision {
    Allowed,
    Denied,
}

fn answered(seq: u64, at: i64, run: RunId, tool: &str, decision: PermissionDecision) -> Event {
    EventDraft::new(
        Timestamp::from_millis(at),
        Actor::User,
        Payload::PermissionAnswered {
            session: session(),
            run,
            tool: tool.to_owned(),
            allowed: matches!(decision, PermissionDecision::Allowed),
        },
    )
    .at(position(seq))
}

/// One `error.recorded` row, with the run the producer recorded.
fn failed(seq: u64, at: i64, run: Option<RunId>, code: &str) -> Event {
    EventDraft::new(
        Timestamp::from_millis(at),
        Actor::System,
        Payload::ErrorRecorded {
            session: session(),
            run,
            code: code.to_owned(),
            message: String::from("a failure message a report must never quote"),
        },
    )
    .at(position(seq))
}

#[test]
fn a_paired_call_reports_its_tokens_and_its_latency() {
    let report = CostReport::project(&[
        call_started(1, 1_000, run(), MODEL),
        call_finished(2, 1_250, run(), MODEL, 1_200, 40),
    ]);

    let spend = report
        .model(PROVIDER, MODEL)
        .unwrap_or_else(|| panic!("{MODEL} was called, so it has a row"));
    assert_eq!(spend.calls, 1);
    assert_eq!(spend.finished, 1);
    assert_eq!(spend.input, 1_200);
    assert_eq!(spend.output, 40);
    assert_eq!(spend.latency, Elapsed::Known(250));
    assert_eq!(report.latency(), Elapsed::Known(250));
}

#[test]
fn an_unpaired_call_makes_the_latency_unknown_and_is_still_reported() {
    let started_only = CostReport::project(&[call_started(1, 1_000, run(), MODEL)]);
    let spend = started_only
        .model(PROVIDER, MODEL)
        .unwrap_or_else(|| panic!("a start row is a call"));
    assert_eq!(spend.calls, 1);
    assert_eq!(spend.finished, 0);
    assert_eq!(spend.latency, Elapsed::Unknown);

    let finished_only = CostReport::project(&[call_finished(1, 1_000, run(), MODEL, 10, 2)]);
    let spend = finished_only
        .model(PROVIDER, MODEL)
        .unwrap_or_else(|| panic!("a finish row is a call"));
    assert_eq!(spend.calls, 0);
    assert_eq!(spend.finished, 1);
    assert_eq!(spend.latency, Elapsed::Unknown);
}

#[test]
fn one_unpaired_model_makes_the_session_latency_unknown() {
    let report = CostReport::project(&[
        call_started(1, 1_000, run(), MODEL),
        call_finished(2, 1_250, run(), MODEL, 10, 2),
        call_started(3, 2_000, run(), OTHER_MODEL),
    ]);

    let measured = report
        .model(PROVIDER, MODEL)
        .unwrap_or_else(|| panic!("{MODEL} paired"));
    assert_eq!(measured.latency, Elapsed::Known(250));
    assert_eq!(
        report.latency(),
        Elapsed::Unknown,
        "a total that skipped the unpaired call would be smaller than the session took"
    );
}

#[test]
fn models_are_counted_apart_and_in_the_order_the_log_first_named_them() {
    let report = CostReport::project(&[
        call_started(1, 1_000, run(), OTHER_MODEL),
        call_started(2, 1_100, run(), MODEL),
        call_finished(3, 1_200, run(), OTHER_MODEL, 100, 10),
        call_finished(4, 1_300, run(), MODEL, 200, 20),
        call_started(5, 1_400, run(), MODEL),
        call_finished(6, 1_500, run(), MODEL, 300, 30),
    ]);

    let names: Vec<&str> = report
        .models()
        .iter()
        .map(|spend| spend.model.as_str())
        .collect();
    assert_eq!(names, [OTHER_MODEL, MODEL]);
    assert_eq!(report.input(), 600);
    assert_eq!(report.output(), 60);

    let model = report
        .model(PROVIDER, MODEL)
        .unwrap_or_else(|| panic!("{MODEL} was called"));
    assert_eq!(model.calls, 2);
    assert_eq!(model.finished, 2);
    assert_eq!(model.input, 500);
    assert_eq!(model.output, 50);
    assert_eq!(model.latency, Elapsed::Known(300));
}

#[test]
fn a_settlement_is_grouped_by_the_run_that_spent_it() {
    let report = CostReport::project(&[
        settled(1, 1_000, run(), 4_096, 4_500),
        settled(2, 2_000, other_run(), 1_000, 800),
        settled(3, 3_000, run(), 100, 120),
    ]);

    assert_eq!(report.runs().len(), 2);
    let first = report
        .runs()
        .iter()
        .find(|spend| spend.run == run())
        .unwrap_or_else(|| panic!("the run settled twice"));
    assert_eq!(first.settlements, 2);
    assert_eq!(first.reserved, 4_196);
    assert_eq!(first.settled, 4_620, "an overrun is recorded, not refused");

    assert_eq!(report.settled(), 5_420);
    assert_eq!(report.reserved(), 5_196);
}

#[test]
fn a_person_answering_a_permission_is_an_intervention_counted_per_run() {
    let report = CostReport::project(&[
        answered(1, 1_000, run(), "shell", PermissionDecision::Allowed),
        answered(2, 1_100, run(), "edit", PermissionDecision::Denied),
        answered(3, 1_200, other_run(), "shell", PermissionDecision::Allowed),
    ]);

    assert_eq!(report.interventions(), 3);
    assert_eq!(report.denied(), 1, "one answer refused the request");

    let first = report
        .runs()
        .iter()
        .find(|spend| spend.run == run())
        .unwrap_or_else(|| panic!("the run was answered twice"));
    assert_eq!(first.interventions, 2);
    assert_eq!(first.denied, 1);
    assert_eq!(first.settlements, 0, "an answer is not a settlement");
}

#[test]
fn a_recorded_failure_is_counted_against_its_run() {
    let report = CostReport::project(&[
        failed(1, 1_000, Some(run()), "provider.timeout"),
        failed(2, 2_000, Some(run()), "tool.denied"),
        failed(3, 3_000, Some(other_run()), "provider.timeout"),
    ]);

    assert_eq!(report.failures(), 3);
    assert_eq!(report.failures_without_run(), 0);
    let first = report
        .runs()
        .iter()
        .find(|spend| spend.run == run())
        .unwrap_or_else(|| panic!("the run failed twice"));
    assert_eq!(first.failures, 2);
}

#[test]
fn a_failure_that_names_no_run_is_reported_rather_than_dropped() {
    // `error.recorded.run` is optional, so a failure recorded before a run
    // existed has nowhere to go in the per-run table. Counting it as zero
    // there would be an absence printed as a number.
    let report = CostReport::project(&[
        failed(1, 1_000, None, "session.open"),
        failed(2, 2_000, Some(run()), "provider.timeout"),
    ]);

    assert_eq!(report.failures(), 1, "only the attributed one is in a row");
    assert_eq!(report.failures_without_run(), 1);
}

#[test]
fn a_failure_is_not_presented_as_a_retry_count() {
    assert!(
        NOT_RECORDED.iter().any(|line| line.starts_with("retries")),
        "the log records a failure and not the attempt that followed it"
    );
    assert!(
        NOT_RECORDED.iter().any(|line| line.starts_with("reviews")),
        "no event kind records a review"
    );
    assert!(
        !NOT_RECORDED
            .iter()
            .any(|line| line.starts_with("interventions")),
        "interventions are counted, so they are not an absence"
    );
}

#[test]
fn a_cache_hit_rate_is_unknown_rather_than_zero() {
    let report = CostReport::project(&[
        call_started(1, 1_000, run(), MODEL),
        call_finished(2, 1_250, run(), MODEL, 1_200, 40),
    ]);
    let spend = report
        .model(PROVIDER, MODEL)
        .unwrap_or_else(|| panic!("{MODEL} was called"));

    assert_eq!(
        spend.cache_hit_rate(),
        None,
        "model_call.finished records no cached tokens, so there is no rate to report"
    );
    assert!(
        NOT_RECORDED
            .iter()
            .any(|line| line.starts_with("cached input")),
        "the report has to name the fact it cannot compute"
    );
}

#[test]
fn an_empty_log_projects_to_an_empty_report() {
    let report = CostReport::project(&[]);
    assert!(report.models().is_empty(), "no model was called");
    assert!(report.runs().is_empty(), "nothing settled");
    assert_eq!(report.input(), 0);
    assert_eq!(report.output(), 0);
    assert_eq!(report.settled(), 0);
    assert_eq!(report.latency(), Elapsed::Known(0));
}

#[test]
fn the_export_names_its_schema_and_prints_null_for_an_unknown() {
    let report = CostReport::project(&[
        call_started(1, 1_000, run(), MODEL),
        call_finished(2, 1_250, run(), MODEL, 1_200, 40),
        settled(3, 1_300, run(), 4_096, 4_500),
    ]);
    let text = export::render("fixture", &report);
    let document = Json::parse(&text).unwrap_or_else(|error| panic!("not JSON: {error}"));

    assert_eq!(
        document.get("schema").and_then(Json::as_text),
        Some(export::SCHEMA),
        "a reader looks the version up by name"
    );
    assert_eq!(export::SCHEMA, "replen.cost/1");
    // `Json::object` is a `BTreeMap`, so the members emit sorted and the
    // version is not the first one. Pinning that here keeps the module doc -
    // which says a reader must not read the version by position - from
    // drifting back to a claim the encoder cannot satisfy.
    assert!(
        text.starts_with(r#"{"models""#),
        "the members emit sorted, so `schema` is not first: {text}"
    );

    let totals = document
        .get("totals")
        .unwrap_or_else(|| panic!("the document has totals"));
    assert_eq!(totals.get("settled").and_then(Json::as_u64), Some(4_500));
    assert_eq!(totals.get("latency_ms").and_then(Json::as_u64), Some(250));

    // An unmeasured latency is `null`, not `0`: the fixture above has none, so
    // the unpaired one below is what pins the difference.
    let unpaired = export::render(
        "fixture",
        &CostReport::project(&[call_started(1, 1_000, run(), MODEL)]),
    );
    let document = Json::parse(&unpaired).unwrap_or_else(|error| panic!("not JSON: {error}"));
    let model = document
        .get("models")
        .and_then(|models| match models {
            Json::Array(rows) => rows.first().cloned(),
            _ => None,
        })
        .unwrap_or_else(|| panic!("one model row"));
    assert_eq!(
        model.get("latency_ms"),
        Some(&Json::Null),
        "a latency the log could not measure is null"
    );
    assert_eq!(
        model.get("cache_hit_rate"),
        Some(&Json::Null),
        "a cache hit rate the log cannot compute is null"
    );
}

#[test]
fn the_export_carries_the_interventions_and_failures_of_each_run() {
    let report = CostReport::project(&[
        settled(1, 1_000, run(), 4_096, 4_500),
        answered(2, 1_100, run(), "shell", PermissionDecision::Allowed),
        answered(3, 1_200, run(), "edit", PermissionDecision::Denied),
        failed(4, 1_300, Some(run()), "provider.timeout"),
        failed(5, 1_400, None, "session.open"),
    ]);
    let text = export::render("fixture", &report);
    let document = Json::parse(&text).unwrap_or_else(|error| panic!("not JSON: {error}"));

    let run_row = document
        .get("runs")
        .and_then(|runs| match runs {
            Json::Array(rows) => rows.first().cloned(),
            _ => None,
        })
        .unwrap_or_else(|| panic!("one run row"));
    assert_eq!(run_row.get("interventions").and_then(Json::as_u64), Some(2));
    assert_eq!(run_row.get("denied").and_then(Json::as_u64), Some(1));
    assert_eq!(run_row.get("failures").and_then(Json::as_u64), Some(1));

    let totals = document
        .get("totals")
        .unwrap_or_else(|| panic!("the document has totals"));
    assert_eq!(totals.get("interventions").and_then(Json::as_u64), Some(2));
    assert_eq!(totals.get("denied").and_then(Json::as_u64), Some(1));
    assert_eq!(totals.get("failures").and_then(Json::as_u64), Some(1));
    assert_eq!(
        totals.get("failures_without_run").and_then(Json::as_u64),
        Some(1),
        "a failure with no run is counted where a reader can see it"
    );
}

#[test]
fn the_export_carries_no_prompt_text_and_no_tool_argument() {
    // A log that holds content of every kind the Work forbids from telemetry,
    // plus the cost rows. The export must be a function of the numbers alone.
    let prompt = "the owner's prompt, verbatim, with a secret in it";
    let arguments = "{\"code\":\"open('/etc/shadow')\"}";
    let events = [
        EventDraft::new(
            Timestamp::from_millis(500),
            Actor::User,
            Payload::PromptSubmitted {
                session: session(),
                run: run(),
                text: prompt.to_owned(),
            },
        )
        .at(position(1)),
        EventDraft::new(
            Timestamp::from_millis(600),
            Actor::Tool {
                tool: String::from("repl"),
            },
            Payload::ToolCallStarted {
                run: run(),
                tool: String::from("repl"),
                arguments: arguments.to_owned(),
            },
        )
        .at(position(2)),
        call_started(3, 1_000, run(), MODEL),
        call_finished(4, 1_250, run(), MODEL, 1_200, 40),
        failed(5, 1_300, Some(run()), "provider.timeout"),
    ];

    let text = export::render("fixture", &CostReport::project(&events));
    assert!(
        !text.contains(prompt),
        "the prompt body is not telemetry: {text}"
    );
    assert!(
        !text.contains("shadow"),
        "a tool argument is not telemetry: {text}"
    );
    assert!(
        !text.contains("a failure message a report must never quote"),
        "a failure's prose is not telemetry: {text}"
    );
    assert!(
        text.contains(MODEL),
        "the model id is a number's label: {text}"
    );
}
