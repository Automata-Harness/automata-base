//! One turn: request assembly, tool dispatch, and the four bounds.
//!
//! `P1.5`'s third property - no unbounded loop, every exit a typed reason - and
//! the review checklist's "a tool error reaches the model as a typed result, not
//! a panic".

#[path = "support/turn.rs"]
mod support;

use std::cell::RefCell;

use replen_base::replen_agent::{
    Agent, FakeClock, Limit, Limits, Millis, StopReason, ToolError, ToolOutput, ToolRequest, Tools,
    TurnError,
    testing::{Reply, ScriptedTools},
};
use replen_base::replen_provider::{
    CompatibleProvider, Conversation, Scripted, ScriptedTransport, ToolDefinition,
};
use serde_json::json;
use support::{
    MODEL, answer, answer_with_usage, done, finish_chunk, ledger, table, text_chunk, tool_turn,
    tool_turn_with_usage, who,
};

type Fallible = Result<(), Box<dyn std::error::Error>>;

/// A provider over `bodies`, one per request.
fn provider(bodies: Vec<String>) -> CompatibleProvider<ScriptedTransport> {
    CompatibleProvider::new(
        ScriptedTransport::new(bodies.into_iter().map(Scripted::body).collect()),
        "https://example/v1",
        table(),
    )
}

/// The `repl` tool, with a schema that requires `code`.
fn repl() -> ToolDefinition {
    ToolDefinition::new("repl", "run python").with_parameters(json!({
        "type": "object",
        "properties": { "code": { "type": "string" } },
        "required": ["code"],
        "additionalProperties": false
    }))
}

/// The tool message a conversation ends with.
fn last_tool_text(conversation: &Conversation) -> Result<String, Box<dyn std::error::Error>> {
    let message = conversation
        .messages()
        .iter()
        .rev()
        .find(|message| message.role == replen_base::replen_provider::Role::Tool)
        .ok_or("the conversation carries no tool result")?;
    Ok(message.content.text())
}

/// The tool message a conversation ends with, parsed as the typed error it is.
fn last_tool_error(
    conversation: &Conversation,
) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
    Ok(serde_json::from_str(&last_tool_text(conversation)?)?)
}

#[test]
fn an_answer_ends_the_run_and_is_billed() -> Fallible {
    let provider = provider(vec![answer_with_usage("hello", 1_000, 100)]);
    let ledger = ledger(4, 250_000)?;
    let clock = FakeClock::zero();

    let agent = Agent::new(&provider, &ledger, &clock, who()?, MODEL);
    let mut conversation = Conversation::new();
    conversation.user("say hello");
    let run = agent.run(&mut conversation)?;

    assert_eq!(run.stop(), StopReason::Answer);
    assert!(run.stop().is_answer());
    assert_eq!(run.code(), "stop.answer");
    assert_eq!(run.text(), "hello");
    assert_eq!(run.turn_count(), 1);
    assert_eq!(run.tool_calls(), 0);
    assert_eq!(run.usage().input, 1_000);
    assert_eq!(run.weighted(), 5_200);
    assert_eq!(ledger.snapshot().spent, 5_200);
    assert_eq!(ledger.snapshot().live, 0);
    // The request is the compiled one, not the conversation: the format line
    // opens it, the conversation follows it, and no tools were offered because
    // the dispatcher declares none.
    let sent = provider.transport().sent();
    let body = sent
        .first()
        .and_then(replen_base::replen_provider::HttpRequest::json);
    let body = body.ok_or("the request was not JSON")?;
    let messages = body
        .get("messages")
        .and_then(|messages| messages.as_array())
        .ok_or("the request carried no messages")?;
    let content = |index: usize| {
        messages
            .get(index)
            .and_then(|message| message.get("content"))
            .and_then(|content| content.as_str())
    };
    let first = content(0).ok_or("the first message has no text")?;
    assert!(first.starts_with("replen-context/2"), "{first}");
    assert_eq!(content(1), Some("say hello"));
    assert_eq!(messages.len(), 2, "the stable message and the prompt");
    assert!(body.get("tools").is_none(), "no tool may be offered");
    Ok(())
}

#[test]
fn a_tool_call_is_dispatched_and_its_result_reaches_the_model() -> Fallible {
    let provider = provider(vec![
        tool_turn(&[("call_1", "repl", "{\"code\":\"1+1\"}")]),
        answer("the answer is 2"),
    ]);
    let tools = ScriptedTools::new(vec![repl()], vec![Reply::text("2")]);
    let ledger = ledger(4, 250_000)?;
    let clock = FakeClock::zero();

    let agent = Agent::new(&provider, &ledger, &clock, who()?, MODEL).with_tools(&tools);
    let mut conversation = Conversation::new();
    conversation.user("what is 1+1");
    let run = agent.run(&mut conversation)?;

    assert!(run.stop().is_answer());
    assert_eq!(run.turn_count(), 2);
    assert_eq!(run.tool_calls(), 1);
    assert_eq!(tools.called(), vec![String::from("call_1")]);
    assert_eq!(
        last_tool_text(&conversation)?,
        "2",
        "the tool's output is what the model reads"
    );
    // The tool schema was offered to the model.
    let sent = provider.transport().sent();
    let body = sent
        .first()
        .and_then(replen_base::replen_provider::HttpRequest::json);
    let body = body.ok_or("the request was not JSON")?;
    assert_eq!(
        body.get("tools")
            .and_then(|tools| tools.get(0))
            .and_then(|tool| tool.get("function"))
            .and_then(|function| function.get("name"))
            .and_then(|name| name.as_str()),
        Some("repl")
    );
    Ok(())
}

#[test]
fn tool_calls_in_one_turn_run_in_emitted_order() -> Fallible {
    let provider = provider(vec![
        tool_turn(&[
            ("call_1", "repl", "{\"code\":\"1\"}"),
            ("call_2", "repl", "{\"code\":\"2\"}"),
        ]),
        answer("both ran"),
    ]);
    let tools = ScriptedTools::new(vec![repl()], vec![Reply::text("one"), Reply::text("two")]);
    let ledger = ledger(4, 250_000)?;
    let clock = FakeClock::zero();

    let agent = Agent::new(&provider, &ledger, &clock, who()?, MODEL).with_tools(&tools);
    let mut conversation = Conversation::new();
    conversation.user("run both");
    let run = agent.run(&mut conversation)?;

    assert!(run.stop().is_answer());
    assert_eq!(run.tool_calls(), 2);
    assert_eq!(
        tools.called(),
        vec![String::from("call_1"), String::from("call_2")],
        "tool calls must run in emitted order, one at a time"
    );
    Ok(())
}

#[test]
fn a_tool_error_reaches_the_model_as_a_typed_result() -> Fallible {
    let provider = provider(vec![
        tool_turn(&[("call_1", "repl", "{\"code\":\"1+1\"}")]),
        answer("I will try another path"),
    ]);
    let tools = ScriptedTools::new(
        vec![repl()],
        vec![Reply::Error(ToolError::Refused {
            code: replen_base::replen_errors::ErrorCode::PermissionDenied,
            message: String::from("that path is outside the workspace"),
        })],
    );
    let ledger = ledger(4, 250_000)?;
    let clock = FakeClock::zero();

    let agent = Agent::new(&provider, &ledger, &clock, who()?, MODEL).with_tools(&tools);
    let mut conversation = Conversation::new();
    let run = agent.run(&mut conversation)?;

    assert!(
        run.stop().is_answer(),
        "a tool error must not abandon the run: {:?}",
        run.stop()
    );
    assert_eq!(run.turn_count(), 2, "the model got a second turn to repair");
    let result = last_tool_error(&conversation)?;
    assert_eq!(
        result
            .get("error")
            .and_then(|error| error.get("code"))
            .and_then(|code| code.as_str()),
        Some("permission.denied")
    );
    assert_eq!(run.tool_calls(), 1);
    Ok(())
}

#[test]
fn an_unknown_tool_is_refused_without_calling_the_dispatcher() -> Fallible {
    let provider = provider(vec![
        tool_turn(&[("call_1", "write_file", "{}")]),
        answer("sorry"),
    ]);
    let tools = ScriptedTools::new(vec![repl()], vec![Reply::text("never")]);
    let ledger = ledger(4, 250_000)?;
    let clock = FakeClock::zero();

    let agent = Agent::new(&provider, &ledger, &clock, who()?, MODEL).with_tools(&tools);
    let mut conversation = Conversation::new();
    let run = agent.run(&mut conversation)?;

    assert!(run.stop().is_answer());
    assert!(
        tools.called().is_empty(),
        "a tool the run does not offer must not be dispatched"
    );
    let result = last_tool_error(&conversation)?;
    assert_eq!(
        result
            .get("error")
            .and_then(|error| error.get("code"))
            .and_then(|code| code.as_str()),
        Some("tool.unknown")
    );
    let documentation = result
        .get("error")
        .and_then(|error| error.get("documentation"))
        .and_then(|documentation| documentation.as_str())
        .ok_or("an unknown tool must name the offered tools")?;
    assert!(
        documentation.contains("repl"),
        "the offered tools are named: {documentation}"
    );
    Ok(())
}

#[test]
fn arguments_that_do_not_match_the_schema_never_reach_the_tool() -> Fallible {
    let provider = provider(vec![
        tool_turn(&[("call_1", "repl", "{}")]),
        answer("sorry"),
    ]);
    let tools = ScriptedTools::new(vec![repl()], vec![Reply::text("never")]);
    let ledger = ledger(4, 250_000)?;
    let clock = FakeClock::zero();

    let agent = Agent::new(&provider, &ledger, &clock, who()?, MODEL).with_tools(&tools);
    let mut conversation = Conversation::new();
    let run = agent.run(&mut conversation)?;

    assert!(run.stop().is_answer());
    assert!(
        tools.called().is_empty(),
        "an argument the schema forbids must not reach the tool"
    );
    let result = last_tool_error(&conversation)?;
    assert_eq!(
        result
            .get("error")
            .and_then(|error| error.get("code"))
            .and_then(|code| code.as_str()),
        Some("tool.invalid_argument")
    );
    let message = result
        .get("error")
        .and_then(|error| error.get("message"))
        .and_then(|message| message.as_str())
        .ok_or("the refusal carries no message")?;
    assert!(
        message.contains("code"),
        "the refusal must name the key: {message}"
    );
    let documentation = result
        .get("error")
        .and_then(|error| error.get("documentation"))
        .and_then(|documentation| documentation.as_str())
        .ok_or("a schema refusal must carry the tool definition")?;
    assert!(
        documentation.contains("run python"),
        "the description is carried: {documentation}"
    );
    assert!(
        documentation.contains("\"code\""),
        "the parameter schema is carried: {documentation}"
    );
    Ok(())
}

#[test]
fn the_turn_limit_is_a_typed_stop() -> Fallible {
    // Three tool turns available, two turns allowed.
    let provider = provider(vec![
        tool_turn(&[("call_1", "repl", "{\"code\":\"1\"}")]),
        tool_turn(&[("call_2", "repl", "{\"code\":\"2\"}")]),
        tool_turn(&[("call_3", "repl", "{\"code\":\"3\"}")]),
    ]);
    let tools = ScriptedTools::new(
        vec![repl()],
        vec![Reply::text("1"), Reply::text("2"), Reply::text("3")],
    );
    let ledger = ledger(8, 250_000)?;
    let clock = FakeClock::zero();

    let agent = Agent::new(&provider, &ledger, &clock, who()?, MODEL)
        .with_tools(&tools)
        .with_limits(Limits::new().with_turns(2));
    let mut conversation = Conversation::new();
    let run = agent
        .run(&mut conversation)
        .map_err(|error| format!("the turn limit must be a stop reason, not a failure: {error}"))?;

    assert_eq!(
        run.stop(),
        StopReason::Limit {
            which: Limit::Turns,
            reached: 2,
            allowed: 2,
        }
    );
    assert_eq!(run.code(), "stop.limit.turns");
    assert_eq!(run.turn_count(), 2, "the loop is bounded by the limit");
    assert_eq!(provider.transport().sends(), 2);
    Ok(())
}

#[test]
fn the_tool_call_limit_is_a_typed_stop() -> Fallible {
    let provider = provider(vec![tool_turn(&[
        ("call_1", "repl", "{\"code\":\"1\"}"),
        ("call_2", "repl", "{\"code\":\"2\"}"),
    ])]);
    let tools = ScriptedTools::new(vec![repl()], vec![Reply::text("1"), Reply::text("2")]);
    let ledger = ledger(4, 250_000)?;
    let clock = FakeClock::zero();

    let agent = Agent::new(&provider, &ledger, &clock, who()?, MODEL)
        .with_tools(&tools)
        .with_limits(Limits::new().with_tool_calls(1));
    let mut conversation = Conversation::new();
    let run = agent.run(&mut conversation)?;

    assert_eq!(
        run.stop(),
        StopReason::Limit {
            which: Limit::ToolCalls,
            reached: 1,
            allowed: 1,
        }
    );
    assert_eq!(run.code(), "stop.limit.tool_calls");
    assert_eq!(tools.called(), vec![String::from("call_1")]);
    Ok(())
}

#[test]
fn the_token_limit_is_a_typed_stop() -> Fallible {
    let provider = provider(vec![
        tool_turn_with_usage(&[("call_1", "repl", "{\"code\":\"1\"}")], 20_000, 0),
        answer("never reached"),
    ]);
    let tools = ScriptedTools::new(vec![repl()], vec![Reply::text("1")]);
    let ledger = ledger(4, 250_000)?;
    let clock = FakeClock::zero();

    let agent = Agent::new(&provider, &ledger, &clock, who()?, MODEL)
        .with_tools(&tools)
        .with_limits(Limits::new().with_tokens(50_000));
    let mut conversation = Conversation::new();
    let run = agent.run(&mut conversation)?;

    assert_eq!(
        run.stop(),
        StopReason::Limit {
            which: Limit::Tokens,
            reached: 80_000,
            allowed: 50_000,
        }
    );
    assert_eq!(run.code(), "stop.limit.tokens");
    assert_eq!(run.turn_count(), 1, "the second model call never happened");
    assert_eq!(
        run.tool_calls(),
        1,
        "the call the billed turn asked for still ran"
    );
    Ok(())
}

/// A tool that moves the injected clock forward, so the wall-clock bound can be
/// reached without waiting.
struct SlowTool<'a> {
    definitions: Vec<ToolDefinition>,
    clock: &'a FakeClock,
}

impl Tools for SlowTool<'_> {
    fn definitions(&self) -> &[ToolDefinition] {
        &self.definitions
    }

    fn call(&self, _request: &ToolRequest<'_>) -> Result<ToolOutput, ToolError> {
        self.clock.advance(10_000);
        Ok(ToolOutput::text("done"))
    }

    fn abort(&self, _call_id: &str) -> bool {
        false
    }
}

#[test]
fn the_wall_clock_limit_is_a_typed_stop() -> Fallible {
    let provider = provider(vec![
        tool_turn(&[("call_1", "repl", "{\"code\":\"1\"}")]),
        answer("never reached"),
    ]);
    let clock = FakeClock::zero();
    let tools = SlowTool {
        definitions: vec![repl()],
        clock: &clock,
    };
    let ledger = ledger(4, 250_000)?;

    let agent = Agent::new(&provider, &ledger, &clock, who()?, MODEL)
        .with_tools(&tools)
        .with_limits(Limits::new().with_wall_clock(Millis::from_millis(5_000)));
    let mut conversation = Conversation::new();
    let run = agent.run(&mut conversation)?;

    assert_eq!(
        run.stop(),
        StopReason::Limit {
            which: Limit::WallClock,
            reached: 10_000,
            allowed: 5_000,
        }
    );
    assert_eq!(run.code(), "stop.limit.wall_clock");
    assert_eq!(run.turn_count(), 1);
    Ok(())
}

#[test]
fn a_length_turn_stops_with_the_length_reason() -> Fallible {
    let body = format!(
        "{}{}{}",
        text_chunk("half an ans"),
        finish_chunk("length"),
        done()
    );
    let provider = provider(vec![body]);
    let ledger = ledger(4, 250_000)?;
    let clock = FakeClock::zero();

    let agent = Agent::new(&provider, &ledger, &clock, who()?, MODEL);
    let mut conversation = Conversation::new();
    let run = agent.run(&mut conversation)?;

    assert_eq!(run.stop(), StopReason::Length);
    assert_eq!(run.code(), "stop.length");
    assert_eq!(run.text(), "half an ans");
    Ok(())
}

#[test]
fn a_length_turn_can_be_continued_inside_the_run() -> Fallible {
    let length_body = format!(
        "{}{}{}",
        text_chunk("half an ans"),
        finish_chunk("length"),
        done()
    );
    let provider = provider(vec![length_body, answer("finished")]);
    let ledger = ledger(4, 250_000)?;
    let clock = FakeClock::zero();

    let agent = Agent::new(&provider, &ledger, &clock, who()?, MODEL).with_length_continuations(1);
    let mut conversation = Conversation::new();
    conversation.user("write it");
    let run = agent.run(&mut conversation)?;

    assert_eq!(run.stop(), StopReason::Answer);
    assert_eq!(run.turn_count(), 2);
    let users: Vec<String> = conversation
        .messages()
        .iter()
        .filter(|message| message.role == replen_base::replen_provider::Role::User)
        .map(|message| message.content.text())
        .collect();
    assert!(
        users
            .iter()
            .any(|text| text.contains("cut off by the output limit")),
        "the continuation prompt is a user turn: {users:?}"
    );
    Ok(())
}

#[test]
fn length_continuations_are_bounded() -> Fallible {
    let length_body = || format!("{}{}{}", text_chunk("half"), finish_chunk("length"), done());
    let provider = provider(vec![length_body(), length_body(), length_body()]);
    let ledger = ledger(4, 250_000)?;
    let clock = FakeClock::zero();

    let agent = Agent::new(&provider, &ledger, &clock, who()?, MODEL).with_length_continuations(1);
    let mut conversation = Conversation::new();
    let run = agent.run(&mut conversation)?;

    assert_eq!(run.stop(), StopReason::Length);
    assert_eq!(
        run.turn_count(),
        2,
        "one original turn and one continuation"
    );
    Ok(())
}

#[test]
fn keep_running_continues_until_an_explicit_stop_command() -> Fallible {
    let provider = provider(vec![answer("still working"), answer("STOP")]);
    let ledger = ledger(4, 250_000)?;
    let clock = FakeClock::zero();

    let agent = Agent::new(&provider, &ledger, &clock, who()?, MODEL).with_keep_running(4);
    let mut conversation = Conversation::new();
    conversation.user("finish the task");
    let run = agent.run(&mut conversation)?;

    assert_eq!(run.stop(), StopReason::Answer);
    assert_eq!(run.turn_count(), 2, "the plain answer continued once");
    let users: Vec<String> = conversation
        .messages()
        .iter()
        .filter(|message| message.role == replen_base::replen_provider::Role::User)
        .map(|message| message.content.text())
        .collect();
    assert!(
        users
            .iter()
            .any(|text| text.contains("explicitly signal stop")),
        "the continuation prompt is a user turn: {users:?}"
    );
    Ok(())
}

#[test]
fn keep_running_is_bounded_when_the_model_never_stops() -> Fallible {
    let provider = provider(vec![
        answer("working"),
        answer("working"),
        answer("working"),
    ]);
    let ledger = ledger(4, 250_000)?;
    let clock = FakeClock::zero();

    let agent = Agent::new(&provider, &ledger, &clock, who()?, MODEL).with_keep_running(1);
    let mut conversation = Conversation::new();
    conversation.user("finish the task");
    let run = agent.run(&mut conversation)?;

    assert_eq!(run.stop(), StopReason::Answer);
    assert_eq!(run.turn_count(), 2, "one answer plus one continuation");
    Ok(())
}

#[test]
fn explicit_stop_commands_cover_common_forms() {
    for text in [
        "STOP",
        "stop.",
        "/stop now",
        "**EXIT**",
        "[quit]",
        "done!",
        "{\"stop\": true}",
    ] {
        assert!(
            replen_base::replen_agent::explicit_stop_command(text).is_some(),
            "stop command not recognised: {text}"
        );
    }
    for text in ["please stop the parser from crashing", "the stop button"] {
        assert!(
            replen_base::replen_agent::explicit_stop_command(text).is_none(),
            "ordinary prose was treated as a stop command: {text}"
        );
    }
}

#[test]
fn a_refused_final_answer_is_repaired_with_the_validator_error() -> Fallible {
    let provider = provider(vec![answer("bad closing"), answer("good closing")]);
    let ledger = ledger(4, 250_000)?;
    let clock = FakeClock::zero();
    let validator = |text: &str| {
        if text == "bad closing" {
            Err(String::from("the closing is not one JSON object"))
        } else {
            Ok(())
        }
    };

    let agent =
        Agent::new(&provider, &ledger, &clock, who()?, MODEL).with_answer_validator(&validator, 2);
    let mut conversation = Conversation::new();
    conversation.user("finish");
    let run = agent.run(&mut conversation)?;

    assert_eq!(run.stop(), StopReason::Answer);
    assert_eq!(run.turn_count(), 2);
    let users: Vec<String> = conversation
        .messages()
        .iter()
        .filter(|message| message.role == replen_base::replen_provider::Role::User)
        .map(|message| message.content.text())
        .collect();
    assert!(
        users
            .iter()
            .any(|text| text.contains("the closing is not one JSON object")),
        "the validator error is fed back: {users:?}"
    );
    Ok(())
}

#[test]
fn a_filtered_turn_stops_with_the_filtered_reason() -> Fallible {
    let body = format!(
        "{}{}{}",
        text_chunk("half an ans"),
        finish_chunk("content_filter"),
        done()
    );
    let provider = provider(vec![body]);
    let ledger = ledger(4, 250_000)?;
    let clock = FakeClock::zero();

    let agent = Agent::new(&provider, &ledger, &clock, who()?, MODEL);
    let mut conversation = Conversation::new();
    let run = agent.run(&mut conversation)?;

    assert_eq!(run.stop(), StopReason::Filtered);
    assert_eq!(run.code(), "stop.filtered");
    Ok(())
}

#[test]
fn a_reservation_of_nothing_is_refused_before_anything_is_sent() -> Fallible {
    let provider = provider(vec![answer("unreachable")]);
    let ledger = ledger(4, 250_000)?;
    let clock = FakeClock::zero();

    let agent = Agent::new(&provider, &ledger, &clock, who()?, MODEL).with_reserve(0);
    let mut conversation = Conversation::new();
    let error = agent.run(&mut conversation).err();

    let Some(error) = error else {
        return Err("a run that reserves nothing must be refused".into());
    };
    assert!(
        matches!(error, TurnError::Invalid { .. }),
        "unexpected: {error:?}"
    );
    assert_eq!(error.code(), "agent.invalid_run");
    assert_eq!(provider.transport().sends(), 0);
    Ok(())
}

/// A tool that refuses to be dispatched to, so the `Tools` seam is exercised
/// with a real implementation rather than the scripted one.
struct RecordingTool {
    definitions: Vec<ToolDefinition>,
    calls: RefCell<Vec<String>>,
}

impl Tools for RecordingTool {
    fn definitions(&self) -> &[ToolDefinition] {
        &self.definitions
    }

    fn call(&self, request: &ToolRequest<'_>) -> Result<ToolOutput, ToolError> {
        self.calls.borrow_mut().push(request.name().to_owned());
        Ok(ToolOutput::text("recorded"))
    }

    fn abort(&self, _call_id: &str) -> bool {
        false
    }
}

#[test]
fn the_tools_seam_is_all_r24_has_to_implement() -> Fallible {
    // The three questions a `Tools` implementation answers, exercised through
    // the loop: which tools are offered, run one, stop one.
    let provider = provider(vec![
        tool_turn(&[("call_1", "repl", "{\"code\":\"1\"}")]),
        answer("done"),
    ]);
    let tools = RecordingTool {
        definitions: vec![repl()],
        calls: RefCell::new(Vec::new()),
    };
    let ledger = ledger(4, 250_000)?;
    let clock = FakeClock::zero();

    let agent = Agent::new(&provider, &ledger, &clock, who()?, MODEL).with_tools(&tools);
    let mut conversation = Conversation::new();
    let run = agent.run(&mut conversation)?;

    assert!(run.stop().is_answer());
    assert_eq!(tools.calls.borrow().as_slice(), ["repl".to_owned()]);
    Ok(())
}

/// A tool host that answers an ask and yields the operator's answer as a turn.
///
/// The queue stands in for `replen-daemon`'s ask machinery: the `operator.ask`
/// handler pushes the rendered answer here, and the loop must append it as a
/// `Message::user` at the turn boundary rather than leave it in the tool result.
struct AskingTool {
    definitions: Vec<ToolDefinition>,
    turns: RefCell<Vec<String>>,
}

impl Tools for AskingTool {
    fn definitions(&self) -> &[ToolDefinition] {
        &self.definitions
    }

    fn call(&self, _request: &ToolRequest<'_>) -> Result<ToolOutput, ToolError> {
        // The ask succeeded; its result says only that, never the answer.
        Ok(ToolOutput::text(
            "{\"question\":\"ask_7\",\"state\":\"answered\"}",
        ))
    }

    fn abort(&self, _call_id: &str) -> bool {
        false
    }

    fn operator_turns(&self) -> Vec<String> {
        std::mem::take(&mut *self.turns.borrow_mut())
    }
}

#[test]
fn an_operator_answer_is_appended_as_a_user_turn_not_a_tool_result() -> Fallible {
    // Work 2: the answer is instruction from the operator, so it arrives as a
    // user-role message and is never wrapped as tool output. The tool result
    // says the ask was answered; the answer itself is the user turn that
    // follows it, before the next model call.
    //
    // This is the loop-level half: it proves the seam `Tools::operator_turns`
    // reaches `conversation.user`, which is this crate's contract and cannot be
    // exercised from the daemon. The other half - that the real `ask_handler`
    // puts no answer text in the tool result - is proven end to end at the
    // daemon layer (`a_cell_ask_returns_only_question_and_state_and_queues_user_turns`),
    // because a stub that hardcodes its result cannot falsify the handler.
    let provider = provider(vec![
        tool_turn(&[("call_1", "repl", "{\"code\":\"ai.operator.ask()\"}")]),
        answer("done"),
    ]);
    let tools = AskingTool {
        definitions: vec![repl()],
        turns: RefCell::new(vec![
            "The operator answered \"which db?\" with: the dev database".to_owned(),
        ]),
    };
    let ledger = ledger(4, 250_000)?;
    let clock = FakeClock::zero();

    let agent = Agent::new(&provider, &ledger, &clock, who()?, MODEL).with_tools(&tools);
    let mut conversation = Conversation::new();
    conversation.user("ask which database");
    let run = agent.run(&mut conversation)?;
    assert!(run.stop().is_answer());

    let answer = "The operator answered \"which db?\" with: the dev database";
    let user_turn = conversation.messages().iter().find(|message| {
        message.role == replen_base::replen_provider::Role::User && message.content.text() == answer
    });
    assert!(
        user_turn.is_some(),
        "the operator's answer is a user turn: {:?}",
        conversation.messages()
    );
    // The tool result carries no copy of the answer: the model reads it once,
    // where a human turn belongs.
    let tool_text = last_tool_text(&conversation)?;
    assert!(
        !tool_text.contains("the dev database"),
        "the answer is not tool output: {tool_text}"
    );
    Ok(())
}

#[test]
fn two_operator_answers_in_one_turn_both_arrive_as_user_turns() -> Fallible {
    // The advisory: two questions in one turn. Both answers are queued and the
    // loop appends both, in the order they were answered.
    let provider = provider(vec![
        tool_turn(&[
            ("call_1", "repl", "{\"code\":\"ask(1)\"}"),
            ("call_2", "repl", "{\"code\":\"ask(2)\"}"),
        ]),
        answer("done"),
    ]);
    let tools = AskingTool {
        definitions: vec![repl()],
        turns: RefCell::new(vec![
            "The operator answered \"first?\" with: yes".to_owned(),
            "The operator answered \"second?\" with: no".to_owned(),
        ]),
    };
    let ledger = ledger(4, 250_000)?;
    let clock = FakeClock::zero();

    let agent = Agent::new(&provider, &ledger, &clock, who()?, MODEL).with_tools(&tools);
    let mut conversation = Conversation::new();
    conversation.user("ask two questions");
    agent.run(&mut conversation)?;

    let asked: Vec<String> = conversation
        .messages()
        .iter()
        .filter(|message| message.role == replen_base::replen_provider::Role::User)
        .map(|message| message.content.text())
        .collect();
    assert!(
        asked.iter().any(|text| text.contains("\"first?\"")),
        "the first answer arrives: {asked:?}"
    );
    assert!(
        asked.iter().any(|text| text.contains("\"second?\"")),
        "the second answer arrives: {asked:?}"
    );
    // The drained queue is empty: an answer is delivered once.
    assert!(tools.turns.borrow().is_empty(), "the queue was drained");
    Ok(())
}

/// A tool host that yields a queued next-round prompt at the next model
/// boundary after its tool batch.
struct RoundTool {
    definitions: Vec<ToolDefinition>,
    turns: RefCell<Vec<String>>,
}

impl Tools for RoundTool {
    fn definitions(&self) -> &[ToolDefinition] {
        &self.definitions
    }

    fn call(&self, _request: &ToolRequest<'_>) -> Result<ToolOutput, ToolError> {
        Ok(ToolOutput::text("{\"ok\":true}"))
    }

    fn abort(&self, _call_id: &str) -> bool {
        false
    }

    fn next_round_turns(&self) -> Vec<String> {
        std::mem::take(&mut *self.turns.borrow_mut())
    }
}

#[test]
fn a_next_round_prompt_is_appended_as_a_user_turn_before_the_next_model_call() -> Fallible {
    let provider = provider(vec![
        tool_turn(&[("call_1", "repl", "{\"code\":\"work()\"}")]),
        answer("adjusted"),
    ]);
    let tools = RoundTool {
        definitions: vec![repl()],
        turns: RefCell::new(vec![String::from("actually use the other file")]),
    };
    let ledger = ledger(4, 250_000)?;
    let clock = FakeClock::zero();
    let agent = Agent::new(&provider, &ledger, &clock, who()?, MODEL).with_tools(&tools);
    let mut conversation = Conversation::new();
    conversation.user("start");
    let run = agent.run(&mut conversation)?;
    assert!(run.stop().is_answer());
    let queued = conversation.messages().iter().any(|message| {
        message.role == replen_base::replen_provider::Role::User
            && message.content.text() == "actually use the other file"
    });
    assert!(
        queued,
        "next-round prompt must be a user turn: {:?}",
        conversation.messages()
    );
    let tool_text = last_tool_text(&conversation)?;
    assert!(!tool_text.contains("actually use the other file"));
    Ok(())
}
