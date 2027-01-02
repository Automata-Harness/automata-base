//! Every quirk in `SPEC.md` section 7.1, and the fixture that proves it.
//!
//! The list has eight bullets. A bullet that enumerates several shapes has one
//! fixture per shape, because a fixture that names two things proves neither.
//! [`SPEC_QUIRKS`] is the list, and
//! [`every_spec_quirk_has_a_fixture_that_runs`] is the proof that the list is
//! complete and that each entry really runs: a bullet with a comment and no
//! fixture fails here.
//!
//! # What makes these fixtures rather than prose
//!
//! Each test drives the real [`CompatibleProvider`] over a real byte stream
//! through [`ScriptedTransport`], and compares against the normalised result.
//! Remove the normalisation and the test fails.
//!
//! The proof is a mutation, and a mutation is reproduced by hand rather than
//! read out of a capture: `target/evidence` is gitignored and does not outlive
//! the lane, so a path into it is a citation nobody can follow. Apply the edit
//! below to a `git archive` copy of the crate, run `cargo clean -p
//! replen-provider`, and the fixture in the second column must go red:
//!
//! | edit in `src/turn.rs` | fixture that reds |
//! |---|---|
//! | `let strict = !cut && (claimed || saw_done);` becomes `let strict = !cut;` | `tool_calls_stream_open_call_on_a_dropped_connection_is_dropped` |
//! | `let strict = !cut && (claimed || saw_done);` becomes `let strict = !cut && claimed;` | `tool_calls_stream_done_with_an_unclosed_call_is_a_bad_response` |
//! | `let strict = !cut && (claimed || saw_done);` becomes `let strict = !cut && saw_done;` | `tool_calls_stream_stop_with_no_done_and_an_unclosed_call_is_a_bad_response` |
//! | `let claimed = self.finish.is_some_and(WireFinish::is_known);` becomes `let claimed = self.finish.is_some();` | `tool_calls_stream_unknown_finish_with_no_done_is_dropped` |
//! | `let claimed = ...is_known` becomes `let claimed = false;` | `a_stream_that_ends_without_done_is_a_finished_turn` |
//! | `if !claimed && !saw_done` becomes `if !claimed` | `a_stream_that_ends_with_done_and_no_finish_is_a_finished_turn` |
//! | `normalise_arguments` returns `raw` unconditionally | `tool_calls_stream_missing_arguments_normalise_to_an_empty_object` |
//! | `position` answers `self.open.len().checked_sub(1)` for every frame | `tool_calls_stream_interleaved_parallel_calls_keep_their_order` |
//! | `start` overwrites the reused slot instead of closing it | `tool_calls_stream_reused_slot_starts_a_second_call` |
//!
//! The first three rows are one predicate seen from three sides rather than
//! duplicates: collapsing the whole thing to `!cut` reds only the
//! dropped-connection fixture, because `!cut` still answers
//! `provider.bad_response` on a `[DONE]` stream, or on any stream that claims
//! an ending; keeping only `claimed` reds only the `[DONE]` fixture, because
//! `[DONE]` satisfies `saw_done` by itself; keeping only `saw_done` reds only
//! the `stop`-without-`[DONE]` fixture, because a reason the adapter reads and
//! the stream's own terminator are two different claims, and a fixture that
//! carries one does not exercise the other.
//!
//! One edit is in another module: dropping `end_turn` from the `Stop` arm of
//! `WireFinish::parse` in `src/frame.rs` reds
//! `frame::tests::every_reason_the_wire_uses_parses`, which is where the
//! aliases are pinned.
//!
//! The vocabulary is `replen_base::replen_testkit::provider::Quirk`'s, transcribed rather than
//! linked: `crates/replen-provider` cannot depend on `replen-testkit` while the census
//! in `scripts/scaffold.py` says otherwise, and a manifest is not this item's to
//! edit. `crate::frame` carries the one-to-one table.

use replen_base::replen_provider::{
    CacheReporting, Capability, CapabilityTable, CompatibleProvider, Completion, CompletionRequest,
    Conversation, Error, Event, Feature, Message, Provider, Reasoning, Scripted, ScriptedTransport,
    ToolCall, ToolDefinition, ToolResult, TurnEnd, Usage,
};
use serde_json::Value;

type Fallible = Result<(), Box<dyn std::error::Error>>;

/// The model every fixture registers.
const MODEL: &str = "fixture-model";

/// A capability table with the reference record for [`MODEL`].
fn table() -> CapabilityTable {
    CapabilityTable::new().with(MODEL, Capability::reference())
}

/// A provider that answers one request with `body`.
fn provider(body: &str) -> CompatibleProvider<ScriptedTransport> {
    CompatibleProvider::new(ScriptedTransport::once(body), "https://example/v1", table())
}

/// Run one turn over `body` and answer with what a caller would see.
fn run(body: &str) -> Result<Completion, Error> {
    provider(body).complete(&CompletionRequest::new(MODEL))
}

/// Run one turn whose body arrives in `pieces`, one per read.
fn run_in_pieces(pieces: Vec<Vec<u8>>) -> Result<Completion, Error> {
    let transport = ScriptedTransport::new(vec![Scripted::Body {
        status: 200,
        pieces,
    }]);
    let provider = CompatibleProvider::new(transport, "https://example/v1", table());
    provider.complete(&CompletionRequest::new(MODEL))
}

/// Split a body into one piece per byte, the worst case a socket can produce.
fn one_byte_at_a_time(body: &str) -> Vec<Vec<u8>> {
    body.bytes().map(|byte| vec![byte]).collect()
}

/// One call, or an explanation of why there is not exactly one.
fn only_call(completion: &Completion) -> Result<&ToolCall, Box<dyn std::error::Error>> {
    match completion.tool_calls.as_slice() {
        [call] => Ok(call),
        other => Err(format!("expected one tool call, found {}", other.len()).into()),
    }
}

// ------------------------------------------------------------------ the fixtures

/// The stream that carried a call and then said `stop`.
const STOP_AFTER_CALLS: &str = concat!(
    "data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"created\":1,\
     \"model\":\"fixture-model\",\"choices\":[{\"index\":0,\
     \"delta\":{\"role\":\"assistant\",\"content\":\"looking\"},\"finish_reason\":null}]}\n\n",
    "data: {\"id\":\"c1\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\
     \"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"repl\",\
     \"arguments\":\"{\\\"code\\\":\"}}]},\"finish_reason\":null}]}\n\n",
    "data: {\"id\":\"c1\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\
     \"function\":{\"arguments\":\"\\\"1 + 1\\\"}\"}}]},\"finish_reason\":null}]}\n\n",
    "data: {\"id\":\"c1\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
    "data: {\"id\":\"c1\",\"choices\":[],\"usage\":{\"prompt_tokens\":100,\
     \"completion_tokens\":20,\"total_tokens\":120}}\n\n",
    "data: [DONE]\n\n",
);

#[test]
fn tool_calls_stream_finish_reason_stop_is_not_an_empty_answer() -> Fallible {
    let completion = run(STOP_AFTER_CALLS)?;
    assert_eq!(completion.text, "looking");
    let call = only_call(&completion)?;
    assert_eq!(call.id, "call_1");
    assert_eq!(call.name, "repl");
    assert_eq!(call.arguments, "{\"code\":\"1 + 1\"}");
    // The lie on the wire does not decide the turn: the accumulated calls do.
    assert_eq!(
        completion.end,
        TurnEnd::ToolCalls,
        "a stream that carried a call is a tool turn, whatever it says"
    );
    assert!(!completion.truncated);
    assert_eq!(completion.usage.input, 100);
    assert_eq!(completion.usage.output, 20);
    Ok(())
}

#[test]
fn tool_calls_stream_missing_arguments_normalise_to_an_empty_object() -> Fallible {
    let body = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\
         \"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"list_files\"}}]},\
         \"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
        "data: [DONE]\n\n",
    );
    let completion = run(body)?;
    let call = only_call(&completion)?;
    assert_eq!(call.name, "list_files");
    assert_eq!(
        call.arguments, "{}",
        "a zero-parameter tool is `{{}}`, not an error and not an empty string"
    );
    Ok(())
}

#[test]
fn tool_calls_stream_null_arguments_normalise_to_an_empty_object() -> Fallible {
    let body = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\
         \"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"list_files\",\
         \"arguments\":null}}]},\"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
        "data: [DONE]\n\n",
    );
    let completion = run(body)?;
    assert_eq!(only_call(&completion)?.arguments, "{}");
    Ok(())
}

/// The stream that gives no call id at all, which is the Ollama shape.
const CALL_WITHOUT_ID: &str = concat!(
    "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\
     \"type\":\"function\",\"function\":{\"name\":\"repl\",\
     \"arguments\":\"{\\\"code\\\":\\\"2 + 2\\\"}\"}}]},\"finish_reason\":null}]}\n\n",
    "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
    "data: [DONE]\n\n",
);

#[test]
fn tool_calls_stream_identified_by_name() -> Fallible {
    let completion = run(CALL_WITHOUT_ID)?;
    let call = only_call(&completion)?;
    assert_eq!(call.name, "repl");
    assert_eq!(
        call.id, "repl",
        "with no id on the wire, the name is the only handle there is"
    );

    // And the answer to that call has to quote the name, because the id is a
    // synthesis: a provider that sent no id cannot match on one.
    let mut conversation = Conversation::new();
    conversation.user("add two and two");
    conversation.assistant(&completion);
    conversation.tool_result(ToolResult::for_name("repl", "4"))?;
    let answer = conversation
        .messages()
        .last()
        .ok_or("the tool result was not appended")?;
    assert_eq!(answer.role, replen_base::replen_provider::Role::Tool);
    assert_eq!(answer.tool_call_id.as_deref(), Some("repl"));
    assert_eq!(answer.name.as_deref(), Some("repl"));
    Ok(())
}

#[test]
fn tool_calls_stream_two_same_named_calls_refuse_a_result_keyed_by_name() -> Fallible {
    let body = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\
         \"id\":\"call_1\",\"function\":{\"name\":\"repl\",\"arguments\":\"{}\"}}]},\
         \"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":1,\
         \"id\":\"call_2\",\"function\":{\"name\":\"repl\",\"arguments\":\"{}\"}}]},\
         \"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
        "data: [DONE]\n\n",
    );
    let completion = run(body)?;
    assert_eq!(completion.tool_calls.len(), 2);
    let mut conversation = Conversation::new();
    conversation.assistant(&completion);
    let error = conversation
        .tool_result(ToolResult::for_name("repl", "4"))
        .err();
    assert!(
        matches!(error, Some(Error::AmbiguousToolResult { calls: 2, .. })),
        "a name shared by two calls must be refused, not guessed: {error:?}"
    );
    assert_eq!(
        conversation.pending().len(),
        2,
        "a refusal consumes nothing"
    );
    Ok(())
}

#[test]
fn tool_calls_stream_reassembles_serialised_parallel_calls() -> Fallible {
    // The provider closes the first call before it opens the second, although
    // the model asked for both at once.
    let body = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\
         \"id\":\"call_1\",\"function\":{\"name\":\"repl\",\"arguments\":\"{\\\"code\\\":\\\"1\\\"}\"}}]},\
         \"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":1,\
         \"id\":\"call_2\",\"function\":{\"name\":\"repl\",\"arguments\":\"{\\\"code\\\":\\\"2\\\"}\"}}]},\
         \"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
        "data: [DONE]\n\n",
    );
    let completion = run(body)?;
    let ids: Vec<&str> = completion
        .tool_calls
        .iter()
        .map(|call| call.id.as_str())
        .collect();
    assert_eq!(
        ids,
        vec!["call_1", "call_2"],
        "order is what the model's next turn assumes"
    );
    assert_eq!(completion.tool_calls[0].arguments, "{\"code\":\"1\"}");
    assert_eq!(completion.tool_calls[1].arguments, "{\"code\":\"2\"}");
    Ok(())
}

#[test]
fn tool_calls_stream_reused_slot_starts_a_second_call() -> Fallible {
    // The provider reuses `index: 0` for the second call rather than counting
    // up. The distinct-slot fixture above cannot see this path: the second
    // start has to close the first call, not overwrite it.
    let body = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\
         \"id\":\"call_1\",\"function\":{\"name\":\"repl\",\"arguments\":\"{\\\"code\\\":\\\"1\\\"}\"}}]},\
         \"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\
         \"id\":\"call_2\",\"function\":{\"name\":\"repl\",\"arguments\":\"{\\\"code\\\":\\\"2\\\"}\"}}]},\
         \"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
        "data: [DONE]\n\n",
    );
    let completion = run(body)?;
    assert_eq!(
        completion.tool_calls,
        vec![
            ToolCall::new("call_1", "repl", "{\"code\":\"1\"}"),
            ToolCall::new("call_2", "repl", "{\"code\":\"2\"}"),
        ],
        "a reused slot is a second call, and the first one survives it"
    );
    Ok(())
}

#[test]
fn tool_calls_stream_interleaved_parallel_calls_keep_their_order() -> Fallible {
    // The same two calls, but the provider interleaves the fragments and tags
    // them by index only. Reassembly has to use the index.
    let body = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[\
         {\"index\":0,\"id\":\"call_1\",\"function\":{\"name\":\"repl\",\"arguments\":\"{\\\"code\\\":\"}},\
         {\"index\":1,\"id\":\"call_2\",\"function\":{\"name\":\"repl\",\"arguments\":\"{\\\"code\\\":\"}}]},\
         \"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[\
         {\"index\":1,\"function\":{\"arguments\":\"\\\"2\\\"}\"}},\
         {\"index\":0,\"function\":{\"arguments\":\"\\\"1\\\"}\"}}]},\"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
        "data: [DONE]\n\n",
    );
    let completion = run(body)?;
    assert_eq!(
        completion.tool_calls,
        vec![
            ToolCall::new("call_1", "repl", "{\"code\":\"1\"}"),
            ToolCall::new("call_2", "repl", "{\"code\":\"2\"}"),
        ]
    );
    Ok(())
}

#[test]
fn usage_normalized_reasoning_inside_output() -> Fallible {
    // The [OI] shape for a reasoning model: the count is a subset of the output
    // count, so adding it would bill the same tokens twice.
    let body = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"thinking\"}}]}\n\n",
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":100,\"completion_tokens\":40,\
         \"completion_tokens_details\":{\"reasoning_tokens\":10}}}\n\n",
        "data: [DONE]\n\n",
    );
    let completion = run(body)?;
    assert_eq!(
        completion.usage,
        Usage {
            input: 100,
            output: 40,
            reasoning: 10,
            ..Usage::ZERO
        },
        "reasoning is inside output, so output stays 40"
    );
    Ok(())
}

#[test]
fn usage_normalized_reasoning_reported_separately() -> Fallible {
    // A different field name for the same figure, and still a subset.
    let body = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"thinking\"}}]}\n\n",
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":100,\"completion_tokens\":30,\
         \"reasoning_tokens\":10}}\n\n",
        "data: [DONE]\n\n",
    );
    let completion = run(body)?;
    assert_eq!(
        completion.usage,
        Usage {
            input: 100,
            output: 30,
            reasoning: 10,
            ..Usage::ZERO
        }
    );
    Ok(())
}

#[test]
fn usage_normalized_reasoning_outside_output_is_counted_once() -> Fallible {
    // Forty reasoning tokens cannot be a subset of thirty output tokens, so the
    // provider counted them apart and the output total is the sum. This is the
    // other half of the same rule, and the reason it is arithmetic rather than
    // a provider name.
    let body = concat!(
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":100,\"completion_tokens\":30,\
         \"reasoning_tokens\":40}}\n\n",
        "data: [DONE]\n\n",
    );
    let completion = run(body)?;
    assert_eq!(completion.usage.output, 70);
    assert_eq!(completion.usage.reasoning, 40);
    Ok(())
}

#[test]
fn usage_normalized_cache_reported() -> Fallible {
    let body = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"cached\"}}]}\n\n",
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":100,\"completion_tokens\":20,\
         \"prompt_tokens_details\":{\"cached_tokens\":64}}}\n\n",
        "data: [DONE]\n\n",
    );
    let completion = run(body)?;
    assert_eq!(completion.usage.cache_read, 64);
    assert_eq!(completion.usage.cache_write, 0);
    assert_eq!(
        completion.usage.billed_input(),
        36,
        "the cached part of the prompt is not charged at the full rate"
    );
    Ok(())
}

#[test]
fn usage_normalized_cache_unreported() -> Fallible {
    let body = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"cached\"}}]}\n\n",
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":100,\"completion_tokens\":20}}\n\n",
        "data: [DONE]\n\n",
    );
    let completion = run(body)?;
    assert_eq!(
        completion.usage.cache_read, 0,
        "unreported is zero, not unknown, and not invented"
    );
    assert_eq!(completion.usage.billed_input(), 100);
    Ok(())
}

#[test]
fn usage_normalized_cache_double_counted() -> Fallible {
    // The same figure in the trailer, which some providers send.
    let body = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"cached\"}}]}\n\n",
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":100,\"completion_tokens\":20,\
         \"prompt_tokens_details\":{\"cached_tokens\":64}}}\n\n",
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":0,\"completion_tokens\":0,\
         \"prompt_tokens_details\":{\"cached_tokens\":64}}}\n\n",
        "data: [DONE]\n\n",
    );
    let completion = run(body)?;
    assert_eq!(
        completion.usage.cache_read, 64,
        "summing the reports would bill 128"
    );
    assert_eq!(completion.usage.input, 100, "and the input is not summed");
    Ok(())
}

#[test]
fn usage_normalized_cache_double_counted_across_field_names() -> Fallible {
    // DeepSeek's field and the [OI] field, both present, one figure.
    let body = concat!(
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":100,\"completion_tokens\":20,\
         \"prompt_cache_hit_tokens\":64,\"prompt_cache_miss_tokens\":36,\
         \"prompt_tokens_details\":{\"cached_tokens\":64}}}\n\n",
        "data: [DONE]\n\n",
    );
    let completion = run(body)?;
    assert_eq!(completion.usage.cache_read, 64);
    assert_eq!(completion.usage.billed_input(), 36);
    Ok(())
}

#[test]
fn tool_calls_stream_survives_keepalives_and_empty_deltas() -> Fallible {
    let body = concat!(
        ": keepalive\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"\"}}]}\n\n",
        "\n\n",
        ": ping\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{}}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\"}}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hello\"}}]}\n\n",
        ": keepalive\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
        "data: [DONE]\n\n",
    );
    // At the event level, not just at the end: a keepalive or an empty delta
    // that reached the turn loop would show up as an empty fragment, and an
    // empty fragment is not an event.
    let provider = provider(body);
    let mut stream = provider.stream(&CompletionRequest::new(MODEL))?;
    let mut fragments: Vec<String> = Vec::new();
    for item in &mut stream {
        match item? {
            Event::Text { fragment } => fragments.push(fragment),
            Event::ToolCall(_)
            | Event::Usage(_)
            | Event::End(_)
            | Event::Reasoning { .. }
            | Event::ReasoningBlock(_) => {}
        }
    }
    assert_eq!(
        fragments,
        vec![String::from("hello")],
        "two keepalives and three empty deltas must produce one fragment"
    );
    let completion = stream.completion();
    assert_eq!(completion.text, "hello");
    assert_eq!(completion.end, TurnEnd::Answer);
    assert!(!completion.truncated);
    Ok(())
}

#[test]
fn tool_calls_stream_truncated_arguments_are_not_dispatchable() -> Fallible {
    let body = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\
         \"id\":\"call_1\",\"function\":{\"name\":\"write_file\",\
         \"arguments\":\"{\\\"path\\\": \\\"/tmp/x\\\",\"}}]},\"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\
         \"function\":{\"arguments\":\"\\\"contents\\\": \\\"half a fi\"}}]},\
         \"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"length\"}]}\n\n",
        "data: [DONE]\n\n",
    );
    let completion = run(body)?;
    assert!(completion.truncated, "the stream stopped inside a value");
    assert!(
        completion.tool_calls.is_empty(),
        "a call from a truncated stream must never be dispatchable: {:?}",
        completion.tool_calls
    );
    assert_eq!(completion.end, TurnEnd::Length);
    Ok(())
}

#[test]
fn tool_calls_stream_open_call_on_a_dropped_connection_is_dropped() -> Fallible {
    // Row 4 of the end-of-stream table, and the reason the table is a rule
    // rather than a comment: the call was half written when the connection went
    // and the provider never said the turn was over. Nothing is wrong with the
    // body - the stream simply stopped - so the call is dropped, the text and
    // the usage that arrived are kept, and the turn says it was cut.
    let body = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"writing\"}}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\
         \"id\":\"call_1\",\"function\":{\"name\":\"write_file\",\
         \"arguments\":\"{\\\"path\\\": \\\"/tmp/x\\\",\"}}]},\"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\
         \"function\":{\"arguments\":\"\\\"contents\\\": \\\"half a fi\"}}]},\
         \"finish_reason\":null}]}\n\n",
    );
    let completion = run(body)?;
    assert_eq!(completion.text, "writing", "the text that arrived is kept");
    assert!(
        completion.tool_calls.is_empty(),
        "a call the stream never finished must not be dispatchable: {:?}",
        completion.tool_calls
    );
    assert!(
        completion.truncated,
        "the connection dropped inside a value"
    );
    Ok(())
}

#[test]
fn tool_calls_stream_done_with_an_unclosed_call_is_a_bad_response() -> Fallible {
    // Row 3: the provider said the stream was over - `[DONE]` arrived - and
    // the call it left open is not JSON. Its claim and its junk disagree, and
    // that is a defect rather than a drop, so the caller is told instead of
    // being handed a silently short turn.
    let body = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\
         \"id\":\"call_1\",\"function\":{\"name\":\"write_file\",\
         \"arguments\":\"{\\\"path\\\":\"}}]},\"finish_reason\":null}]}\n\n",
        "data: [DONE]\n\n",
    );
    let error = run(body).err();
    assert!(
        matches!(error, Some(Error::BadResponse { .. })),
        "a stream that ended properly with junk in it is malformed: {error:?}"
    );
    assert_eq!(
        error.map(|error| error.code().as_str()),
        Some("provider.bad_response"),
        "the code the router reads, not just the variant"
    );
    Ok(())
}

#[test]
fn tool_calls_stream_stop_with_no_done_and_an_unclosed_call_is_a_bad_response() -> Fallible {
    // Row 2, the half without `[DONE]`: `finish_reason: "stop"` is a reason the
    // adapter reads as a claim that the turn ended, and the connection closed
    // without the stream's own terminator and without finishing the call. The
    // claim and the junk disagree, so this is a defect rather than a drop.
    //
    // Without this fixture the row is pinned only by streams that also carry
    // `[DONE]`, and deleting the `claimed` disjunct from the end-of-stream rule
    // would leave every test green while a `stop` stream's half-written call
    // was silently dropped and marked truncated - the drop-versus-defect
    // conflation the table exists to prevent.
    let body = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\
         \"id\":\"call_1\",\"function\":{\"name\":\"write_file\",\
         \"arguments\":\"{\\\"path\\\":\"}}]},\"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}",
    );
    let error = run(body).err();
    assert!(
        matches!(error, Some(Error::BadResponse { .. })),
        "a stream that claimed to finish and closed inside a value is malformed: {error:?}"
    );
    assert_eq!(
        error.map(|error| error.code().as_str()),
        Some("provider.bad_response"),
        "the code the router reads, not just the variant"
    );
    Ok(())
}

#[test]
fn tool_calls_stream_unknown_finish_with_no_done_is_dropped() -> Fallible {
    // An invented `finish_reason` is not a claim that the turn ended, so a
    // stream that ends on one without its own terminator is a drop: the same
    // answer as a stream that said nothing at all.
    let body = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\
         \"id\":\"call_1\",\"function\":{\"name\":\"write_file\",\
         \"arguments\":\"{\\\"path\\\":\"}}]},\"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"something_new\"}]}\n\n",
    );
    let completion = run(body)?;
    assert!(
        completion.tool_calls.is_empty(),
        "an unreadable reason does not make a half-written call complete: {:?}",
        completion.tool_calls
    );
    assert!(completion.truncated, "the stream stopped without an ending");
    Ok(())
}

#[test]
fn a_stream_that_ends_with_done_and_no_finish_is_a_finished_turn() -> Fallible {
    // The other half of `a_stream_that_ends_without_done_is_a_finished_turn`:
    // the terminator arrived, the reason did not, and nothing was left open. The
    // stream said it was over, so the turn is not a prefix of one - the usage
    // and cache fixtures are this shape, and calling them truncated would make
    // every reported turn look cut.
    let body = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hi\"}}]}\n\n",
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":2}}\n\n",
        "data: [DONE]\n\n",
    );
    let completion = run(body)?;
    assert_eq!(completion.text, "hi");
    assert_eq!(completion.end, TurnEnd::Answer);
    assert!(
        !completion.truncated,
        "[DONE] is the stream saying it ended, reason or no reason"
    );
    Ok(())
}

#[test]
fn tool_calls_stream_split_across_reads_is_the_same_turn() -> Fallible {
    // The property the SSE parser exists for: the same bytes in the worst
    // possible pieces must produce the same turn as the same bytes in one.
    let whole = run(STOP_AFTER_CALLS)?;
    let split = run_in_pieces(one_byte_at_a_time(STOP_AFTER_CALLS))?;
    assert_eq!(split, whole);
    Ok(())
}

#[test]
fn a_stream_that_ends_without_done_is_a_finished_turn() -> Fallible {
    // The last chunk carries the finish reason and the connection closes with
    // no `[DONE]` and no trailing blank line.
    let body = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hi\"}}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}",
    );
    let completion = run(body)?;
    assert_eq!(completion.text, "hi");
    assert_eq!(completion.end, TurnEnd::Answer);
    assert!(!completion.truncated, "a clean finish is not a truncation");
    Ok(())
}

#[test]
fn an_event_that_is_not_data_is_ignored() -> Fallible {
    // `event:`, `id:` and `retry:` fields, and a named event this adapter has
    // no business understanding.
    let body = concat!(
        "id: 42\nretry: 1000\n\n",
        "event: ping\ndata: {\"time\":1}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hi\"}}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
        "data: [DONE]\n\n",
    );
    let completion = run(body)?;
    assert_eq!(completion.text, "hi");
    assert_eq!(completion.end, TurnEnd::Answer);
    Ok(())
}

#[test]
fn an_error_mid_stream_fails_the_turn_and_keeps_what_was_billed() -> Fallible {
    let body = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"half an ans\"}}]}\n\n",
        "data: {\"error\":{\"message\":\"upstream reset\",\"code\":500}}\n\n",
    );
    let transport = ScriptedTransport::once(body);
    let provider = CompatibleProvider::new(transport, "https://example/v1", table());
    let mut stream = provider.stream(&CompletionRequest::new(MODEL))?;
    let mut seen = String::new();
    let mut failure = None;
    for item in &mut stream {
        match item {
            Ok(Event::Text { fragment }) => seen.push_str(&fragment),
            Ok(_) => {}
            Err(error) => {
                failure = Some(error);
                break;
            }
        }
    }
    assert!(
        matches!(failure, Some(Error::Server { status: 500, .. })),
        "the failure must be visible: {failure:?}"
    );
    assert_eq!(seen, "half an ans", "the text arrived before the failure");
    let partial = stream.completion();
    assert!(partial.truncated, "a failed turn is a cut-off turn");
    assert_eq!(partial.text, "half an ans");
    Ok(())
}

#[test]
fn a_rate_limit_is_refused_before_any_frame() -> Fallible {
    let transport = ScriptedTransport::new(vec![Scripted::refuse(Error::RateLimited {
        retry_after: Some(std::time::Duration::from_secs(2)),
    })]);
    let provider = CompatibleProvider::new(transport, "https://example/v1", table());
    let error = provider.stream(&CompletionRequest::new(MODEL)).err();
    assert!(
        matches!(error, Some(Error::RateLimited { .. })),
        "unexpected: {error:?}"
    );
    assert_eq!(
        provider.transport().sends(),
        1,
        "a 429 happens after the request and before any frame"
    );
    Ok(())
}

#[test]
fn a_capability_the_model_lacks_is_refused_before_the_call() -> Fallible {
    // The review checklist's third box, proven the only way it can be: the
    // transport is asked nothing.
    let mut record = Capability::reference();
    record.image_input = false;
    let transport = ScriptedTransport::new(Vec::new());
    let provider = CompatibleProvider::new(
        transport,
        "https://example/v1",
        CapabilityTable::new().with(MODEL, record),
    );
    let mut conversation = Conversation::new();
    conversation.user_with_image("what is this", "https://example/x.png");
    let request = CompletionRequest::new(MODEL).with_conversation(&conversation);
    let error = provider.stream(&request).err();
    assert!(
        matches!(
            error,
            Some(Error::Unsupported {
                feature: Feature::ImageInput,
                ..
            })
        ),
        "unexpected: {error:?}"
    );
    assert_eq!(provider.transport().sends(), 0, "no request was sent");
    Ok(())
}

#[test]
fn a_tool_request_on_a_model_without_streaming_tools_is_refused() -> Fallible {
    let mut record = Capability::reference();
    record.tools.streaming = false;
    let transport = ScriptedTransport::new(Vec::new());
    let provider = CompatibleProvider::new(
        transport,
        "https://example/v1",
        CapabilityTable::new().with(MODEL, record),
    );
    let request =
        CompletionRequest::new(MODEL).with_tools(vec![ToolDefinition::new("repl", "run")]);
    let error = provider.stream(&request).err();
    assert!(
        matches!(
            error,
            Some(Error::Unsupported {
                feature: Feature::StreamingTools,
                ..
            })
        ),
        "unexpected: {error:?}"
    );
    assert_eq!(provider.transport().sends(), 0);
    Ok(())
}

#[test]
fn no_provider_detail_leaks_into_the_finished_turn() -> Fallible {
    // The property the item is named for, checked mechanically: serialise what
    // a caller sees and fail on any provider field name in it.
    let completion = run(STOP_AFTER_CALLS)?;
    let json = serde_json::to_string(&completion)?;
    for forbidden in [
        "finish_reason",
        "prompt_tokens",
        "completion_tokens",
        "total_tokens",
        "cached_tokens",
        "prompt_cache_hit_tokens",
        "prompt_cache_miss_tokens",
        "cache_read_input_tokens",
        "cache_creation_input_tokens",
        "reasoning_tokens",
        "reasoning_effort",
        "system_fingerprint",
        "choices",
        "delta",
        "object",
    ] {
        assert!(
            !json.contains(forbidden),
            "`{forbidden}` leaked into the caller's view: {json}"
        );
    }
    // And the vocabulary it does use is the harness's.
    assert!(json.contains("tool_calls"), "{json}");
    assert!(json.contains("cache_read"), "{json}");
    Ok(())
}

#[test]
fn a_well_behaved_turn_shows_none_of_the_quirks() -> Fallible {
    // The control. Every predicate above is `true` for its own fixture; this is
    // the one turn for which every one of them must be `false`, or the whole
    // set proves nothing.
    let body = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"calling the tool\"}}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\
         \"id\":\"call_1\",\"function\":{\"name\":\"repl\",\"arguments\":\"{\\\"code\\\":\\\"1 + 1\\\"}\"}}]},\
         \"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":5}}\n\n",
        "data: [DONE]\n\n",
    );
    let completion = run(body)?;
    assert_eq!(completion.text, "calling the tool");
    assert_eq!(completion.tool_calls.len(), 1);
    assert_eq!(completion.end, TurnEnd::ToolCalls);
    assert!(!completion.truncated);
    assert_eq!(completion.usage.cache_read, 0);
    assert_eq!(completion.usage.reasoning, 0);
    assert!(!completion.tool_calls[0].identified_by_name());
    Ok(())
}

// -------------------------------------------------------------- the quirk table

/// One row of the quirk table: the bullet of `SPEC.md` section 7.1 it answers,
/// and the fixture that proves the adapter handles it.
type QuirkFixture = (&'static str, fn() -> Fallible);

/// The eight bullets of `SPEC.md` section 7.1, each with the fixtures that
/// prove the adapter handles it.
///
/// A bullet that names several shapes has one fixture per shape, so the table
/// is longer than the list is.
const SPEC_QUIRKS: &[QuirkFixture] = &[
    (
        "`finish_reason: \"stop\"` on a stream that carried tool calls",
        tool_calls_stream_finish_reason_stop_is_not_an_empty_answer,
    ),
    (
        "Missing or `null` `arguments` for zero-parameter tools",
        tool_calls_stream_missing_arguments_normalise_to_an_empty_object,
    ),
    (
        "Missing or `null` `arguments` for zero-parameter tools",
        tool_calls_stream_null_arguments_normalise_to_an_empty_object,
    ),
    (
        "Tool results identified by name instead of call id",
        tool_calls_stream_identified_by_name,
    ),
    (
        "Tool results identified by name instead of call id",
        tool_calls_stream_two_same_named_calls_refuse_a_result_keyed_by_name,
    ),
    (
        "Parallel calls where the provider serializes them",
        tool_calls_stream_reassembles_serialised_parallel_calls,
    ),
    (
        "Parallel calls where the provider serializes them",
        tool_calls_stream_interleaved_parallel_calls_keep_their_order,
    ),
    (
        "Parallel calls where the provider serializes them",
        tool_calls_stream_reused_slot_starts_a_second_call,
    ),
    (
        "Reasoning tokens reported inside output tokens or separately",
        usage_normalized_reasoning_inside_output,
    ),
    (
        "Reasoning tokens reported inside output tokens or separately",
        usage_normalized_reasoning_reported_separately,
    ),
    (
        "Reasoning tokens reported inside output tokens or separately",
        usage_normalized_reasoning_outside_output_is_counted_once,
    ),
    (
        "Cache reads reported, unreported, or double-counted",
        usage_normalized_cache_reported,
    ),
    (
        "Cache reads reported, unreported, or double-counted",
        usage_normalized_cache_unreported,
    ),
    (
        "Cache reads reported, unreported, or double-counted",
        usage_normalized_cache_double_counted,
    ),
    (
        "Cache reads reported, unreported, or double-counted",
        usage_normalized_cache_double_counted_across_field_names,
    ),
    (
        "SSE keepalives and empty deltas",
        tool_calls_stream_survives_keepalives_and_empty_deltas,
    ),
    (
        "Truncated JSON arguments across deltas",
        tool_calls_stream_truncated_arguments_are_not_dispatchable,
    ),
    (
        "Truncated JSON arguments across deltas",
        tool_calls_stream_open_call_on_a_dropped_connection_is_dropped,
    ),
];

#[test]
fn every_spec_quirk_has_a_fixture_that_runs() -> Fallible {
    // Eight bullets, and every one of them has at least one fixture: a bullet
    // with a comment and no fixture fails here rather than in review.
    let mut bullets: Vec<&str> = SPEC_QUIRKS.iter().map(|(bullet, _)| *bullet).collect();
    let covered = bullets.len();
    bullets.sort_unstable();
    bullets.dedup();
    assert_eq!(
        bullets.len(),
        8,
        "SPEC.md section 7.1 lists eight quirks and the table covers {}: {:?}",
        bullets.len(),
        bullets
    );
    for (bullet, fixture) in SPEC_QUIRKS {
        fixture().map_err(|error| -> Box<dyn std::error::Error> {
            format!("`{bullet}` fixture `{fixture:?}` failed: {error}").into()
        })?;
    }
    assert!(covered >= bullets.len());
    Ok(())
}

#[test]
fn the_capability_record_carries_every_field_the_design_names() -> Fallible {
    // The nine fields of `SPEC.md` section 7.1, read through the trait rather
    // than through the struct, so a caller's view is what is checked.
    let provider = provider("");
    let record = provider.capabilities(MODEL)?;
    assert!(record.tools.enabled);
    assert!(record.tools.parallel);
    assert!(record.tools.streaming);
    assert!(record.strict_schema);
    assert!(record.json_mode);
    assert_eq!(record.reasoning, Reasoning::Effort);
    assert_eq!(record.cache, CacheReporting::Automatic);
    assert!(record.image_input);
    assert_eq!(record.max_output, 16_384);
    Ok(())
}

#[test]
fn the_request_that_reaches_the_wire_is_the_one_asked_for() -> Fallible {
    let transport = ScriptedTransport::once("data: [DONE]\n\n");
    let provider = CompatibleProvider::new(transport, "https://example/v1", table());
    let mut conversation = Conversation::new();
    conversation.system("be brief");
    conversation.user("add two and two");
    let request = CompletionRequest::new(MODEL)
        .with_conversation(&conversation)
        .with_tools(vec![ToolDefinition::new("repl", "run python").strict()])
        .with_max_output(200_000);
    let mut request = request;
    request.strict_schema = true;
    let _completion = provider.complete(&request)?;
    let sent = provider.transport().sent();
    let body = sent
        .first()
        .and_then(replen_base::replen_provider::HttpRequest::json)
        .ok_or("the body was not JSON")?;
    assert_eq!(
        body.get("max_tokens").and_then(Value::as_u64),
        Some(16_384),
        "the model's own limit bounds the request, visibly"
    );
    assert_eq!(body.get("stream").and_then(Value::as_bool), Some(true));
    assert_eq!(
        body.get("tools")
            .and_then(|tools| tools.get(0))
            .and_then(|tool| tool.get("function"))
            .and_then(|function| function.get("strict"))
            .and_then(Value::as_bool),
        Some(true),
        "the model has strict schema, so the request asks for it"
    );
    assert_eq!(
        body.get("messages")
            .and_then(|messages| messages.as_array())
            .map(Vec::len),
        Some(2)
    );
    assert_eq!(
        body.get("messages")
            .and_then(|messages| messages.get(0))
            .and_then(|message| message.get("role"))
            .and_then(|role| role.as_str()),
        Some("system")
    );
    Ok(())
}

#[test]
fn a_message_carries_no_provider_field_name_a_caller_had_to_write() -> Fallible {
    // The request side of the no-leak rule: a caller builds messages, and the
    // only name it ever writes for a call is the one the adapter synthesised.
    let completion = Completion {
        tool_calls: vec![ToolCall::new("repl", "repl", "{}")],
        end: TurnEnd::ToolCalls,
        ..Completion::empty()
    };
    let mut conversation = Conversation::new();
    conversation.assistant(&completion);
    conversation.tool_result(ToolResult::for_name("repl", "4"))?;
    let answer: &Message = conversation
        .messages()
        .last()
        .ok_or("no answer was appended")?;
    assert_eq!(answer.tool_call_id.as_deref(), Some("repl"));
    Ok(())
}
