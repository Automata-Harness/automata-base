//! H9.2a: a recorded log projects to exact per-command facts.
//!
//! Every fixture here is a log written by hand with fixed positions and fixed
//! timestamps. Nothing in these tests starts a run, reads a clock or touches a
//! store: the input is a recording, so the expected numbers are the recording's
//! arithmetic and not whatever the host happened to measure.

use replen_base::replen_core::{RunId, SessionId};
use replen_base::replen_events::{Actor, Event, EventDraft, Payload, Seq, Timestamp};
use replen_base::replen_telemetry::{CommandKind, Elapsed, SessionTelemetry};

const SESSION: &str = "sess_0000000000000000000000000a";
const RUN: &str = "run_0000000000000000000000000a";
const OTHER_RUN: &str = "run_0000000000000000000000000b";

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

fn actor(tool: &str) -> Actor {
    Actor::Tool {
        tool: tool.to_owned(),
    }
}

/// One `tool_call.started` row.
fn started(seq: u64, at: i64, tool: &str) -> Event {
    EventDraft::new(
        Timestamp::from_millis(at),
        actor(tool),
        Payload::ToolCallStarted {
            run: run(),
            tool: tool.to_owned(),
            arguments: String::from("{\"code\":\"1 + 1\"}"),
        },
    )
    .at(position(seq))
}

/// One `tool_call.finished` row.
#[derive(Clone, Copy)]
enum ToolOutcome {
    Ok,
    Failed,
}

fn finished(seq: u64, at: i64, tool: &str, outcome: ToolOutcome) -> Event {
    EventDraft::new(
        Timestamp::from_millis(at),
        actor(tool),
        Payload::ToolCallFinished {
            run: run(),
            tool: tool.to_owned(),
            ok: matches!(outcome, ToolOutcome::Ok),
            summary: String::from("2"),
        },
    )
    .at(position(seq))
}

/// One `error.recorded` row, caused by `cause` when the log names one.
fn error(seq: u64, at: i64, code: &str, cause: Option<u64>) -> Event {
    error_on(seq, at, code, cause, Some(run()))
}

/// One `error.recorded` row whose own `run` is chosen by the caller.
fn error_on(seq: u64, at: i64, code: &str, cause: Option<u64>, run: Option<RunId>) -> Event {
    let draft = EventDraft::new(
        Timestamp::from_millis(at),
        Actor::System,
        Payload::ErrorRecorded {
            session: session(),
            run,
            code: code.to_owned(),
            message: String::from("the call did not finish"),
        },
    );
    match cause {
        Some(cause) => draft.caused_by(position(cause)),
        None => draft,
    }
    .at(position(seq))
}

/// One row that is not a command and not a failure: the filler a chained log
/// puts between two facts that have nothing to do with each other.
fn unrelated(seq: u64, at: i64) -> Event {
    EventDraft::new(
        Timestamp::from_millis(at),
        Actor::System,
        Payload::SessionResumed { session: session() },
    )
    .at(position(seq))
}

/// A recording in which all four command kinds ran, with exact durations.
///
/// This is the **mapping**, not today's log. Only `repl` has a producer right
/// now (both dispatchers refuse any other tool name before writing), so the
/// `skill.call`, `mcp.call` and `shell` rows are the shape a future producer
/// will write. The test pins the classification a report will read; it does not
/// claim the tree writes those rows.
fn every_kind() -> Vec<Event> {
    vec![
        started(1, 1_000, "repl"),
        finished(2, 1_150, "repl", ToolOutcome::Ok),
        started(3, 2_000, "repl"),
        finished(4, 2_400, "repl", ToolOutcome::Ok),
        started(5, 3_000, "skill.call"),
        finished(6, 3_500, "skill.call", ToolOutcome::Ok),
        started(7, 4_000, "mcp.call"),
        finished(8, 4_250, "mcp.call", ToolOutcome::Ok),
        started(9, 5_000, "shell"),
        finished(10, 5_100, "shell", ToolOutcome::Ok),
    ]
}

#[test]
fn a_recorded_log_counts_the_four_command_kinds_apart() {
    let telemetry = SessionTelemetry::project(&every_kind());

    let cell = telemetry.command(CommandKind::CellStatement);
    assert_eq!(cell.calls, 2, "two `repl` calls");
    assert_eq!(cell.finished, 2);
    assert_eq!(cell.elapsed, Elapsed::Known(550), "150 ms + 400 ms");

    let skill = telemetry.command(CommandKind::SkillInvocation);
    assert_eq!(skill.calls, 1, "one `skill.call`");
    assert_eq!(skill.elapsed, Elapsed::Known(500));

    let mcp = telemetry.command(CommandKind::McpCall);
    assert_eq!(mcp.calls, 1, "one `mcp.call`");
    assert_eq!(mcp.elapsed, Elapsed::Known(250));

    let tool = telemetry.command(CommandKind::ToolCall);
    assert_eq!(
        tool.calls, 1,
        "one call to a tool that is none of the other three"
    );
    assert_eq!(tool.elapsed, Elapsed::Known(100));

    // Four kinds, four answers: no merged total exists to compare against.
    assert_eq!(telemetry.commands().len(), 4);
    assert_eq!(telemetry.unattributed(), []);
}

#[test]
fn a_failure_follows_a_non_adjacent_cause() {
    // The cause is row 2 (a `repl` command). Row 3 is unrelated, so an
    // adjacency implementation would land the error on the row before it -
    // which is no command at all - and report it unattributed. This is the
    // shape a chained log does *not* produce, and the one the fold is written
    // for: the store accepts any position as a cause.
    let log = vec![
        started(1, 1_000, "repl"),
        finished(2, 1_400, "repl", ToolOutcome::Failed),
        unrelated(3, 1_500),
        error(4, 1_600, "kernel.cell_crashed", Some(2)),
    ];

    let telemetry = SessionTelemetry::project(&log);
    let cell = telemetry.command(CommandKind::CellStatement);
    assert_eq!(
        cell.failures.len(),
        1,
        "attributed by causation, not adjacency"
    );
    assert_eq!(cell.failures[0].code, "kernel.cell_crashed");
    assert_eq!(cell.failures[0].seq, position(4));
    assert_eq!(
        telemetry.unattributed(),
        [],
        "the row before the error is not a command, and adjacency would say so"
    );
}

#[test]
fn a_failure_reports_the_causing_commands_run_when_the_rows_disagree() {
    // The error row names a different run than the command it was caused by.
    // The command's run is the one a caller looks up, so that is the answer.
    let log = vec![
        started(1, 1_000, "repl"),
        finished(2, 1_400, "repl", ToolOutcome::Failed),
        error_on(3, 1_500, "kernel.cell_crashed", Some(2), Some(other_run())),
    ];

    let telemetry = SessionTelemetry::project(&log);
    let cell = telemetry.command(CommandKind::CellStatement);
    assert_eq!(cell.failures.len(), 1);
    assert_eq!(cell.failures[0].run, Some(run()), "the command's run");
}

#[test]
fn a_skill_called_inside_a_cell_is_one_cell_statement() {
    // Today a skill invocation is a capability a cell reaches
    // (`ai.skill.call(..)`), so the log holds one `repl` row pair and nothing
    // else. The reserved `skill.call` kind is zero here - the honest answer for
    // a producer that does not exist yet.
    let log = vec![
        started(1, 1_000, "repl"),
        finished(2, 1_600, "repl", ToolOutcome::Ok),
    ];

    let telemetry = SessionTelemetry::project(&log);
    assert_eq!(telemetry.command(CommandKind::CellStatement).calls, 1);
    assert_eq!(
        telemetry.command(CommandKind::CellStatement).elapsed,
        Elapsed::Known(600)
    );
    assert_eq!(telemetry.command(CommandKind::SkillInvocation).calls, 0);
    assert_eq!(telemetry.command(CommandKind::McpCall).calls, 0);
    assert_eq!(telemetry.command(CommandKind::ToolCall).calls, 0);
}

#[test]
fn a_failure_is_counted_with_its_typed_code() {
    // A `skill.call` row pair: the mapping a skill producer will write. The
    // attribution rule is the same one today's `repl` rows use.
    let log = vec![
        started(1, 1_000, "skill.call"),
        finished(2, 1_400, "skill.call", ToolOutcome::Failed),
        error(3, 1_401, "skill.worker_crashed", Some(2)),
    ];

    let telemetry = SessionTelemetry::project(&log);
    let skill = telemetry.command(CommandKind::SkillInvocation);
    assert_eq!(skill.failures.len(), 1);
    assert_eq!(skill.failures[0].code, "skill.worker_crashed");
    assert_eq!(
        skill.failures[0].seq,
        position(3),
        "the failure names its event"
    );
    assert_eq!(skill.failures[0].run, Some(run()));

    // The other three kinds did not fail, and none of them inherited it.
    for kind in [
        CommandKind::CellStatement,
        CommandKind::ToolCall,
        CommandKind::McpCall,
    ] {
        assert!(telemetry.command(kind).failures.is_empty(), "{kind}");
    }
    assert_eq!(telemetry.unattributed(), []);
}

#[test]
fn a_failure_no_command_caused_is_reported_rather_than_dropped() {
    let log = vec![error(1, 1_000, "provider.timeout", None)];

    let telemetry = SessionTelemetry::project(&log);
    assert_eq!(telemetry.unattributed().len(), 1);
    assert_eq!(telemetry.unattributed()[0].code, "provider.timeout");
    for kind in CommandKind::ALL {
        assert!(telemetry.command(kind).failures.is_empty(), "{kind}");
    }
}

#[test]
fn a_missing_finish_is_unknown_while_an_absent_command_is_zero() {
    // One skill call started and never finished: the log holds no end for it.
    let log = vec![started(1, 1_000, "skill.call")];

    let telemetry = SessionTelemetry::project(&log);

    let skill = telemetry.command(CommandKind::SkillInvocation);
    assert_eq!(skill.calls, 1, "the attempt happened and is counted");
    assert_eq!(skill.finished, 0);
    assert_eq!(
        skill.elapsed,
        Elapsed::Unknown,
        "a start with no finish is unknown, never 0"
    );
    assert_eq!(skill.elapsed.millis(), None);

    // The cell never ran at all, which is a real zero and not an unknown.
    let cell = telemetry.command(CommandKind::CellStatement);
    assert_eq!(cell.calls, 0);
    assert_eq!(cell.elapsed, Elapsed::Known(0));
}

#[test]
fn a_finish_with_no_start_is_unknown_too() {
    let log = vec![finished(1, 1_000, "repl", ToolOutcome::Ok)];

    let telemetry = SessionTelemetry::project(&log);
    let cell = telemetry.command(CommandKind::CellStatement);
    assert_eq!(cell.calls, 0);
    assert_eq!(cell.finished, 1);
    assert_eq!(cell.elapsed, Elapsed::Unknown);
}

#[test]
fn an_empty_session_projects_to_zeroes_not_to_an_error() {
    let telemetry = SessionTelemetry::project(&[]);

    for kind in CommandKind::ALL {
        let stats = telemetry.command(kind);
        assert_eq!(stats.calls, 0, "{kind}");
        assert_eq!(stats.finished, 0, "{kind}");
        assert_eq!(stats.elapsed, Elapsed::Known(0), "{kind}");
        assert!(stats.failures.is_empty(), "{kind}");
    }
    assert_eq!(telemetry.unattributed(), []);
}

#[test]
fn the_same_log_projects_twice_to_the_same_answer() {
    let log = every_kind();

    let first = SessionTelemetry::project(&log);
    let second = SessionTelemetry::project(&log);
    assert_eq!(first, second);

    // A log that also holds failures and an unmeasured call is still stable.
    let mut mixed = every_kind();
    mixed.push(started(11, 6_000, "mcp.call"));
    mixed.push(finished(12, 6_300, "mcp.call", ToolOutcome::Failed));
    mixed.push(error(13, 6_301, "mcp.tool_error", Some(12)));
    assert_eq!(
        SessionTelemetry::project(&mixed),
        SessionTelemetry::project(&mixed)
    );
}
