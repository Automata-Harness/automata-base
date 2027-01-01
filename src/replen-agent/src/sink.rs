//! What a caller watches while a run is happening.
//!
//! [`crate::replen_agent::Agent::run`] used to answer only when the turn had settled, so a
//! caller could have the answer or the run but never the answer *while* it was
//! being written. This trait is the seam that closes that: [`Sink::text`] is
//! called once per text frame, at the moment the frame is pulled from the
//! provider's stream, and a caller that wants to show a turn while it streams
//! implements it.
//!
//! # A caller that ignores the sink sees nothing new
//!
//! The default is [`NoSink`], whose methods are empty. A caller that never calls
//! [`crate::replen_agent::Agent::with_sink`] gets the same [`crate::replen_agent::Run`], the same
//! conversation and the same stop reason as before this trait existed: one
//! test in this module runs the same request with and without a sink and
//! compares the two records.
//!
//! # Why the record is on the sink too
//!
//! [`Sink::finished`] carries the run's [`crate::replen_agent::Run`] - and the [`TurnError`]
//! that is about to be returned, when there is one. A run that fails after its
//! first model call was still billed for that call, and `Agent::run`'s `Err`
//! does not carry the record. A caller that reports a run (the daemon's
//! `run.finished` counts) would otherwise have to say "one turn, zero tokens"
//! about a failure that spent a turn. The sink is the one place the loop can
//! hand that record over on every path without changing what a successful
//! caller gets back.
//!
//! # Why an attempt is announced
//!
//! A model call can be tried more than once, and a retry is not a continuation:
//! the provider starts the answer again. [`Sink::attempt`] tells the caller
//! which attempt the frames that follow belong to, so a sink that publishes
//! text can mark the boundary instead of leaving a client to guess which words
//! were abandoned. The loop calls it after the attempt's reservation succeeds
//! and before the provider is asked, so an attempt the budget refused is never
//! announced.
//!
//! # What is not on it
//!
//! Not the summary call's text. A compaction's summary is a repair the loop buys
//! for itself, not something the model said to the user; it is pumped through
//! [`NoSink`] deliberately.

use crate::replen_context::{CompileReport, ContextBlock};
use crate::replen_provider::{CompletionRequest, Usage};

use crate::replen_agent::error::TurnError;
use crate::replen_agent::run::Run;

/// A caller's window into a run as it happens.
///
/// Every method takes `&self`, so an implementation keeps its state behind its
/// own interior mutability. The loop calls [`Sink::text`] on the run's own
/// thread, in stream order, and [`Sink::finished`] exactly once.
pub trait Sink {
    /// One attempt at a model call is about to be sent.
    ///
    /// `call` counts the model calls of the run from one and `attempt` the tries
    /// at that call; a retry is a new attempt of the same call. Every
    /// [`Sink::text`] after this belongs to that attempt, so a caller that
    /// displays text can treat the announcement as a boundary: the words of an
    /// attempt that failed are still what the model said, and they are not part
    /// of the answer the run finally produced.
    ///
    /// Called after the attempt's budget reservation succeeded and before the
    /// provider is asked, so an attempt that never happened is never announced.
    /// The default is empty.
    fn attempt(&self, call: u32, attempt: u32) {
        let _ = (call, attempt);
    }

    /// What the context compiler did to the request this attempt will send.
    ///
    /// Called after [`Sink::attempt`] and before [`Sink::request`], with the
    /// same report for every retry of one call. It carries each section's
    /// digest and token count and the per-module presence entries, so a sink
    /// can record what reached the model without rebuilding the compile. The
    /// default is empty.
    fn compiled(&self, call: u32, attempt: u32, report: &CompileReport) {
        let _ = (call, attempt, report);
    }

    /// The request one announced attempt is about to send.
    ///
    /// Called after [`Sink::attempt`] and [`Sink::compiled`] and before the
    /// provider is asked, so a caller that displays the exact context sent to
    /// the model sees the messages of every attempt, including a retry. The
    /// default is empty.
    fn request(
        &self,
        call: u32,
        attempt: u32,
        request: &CompletionRequest,
        outline: &[ContextBlock],
    ) {
        let _ = (call, attempt, request, outline);
    }

    /// One fragment of provider reasoning/display summary text, kept apart
    /// from `Sink::text` so the answer transcript never absorbs it. The
    /// default is empty.
    fn reasoning(&self, fragment: &str) {
        let _ = fragment;
    }

    /// A complete provider-native reasoning block, preserving whether it had
    /// displayable text or was opaque/encrypted. The default is empty.
    fn reasoning_block(&self, block: &crate::replen_provider::ReasoningBlock) {
        let _ = block;
    }

    /// A continuation prompt the harness added on the model's behalf.
    ///
    /// Default empty: a caller that only shows text does not need to render
    /// the harness's own nudges.
    fn continuation(&self, text: &str) {
        let _ = text;
    }

    /// A usage frame reported by the provider while the call is still open.
    ///
    /// The numbers are the provider's own and are exact. A provider that only
    /// reports usage in its final frame still reaches this hook before the call
    /// settles. The default is empty.
    fn usage(&self, usage: Usage) {
        let _ = usage;
    }

    /// One model call settled with the provider's exact usage.
    ///
    /// Called after the budget ledger recorded the settlement and before the
    /// next call starts, so a sink can publish exact cost during a multi-call
    /// run instead of waiting for `finished`. The default is empty.
    fn settled(&self, call: u32, attempt: u32, usage: Usage, stop: &'static str, weighted: u64) {
        let _ = (call, attempt, usage, stop, weighted);
    }

    /// One fragment of the model's text, as the provider emitted it.
    ///
    /// A fragment is whatever one frame carried: a provider that streams token
    /// by token calls this once per token, and one that sends a sentence calls
    /// it once per sentence. A caller that shows text coalesces if its transport
    /// needs it to; this crate does not decide the batch.
    fn text(&self, fragment: &str);

    /// The run that just stopped, and why it failed if it did.
    ///
    /// Called once, after the last [`Sink::text`] of the run and before
    /// [`crate::replen_agent::Agent::run`] returns. `failure` is the error the caller is about
    /// to receive, so a sink can tell a stopped run from one that failed without
    /// reading the return value; on a failed run the record's stop reason is the
    /// one it started with, because the loop never reached a stop.
    ///
    /// The default is empty: a caller that only wants text implements [`Sink::text`]
    /// and inherits no-op here.
    fn finished(&self, run: &Run, failure: Option<&TurnError>) {
        let _ = (run, failure);
    }
}

/// The sink that does nothing: the default, and what a turn's summary call uses.
///
/// A zero-sized type rather than an `Option<&dyn Sink>` so the loop has one
/// shape on every path and an ignored sink costs a static dispatch to an empty
/// function.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NoSink;

impl Sink for NoSink {
    fn text(&self, _fragment: &str) {}
}

#[cfg(test)]
mod tests {
    use core::cell::RefCell;

    use crate::replen_budget::{Attribution, Ledger, PoolConfig};
    use crate::replen_core::SessionId;
    use crate::replen_provider::{
        Capability, CapabilityTable, CompatibleProvider, Conversation, Scripted, ScriptedTransport,
        Usage,
    };

    use super::{NoSink, Sink};
    use crate::replen_agent::agent::Agent;
    use crate::replen_agent::clock::FakeClock;
    use crate::replen_agent::run::Run;
    use crate::replen_agent::testing::NoWait;

    type Fallible = Result<(), Box<dyn std::error::Error>>;

    const MODEL: &str = "sink-model";

    /// A provider that plays `bodies`, one per model call, with the model table
    /// a run needs.
    fn provider(bodies: Vec<String>) -> CompatibleProvider<ScriptedTransport> {
        CompatibleProvider::new(
            ScriptedTransport::new(bodies.into_iter().map(Scripted::body).collect()),
            "https://example/v1",
            CapabilityTable::new().with(MODEL, Capability::reference()),
        )
    }

    /// The one-frame answer every case below uses.
    fn body() -> String {
        String::from(
            "data: {\"choices\":[{\"delta\":{\"content\":\"hello \"}}]}\n\n\
             data: {\"choices\":[{\"delta\":{\"content\":\"world\"}}]}\n\n\
             data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}],\
             \"usage\":{\"prompt_tokens\":10,\"completion_tokens\":4}}\n\n\
             data: [DONE]\n\n",
        )
    }

    /// A sink that keeps every fragment, and the record it was handed.
    #[derive(Default)]
    struct Watched {
        pieces: RefCell<Vec<String>>,
        finished: RefCell<Option<(Run, bool)>>,
    }

    impl Sink for Watched {
        fn text(&self, fragment: &str) {
            self.pieces.borrow_mut().push(fragment.to_owned());
        }

        fn finished(&self, run: &Run, failure: Option<&crate::replen_agent::TurnError>) {
            *self.finished.borrow_mut() = Some((run.clone(), failure.is_some()));
        }
    }

    /// A sink that keeps the compile report of every announced attempt.
    #[derive(Default)]
    struct Manifests {
        seen: RefCell<Vec<(u32, u32, crate::replen_context::CompileReport)>>,
    }

    impl Sink for Manifests {
        fn compiled(&self, call: u32, attempt: u32, report: &crate::replen_context::CompileReport) {
            self.seen.borrow_mut().push((call, attempt, report.clone()));
        }

        fn text(&self, _fragment: &str) {}
    }

    /// A sink that keeps attempts and fragments in the one order it was told.
    #[derive(Default)]
    struct Timeline {
        items: RefCell<Vec<String>>,
    }

    impl Sink for Timeline {
        fn attempt(&self, call: u32, attempt: u32) {
            self.items
                .borrow_mut()
                .push(format!("attempt {call}/{attempt}"));
        }

        fn text(&self, fragment: &str) {
            self.items.borrow_mut().push(format!("text {fragment}"));
        }
    }

    /// Run one request and answer what the caller got back.
    fn run_agent(
        bodies: Vec<String>,
        sink: Option<&dyn Sink>,
    ) -> Result<(Run, Conversation), Box<dyn std::error::Error>> {
        let provider = provider(bodies);
        let ledger = Ledger::new(PoolConfig::new(4, 250_000)?);
        let clock = FakeClock::zero();
        let waiter = NoWait::new();
        let who = Attribution::new(
            SessionId::parse("sess_0000000000000000000000000a")?,
            "implementer",
        )?;
        let mut agent = Agent::new(&provider, &ledger, &clock, who, MODEL).with_waiter(&waiter);
        if let Some(sink) = sink {
            agent = agent.with_sink(sink);
        }
        let mut conversation = Conversation::new();
        conversation.user("say hello");
        let run = agent.run(&mut conversation)?;
        Ok((run, conversation))
    }

    #[test]
    fn each_text_frame_reaches_the_sink_as_it_arrives() -> Fallible {
        let watched = Watched::default();
        let (run, _) = run_agent(vec![body()], Some(&watched))?;
        assert_eq!(
            watched.pieces.borrow().as_slice(),
            ["hello ", "world"],
            "the sink is told the frames, in order"
        );
        assert_eq!(
            watched.pieces.borrow().join(""),
            run.text(),
            "the sink's fragments are the run's text"
        );
        Ok(())
    }

    #[test]
    fn the_compile_report_reaches_the_sink_before_the_request() -> Fallible {
        let manifests = Manifests::default();
        let (run, _) = run_agent(vec![body()], Some(&manifests))?;
        let seen = manifests.seen.borrow();
        assert_eq!(seen.len(), 1, "one attempt, one report");
        assert_eq!((seen[0].0, seen[0].1), (1, 1));
        assert_eq!(&seen[0].2, run.compiles()[0].report());
        let report = &seen[0].2;
        assert_eq!(
            report.sections.len(),
            crate::replen_context::SectionKind::COUNT
        );
        for section in &report.sections {
            assert_eq!(section.digest.is_empty(), section.used.is_zero());
        }
        let requests = run.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].call(), 1);
        assert_eq!(requests[0].report(), report);
        assert_eq!(requests[0].usage(), run.usage());
        Ok(())
    }

    #[test]
    fn the_record_reaches_the_sink_without_a_failure() -> Fallible {
        let watched = Watched::default();
        let (run, _) = run_agent(vec![body()], Some(&watched))?;
        let finished = watched.finished.borrow();
        let Some((recorded, failed)) = finished.as_ref() else {
            return Err("the sink was never told the run finished".into());
        };
        assert_eq!(recorded, &run, "the sink saw the record the caller got");
        assert!(!failed, "an answer is not a failure");
        assert_eq!(recorded.turn_count(), 1);
        Ok(())
    }

    #[test]
    fn a_caller_that_ignores_the_sink_sees_no_change() -> Fallible {
        // The property the item asks for, stated as the strongest form it has:
        // the same request, run twice, once silently and once watched, leaves
        // the same record and the same transcript.
        let (quiet, quiet_conversation) = run_agent(vec![body()], None)?;
        let watched = Watched::default();
        let (seen, seen_conversation) = run_agent(vec![body()], Some(&watched))?;
        assert_eq!(quiet, seen, "the sink changed the run");
        assert_eq!(
            quiet_conversation.messages(),
            seen_conversation.messages(),
            "the sink changed the transcript"
        );
        assert_eq!(quiet.usage(), seen.usage());
        assert_eq!(quiet.usage().output, 4);
        assert_eq!(quiet.text(), "hello world");
        assert_eq!(
            watched.pieces.borrow().join(""),
            quiet.text(),
            "the watched run was not the quiet one"
        );
        Ok(())
    }

    #[test]
    fn the_no_sink_does_nothing_and_reports_nothing() -> Fallible {
        let sink = NoSink;
        sink.attempt(1, 1);
        sink.text("ignored");
        let run = Run::new(crate::replen_agent::clock::Millis::ZERO);
        sink.finished(&run, None);
        assert_eq!(run.text(), "");
        assert_eq!(run.usage(), Usage::ZERO);
        Ok(())
    }

    #[test]
    fn an_attempt_is_announced_before_its_frames_and_a_retry_is_a_new_one() -> Fallible {
        // The boundary the daemon puts on the wire: a failed attempt's words
        // are published under one attempt number, and the retry's under the
        // next, so a client can keep the last attempt's deltas as the answer.
        let failing = "data: {\"choices\":[{\"delta\":{\"content\":\"half\"}}]}\n\n\
                       data: {\"error\":{\"message\":\"upstream reset\"}}\n\n";
        let timeline = Timeline::default();
        let (run, _) = run_agent(vec![failing.to_owned(), body()], Some(&timeline))?;
        assert_eq!(run.turn_count(), 2, "a retry is a second attempt");
        assert!(run.stop().is_answer());
        assert_eq!(
            timeline.items.borrow().as_slice(),
            [
                "attempt 1/1",
                "text half",
                "attempt 1/2",
                "text hello ",
                "text world"
            ],
            "the attempt precedes its frames, and the retry is a new one"
        );
        Ok(())
    }

    #[test]
    fn a_failed_run_still_hands_its_record_to_the_sink() -> Fallible {
        // A 500 inside the stream is a failure after a billed call: the record
        // the caller never receives is the one the sink must still see.
        let failed_body = "data: {\"choices\":[{\"delta\":{\"content\":\"half\"}}]}\n\n\
                           data: {\"error\":{\"message\":\"upstream reset\"}}\n\n";
        let watched = Watched::default();
        let error = run_agent(vec![failed_body.to_owned(); 3], Some(&watched)).err();
        assert!(error.is_some(), "a 500 inside the stream must fail the run");
        let finished = watched.finished.borrow();
        let Some((recorded, failed)) = finished.as_ref() else {
            return Err("the sink was never told the failed run finished".into());
        };
        assert!(failed, "the sink is told the run failed");
        assert_eq!(recorded.turn_count(), 3, "three attempts were recorded");
        assert_eq!(
            watched.pieces.borrow().join(""),
            "halfhalfhalf",
            "every attempt's text reached the sink"
        );
        Ok(())
    }
}
