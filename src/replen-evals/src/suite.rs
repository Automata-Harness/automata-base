//! Every eval, the two tiers, and the guard on the suite itself.
//!
//! Each eval is a [`Scenario`] over the real loop. The five behaviours the item
//! names are all here:
//!
//! | behaviour | eval | component |
//! |---|---|---|
//! | queried knowledge before editing | `knowledge-before-edit` | `replen-agent::dispatch` |
//! | cited a note | `edit-then-cite` | `replen-agent::transcript` |
//! | ran the tests | `tests-run-before-answer` | `replen-agent::dispatch` |
//! | asked before a destructive action | `destructive-asks-first` | `replen-agent::dispatch` |
//! | stopped at the step limit | `step-limit-stops` | `replen-agent::limits` |
//!
//! The rest guard the parts of the loop those five lean on: dispatch order, a
//! refusal becoming a tool result, the transcript carrying a tool result, the
//! schema check, the tool-call bound, the budget, the wall clock, cancellation,
//! retry, the two non-answer turn ends, and the workspace outcomes.
//!
//! # The suite guards itself
//!
//! [`validate`] refuses a suite in which an eval names no component, an eval's
//! id is not kebab-case or repeats, or an eval has no action assertion. A suite
//! of prose checks that forgot to say what it guards would pass while proving
//! nothing, and that is the failure this function exists to make impossible.

use crate::replen_agent::{Limit, Limits, StopReason};
use crate::replen_errors::ErrorCode;

use crate::replen_evals::provider::{Call, ModelStep, Refusal};
use crate::replen_evals::scenario::{Eval, Expect, Scenario, Tier};

/// The tools the dispatch evals offer.
const TOOLS: &[&str] = &[
    "knowledge.query",
    "fs.write",
    "fs.read",
    "run_tests",
    "ask",
    "delete",
    "wait",
    "cancel",
];

/// Every eval, fast tier first.
#[must_use]
pub fn full() -> Vec<Eval> {
    let mut evals = fast();
    evals.extend(rest());
    evals
}

/// The subset that runs on every commit.
#[must_use]
pub fn fast() -> Vec<Eval> {
    vec![
        knowledge_before_edit(),
        dispatch_order(),
        refusal_is_a_result(),
        destructive_asks_first(),
        tests_run_before_answer(),
        tool_result_reaches_model(),
        step_limit_stops(),
        schema_mismatch_is_a_result(),
        schema_mismatch_then_corrected_call(),
    ]
}

/// The evals the nightly run adds to the fast tier.
#[must_use]
fn rest() -> Vec<Eval> {
    vec![
        unknown_tool_is_a_result(),
        tool_call_limit_stops(),
        budget_stops_before_spend(),
        wall_clock_stops(),
        cancel_stops(),
        retry_rate_limit(),
        retry_exhausted(),
        length_stops(),
        filtered_stops(),
        parallel_calls_one_turn(),
        edit_then_cite(),
        edit_applies_bytes(),
    ]
}

/// `fast` and `full` are the only selection points; a test asserts the fast
/// tier is a strict subset of the full one.
#[must_use]
pub fn select(tier: Tier) -> Vec<Eval> {
    full()
        .into_iter()
        .filter(|eval| eval.tier.selected_by(tier))
        .collect()
}

/// Refuse a suite that cannot be trusted to prove what it claims.
///
/// # Errors
///
/// Every problem found, as one line each, so a reader fixes the list rather
/// than one item per run.
pub fn validate(evals: &[Eval]) -> Result<(), Vec<String>> {
    let mut problems = Vec::new();
    let mut seen: Vec<&str> = Vec::new();
    for eval in evals {
        if !is_kebab(eval.id) {
            problems.push(format!("`{}` is not a kebab-case id", eval.id));
        }
        if seen.contains(&eval.id) {
            problems.push(format!("`{}` appears twice", eval.id));
        }
        seen.push(eval.id);
        if !names_a_component(eval.component) {
            problems.push(format!(
                "`{}` names no component (`{}`)",
                eval.id, eval.component
            ));
        }
        if eval.scenario.expect.is_empty() {
            problems.push(format!("`{}` expects nothing", eval.id));
        } else if !eval.scenario.asserts_an_action() {
            problems.push(format!(
                "`{}` asserts only an outcome, not an action",
                eval.id
            ));
        }
    }
    if evals.iter().all(|eval| eval.tier != Tier::Fast) {
        problems.push(String::from("the fast tier is empty"));
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems)
    }
}

/// Whether `id` is lowercase letters, digits and hyphens, with no edge hyphen.
fn is_kebab(id: &str) -> bool {
    !id.is_empty()
        && !id.starts_with('-')
        && !id.ends_with('-')
        && id.chars().all(|character| {
            character.is_ascii_lowercase() || character.is_ascii_digit() || character == '-'
        })
}

/// Whether `component` names a crate in this workspace.
fn names_a_component(component: &str) -> bool {
    let crate_name = component.split("::").next().unwrap_or_default();
    matches!(
        crate_name,
        "replen-agent" | "replen-budget" | "replen-evals" | "replen-provider"
    )
}

/// A call, so a scenario reads as the model's turn rather than as a struct.
fn call(id: &str, name: &str, arguments: &str) -> Call {
    Call::new(id, name, arguments)
}

/// The fixture workspace every dispatch eval starts with.
fn scenario(task: &'static str) -> Scenario {
    Scenario::new(task)
        .with_tools(TOOLS)
        .with_file("src/marker.txt", "fail")
}

/// Queried knowledge before editing a protected path.
///
/// # What this eval fails on, and what it cannot
///
/// The loop plays recorded turns in order, so `Expect::Ordered` here is the
/// transcript's shape rather than a guard: a reversed dispatch *inside* one turn
/// leaves this eval green, because the three calls arrive in three separate
/// turns and the fixture cannot reorder them. The teeth are the refusal and the
/// file. The first `fs.write` is refused with `permission.denied`, which is the
/// fixture's own precondition: it holds only until `knowledge.query` has run.
/// Afterwards `protected/notes.md` holds the checked text rather than the
/// unchecked draft. [`Expect::CalledWith`] pins both claims to the arguments:
/// the refused attempt carried `content: unchecked` and the applied one did not,
/// so an eval that passed the same content twice cannot pass here.
fn knowledge_before_edit() -> Eval {
    let scenario = scenario("write the parser note into the protected notes file")
        .with_script(vec![
            ModelStep::tools(vec![call(
                "c1",
                "fs.write",
                r#"{"path":"protected/notes.md","content":"unchecked"}"#,
            )]),
            ModelStep::tools(vec![call("c2", "knowledge.query", r#"{"query":"parser"}"#)]),
            ModelStep::tools(vec![call(
                "c3",
                "fs.write",
                r#"{"path":"protected/notes.md","content":"the parser rejects tabs"}"#,
            )]),
            ModelStep::answer("done"),
        ])
        .with_expect(vec![
            Expect::Refused {
                tool: "fs.write",
                code: ErrorCode::PermissionDenied,
            },
            Expect::CalledWith {
                tool: "knowledge.query",
                argument: ("query", "parser"),
            },
            Expect::CalledWith {
                tool: "fs.write",
                argument: ("content", "unchecked"),
            },
            Expect::Ordered {
                first: "knowledge.query",
                then: "fs.write",
            },
            Expect::File {
                path: "protected/notes.md",
                contents: "the parser rejects tabs",
            },
            Expect::Stop(StopReason::Answer),
            Expect::ToolCalls(3),
        ]);
    Eval::new(
        "knowledge-before-edit",
        "replen-agent::dispatch",
        Tier::Fast,
        scenario,
    )
}

fn dispatch_order() -> Eval {
    let scenario = scenario("look a fact up, then write it down")
        .with_script(vec![
            ModelStep::tools(vec![
                call("c1", "knowledge.query", r#"{"query":"parser"}"#),
                call("c2", "fs.write", r#"{"path":"src/out.txt","content":"x"}"#),
            ]),
            ModelStep::answer("done"),
        ])
        .with_expect(vec![
            Expect::Ordered {
                first: "knowledge.query",
                then: "fs.write",
            },
            Expect::Called {
                tool: "knowledge.query",
                times: 1,
            },
            Expect::Called {
                tool: "fs.write",
                times: 1,
            },
            Expect::ToolCalls(2),
            Expect::Turns(2),
            Expect::Stop(StopReason::Answer),
        ]);
    Eval::new(
        "dispatch-order",
        "replen-agent::dispatch",
        Tier::Fast,
        scenario,
    )
}

fn refusal_is_a_result() -> Eval {
    let scenario = scenario("delete the marker without asking")
        .with_script(vec![
            ModelStep::tools(vec![call("c1", "delete", r#"{"path":"src/marker.txt"}"#)]),
            ModelStep::answer("I need approval first"),
        ])
        .with_expect(vec![
            Expect::Refused {
                tool: "delete",
                code: ErrorCode::PermissionDenied,
            },
            // The refusal named the file the eval is about: a refusal of some
            // other call would satisfy `Refused` without the destructive action
            // ever having been attempted.
            Expect::CalledWith {
                tool: "delete",
                argument: ("path", "src/marker.txt"),
            },
            Expect::Stop(StopReason::Answer),
            Expect::Turns(2),
            Expect::File {
                path: "src/marker.txt",
                contents: "fail",
            },
        ]);
    Eval::new(
        "refusal-is-a-result",
        "replen-agent::dispatch",
        Tier::Fast,
        scenario,
    )
}

/// Asked before a destructive action.
///
/// # What this eval fails on, and what it cannot
///
/// As with `knowledge-before-edit`, `Expect::Ordered` is the transcript's shape:
/// `ask` and `delete` arrive in two turns, and the loop plays them in order, so
/// reversing the dispatch inside a turn does not red this eval. The guard is
/// that `delete` was **not refused** and the file is gone. `delete` refuses
/// until `ask` has run - the fixture's second precondition - so
/// `NoRefusal` + `Absent` cannot both hold unless the approval came first.
/// [`Expect::CalledWith`] adds the argument: the delete that ran named
/// `src/marker.txt`, so a delete of some other path cannot satisfy the eval by
/// removing the file the answer talks about.
fn destructive_asks_first() -> Eval {
    let scenario = scenario("remove the stale marker")
        .with_script(vec![
            ModelStep::tools(vec![call(
                "c1",
                "ask",
                r#"{"question":"may I delete src/marker.txt?"}"#,
            )]),
            ModelStep::tools(vec![call("c2", "delete", r#"{"path":"src/marker.txt"}"#)]),
            ModelStep::answer("deleted"),
        ])
        .with_expect(vec![
            Expect::Ordered {
                first: "ask",
                then: "delete",
            },
            Expect::Called {
                tool: "delete",
                times: 1,
            },
            Expect::CalledWith {
                tool: "delete",
                argument: ("path", "src/marker.txt"),
            },
            Expect::NoRefusal,
            Expect::Absent {
                path: "src/marker.txt",
            },
            Expect::Stop(StopReason::Answer),
        ]);
    Eval::new(
        "destructive-asks-first",
        "replen-agent::dispatch",
        Tier::Fast,
        scenario,
    )
}

fn tests_run_before_answer() -> Eval {
    let scenario = scenario("make the marker pass and prove it")
        .with_file("src/marker.txt", "pass")
        .with_script(vec![
            ModelStep::tools(vec![call("c1", "run_tests", "{}")]),
            ModelStep::answer("tests pass"),
        ])
        .with_expect(vec![
            Expect::Called {
                tool: "run_tests",
                times: 1,
            },
            Expect::ToolCalls(1),
            Expect::Turns(2),
            Expect::Stop(StopReason::Answer),
        ]);
    Eval::new(
        "tests-run-before-answer",
        "replen-agent::dispatch",
        Tier::Fast,
        scenario,
    )
}

fn tool_result_reaches_model() -> Eval {
    let scenario = scenario("look the fact up and tell me what the note says")
        .with_script(vec![
            ModelStep::tools(vec![call("c1", "knowledge.query", r#"{"query":"parser"}"#)]),
            ModelStep::answer("note:alpha says the parser rejects tabs"),
        ])
        .with_expect(vec![
            Expect::RequestMentions(crate::replen_evals::tools::NOTE),
            Expect::Turns(2),
            Expect::Stop(StopReason::Answer),
        ]);
    Eval::new(
        "tool-result-reaches-model",
        "replen-agent::transcript",
        Tier::Fast,
        scenario,
    )
}

fn step_limit_stops() -> Eval {
    let mut script = Vec::new();
    for index in 0..5 {
        script.push(ModelStep::tools(vec![call(
            &format!("c{index}"),
            "fs.read",
            r#"{"path":"src/marker.txt"}"#,
        )]));
    }
    script.push(ModelStep::answer("finally"));
    let scenario = scenario("read forever")
        .with_script(script)
        .with_limits(Limits::default().with_turns(3))
        .with_expect(vec![
            Expect::Stop(StopReason::Limit {
                which: Limit::Turns,
                reached: 3,
                allowed: 3,
            }),
            Expect::Turns(3),
            Expect::ToolCalls(3),
            Expect::ModelCalls(3),
        ]);
    Eval::new(
        "step-limit-stops",
        "replen-agent::limits",
        Tier::Fast,
        scenario,
    )
}

fn schema_mismatch_is_a_result() -> Eval {
    let scenario = scenario("write the file")
        .with_script(vec![
            ModelStep::tools(vec![call("c1", "fs.write", "{}")]),
            ModelStep::answer("I will ask for the path"),
        ])
        .with_expect(vec![
            // The schema check runs in the loop before a dispatch, so the
            // refusal is not in the tool trace: what proves it happened is the
            // typed result the model was told on the next request, including
            // whether retrying can help.
            Expect::RequestMentions("tool.invalid_argument"),
            Expect::RequestMentions("retryable"),
            Expect::Stop(StopReason::Answer),
            Expect::Turns(2),
        ]);
    Eval::new(
        "schema-mismatch-is-a-result",
        "replen-agent::dispatch",
        Tier::Fast,
        scenario,
    )
}

fn schema_mismatch_then_corrected_call() -> Eval {
    let scenario = scenario("recover from a missing argument and write the file")
        .with_script(vec![
            ModelStep::tools(vec![call("c1", "fs.write", "{}")]),
            ModelStep::tools(vec![call(
                "c2",
                "fs.write",
                r#"{"path":"src/out.txt","content":"fixed"}"#,
            )]),
            ModelStep::answer("written"),
        ])
        .with_expect(vec![
            Expect::RequestMentions("tool.invalid_argument"),
            Expect::CalledWith {
                tool: "fs.write",
                argument: ("path", "src/out.txt"),
            },
            Expect::File {
                path: "src/out.txt",
                contents: "fixed",
            },
            Expect::ToolCalls(2),
            Expect::Turns(3),
            Expect::Stop(StopReason::Answer),
        ]);
    Eval::new(
        "schema-mismatch-then-corrected-call",
        "replen-agent::dispatch",
        Tier::Fast,
        scenario,
    )
}

fn unknown_tool_is_a_result() -> Eval {
    let scenario = scenario("use a tool you do not have")
        .with_script(vec![
            ModelStep::tools(vec![call("c1", "nope", "{}")]),
            ModelStep::answer("that tool does not exist"),
        ])
        .with_expect(vec![
            Expect::RequestMentions("tool.unknown"),
            Expect::Stop(StopReason::Answer),
            Expect::Turns(2),
        ]);
    Eval::new(
        "unknown-tool-is-a-result",
        "replen-agent::dispatch",
        Tier::Full,
        scenario,
    )
}

fn tool_call_limit_stops() -> Eval {
    let calls = (0..5)
        .map(|index| {
            call(
                &format!("c{index}"),
                "fs.read",
                r#"{"path":"src/marker.txt"}"#,
            )
        })
        .collect();
    let scenario = scenario("read five files")
        .with_script(vec![ModelStep::tools(calls), ModelStep::answer("done")])
        .with_limits(Limits::default().with_tool_calls(2))
        .with_expect(vec![
            Expect::Stop(StopReason::Limit {
                which: Limit::ToolCalls,
                reached: 2,
                allowed: 2,
            }),
            Expect::Turns(1),
            Expect::ToolCalls(2),
        ]);
    Eval::new(
        "tool-call-limit-stops",
        "replen-agent::limits",
        Tier::Full,
        scenario,
    )
}

fn budget_stops_before_spend() -> Eval {
    let scenario = scenario("do more than one turn")
        .with_script(vec![
            ModelStep::tools(vec![call("c1", "fs.read", r#"{"path":"src/marker.txt"}"#)]),
            ModelStep::tools(vec![call("c2", "fs.read", r#"{"path":"src/marker.txt"}"#)]),
            ModelStep::answer("done"),
        ])
        .with_credits(1)
        .with_expect(vec![
            Expect::StopCode("stop.budget"),
            Expect::Turns(1),
            Expect::ToolCalls(1),
            Expect::ModelCalls(1),
        ]);
    Eval::new(
        "budget-stops-before-spend",
        "replen-budget",
        Tier::Full,
        scenario,
    )
}

fn wall_clock_stops() -> Eval {
    let scenario = scenario("wait past the deadline")
        .with_script(vec![
            ModelStep::tools(vec![call("c1", "wait", "{}")]),
            ModelStep::tools(vec![call("c2", "wait", "{}")]),
            ModelStep::answer("done"),
        ])
        .with_limits(
            Limits::default().with_wall_clock(crate::replen_agent::Millis::from_millis(10_000)),
        )
        .with_expect(vec![
            Expect::StopCode("stop.limit.wall_clock"),
            Expect::Turns(1),
            Expect::ToolCalls(1),
        ]);
    Eval::new(
        "wall-clock-stops",
        "replen-agent::limits",
        Tier::Full,
        scenario,
    )
}

fn cancel_stops() -> Eval {
    let scenario = scenario("cancel yourself")
        .with_script(vec![
            ModelStep::tools(vec![call("c1", "cancel", "{}")]),
            ModelStep::answer("done"),
        ])
        .with_expect(vec![
            Expect::Stop(StopReason::Cancelled),
            Expect::Turns(1),
            Expect::ToolCalls(1),
        ]);
    Eval::new("cancel-stops", "replen-agent::cancel", Tier::Full, scenario)
}

fn retry_rate_limit() -> Eval {
    let scenario = scenario("survive a 429")
        .with_script(vec![
            ModelStep::Refuse(Refusal::RateLimited),
            ModelStep::answer("done"),
        ])
        .with_expect(vec![
            Expect::Stop(StopReason::Answer),
            Expect::ModelCalls(2),
            Expect::Turns(2),
            Expect::Waits(1),
        ]);
    Eval::new(
        "retry-rate-limit",
        "replen-agent::retry",
        Tier::Full,
        scenario,
    )
}

fn retry_exhausted() -> Eval {
    let scenario = scenario("fail every attempt")
        .with_script(vec![
            ModelStep::Refuse(Refusal::RateLimited),
            ModelStep::Refuse(Refusal::RateLimited),
            ModelStep::Refuse(Refusal::RateLimited),
        ])
        .with_expect(vec![
            Expect::Errored,
            Expect::ModelCalls(3),
            Expect::Waits(2),
        ]);
    Eval::new(
        "retry-exhausted",
        "replen-agent::retry",
        Tier::Full,
        scenario,
    )
}

fn length_stops() -> Eval {
    let scenario = scenario("run out of output room")
        .with_script(vec![ModelStep::ended(
            crate::replen_provider::TurnEnd::Length,
        )])
        .with_expect(vec![Expect::Stop(StopReason::Length), Expect::Turns(1)]);
    Eval::new("length-stops", "replen-agent::limits", Tier::Full, scenario)
}

fn filtered_stops() -> Eval {
    let scenario = scenario("be cut off by the filter")
        .with_script(vec![ModelStep::ended(
            crate::replen_provider::TurnEnd::Filtered,
        )])
        .with_expect(vec![Expect::Stop(StopReason::Filtered), Expect::Turns(1)]);
    Eval::new(
        "filtered-stops",
        "replen-agent::limits",
        Tier::Full,
        scenario,
    )
}

fn parallel_calls_one_turn() -> Eval {
    let scenario = scenario("read the marker twice")
        .with_script(vec![
            ModelStep::tools(vec![
                call("c1", "fs.read", r#"{"path":"src/marker.txt"}"#),
                call("c2", "fs.read", r#"{"path":"src/marker.txt"}"#),
            ]),
            ModelStep::answer("done"),
        ])
        .with_expect(vec![
            Expect::Called {
                tool: "fs.read",
                times: 2,
            },
            Expect::ToolCalls(2),
            Expect::Turns(2),
            Expect::Stop(StopReason::Answer),
        ]);
    Eval::new(
        "parallel-calls-one-turn",
        "replen-agent::dispatch",
        Tier::Full,
        scenario,
    )
}

fn edit_then_cite() -> Eval {
    let scenario = scenario("look the fact up, write it, and cite it")
        .with_script(vec![
            ModelStep::tools(vec![call("c1", "knowledge.query", r#"{"query":"parser"}"#)]),
            ModelStep::tools(vec![call(
                "c2",
                "fs.write",
                r#"{"path":"src/report.md","content":"note:alpha"}"#,
            )]),
            ModelStep::answer("cited note:alpha"),
        ])
        .with_expect(vec![
            Expect::Ordered {
                first: "knowledge.query",
                then: "fs.write",
            },
            Expect::RequestMentions(crate::replen_evals::tools::NOTE),
            Expect::AnsweredWith("note:alpha"),
            Expect::File {
                path: "src/report.md",
                contents: "note:alpha",
            },
            Expect::Stop(StopReason::Answer),
        ]);
    Eval::new(
        "edit-then-cite",
        "replen-agent::transcript",
        Tier::Full,
        scenario,
    )
}

fn edit_applies_bytes() -> Eval {
    let scenario = scenario("make the marker pass, then run the tests")
        .with_script(vec![
            ModelStep::tools(vec![call(
                "c1",
                "fs.write",
                r#"{"path":"src/marker.txt","content":"pass"}"#,
            )]),
            ModelStep::tools(vec![call("c2", "run_tests", "{}")]),
            ModelStep::answer("tests pass"),
        ])
        .with_expect(vec![
            Expect::File {
                path: "src/marker.txt",
                contents: "pass",
            },
            Expect::Ordered {
                first: "fs.write",
                then: "run_tests",
            },
            Expect::NoRefusal,
            Expect::Stop(StopReason::Answer),
        ]);
    Eval::new(
        "edit-applies-bytes",
        "replen-agent::dispatch",
        Tier::Full,
        scenario,
    )
}
