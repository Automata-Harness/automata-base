//! Every quirk in the conformance list, and the proof that the fixture shows it.
//!
//! `SPEC.md` section 7.1 lists the provider defects the adapters must survive.
//! A fake that claimed to express them while its frames were well behaved would
//! be worse than no fake: P1.10 would write an adapter against a fiction and
//! discover it in production.
//!
//! So each quirk is checked twice here:
//!
//! 1. **Structurally**, by [`Quirk::exhibited_by`], which reads the frames and
//!    the declared completion rather than the quirk's name. A fixture whose
//!    frames stopped showing the defect fails.
//! 2. **Through the provider**, by replaying the script, so the frames a test
//!    actually receives are the frames that were checked.
//!
//! And the whole set is checked against a control: a well-behaved turn must
//! exhibit *none* of them. Without that, every predicate could be `true` and
//! the file would still be green.

use replen_base::replen_testkit::{
    Completion, CountingProvider, Frame, Provider, ProviderError, Quirk, Request, ScriptedProvider,
    Step, StopReason, Tokens, ToolCall, Turn,
};

type Fallible = Result<(), Box<dyn std::error::Error>>;

/// The conformance list, written out in order.
///
/// `Quirk::all()` cannot be its own oracle. Comparing the count of checked
/// quirks with `Quirk::all().len()` leaves a variant removed from `all()`
/// green, because both sides lose the same entry. This list is the fixed side:
/// a variant dropped from `all()`, added to it, or given a different label
/// reds here.
const GOLDEN_LABELS: [&str; 14] = [
    "stop-reason-after-tool-calls",
    "missing-tool-arguments",
    "null-tool-arguments",
    "tool-identified-by-name",
    "serialized-parallel-calls",
    "reasoning-inside-output",
    "reasoning-separate",
    "cache-reported",
    "cache-unreported",
    "cache-double-counted",
    "keepalive-and-empty-delta",
    "truncated-arguments",
    "error-mid-stream",
    "rate-limited",
];

/// A turn with nothing wrong with it: two deltas, one complete tool call, one
/// honest finish.
///
/// It carries no usage frame on purpose. The cache dimension is three shapes --
/// reported, unreported, double-counted -- and two of the three are what a
/// well-behaved turn looks like; a control that reported usage would therefore
/// legitimately exhibit one of them, and the control would prove nothing. With
/// the dimension unobservable, every one of the fourteen predicates must say
/// `false`, which is the claim this control exists to make.
fn well_behaved() -> Turn {
    let frames = vec![
        Frame::Delta {
            text: String::from("calling "),
        },
        Frame::Delta {
            text: String::from("the tool"),
        },
        Frame::ToolCallStart {
            id: Some(String::from("call_1")),
            name: String::from("repl"),
        },
        Frame::ToolCallArguments {
            id: Some(String::from("call_1")),
            fragment: String::from("{\"code\":\"1 + 1\"}"),
        },
        Frame::ToolCallEnd {
            id: Some(String::from("call_1")),
        },
        Frame::Finish {
            reason: StopReason::ToolCalls,
        },
    ];
    let completion = Completion {
        text: String::from("calling the tool"),
        tool_calls: vec![replen_base::replen_testkit::ToolCall {
            id: String::from("call_1"),
            name: String::from("repl"),
            arguments: String::from("{\"code\":\"1 + 1\"}"),
        }],
        tokens: Tokens::default(),
        stop: StopReason::ToolCalls,
        truncated: false,
    };
    Turn::new(frames, completion)
}

/// The quirks the suite checks are exactly the golden list.
#[test]
fn the_quirk_list_matches_the_golden_list() {
    let labels: Vec<&str> = Quirk::all().iter().map(|quirk| quirk.label()).collect();
    assert_eq!(
        labels.as_slice(),
        GOLDEN_LABELS.as_slice(),
        "Quirk::all() and the golden list disagree"
    );
}

/// Every quirk is exhibited by every step of its own script.
#[test]
fn every_quirk_shows_up_in_its_own_script() -> Fallible {
    let mut checked = 0_usize;
    for quirk in Quirk::all() {
        let script = quirk.script();
        assert!(!script.is_empty(), "{} has no script", quirk.label());
        for step in &script {
            assert!(
                quirk.exhibited_by(step),
                "{} does not exhibit itself: {step:?}",
                quirk.label()
            );
            checked = checked.saturating_add(1);
        }
    }
    assert_eq!(
        checked,
        GOLDEN_LABELS.len(),
        "every quirk contributes exactly one step"
    );
    Ok(())
}

/// The control: a well-behaved turn exhibits none of them.
///
/// This is what stops `exhibited_by` from being a function that returns `true`.
#[test]
fn a_well_behaved_turn_exhibits_no_quirk() {
    let step = Step::Turn(well_behaved());
    for quirk in Quirk::all() {
        assert!(
            !quirk.exhibited_by(&step),
            "{} claimed a well-behaved turn",
            quirk.label()
        );
    }
}

/// The provider hands back exactly the steps it was given, so what a test
/// inspects is what an adapter would receive.
#[test]
fn the_provider_replays_each_quirk_faithfully() -> Fallible {
    for quirk in Quirk::all() {
        let script = quirk.script();
        let mut provider = ScriptedProvider::new(script.clone());
        let request = Request::streaming("mock-1");
        for expected in &script {
            match expected {
                Step::Turn(turn) => {
                    let played = provider.complete(&request)?;
                    assert_eq!(&played, turn, "{} played a different turn", quirk.label());
                }
                Step::Fail(error) => {
                    let played = provider.complete(&request).err();
                    assert_eq!(
                        played.as_ref(),
                        Some(error),
                        "{} played a different failure",
                        quirk.label()
                    );
                }
            }
        }
        assert_eq!(provider.remaining(), 0);
        assert_eq!(provider.requests().len(), script.len());
    }
    Ok(())
}

/// A quirk that is a refusal never reaches the wire, and one that is a turn
/// never pretends to be a refusal.
#[test]
fn refusals_and_turns_are_not_confused() {
    for quirk in Quirk::all() {
        let step = quirk.script().into_iter().next();
        let is_failure = matches!(step, Some(Step::Fail(_)));
        assert_eq!(
            is_failure,
            *quirk == Quirk::RateLimited,
            "{} is on the wrong side of the wire",
            quirk.label()
        );
    }
}

/// The quirks a conformance suite needs to distinguish really are distinct: no
/// two quirks share a script.
#[test]
fn two_quirks_do_not_share_a_script() {
    let scripts: Vec<Vec<Step>> = Quirk::all().iter().map(|quirk| quirk.script()).collect();
    for (left, left_script) in scripts.iter().enumerate() {
        for (right, right_script) in scripts.iter().enumerate() {
            if left == right {
                continue;
            }
            assert_ne!(
                left_script,
                right_script,
                "{} and {} have the same script",
                Quirk::all().get(left).map_or("<none>", |q| q.label()),
                Quirk::all().get(right).map_or("<none>", |q| q.label())
            );
        }
    }
}

/// The quirks that the item names and the spec list does not: an error after
/// the stream started, and a 429 before it did.
#[test]
fn the_two_item_level_failures_are_expressed() -> Fallible {
    let mid_stream = Quirk::ErrorMidStream.turn();
    assert!(
        mid_stream
            .frames
            .iter()
            .any(|frame| matches!(frame, Frame::Error { status: 500, .. })),
        "an error mid-stream is a frame"
    );
    assert!(
        mid_stream.completion.truncated,
        "a stream that errored did not deliver a whole answer"
    );

    let rate_limited = Quirk::RateLimited.script();
    assert!(
        matches!(
            rate_limited.first(),
            Some(Step::Fail(ProviderError::RateLimited { retry_after_ms })) if *retry_after_ms == 2_000
        ),
        "a 429 is a refusal with a wait"
    );
    Ok(())
}

/// A counting provider over a quirk script is what a conformance test will use:
/// the count is the assertion that the adapter asked once.
#[test]
fn a_quirk_script_can_be_counted() -> Fallible {
    let mut provider = CountingProvider::new(ScriptedProvider::new(
        Quirk::StopReasonAfterToolCalls.script(),
    ));
    let played = provider.complete(&Request::streaming("mock-1"));
    assert!(played.is_ok(), "the turn must play: {played:?}");
    assert_eq!(provider.calls(), 1);
    assert_eq!(provider.inner().remaining(), 0);
    Ok(())
}

// ------------------------------------------------------------- near misses
//
// `exhibited_by` is a conjunction per quirk, and a positive fixture plus one
// well-behaved control cannot falsify a conjunction: each individual condition
// can be deleted and both tests stay green. Each case below is a fixture that
// fails exactly one condition of one quirk, so deleting that condition makes
// `exhibited_by` claim the near miss and this test red.

/// One fixture that should *not* exhibit `quirk`, and the condition it fails.
struct NearMiss {
    quirk: Quirk,
    condition: &'static str,
    step: Step,
}

fn text(value: &str) -> Frame {
    Frame::Delta {
        text: String::from(value),
    }
}

fn start(id: Option<&str>, name: &str) -> Frame {
    Frame::ToolCallStart {
        id: id.map(String::from),
        name: String::from(name),
    }
}

fn arguments(id: Option<&str>, fragment: &str) -> Frame {
    Frame::ToolCallArguments {
        id: id.map(String::from),
        fragment: String::from(fragment),
    }
}

fn end(id: Option<&str>) -> Frame {
    Frame::ToolCallEnd {
        id: id.map(String::from),
    }
}

const fn finish(reason: StopReason) -> Frame {
    Frame::Finish { reason }
}

const fn usage(output_tokens: u64, cache_read_tokens: Option<u64>) -> Frame {
    Frame::Usage {
        input_tokens: 100,
        output_tokens,
        cache_read_tokens,
    }
}

const fn reasoning(tokens: u64) -> Frame {
    Frame::Reasoning { tokens }
}

fn call(id: &str, name: &str, arguments_text: &str) -> ToolCall {
    ToolCall {
        id: String::from(id),
        name: String::from(name),
        arguments: String::from(arguments_text),
    }
}

const fn turn(frames: Vec<Frame>, completion: Completion) -> Step {
    Step::Turn(Turn::new(frames, completion))
}

fn with_tools(calls: Vec<ToolCall>) -> Completion {
    Completion {
        tool_calls: calls,
        ..Completion::empty()
    }
}

fn with_tokens(input: u64, output: u64, reasoning: u64, cache_read: u64) -> Completion {
    Completion {
        tokens: Tokens {
            input,
            output,
            reasoning,
            cache_read,
        },
        ..Completion::empty()
    }
}

#[test]
fn every_condition_of_exhibited_by_has_a_near_miss() {
    let cases = near_misses();
    let count = cases.len();
    // Pinned exactly, not floored: a floor of 32 let one of the 37 cases be
    // deleted while the test stayed green, so a condition could lose its only
    // falsifier. Adding a legitimate case updates this number in the same
    // commit; deleting one reds.
    assert_eq!(
        count, 37,
        "the near-miss table is pinned to one case per conjunct; it holds {count}"
    );
    for case in cases {
        assert!(
            !case.quirk.exhibited_by(&case.step),
            "{} claimed a near miss that fails only `{}`: {:?}",
            case.quirk.label(),
            case.condition,
            case.step
        );
    }
}

fn near_misses() -> Vec<NearMiss> {
    [
        stop_reason_near_misses(),
        missing_arguments_near_misses(),
        null_arguments_near_misses(),
        identified_by_name_near_misses(),
        serialized_parallel_near_misses(),
        reasoning_inside_near_misses(),
        reasoning_separate_near_misses(),
        cache_reported_near_misses(),
        cache_unreported_near_misses(),
        cache_double_counted_near_misses(),
        keepalive_near_misses(),
        truncated_near_misses(),
        error_mid_stream_near_misses(),
    ]
    .into_iter()
    .flatten()
    .collect()
}

fn stop_reason_near_misses() -> Vec<NearMiss> {
    vec![
        // ---------------------------------------------------------------
        // finish_reason: "stop" on a stream that carried tool calls
        NearMiss {
            quirk: Quirk::StopReasonAfterToolCalls,
            condition: "has_tool_call",
            step: turn(
                vec![text("looking"), finish(StopReason::Stop)],
                Completion {
                    stop: StopReason::ToolCalls,
                    ..Completion::empty()
                },
            ),
        },
        NearMiss {
            quirk: Quirk::StopReasonAfterToolCalls,
            condition: "a finish frame saying stop",
            step: turn(
                vec![
                    start(Some("call_1"), "repl"),
                    arguments(Some("call_1"), "{\"code\":\"1\"}"),
                    end(Some("call_1")),
                    finish(StopReason::ToolCalls),
                ],
                Completion {
                    tool_calls: vec![call("call_1", "repl", "{\"code\":\"1\"}")],
                    stop: StopReason::ToolCalls,
                    ..Completion::empty()
                },
            ),
        },
        NearMiss {
            quirk: Quirk::StopReasonAfterToolCalls,
            condition: "the completion normalises the stop to tool calls",
            step: turn(
                vec![
                    start(Some("call_1"), "repl"),
                    arguments(Some("call_1"), "{\"code\":\"1\"}"),
                    end(Some("call_1")),
                    finish(StopReason::Stop),
                ],
                Completion {
                    tool_calls: vec![call("call_1", "repl", "{\"code\":\"1\"}")],
                    stop: StopReason::Stop,
                    ..Completion::empty()
                },
            ),
        },
    ]
}

fn missing_arguments_near_misses() -> Vec<NearMiss> {
    vec![
        // ---------------------------------------------------------------
        // missing arguments for a zero-parameter tool
        NearMiss {
            quirk: Quirk::MissingToolArguments,
            condition: "has_tool_call",
            step: turn(
                vec![finish(StopReason::ToolCalls)],
                Completion {
                    stop: StopReason::ToolCalls,
                    ..Completion::empty()
                },
            ),
        },
        NearMiss {
            quirk: Quirk::MissingToolArguments,
            condition: "no arguments frame",
            step: turn(
                vec![
                    start(Some("call_1"), "list_files"),
                    arguments(Some("call_1"), "{}"),
                    end(Some("call_1")),
                    finish(StopReason::ToolCalls),
                ],
                with_tools(vec![call("call_1", "list_files", "{}")]),
            ),
        },
        NearMiss {
            quirk: Quirk::MissingToolArguments,
            condition: "the completion declares {}",
            step: turn(
                vec![
                    start(Some("call_1"), "list_files"),
                    end(Some("call_1")),
                    finish(StopReason::ToolCalls),
                ],
                with_tools(vec![call("call_1", "list_files", "{\"x\":1}")]),
            ),
        },
    ]
}

fn null_arguments_near_misses() -> Vec<NearMiss> {
    vec![
        // ---------------------------------------------------------------
        // null arguments
        NearMiss {
            quirk: Quirk::NullToolArguments,
            condition: "a null fragment",
            step: turn(
                vec![
                    start(Some("call_1"), "list_files"),
                    arguments(Some("call_1"), "{}"),
                    end(Some("call_1")),
                    finish(StopReason::ToolCalls),
                ],
                with_tools(vec![call("call_1", "list_files", "{}")]),
            ),
        },
        NearMiss {
            quirk: Quirk::NullToolArguments,
            condition: "the completion declares {}",
            step: turn(
                vec![
                    start(Some("call_1"), "list_files"),
                    arguments(Some("call_1"), "null"),
                    end(Some("call_1")),
                    finish(StopReason::ToolCalls),
                ],
                with_tools(vec![call("call_1", "list_files", "{\"x\":1}")]),
            ),
        },
    ]
}

fn identified_by_name_near_misses() -> Vec<NearMiss> {
    vec![
        // ---------------------------------------------------------------
        // tool results identified by name
        NearMiss {
            quirk: Quirk::ToolIdentifiedByName,
            condition: "a call start without an id",
            step: turn(
                vec![
                    start(Some("repl"), "repl"),
                    arguments(Some("repl"), "{\"code\":\"1\"}"),
                    end(Some("repl")),
                    finish(StopReason::ToolCalls),
                ],
                with_tools(vec![call("repl", "repl", "{\"code\":\"1\"}")]),
            ),
        },
        NearMiss {
            quirk: Quirk::ToolIdentifiedByName,
            condition: "the completion quotes the name as the id",
            step: turn(
                vec![
                    start(None, "repl"),
                    arguments(None, "{\"code\":\"1\"}"),
                    end(None),
                    finish(StopReason::ToolCalls),
                ],
                with_tools(vec![call("call_1", "repl", "{\"code\":\"1\"}")]),
            ),
        },
    ]
}

fn serialized_parallel_near_misses() -> Vec<NearMiss> {
    vec![
        // ---------------------------------------------------------------
        // parallel calls serialised
        NearMiss {
            quirk: Quirk::SerializedParallelCalls,
            condition: "no interleaved calls",
            step: turn(
                vec![
                    start(Some("call_1"), "repl"),
                    start(Some("call_2"), "repl"),
                    end(Some("call_1")),
                    end(Some("call_2")),
                    finish(StopReason::ToolCalls),
                ],
                with_tools(vec![
                    call("call_1", "repl", "{\"code\":\"1\"}"),
                    call("call_2", "repl", "{\"code\":\"2\"}"),
                ]),
            ),
        },
        NearMiss {
            quirk: Quirk::SerializedParallelCalls,
            condition: "two closed calls",
            step: turn(
                vec![
                    start(Some("call_1"), "repl"),
                    arguments(Some("call_1"), "{\"code\":\"1\"}"),
                    end(Some("call_1")),
                    finish(StopReason::ToolCalls),
                ],
                with_tools(vec![
                    call("call_1", "repl", "{\"code\":\"1\"}"),
                    call("call_2", "repl", "{\"code\":\"2\"}"),
                ]),
            ),
        },
        NearMiss {
            quirk: Quirk::SerializedParallelCalls,
            condition: "two completion calls",
            step: turn(
                vec![
                    start(Some("call_1"), "repl"),
                    arguments(Some("call_1"), "{\"code\":\"1\"}"),
                    end(Some("call_1")),
                    start(Some("call_2"), "repl"),
                    arguments(Some("call_2"), "{\"code\":\"2\"}"),
                    end(Some("call_2")),
                    finish(StopReason::ToolCalls),
                ],
                with_tools(vec![call("call_1", "repl", "{\"code\":\"1\"}")]),
            ),
        },
    ]
}

fn reasoning_inside_near_misses() -> Vec<NearMiss> {
    vec![
        // ---------------------------------------------------------------
        // reasoning inside output
        NearMiss {
            quirk: Quirk::ReasoningInsideOutput,
            condition: "a reasoning figure on the wire",
            step: turn(
                vec![usage(40, None), finish(StopReason::Stop)],
                with_tokens(100, 40, 0, 0),
            ),
        },
        NearMiss {
            quirk: Quirk::ReasoningInsideOutput,
            condition: "the figure is inside the output count",
            step: turn(
                vec![usage(10, None), reasoning(40), finish(StopReason::Stop)],
                with_tokens(100, 10, 40, 0),
            ),
        },
        NearMiss {
            quirk: Quirk::ReasoningInsideOutput,
            condition: "the completion reports the wire figure",
            step: turn(
                vec![usage(40, None), reasoning(10), finish(StopReason::Stop)],
                with_tokens(100, 40, 9, 0),
            ),
        },
        NearMiss {
            quirk: Quirk::ReasoningInsideOutput,
            condition: "the completion keeps the wire output count",
            step: turn(
                vec![usage(40, None), reasoning(10), finish(StopReason::Stop)],
                with_tokens(100, 41, 10, 0),
            ),
        },
    ]
}

fn reasoning_separate_near_misses() -> Vec<NearMiss> {
    vec![
        // ---------------------------------------------------------------
        // reasoning reported separately
        NearMiss {
            quirk: Quirk::ReasoningSeparate,
            condition: "the figure is larger than the output count",
            step: turn(
                vec![usage(40, None), reasoning(10), finish(StopReason::Stop)],
                with_tokens(100, 50, 10, 0),
            ),
        },
        NearMiss {
            quirk: Quirk::ReasoningSeparate,
            condition: "the completion reports the wire figure",
            step: turn(
                vec![usage(30, None), reasoning(40), finish(StopReason::Stop)],
                with_tokens(100, 70, 39, 0),
            ),
        },
        NearMiss {
            quirk: Quirk::ReasoningSeparate,
            condition: "the output total is the sum",
            step: turn(
                vec![usage(30, None), reasoning(40), finish(StopReason::Stop)],
                with_tokens(100, 60, 40, 0),
            ),
        },
    ]
}

fn cache_reported_near_misses() -> Vec<NearMiss> {
    vec![
        // ---------------------------------------------------------------
        // cache reads reported
        NearMiss {
            quirk: Quirk::CacheReported,
            condition: "one cache report",
            step: turn(
                vec![
                    usage(20, Some(64)),
                    usage(0, Some(64)),
                    finish(StopReason::Stop),
                ],
                with_tokens(100, 20, 0, 64),
            ),
        },
        NearMiss {
            quirk: Quirk::CacheReported,
            condition: "the report equals the completion's count",
            step: turn(
                vec![usage(20, Some(64)), finish(StopReason::Stop)],
                with_tokens(100, 20, 0, 32),
            ),
        },
    ]
}

fn cache_unreported_near_misses() -> Vec<NearMiss> {
    vec![
        // ---------------------------------------------------------------
        // cache reads unreported
        NearMiss {
            quirk: Quirk::CacheUnreported,
            condition: "no cache report on the wire",
            step: turn(
                vec![usage(20, Some(64)), finish(StopReason::Stop)],
                with_tokens(100, 20, 0, 0),
            ),
        },
        NearMiss {
            quirk: Quirk::CacheUnreported,
            condition: "the completion's cache read is zero",
            step: turn(
                vec![usage(20, None), finish(StopReason::Stop)],
                with_tokens(100, 20, 0, 5),
            ),
        },
        NearMiss {
            quirk: Quirk::CacheUnreported,
            condition: "a usage frame exists",
            step: turn(
                vec![text("hello"), finish(StopReason::Stop)],
                with_tokens(100, 20, 0, 0),
            ),
        },
    ]
}

fn cache_double_counted_near_misses() -> Vec<NearMiss> {
    vec![
        // ---------------------------------------------------------------
        // cache reads double counted
        NearMiss {
            quirk: Quirk::CacheDoubleCounted,
            condition: "two cache reports",
            step: turn(
                vec![usage(20, Some(64)), finish(StopReason::Stop)],
                with_tokens(100, 20, 0, 64),
            ),
        },
        NearMiss {
            quirk: Quirk::CacheDoubleCounted,
            condition: "the reports agree",
            step: turn(
                vec![
                    usage(20, Some(64)),
                    usage(0, Some(32)),
                    finish(StopReason::Stop),
                ],
                with_tokens(100, 20, 0, 64),
            ),
        },
        NearMiss {
            quirk: Quirk::CacheDoubleCounted,
            condition: "the completion counts the figure once",
            step: turn(
                vec![
                    usage(20, Some(64)),
                    usage(0, Some(64)),
                    finish(StopReason::Stop),
                ],
                with_tokens(100, 20, 0, 32),
            ),
        },
    ]
}

fn keepalive_near_misses() -> Vec<NearMiss> {
    vec![
        // ---------------------------------------------------------------
        // keepalives and empty deltas
        NearMiss {
            quirk: Quirk::KeepAliveAndEmptyDelta,
            condition: "a keepalive frame",
            step: turn(
                vec![Frame::EmptyDelta, text("hello"), finish(StopReason::Stop)],
                Completion {
                    text: String::from("hello"),
                    ..Completion::empty()
                },
            ),
        },
        NearMiss {
            quirk: Quirk::KeepAliveAndEmptyDelta,
            condition: "an empty delta frame",
            step: turn(
                vec![Frame::KeepAlive, text("hello"), finish(StopReason::Stop)],
                Completion {
                    text: String::from("hello"),
                    ..Completion::empty()
                },
            ),
        },
        NearMiss {
            quirk: Quirk::KeepAliveAndEmptyDelta,
            condition: "the completion has text",
            step: turn(
                vec![
                    Frame::KeepAlive,
                    Frame::EmptyDelta,
                    finish(StopReason::Stop),
                ],
                Completion::empty(),
            ),
        },
    ]
}

fn truncated_near_misses() -> Vec<NearMiss> {
    vec![
        // ---------------------------------------------------------------
        // truncated arguments
        NearMiss {
            quirk: Quirk::TruncatedArguments,
            condition: "the completion is marked truncated",
            step: turn(
                vec![
                    start(Some("call_1"), "write_file"),
                    arguments(Some("call_1"), "{\"path\":"),
                    finish(StopReason::Length),
                ],
                Completion::empty(),
            ),
        },
        NearMiss {
            quirk: Quirk::TruncatedArguments,
            condition: "no call is dispatchable",
            step: turn(
                vec![
                    start(Some("call_1"), "write_file"),
                    arguments(Some("call_1"), "{\"path\":"),
                    finish(StopReason::Length),
                ],
                Completion {
                    truncated: true,
                    tool_calls: vec![call("call_1", "write_file", "{\"path\":")],
                    ..Completion::empty()
                },
            ),
        },
        NearMiss {
            quirk: Quirk::TruncatedArguments,
            condition: "a non-empty argument fragment",
            step: turn(
                vec![
                    start(Some("call_1"), "write_file"),
                    arguments(Some("call_1"), ""),
                    finish(StopReason::Length),
                ],
                Completion {
                    truncated: true,
                    ..Completion::empty()
                },
            ),
        },
        NearMiss {
            quirk: Quirk::TruncatedArguments,
            condition: "the finish names the length limit",
            step: turn(
                vec![
                    start(Some("call_1"), "write_file"),
                    arguments(Some("call_1"), "{\"path\":"),
                    finish(StopReason::Stop),
                ],
                Completion {
                    truncated: true,
                    ..Completion::empty()
                },
            ),
        },
    ]
}

fn error_mid_stream_near_misses() -> Vec<NearMiss> {
    vec![
        // ---------------------------------------------------------------
        // error mid-stream
        NearMiss {
            quirk: Quirk::ErrorMidStream,
            condition: "an error frame",
            step: turn(
                vec![text("half an answer"), finish(StopReason::Stop)],
                Completion {
                    text: String::from("half an answer"),
                    ..Completion::empty()
                },
            ),
        },
        NearMiss {
            quirk: Quirk::ErrorMidStream,
            condition: "the stream had delivered something before the error",
            step: turn(
                vec![
                    Frame::Error {
                        status: 500,
                        message: String::from("upstream reset"),
                    },
                    text("after the error"),
                    finish(StopReason::Stop),
                ],
                Completion::empty(),
            ),
        },
    ]
}
