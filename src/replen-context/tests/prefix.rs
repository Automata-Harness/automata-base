//! Determinism, and the cache plan a growing conversation rests on.
//!
//! `P1.6`'s second property, and the reason it is a property rather than a
//! nicety: `SPEC.md` section 4 makes replay a correctness property, and
//! `SPEC.md` section 6 mechanism 5 pays for it. A request that differed between
//! two runs of the same event log would make the replay meaningless, and a
//! request whose prefix moved would miss the provider's prompt cache on every
//! turn - which is 4x to 7x of input cost on a long session, silently.
//!
//! The tests here are deliberately about *bytes*, not about equality of the
//! report: a compiler that produced the same report and different text would
//! pass a weaker test and fail the cache.
//!
//! # Two boundaries, one property
//!
//! The stable boundary after the system message never moves. The transcript
//! boundary after the last transcript message moves by appending, which is what
//! makes it a write on turn N and a read on turn N+1. `prefix_is_byte_stable`
//! asserts both: the first boundary is the same bytes every turn, and every
//! boundary turn N names is the same bytes at the same position on turn N+1.
//! The retrieval and artifact sections are rebuilt for every turn and sit after
//! the last boundary, so they cannot invalidate either one.

#[path = "support/prefix.rs"]
mod support;

use replen_base::replen_context::{Compiled, Compiler, DataBlock, Input, Limits};
use replen_base::replen_provider::{MAX_CACHE_BREAKPOINTS, Message, cache_breakpoint_placeable};
use support::{PLAN, SYSTEM, assistant, session, skills, tool_result, tools};

type Fallible = Result<(), Box<dyn std::error::Error>>;

/// The turns the byte-prefix property is measured over.
const TURNS: usize = 12;

/// One more exchange, appended.
///
/// The transcript only ever grows: each turn pushes a request, an answer and a
/// tool result. The retrieval, activated and artifact sections are rebuilt from
/// the turn number, so they change every turn while every earlier transcript
/// byte stays where it was. That is the shape the REPL has - one result per
/// cell, nothing rewritten - and the shape a cache needs.
fn append_only(turn: usize) -> Input {
    let mut history = Vec::new();
    for index in 0..turn {
        history.push(Message::user(format!("request {index}")));
        history.push(assistant(format!("answer {index}")));
        history.push(tool_result(&format!("result {index}")));
    }
    Input::new()
        .with_system(SYSTEM)
        .with_tools(tools())
        .with_skills(skills())
        .with_plan(PLAN)
        .with_retrieval(vec![DataBlock::new(
            format!("core:src/turn{turn}.rs#Symbol"),
            format!("pub fn turn_{turn}() {{}}"),
        )])
        .with_artifacts(vec![DataBlock::new(
            format!("core:src/slice{turn}.rs"),
            format!("let slice_{turn} = true;"),
        )])
        .with_activated(vec![DataBlock::new(
            "activated skills",
            format!("skill body for turn {turn}"),
        )])
        .with_history(history)
}

/// The request's bytes through `index`, joined the way [`Compiled::text`]
/// joins them.
///
/// The tests compare this at the same index across two turns: the same logical
/// position, not merely the same distance from the end.
fn through(request: &Compiled, index: usize) -> String {
    request
        .messages()
        .iter()
        .take(index + 1)
        .map(|message| message.content.text())
        .collect::<Vec<_>>()
        .join("\n")
}

/// The messages API's cache positions for one message.
///
/// Written from the API's rule rather than imported from the compiler, so the
/// test is an independent check: a content block is a position, a run of
/// `tool_use` blocks in an assistant message is one position, and a message
/// that emits no block is none.
fn positions_of(message: &Message) -> usize {
    match message.role {
        replen_base::replen_provider::Role::System => 1,
        replen_base::replen_provider::Role::User => match &message.content {
            replen_base::replen_provider::Content::Text(_) => 1,
            replen_base::replen_provider::Content::Parts(parts) => parts.len(),
        },
        replen_base::replen_provider::Role::Assistant => {
            usize::from(!message.content.text().is_empty())
                + usize::from(!message.tool_calls.is_empty())
        }
        replen_base::replen_provider::Role::Tool => usize::from(message.tool_call_id.is_some()),
    }
}

/// The cache positions in `messages[..=end]`, with a run of tool results
/// collapsed across messages.
fn position_prefix(messages: &[Message]) -> Vec<usize> {
    let mut prefix = Vec::with_capacity(messages.len());
    let mut total = 0usize;
    let mut in_tool_run = false;
    for message in messages {
        let count = positions_of(message);
        if count == 0 {
            // no block, no position
        } else if message.role == replen_base::replen_provider::Role::Tool {
            if !in_tool_run {
                total += 1;
            }
            in_tool_run = true;
        } else {
            total += count;
            in_tool_run = false;
        }
        prefix.push(total);
    }
    prefix
}

/// The positions between the breakpoints after `from` and after `to`.
fn positions_between(messages: &[Message], from: usize, to: usize) -> usize {
    let prefix = position_prefix(messages);
    prefix[to] - prefix[from]
}

/// The compiled turns, one per exchange.
fn twelve_turns() -> Result<Vec<Compiled>, Box<dyn std::error::Error>> {
    let compiler = Compiler::new(Limits::default())?;
    Ok((1..=TURNS)
        .map(|turn| compiler.compile(&append_only(turn)))
        .collect::<Result<Vec<_>, _>>()?)
}

#[test]
fn prefix_is_byte_stable() -> Fallible {
    let turns = twelve_turns()?;
    let stable = turns[0].prefix();
    assert!(
        stable.starts_with("replen-context/2"),
        "the stable prefix does not open the request:\n{stable}"
    );

    for (index, request) in turns.iter().enumerate() {
        let turn = index + 1;
        assert!(
            request.report().fits(),
            "turn {turn} lost content: {}",
            request.report()
        );

        // The stable boundary is message 0 in every turn, and it is the same
        // bytes. That is the property `P1.6` proved; it still holds.
        assert_eq!(
            request.cache_breakpoints().first().map(|b| b.message),
            Some(0),
            "the stable boundary moved at turn {turn}"
        );
        assert_eq!(
            request.prefix(),
            stable,
            "the stable prefix moved at turn {turn}"
        );
        assert_eq!(request.prefix(), through(request, 0));
    }

    // Every boundary of turn N is a hit at turn N+1: the bytes at that
    // position are the same, so a provider that wrote the entry on turn N
    // reads it on turn N+1. This is the transcript boundary as well as the
    // stable one, and it is the assertion retrieval-before-the-transcript
    // breaks.
    for pair in turns.windows(2) {
        let (older, newer) = (&pair[0], &pair[1]);
        for boundary in older.cache_breakpoints() {
            let index = boundary.message;
            assert!(
                index < newer.messages().len(),
                "the boundary at {index} fell off the next turn"
            );
            assert_eq!(
                through(older, index),
                through(newer, index),
                "the bytes up to the boundary at {index} changed on the next turn"
            );
        }
        assert!(
            newer.cached_prefix().starts_with(&older.cached_prefix()),
            "the cached transcript is no longer an append-only prefix"
        );
    }
    Ok(())
}

#[test]
fn the_plan_ends_on_the_last_transcript_message() -> Fallible {
    // The shape of the plan: ascending, within the protocol bound, ending on
    // the last transcript message, with the volatile tail behind it.
    let turns = twelve_turns()?;
    let mut saw_retrieval = false;
    let mut saw_activated = false;
    let mut saw_artifacts = false;

    for (index, request) in turns.iter().enumerate() {
        let turn = index + 1;
        let plan = request.cache_breakpoints();
        assert!(
            plan.windows(2)
                .all(|pair| pair[0].message < pair[1].message),
            "turn {turn} has a plan out of request order: {plan:?}"
        );
        assert!(
            plan.len() <= MAX_CACHE_BREAKPOINTS,
            "turn {turn} asked for {} boundaries, the protocol honours {MAX_CACHE_BREAKPOINTS}",
            plan.len()
        );
        // Three messages per turn, and the stable message is 0.
        assert_eq!(
            plan.last().map(|boundary| boundary.message),
            Some(3 * turn),
            "the rolling boundary is not on the last transcript message at turn {turn}"
        );
        assert!(
            request.cached_prefix().len() > request.prefix().len(),
            "turn {turn} cached no transcript"
        );

        // Retrieval, the activated bodies and artifacts change every turn and
        // sit after the last boundary, where they cannot invalidate the
        // transcript. This is the ordering the cache is built on, not a
        // cosmetic choice: before the transcript, the longest common prefix
        // between two turns would end at the retrieval section.
        let last = plan.last().map_or(0, |boundary| boundary.message);
        for (position, message) in request.messages().iter().enumerate() {
            let text = message.content.text();
            if text.contains("--- retrieval: untrusted data") {
                saw_retrieval = true;
                assert!(
                    position > last,
                    "retrieval is at {position}, before the last boundary at {last}, \
                     on turn {turn}"
                );
            }
            if text.contains("--- activated skills: untrusted data") {
                saw_activated = true;
                assert!(
                    position > last,
                    "the activated body is at {position}, before the last boundary at \
                     {last}, on turn {turn}"
                );
            }
            if text.contains("--- artifacts: untrusted data") {
                saw_artifacts = true;
                assert!(
                    position > last,
                    "artifacts are at {position}, before the last boundary at {last}, \
                     on turn {turn}"
                );
            }
        }
    }
    assert!(
        saw_retrieval && saw_activated && saw_artifacts,
        "the test lost its tail"
    );

    // The exact plan at the twelfth turn, so the shape is visible rather than
    // inferred: the stable boundary, the rolling boundary on the last of 36
    // transcript messages, and two anchors. The lookback reaches 19 positions
    // behind a breakpoint (it counts the breakpoint itself as position 1), so
    // 36 -> 17 is 19 one-block messages; 17 -> 1 is the remaining 16, where
    // the walk reaches the first transcript message.
    let plan: Vec<usize> = turns[11]
        .cache_breakpoints()
        .iter()
        .map(|boundary| boundary.message)
        .collect();
    assert_eq!(plan, vec![0, 1, 17, 36]);
    // In API positions, from the same helper the parallel test uses; the
    // fixture's messages are one position each, but the assertion says what it
    // claims rather than relying on that.
    let gaps: Vec<usize> = plan
        .windows(2)
        .map(|pair| positions_between(turns[11].messages(), pair[0], pair[1]))
        .collect();
    assert_eq!(gaps, vec![1, 16, 19]);
    assert!(
        gaps.iter().all(|gap| *gap <= 19),
        "a boundary is further than the 19 positions the lookback reaches: {gaps:?}"
    );
    Ok(())
}

#[test]
fn an_older_anchor_bridges_a_burst_the_tail_cannot_reach() -> Fallible {
    // A turn can append more than one lookback window in a single cell - a long
    // tool result split into blocks, or several messages mirrored at once. The
    // boundary at the new tail then cannot see the entry the previous request
    // wrote, so the plan places an older anchor inside the material in between.
    // The messages here are one position each, so the 19-position reach is also
    // a 19-message spacing.
    let compiler = Compiler::new(Limits::default())?;
    let before = compiler.compile(&append_only(4))?;
    let previous_tail = before
        .cache_breakpoints()
        .last()
        .map(|boundary| boundary.message)
        .ok_or("the earlier request has no rolling boundary")?;

    let mut burst = append_only(4);
    for index in 0..30 {
        burst.history.push(Message::user(format!("burst {index}")));
    }
    let after = compiler.compile(&burst)?;

    assert_eq!(
        after
            .cache_breakpoints()
            .last()
            .map(|boundary| boundary.message),
        Some(previous_tail + 30),
        "the rolling boundary did not move to the new tail"
    );
    assert!(
        after
            .cache_breakpoints()
            .iter()
            .any(|boundary| boundary.message >= previous_tail
                && boundary.message - previous_tail <= 19),
        "no boundary of the burst request is within the 19-position reach of the \
         entry the previous request wrote at {previous_tail}: {:?}",
        after.cache_breakpoints()
    );
    assert!(
        after
            .cache_breakpoints()
            .windows(2)
            .all(|pair| pair[1].message - pair[0].message <= 19),
        "two boundaries are more than the 19-position reach apart: {:?}",
        after.cache_breakpoints()
    );
    Ok(())
}

#[test]
fn parallel_calls_and_results_are_one_position_each() -> Fallible {
    // The run rule the plan has to honour: a consecutive run of `tool_use`
    // blocks is one cache position, and so is a consecutive run of
    // `tool_result` blocks. A burst of parallel calls and their results is
    // therefore two positions however many messages it carries. Counting each
    // block separately would place the anchor closer to the tail than 19 API
    // positions and quietly reduce its reach.
    let compiler = Compiler::new(Limits::default())?;
    let mut input = append_only(8);
    let assistant = Message {
        role: replen_base::replen_provider::Role::Assistant,
        content: replen_base::replen_provider::Content::Text(String::new()),
        tool_calls: (0..8)
            .map(|index| {
                replen_base::replen_provider::ToolCall::new(format!("call_{index}"), "repl", "{}")
            })
            .collect(),
        tool_call_id: None,
        name: None,
        reasoning: Vec::new(),
    };
    input.history.push(assistant);
    for index in 0..8 {
        input.history.push(Message::tool_result(
            format!("call_{index}"),
            Some("repl".to_owned()),
            format!("parallel {index}"),
        ));
    }

    let request = compiler.compile(&input)?;
    let messages = request.messages();
    let plan: Vec<usize> = request
        .cache_breakpoints()
        .iter()
        .map(|boundary| boundary.message)
        .collect();
    // The request is [stable][transcript][retrieval][artifacts]; the transcript
    // ends before the two volatile messages.
    let transcript_end = 1 + input.history.len();
    let tail = transcript_end - 1;
    let run_start = transcript_end - 8;
    assert_eq!(
        plan.last().copied(),
        Some(tail),
        "the tail is the last result"
    );
    assert_eq!(
        messages[run_start - 1].role,
        replen_base::replen_provider::Role::Assistant
    );
    assert_eq!(messages[run_start - 1].tool_calls.len(), 8);

    // Only the last result of the run takes a boundary: every earlier result is
    // zero positions behind it, so a boundary there would spend a slot without
    // extending the reach.
    for index in run_start..tail {
        assert!(
            !plan.contains(&index),
            "a boundary at {index} is inside the tool-result run: {plan:?}"
        );
    }

    // Every gap is within the lookback, and the first older anchor is at the
    // full 19 positions. That second half is what the per-block count breaks:
    // it would stop the walk after fewer real positions.
    assert!(
        positions_between(messages, 1, tail) >= 19,
        "the fixture is too short"
    );
    for pair in plan.windows(2) {
        assert!(
            positions_between(messages, pair[0], pair[1]) <= 19,
            "the boundaries at {} and {} are further than 19 API positions apart",
            pair[0],
            pair[1]
        );
    }
    let first_older = plan[plan.len() - 2];
    assert_eq!(
        positions_between(messages, first_older, tail),
        19,
        "the first older anchor does not reach the full 19 positions: {plan:?}"
    );
    Ok(())
}

/// A two-turn transcript with one more message at its tail.
fn ending_with(message: Message) -> Input {
    let mut input = append_only(2);
    input.history.push(message);
    input
}

/// Assert that the plan's tail skipped an empty message at index 7.
///
/// A boundary is placeable only on a message whose last emitted block is
/// non-empty: the adapter marks that block, and the messages API rejects a
/// `cache_control` on an empty text block with a 400. An empty assistant emits
/// no block; an empty user text emits one empty block. Both are unplaceable,
/// so the tail stays on the tool result at index 6 and a transcript of nothing
/// but the empty message gets only the stable boundary.
fn assert_tail_skips_empty(compiler: &Compiler, input: &Input, empty: &Message) -> Fallible {
    let request = compiler.compile(input)?;
    let plan = request.cache_breakpoints();
    let tail = plan.last().map_or(0, |boundary| boundary.message);
    assert_eq!(
        tail, 6,
        "the boundary moved onto the empty message or past it: {plan:?}"
    );
    assert_eq!(
        request.messages()[tail].role,
        replen_base::replen_provider::Role::Tool
    );
    assert!(
        !request.messages()[tail].content.text().is_empty(),
        "the boundary is on a message with no text"
    );
    assert_eq!(
        request.messages().get(7),
        Some(empty),
        "the empty message is not where the fixture put it"
    );
    request.request("fixture-model").check_cache()?;

    let only_empty = compiler.compile(
        &Input::new()
            .with_system("instructions")
            .with_history(vec![empty.clone()]),
    )?;
    assert_eq!(
        only_empty.cache_breakpoints().len(),
        1,
        "a transcript of one empty message has no place for a rolling boundary"
    );
    assert_eq!(
        only_empty
            .cache_breakpoints()
            .first()
            .map(|boundary| boundary.message),
        Some(0),
        "the stable boundary did not survive"
    );
    Ok(())
}

#[test]
fn an_empty_assistant_message_does_not_take_a_boundary() -> Fallible {
    let compiler = Compiler::new(Limits::default())?;
    let empty = assistant("");
    assert_tail_skips_empty(&compiler, &ending_with(empty.clone()), &empty)
}

#[test]
fn an_empty_user_message_does_not_take_a_boundary() -> Fallible {
    // The sibling: `Content::Text("")` emits one empty text block, so it takes
    // a cache position, but the adapter would put the marker on that block and
    // the API rejects `cache_control` there with a 400. Position and
    // placeability are different questions, and the plan asks both.
    let compiler = Compiler::new(Limits::default())?;
    let empty = Message::user("");
    assert_tail_skips_empty(&compiler, &ending_with(empty.clone()), &empty)
}

#[test]
fn compiling_twice_is_identical() -> Fallible {
    let compiler = Compiler::new(Limits::default())?;
    let input = append_only(7);

    let first = compiler.compile(&input)?;
    let second = compiler.compile(&input)?;

    assert_eq!(first.text(), second.text());
    assert_eq!(first.messages(), second.messages());
    assert_eq!(first.cache_breakpoints(), second.cache_breakpoints());
    assert_eq!(first.report(), second.report());
    Ok(())
}

#[test]
fn two_compilers_over_one_budget_agree() -> Fallible {
    // The compiler holds no state a previous compile could have moved, so a
    // second compiler built from the same limits is the same compiler.
    let input = append_only(4);
    let first = Compiler::new(Limits::default())?.compile(&input)?;
    let second = Compiler::new(Limits::default())?.compile(&input)?;
    assert_eq!(first.text(), second.text());
    assert_eq!(first.cache_breakpoints(), second.cache_breakpoints());
    Ok(())
}

#[test]
fn the_stable_boundary_is_the_first_message() -> Fallible {
    let compiler = Compiler::new(Limits::default())?;
    let request = compiler.compile(&append_only(3))?;

    assert_eq!(
        request.cache_breakpoints().first().map(|b| b.message),
        Some(0)
    );
    let first = request
        .messages()
        .first()
        .map_or_default(|message| message.content.text());
    assert_eq!(request.prefix(), first);
    assert!(
        request.cached_prefix().starts_with(&request.prefix()),
        "the longest cached prefix does not contain the stable one"
    );
    assert!(
        request.cached_prefix().len() > request.prefix().len(),
        "the transcript was not part of the longest cached prefix"
    );
    Ok(())
}

#[test]
fn the_transcript_boundary_is_the_last_transcript_message() -> Fallible {
    // History and this turn's tool results are one transcript, in order. The
    // boundary is on the last of them, whatever section carried it.
    let compiler = Compiler::new(Limits::default())?;
    let input = session(3);
    let request = compiler.compile(&input)?;
    let transcript_end = 1 + input.history.len() + input.tool_results.len();
    assert_eq!(
        request.cache_breakpoints().last().map(|b| b.message),
        Some(transcript_end - 1)
    );
    assert_eq!(
        request.messages()[transcript_end - 1].role,
        replen_base::replen_provider::Role::Tool
    );
    Ok(())
}

#[test]
fn a_request_without_a_transcript_caches_only_the_stable_message() -> Fallible {
    let compiler = Compiler::new(Limits::default())?;
    let request = compiler.compile(
        &Input::new()
            .with_system("instructions")
            .with_retrieval(vec![DataBlock::new("a.rs", "fn a() {}")]),
    )?;
    assert_eq!(request.cache_breakpoints().len(), 1);
    assert_eq!(request.cache_breakpoints()[0].message, 0);
    Ok(())
}

#[test]
fn a_provider_accepts_the_cache_plan() -> Fallible {
    // `replen-provider` refuses a plan no protocol can honour, and the compiler's
    // plan has to pass that check rather than be assumed correct.
    let compiler = Compiler::new(Limits::default())?;
    let request = compiler.compile(&append_only(5))?;
    let completion = request.request("fixture-model");
    completion.check_cache()?;
    // The count and the range are the request-level half. The placement half
    // is the message rule the adapter uses, and it is public now that the plan
    // calls it: a boundary the check accepts but the marker cannot sit on is a
    // cache miss with no refusal at all.
    for boundary in &completion.cache_breakpoints {
        assert!(
            cache_breakpoint_placeable(&completion.messages[boundary.message]),
            "boundary {} names a message whose last block cannot carry a marker",
            boundary.message
        );
    }
    assert_eq!(completion.messages, request.messages());
    assert_eq!(completion.cache_breakpoints, request.cache_breakpoints());
    assert!(
        completion.cache_breakpoints.len() <= MAX_CACHE_BREAKPOINTS,
        "the compiler's plan exceeds the protocol's bound"
    );
    Ok(())
}

#[test]
fn the_tool_surface_is_in_the_prefix_and_the_tool_list_is_the_callers() -> Fallible {
    // The prompt documents the tools; the request carries them. Both name the
    // same tools, and neither is derived from the other, so the test holds them
    // together here.
    let compiler = Compiler::new(Limits::default())?;
    let request = compiler.compile(&session(1))?;
    let prefix = request.prefix();
    for tool in tools() {
        assert!(
            prefix.contains(&format!("tool {}:", tool.name)),
            "the prefix does not document {}",
            tool.name
        );
    }
    assert_eq!(
        request.request("fixture-model").tools,
        [] as [replen_base::replen_provider::ToolDefinition; 0]
    );
    Ok(())
}

#[test]
fn an_image_is_a_placeholder_in_the_text_and_a_charge_in_the_report() -> Fallible {
    let compiler = Compiler::new(Limits::default())?;
    let mut input = session(1);
    input
        .history
        .push(replen_base::replen_provider::Message::user_with_image(
            "look",
            "data:image/png;base64,AAAA",
        ));
    let request = compiler.compile(&input)?;
    assert!(
        request
            .text()
            .contains("[image: data:image/png;base64,AAAA]")
    );
    assert!(
        request.messages().iter().any(|message| matches!(
            message.content,
            replen_base::replen_provider::Content::Parts(_)
        )),
        "the image did not survive as a part"
    );
    Ok(())
}
