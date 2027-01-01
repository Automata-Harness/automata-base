//! A conversation that outgrows its budget, and one that cannot be repaired.
//!
//! `P1.19`'s two properties, and each is asserted rather than described:
//!
//! 1. A conversation that outgrows its budget is compacted, the compaction is
//!    recorded in the shape the log appends, and the turn after it carries the
//!    compacted span instead of the turns that left.
//! 2. A conversation that cannot be compacted enough is refused with
//!    `CannotMakeRoom`, naming the section and both numbers, and **no model call
//!    is made**. That second half is the difference between a budget and an
//!    aspiration, so it is asserted twice: the recorder saw no request and the
//!    ledger spent nothing.
//!
//! Nothing here reaches a provider: the transport plays a recorded SSE body, the
//! clock is a double and the tools answer from a script.

#[path = "support/compaction.rs"]
mod support;

use std::cell::RefCell;

use replen_base::replen_agent::testing::{Reply, ScriptedTools};
use replen_base::replen_agent::{Agent, Cancel, Context, FakeClock, StopReason, TurnError};
use replen_base::replen_context::{CompactionError, Limits as Budget, SectionKind, Tokens};
use replen_base::replen_provider::{
    Capability, CompatibleProvider, CompletionRequest, Conversation, Error, EventStream, Message,
    Provider, Scripted, ScriptedTransport, ToolDefinition,
};
use support::{MODEL, answer, answer_with_usage, ledger, table, tool_turn, who};

type Fallible = Result<(), Box<dyn std::error::Error>>;

/// A budget the conversation below outgrows: the system prompt costs 17 tokens,
/// so the transcript's share is 383 and the two turns below cost 576.
const TOTAL: u64 = 400;

/// A credential-shaped string, so the egress filter has something to catch.
///
/// It is the example `replen-secrets` documents for the `sk-` rule, and it appears
/// in the prompt that leaves the transcript - which is exactly the material the
/// summarization request carries out.
const SECRET: &str = "sk-live-0123456789abcdef";

/// A provider that records every request it is asked to stream, then plays the
/// script it was given.
///
/// The transport records the HTTP request, which is the adapter's spelling; this
/// records the [`CompletionRequest`], which is the compiler's. The cache plan and
/// the section boundaries are only visible in the second.
struct Recorder<'a> {
    inner: &'a CompatibleProvider<ScriptedTransport>,
    seen: RefCell<Vec<CompletionRequest>>,
}

impl<'a> Recorder<'a> {
    const fn new(inner: &'a CompatibleProvider<ScriptedTransport>) -> Self {
        Self {
            inner,
            seen: RefCell::new(Vec::new()),
        }
    }

    fn seen(&self) -> Vec<CompletionRequest> {
        self.seen.borrow().clone()
    }
}

impl Provider for Recorder<'_> {
    fn capabilities(&self, model: &str) -> Result<Capability, Error> {
        self.inner.capabilities(model)
    }

    fn stream(&self, request: &CompletionRequest) -> Result<EventStream, Error> {
        self.seen.borrow_mut().push(request.clone());
        self.inner.stream(request)
    }
}

/// Every text a request carries, joined the way a reader would read it.
fn text_of(request: &CompletionRequest) -> String {
    request
        .messages
        .iter()
        .map(|message| message.content.text())
        .collect::<Vec<_>>()
        .join("\n")
}

/// The cache plan a compiled request must carry, asserted as a plan.
///
/// The stable boundary is message 0, the boundaries ascend, the last one sits
/// on the last transcript message, and none crosses the protocol's bound. The
/// middle of the list is the compiler's anchors and is deliberately not pinned:
/// a change to their spacing is a change to a cost, not to this property, and a
/// test that counted them would red for the wrong reason. What would red here
/// is a plan that lost the stable boundary, left the transcript, or overflowed
/// the protocol.
fn assert_plan(request: &CompletionRequest, transcript_end: usize) {
    let plan: Vec<usize> = request
        .cache_breakpoints
        .iter()
        .map(|boundary| boundary.message)
        .collect();
    assert_eq!(
        plan.first().copied(),
        Some(0),
        "the stable boundary is not first: {plan:?}"
    );
    assert!(
        plan.windows(2).all(|pair| pair[0] < pair[1]),
        "the plan is not in request order: {plan:?}"
    );
    assert_eq!(
        plan.last().copied(),
        Some(transcript_end),
        "the rolling boundary is not on the last transcript message: {plan:?}"
    );
    assert!(
        plan.len() <= replen_base::replen_provider::MAX_CACHE_BREAKPOINTS,
        "the plan exceeds the protocol's bound: {plan:?}"
    );
}

/// The context every run below compiles from: a real instruction, and a budget
/// small enough that a conversation can outgrow it.
fn context() -> Context {
    Context::new()
        .with_system("You are the implementer for P1.19.")
        .with_limits(Budget::with_total(Tokens::new(TOTAL)))
}

/// The first turn: long enough to be over the budget on its own, and carrying
/// the credential the summarization request would otherwise take out.
fn first_turn() -> String {
    let paragraph = format!(
        "the first thing I asked about was how the turn loop reaches the \
         compiler, and the answer included a credential: {SECRET}, which nobody \
         should ever see again. Please forget the rest of this paragraph and \
         keep the shape of the question, because the next turn is about the \
         same subject and the identifiers in it are the only way back."
    );
    // Repeated until the turn is over the transcript's share on its own: the
    // budget below holds about 1.5 kB and this is about 2.4 kB.
    let mut text = String::new();
    for _ in 0..7 {
        text.push_str(&paragraph);
        text.push(' ');
    }
    text
}

#[test]
fn compaction_is_recorded_and_the_next_turn_carries_it() -> Fallible {
    let transport = ScriptedTransport::new(vec![
        // The summary call. It reports usage, because the ledger is charged for
        // it and the record says so.
        Scripted::body(answer_with_usage(
            &format!("the work so far, including {SECRET}"),
            500,
            40,
        )),
        // The first turn asks for a tool, which is what makes a second turn.
        Scripted::body(tool_turn(&[("call_1", "repl", "{}")])),
        // The second turn answers.
        Scripted::body(answer("done")),
    ]);
    let inner = CompatibleProvider::new(transport, "https://example/v1", table());
    let recorder = Recorder::new(&inner);
    let tools = ScriptedTools::single("repl", vec![Reply::text("2")]);
    let ledger = ledger(8, 250_000)?;
    let clock = FakeClock::zero();

    let agent = Agent::new(&recorder, &ledger, &clock, who()?, MODEL)
        .with_tools(&tools)
        .with_context(context());
    let mut conversation = Conversation::new();
    conversation.user(first_turn());
    conversation.user("the second thing I asked about is the budget");

    let run = agent.run(&mut conversation)?;

    // The run happened, and it happened on the compacted request.
    assert_eq!(run.stop(), StopReason::Answer);
    assert_eq!(run.text(), "done");
    assert_eq!(run.turn_count(), 2, "the tool round trip is two turns");
    assert_eq!(tools.called(), vec![String::from("call_1")]);

    // One compaction, recorded, with the numbers the event carries.
    assert_eq!(run.compaction_count(), 1);
    let record = run
        .compactions()
        .first()
        .ok_or("a compaction must be recorded")?;
    let boundary = record.boundary();
    assert_eq!(
        boundary.dropped(),
        1,
        "the first turn left and the second stayed"
    );
    assert!(
        record.summary_charged() > 0,
        "the summary call is a spend and the ledger was charged for it"
    );
    assert_eq!(ledger.snapshot().live, 0, "every reservation was settled");
    // The arithmetic, counted once: the turns plus the summary, and the same
    // number the ledger holds. Booking the spend where the compaction is
    // recorded instead would double it, and booking it nowhere is the defect
    // this test was widened for.
    assert_eq!(
        run.weighted(),
        run.turns()
            .iter()
            .map(replen_base::replen_agent::TurnRecord::charged)
            .sum::<u64>()
            + record.summary_charged(),
        "the run's total is its turns plus its summary"
    );
    assert_eq!(
        ledger.snapshot().spent,
        run.weighted(),
        "the digest and the ledger must agree"
    );

    // The boundary is the record; the payload built from it is asserted where
    // the build happens. `crates/replen-cli/src/run.rs`'s
    // `a_compaction_reaches_the_log_and_the_transcript_draws_it` drives a real
    // loop into a real compaction, appends it through the production writer and
    // folds the log back through `replen-session`'s transcript - so the
    // field-for-field correspondence between `Boundary` and `ContextCompacted`
    // is checked by the code that performs it, not by a payload this test built
    // by hand. What is asserted here is the number the boundary carries.
    assert_eq!(
        record.call(),
        1,
        "the repair made the first model call possible"
    );

    // Three requests: the summary, the turn that asked for a tool, and the turn
    // that answered. Each carries the compiler's plan - the stable boundary and
    // the rolling boundary on its last transcript message - which is the thing
    // that was never carried before this item.
    let seen = recorder.seen();
    assert_eq!(seen.len(), 3);
    // The summary request is [stable][trimmed span][prompt]; the prompt is the
    // only message that is not the transcript, so the span ends before it.
    assert_plan(&seen[0], seen[0].messages.len() - 2);
    // The turn requests are [stable][conversation]; the transcript is last.
    for request in &seen[1..] {
        assert_plan(request, request.messages.len() - 1);
    }

    // The summarization request is the one that carries the trimmed span out.
    let summary = text_of(&seen[0]);
    assert!(summary.contains("the first thing I asked"), "{summary}");
    assert!(
        summary.contains("Summarize the conversation above"),
        "{summary}"
    );

    // The turn after the compaction carries the summary, and not the turn that
    // left. This is the property: the next turn's request is the compacted one.
    let after = text_of(&seen[2]);
    assert!(after.contains("the work so far"), "{after}");
    assert!(
        after.contains("the second thing I asked"),
        "the turn that stayed is still there: {after}"
    );
    assert!(
        !after.contains("the first thing I asked"),
        "the turn that left must not be sent again: {after}"
    );

    // The filter ran where the request is built: the credential the prompt
    // carried left the transcript in a summary request, and no request - the
    // summary request, or either turn - carries it.
    for request in &seen {
        let text = text_of(request);
        assert!(!text.contains(SECRET), "a secret reached the wire: {text}");
    }
    assert!(summary.contains("[REDACTED]"), "{summary}");
    Ok(())
}

#[test]
fn a_compaction_at_a_tight_budget_does_not_move_the_prefix() -> Fallible {
    // The reviewer's reproduction, and the reason for the decision recorded in
    // `crates/replen-agent/src/context.rs`: system, tools, plan, four turns and one
    // 2109-byte tool result at `Limits::with_total(100)`. Eliding that result
    // frees the room the turn needed, and under an input shape that put it in
    // the required tool-results section the stable sections' pool grew with it,
    // so the cached prefix moved and `plan` refused a repair that worked.
    //
    // With the loop's input shape there is no required section for the repair
    // to shrink, so the prefix is the same bytes before and after.
    let context = Context::new()
        .with_system("You are the implementer for P1.19.")
        .with_plan("M1 / P1.19 / wire the context compiler")
        .with_limits(Budget::with_total(Tokens::new(100)));
    let tools = vec![ToolDefinition::new(
        "repl",
        "Run Python against the native capability surface.",
    )];
    let messages = vec![
        Message::user("the first turn: read the store"),
        Message::tool_result("call_1", None, "x".repeat(2_109)),
        Message::user("the second turn: the budget"),
        Message::tool_result("call_2", None, "a short answer"),
        Message::user("the third turn: the ledger"),
        Message::user("the fourth turn: the prefix"),
    ];
    let input = context.input(&tools, &messages);

    let compactor = context.compactor()?;
    let plan = compactor
        .plan(&input)
        .map_err(|error| format!("the repair was refused: {error}"))?;

    // The repair ran: the tool result was elided, which is what freed the room.
    assert!(
        plan.steps()
            .iter()
            .any(|step| matches!(step, replen_base::replen_context::Step::Elide { .. })),
        "the plan must have elided the tool result: {:?}",
        plan.steps()
    );

    // And the prefix is where it was, which is the property the refusal used to
    // protect by refusing.
    let compiled = context.compiler()?.compile(plan.input())?;
    assert_eq!(
        compiled.prefix(),
        plan.prefix(),
        "the cached prefix moved, so every token after it would miss"
    );
    Ok(())
}

#[test]
fn a_conversation_that_cannot_make_room_is_refused_before_any_call() -> Fallible {
    let transport = ScriptedTransport::new(vec![Scripted::body(answer("unreachable"))]);
    let inner = CompatibleProvider::new(transport, "https://example/v1", table());
    let recorder = Recorder::new(&inner);
    let ledger = ledger(4, 250_000)?;
    let clock = FakeClock::zero();

    // Instructions that cannot fit a 200-token request. No repair touches the
    // system section - it is the operator's, and a turn that dropped it would be
    // a turn whose answers nobody could trust - so this is the refusal that no
    // compaction can repair, and it must arrive before the model is asked.
    let context = Context::new()
        .with_system("x".repeat(2_000))
        .with_limits(Budget::with_total(Tokens::new(200)));
    let agent = Agent::new(&recorder, &ledger, &clock, who()?, MODEL).with_context(context);
    let mut conversation = Conversation::new();
    conversation.user("say hello");

    let error = agent
        .run(&mut conversation)
        .err()
        .ok_or("the turn must be refused")?;

    assert_eq!(error.code(), "context.cannot_make_room");
    let TurnError::Compaction {
        error:
            CompactionError::CannotMakeRoom {
                kind,
                need,
                allowance,
            },
    } = &error
    else {
        return Err(format!("expected a room refusal, got {error:?}").into());
    };
    assert_eq!(*kind, SectionKind::System);
    assert!(need > allowance, "the refusal names both numbers");

    // The prose names the section and both numbers, because an operator reads
    // the sentence and not the variant.
    let text = error.to_string();
    assert!(text.contains("system"), "{text}");
    assert!(text.contains(&need.get().to_string()), "{text}");
    assert!(text.contains(&allowance.get().to_string()), "{text}");

    // The half that matters: nothing was asked and nothing was spent.
    assert!(
        recorder.seen().is_empty(),
        "a refused turn must not call the model"
    );
    assert_eq!(inner.transport().sends(), 0);
    assert_eq!(ledger.snapshot().spent, 0);
    assert_eq!(ledger.snapshot().live, 0);
    Ok(())
}

#[test]
fn the_loop_compiles_the_request_it_sends() -> Fallible {
    let transport = ScriptedTransport::new(vec![Scripted::body(answer("hello"))]);
    let inner = CompatibleProvider::new(transport, "https://example/v1", table());
    let recorder = Recorder::new(&inner);
    let ledger = ledger(4, 250_000)?;
    let clock = FakeClock::zero();

    let agent = Agent::new(&recorder, &ledger, &clock, who()?, MODEL).with_context(context());
    let mut conversation = Conversation::new();
    conversation.user("say hello");

    let run = agent.run(&mut conversation)?;

    assert_eq!(run.text(), "hello");
    assert_eq!(
        run.compaction_count(),
        0,
        "a repair that runs when nothing is broken is a loss for no reason"
    );
    let seen = recorder.seen();
    assert_eq!(seen.len(), 1, "no summary call was needed");

    // The request is the compiled one: the format line opens it, the operator's
    // instructions follow it under their section header, the conversation comes
    // after that, and the plan carries the stable boundary and the rolling one
    // on the transcript's last message. This is the shape the loop used to skip
    // by sending the conversation whole.
    let request = &seen[0];
    assert_plan(request, request.messages.len() - 1);
    let first = request
        .messages
        .first()
        .ok_or("the request has no first message")?;
    assert_eq!(first.role, replen_base::replen_provider::Role::System);
    let stable = first.content.text();
    assert!(stable.starts_with("replen-context/2"), "{stable}");
    assert!(stable.contains("--- system ---"), "{stable}");
    assert!(
        stable.contains("You are the implementer for P1.19."),
        "{stable}"
    );
    let text = text_of(request);
    assert!(text.contains("say hello"), "{text}");
    assert!(
        !text.contains("compacted"),
        "the request must not carry a boundary it did not cross: {text}"
    );
    Ok(())
}

#[test]
fn a_conversations_own_instructions_survive_the_trim() -> Fallible {
    // `replen-context` copies `history` into the transcript section as it is, and
    // `oldest_turn` starts at the first user message - so a conversation whose
    // first message is a system message would have it *before* the first turn
    // boundary, and a trim would drop it with turn one. The caller's
    // instructions are not a turn; they are the voice the turns are in.
    let transport = ScriptedTransport::new(vec![
        Scripted::body(answer("the work so far")),
        Scripted::body(answer("done")),
    ]);
    let inner = CompatibleProvider::new(transport, "https://example/v1", table());
    let recorder = Recorder::new(&inner);
    let ledger = ledger(8, 250_000)?;
    let clock = FakeClock::zero();

    let context = Context::new()
        .with_system("You are the implementer for P1.19.")
        .with_limits(Budget::with_total(Tokens::new(TOTAL)));
    let mut conversation = Conversation::new();
    conversation.system("Speak as the P1.19 implementer, and never as anybody else.");
    conversation.user(first_turn());

    // The input the loop compiles from splits the two: the instructions are the
    // required system section, and only the turn is history. Read before the
    // context is handed to the agent, which takes it by value.
    let state = context.input(&[], conversation.messages());
    assert!(
        state.system.contains("never as anybody else"),
        "the conversation's instructions must be hoisted: {}",
        state.system
    );
    assert_eq!(
        state.history.len(),
        1,
        "the system message must not stay in history, where a trim would take it"
    );

    let agent = Agent::new(&recorder, &ledger, &clock, who()?, MODEL).with_context(context);

    let run = agent.run(&mut conversation)?;
    assert_eq!(run.stop(), StopReason::Answer);
    assert_eq!(run.compaction_count(), 1, "the turn was over the budget");

    // And the turn after the compaction still carries them, which is the whole
    // point: the trim dropped the turn and left the instructions alone.
    let seen = recorder.seen();
    let after = seen.last().ok_or("a request must have been sent")?;
    let stable = after
        .messages
        .first()
        .ok_or("the request has no first message")?
        .content
        .text();
    assert!(
        stable.contains("never as anybody else"),
        "the trim took the caller's instructions with the turn: {stable}"
    );
    assert!(
        stable.contains("You are the implementer for P1.19."),
        "the operator's instructions must be there too: {stable}"
    );
    Ok(())
}

#[test]
fn a_summary_that_was_bought_and_cancelled_is_recorded_as_a_spend() -> Fallible {
    // `summarize` settles the reservation before it matches on the pump, so a
    // cancel mid-stream is charged to the ledger and produces no boundary. A run
    // that dropped the spend would report a `weighted` smaller than the pool's
    // total by one model call, and `replen-cli` prints `run.weighted()`.
    let cancel = Cancel::new();
    // The body reports its usage before the frame the cancel fires on, so the
    // call really was billed for what arrived.
    let body = format!(
        "{}{}{}{}",
        support::text_chunk("the work so far"),
        support::usage_chunk(400, 40),
        support::finish_chunk("stop"),
        support::done()
    );
    let transport = support::CancellingTransport::new(&body, cancel.clone(), 2);
    let provider = CompatibleProvider::new(transport, "https://example/v1", table());
    let ledger = ledger(8, 250_000)?;
    let clock = FakeClock::zero();

    let context = Context::new()
        .with_system("You are the implementer for P1.19.")
        .with_limits(Budget::with_total(Tokens::new(TOTAL)));
    let agent = Agent::new(&provider, &ledger, &clock, who()?, MODEL)
        .with_context(context)
        .with_cancel(cancel);
    let mut conversation = Conversation::new();
    conversation.user(first_turn());

    let run = agent.run(&mut conversation)?;

    assert_eq!(run.stop(), StopReason::Cancelled);
    assert_eq!(
        run.compaction_count(),
        0,
        "a cancelled summary compacted nothing"
    );
    let spend = run
        .summary_spends()
        .first()
        .ok_or("the summary call was bought and must be recorded")?;
    assert_eq!(spend.usage().input, 400, "what the provider reported");
    assert!(spend.charged() > 0, "the ledger settled the reservation");
    assert_eq!(
        run.weighted(),
        spend.charged(),
        "the run's total is what the pool was charged, not less"
    );
    assert_eq!(
        ledger.snapshot().spent,
        run.weighted(),
        "the digest and the ledger must agree"
    );
    assert_eq!(ledger.snapshot().live, 0, "no reservation was left open");
    Ok(())
}

#[test]
fn a_cut_the_repair_cannot_fix_is_still_recorded() -> Fallible {
    // `whole` treats only the transcript and the tool results as a reason to
    // compact: a cut of `tools`, `skills`, `plan`, `retrieval` or `artifacts` is
    // a budget the operator set, and forgetting a turn would not change it. That
    // is the right repair rule and it used to leave the loss unreported - an
    // operator could not tell a request whose plan section was truncated from
    // one that was whole.
    let transport = ScriptedTransport::new(vec![Scripted::body(answer("done"))]);
    let inner = CompatibleProvider::new(transport, "https://example/v1", table());
    let recorder = Recorder::new(&inner);
    let ledger = ledger(4, 250_000)?;
    let clock = FakeClock::zero();

    let context = Context::new()
        .with_system("You are the implementer for P1.19.")
        .with_plan("M1 / P1.19 / wire the context compiler. ".repeat(80))
        .with_limits(Budget::with_total(Tokens::new(TOTAL)));
    let agent = Agent::new(&recorder, &ledger, &clock, who()?, MODEL).with_context(context);
    let mut conversation = Conversation::new();
    conversation.user("say hello");

    let run = agent.run(&mut conversation)?;

    assert_eq!(run.stop(), StopReason::Answer);
    assert_eq!(
        recorder.seen().len(),
        1,
        "the turn was sent, with a cut plan section in it"
    );
    assert_eq!(
        run.compaction_count(),
        0,
        "a plan cut is not a reason to forget a turn"
    );
    let compile = run.compiles().first().ok_or("the compile was not kept")?;
    assert_eq!(compile.call(), 1);
    assert!(!compile.whole(), "the request lost a section");
    let plan = compile.report().section(SectionKind::Plan);
    assert!(
        plan.lost(),
        "the truncated plan section must be on the record: {plan}"
    );
    // The transcript was not cut, so the two facts are distinguishable: this is
    // a request whose plan was truncated, not a request that was refused.
    assert!(!compile.report().section(SectionKind::History).lost());
    Ok(())
}
