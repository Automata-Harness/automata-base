//! The responses path, end to end, over the same transport and the same quirks.
//!
//! `SPEC.md` section 7.1 gives the reference implementation two paths. The chat
//! path's fixtures live in `tests/quirks.rs`; this file is the other one, and it
//! exists to prove the claim the frame layer makes: a second wire format costs a
//! decoder, not a second turn builder, a second set of quirks, or a second set of
//! expectations.

use replen_base::replen_provider::{
    Capability, CapabilityTable, CompatibleProvider, Completion, CompletionRequest, Error, Event,
    Protocol, Provider, ScriptedTransport, ToolCall, TurnEnd, Usage,
};

type Fallible = Result<(), Box<dyn std::error::Error>>;

const MODEL: &str = "responses-model";

fn provider(body: &str) -> CompatibleProvider<ScriptedTransport> {
    CompatibleProvider::new(
        ScriptedTransport::once(body),
        "https://example/v1",
        CapabilityTable::new().with(MODEL, Capability::reference()),
    )
    .with_protocol(Protocol::Responses)
}

fn run(body: &str) -> Result<Completion, Error> {
    provider(body).complete(&CompletionRequest::new(MODEL))
}

#[test]
fn the_responses_path_answers_with_text_and_usage() -> Fallible {
    let body = concat!(
        "event: response.created\ndata: {\"response\":{\"id\":\"resp_1\",\
         \"status\":\"in_progress\"}}\n\n",
        "event: response.output_text.delta\ndata: {\"output_index\":0,\
         \"item_id\":\"msg_1\",\"delta\":\"hel\"}\n\n",
        "event: response.output_text.delta\ndata: {\"output_index\":0,\
         \"item_id\":\"msg_1\",\"delta\":\"lo\"}\n\n",
        "event: response.completed\ndata: {\"response\":{\"id\":\"resp_1\",\
         \"status\":\"completed\",\"usage\":{\"input_tokens\":100,\"output_tokens\":20,\
         \"input_tokens_details\":{\"cached_tokens\":64},\
         \"output_tokens_details\":{\"reasoning_tokens\":5}}}}\n\n",
    );
    let completion = run(body)?;
    assert_eq!(completion.text, "hello");
    assert_eq!(completion.end, TurnEnd::Answer);
    assert!(!completion.truncated);
    assert_eq!(
        completion.usage,
        Usage {
            input: 100,
            cache_read: 64,
            cache_write: 0,
            output: 20,
            reasoning: 5,
            reported_cost_micros: None,
        },
        "the same three rules, applied to this protocol's field names"
    );
    Ok(())
}

#[test]
fn the_responses_path_reassembles_a_streamed_call() -> Fallible {
    let body = concat!(
        "event: response.output_item.added\ndata: {\"output_index\":0,\
         \"item\":{\"type\":\"function_call\",\"id\":\"fc_1\",\"call_id\":\"call_1\",\
         \"name\":\"repl\",\"arguments\":\"\"}}\n\n",
        "event: response.function_call_arguments.delta\ndata: {\"output_index\":0,\
         \"item_id\":\"fc_1\",\"delta\":\"{\\\"code\\\":\"}\n\n",
        "event: response.function_call_arguments.delta\ndata: {\"output_index\":0,\
         \"item_id\":\"fc_1\",\"delta\":\"\\\"1 + 1\\\"}\"}\n\n",
        "event: response.function_call_arguments.done\ndata: {\"output_index\":0,\
         \"item_id\":\"fc_1\",\"arguments\":\"{\\\"code\\\":\\\"1 + 1\\\"}\"}\n\n",
        "event: response.output_item.done\ndata: {\"output_index\":0,\
         \"item\":{\"type\":\"function_call\",\"id\":\"fc_1\",\"call_id\":\"call_1\",\
         \"name\":\"repl\",\"arguments\":\"{\\\"code\\\":\\\"1 + 1\\\"}\"}}\n\n",
        "event: response.completed\ndata: {\"response\":{\"status\":\"completed\",\
         \"usage\":{\"input_tokens\":100,\"output_tokens\":20}}}\n\n",
    );
    let completion = run(body)?;
    assert_eq!(
        completion.tool_calls,
        vec![ToolCall::new("call_1", "repl", "{\"code\":\"1 + 1\"}")]
    );
    assert_eq!(completion.end, TurnEnd::ToolCalls);
    assert!(!completion.truncated);
    Ok(())
}

#[test]
fn the_responses_path_keeps_two_calls_in_the_order_they_started() -> Fallible {
    let body = concat!(
        "event: response.output_item.added\ndata: {\"output_index\":0,\
         \"item\":{\"type\":\"function_call\",\"call_id\":\"call_1\",\"name\":\"repl\"}}\n\n",
        "event: response.output_item.added\ndata: {\"output_index\":1,\
         \"item\":{\"type\":\"function_call\",\"call_id\":\"call_2\",\"name\":\"repl\"}}\n\n",
        "event: response.function_call_arguments.delta\ndata: {\"output_index\":1,\
         \"delta\":\"{\\\"code\\\":\\\"2\\\"}\"}\n\n",
        "event: response.function_call_arguments.delta\ndata: {\"output_index\":0,\
         \"delta\":\"{\\\"code\\\":\\\"1\\\"}\"}\n\n",
        "event: response.output_item.done\ndata: {\"output_index\":0,\
         \"item\":{\"type\":\"function_call\",\"call_id\":\"call_1\",\"name\":\"repl\"}}\n\n",
        "event: response.output_item.done\ndata: {\"output_index\":1,\
         \"item\":{\"type\":\"function_call\",\"call_id\":\"call_2\",\"name\":\"repl\"}}\n\n",
        "event: response.completed\ndata: {\"response\":{\"status\":\"completed\"}}\n\n",
    );
    let completion = run(body)?;
    let ids: Vec<&str> = completion
        .tool_calls
        .iter()
        .map(|call| call.id.as_str())
        .collect();
    assert_eq!(ids, vec!["call_1", "call_2"]);
    assert_eq!(completion.tool_calls[0].arguments, "{\"code\":\"1\"}");
    assert_eq!(completion.tool_calls[1].arguments, "{\"code\":\"2\"}");
    Ok(())
}

#[test]
fn the_responses_path_marks_an_incomplete_turn_truncated() -> Fallible {
    let body = concat!(
        "event: response.output_item.added\ndata: {\"output_index\":0,\
         \"item\":{\"type\":\"function_call\",\"call_id\":\"call_1\",\
         \"name\":\"write_file\"}}\n\n",
        "event: response.function_call_arguments.delta\ndata: {\"output_index\":0,\
         \"delta\":\"{\\\"path\\\": \\\"/tmp/x\\\",\"}\n\n",
        "event: response.incomplete\ndata: {\"response\":{\"status\":\"incomplete\",\
         \"incomplete_details\":{\"reason\":\"max_output_tokens\"},\
         \"usage\":{\"input_tokens\":50,\"output_tokens\":10}}}\n\n",
    );
    let completion = run(body)?;
    assert!(completion.truncated);
    assert!(
        completion.tool_calls.is_empty(),
        "a call from a cut stream is not dispatchable"
    );
    assert_eq!(completion.end, TurnEnd::Length);
    assert_eq!(completion.usage.input, 50);
    Ok(())
}

#[test]
fn the_responses_path_surfaces_a_failure_after_the_text() -> Fallible {
    let body = concat!(
        "event: response.output_text.delta\ndata: {\"delta\":\"half an ans\"}\n\n",
        "event: response.failed\ndata: {\"response\":{\"status\":\"failed\",\
         \"error\":{\"message\":\"upstream reset\"}}}\n\n",
    );
    let mut stream = provider(body).stream(&CompletionRequest::new(MODEL))?;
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
    assert_eq!(seen, "half an ans");
    assert!(stream.completion().truncated);
    Ok(())
}

#[test]
fn the_responses_path_has_no_done_sentinel_and_needs_none() -> Fallible {
    // The terminal event is the end. A server that appends `[DONE]` anyway is
    // tolerated, and one that sends nothing after `response.completed` is the
    // normal case.
    let body = concat!(
        "event: response.output_text.delta\ndata: {\"delta\":\"hi\"}\n\n",
        "event: response.completed\ndata: {\"response\":{\"status\":\"completed\"}}\n\n",
    );
    let completion = run(body)?;
    assert_eq!(completion.text, "hi");
    assert_eq!(completion.end, TurnEnd::Answer);
    assert!(!completion.truncated);
    Ok(())
}

#[test]
fn the_responses_path_url_is_the_base_and_its_own_path() -> Fallible {
    let provider = provider("");
    assert_eq!(provider.url(), "https://example/v1/responses");
    Ok(())
}
