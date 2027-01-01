//! Cancellation: it stops within one frame, and it leaves nothing running.
//!
//! `P1.5`'s first and fourth properties, and the two mutations that prove they
//! are real are recorded in the item's report.

#[path = "support/cancel.rs"]
mod support;

use std::cell::RefCell;
use std::process::{Child, Command, Stdio};

use replen_base::replen_agent::{
    Agent, Cancel, ONE_TURN, StopReason, ToolError, ToolOutput, ToolRequest, Tools,
};
use replen_base::replen_provider::{CompatibleProvider, ToolDefinition};
use support::{
    CancellingTransport, MODEL, Recorded, done, ledger, provider, table, text_chunk, tool_turn, who,
};

type Fallible = Result<(), Box<dyn std::error::Error>>;

/// The body the cancel test plays: four events, one per read.
fn four_frames() -> String {
    format!(
        "{}{}{}{}",
        text_chunk("a"),
        text_chunk("b"),
        text_chunk("c"),
        done()
    )
}

#[test]
fn cancel_within_one_frame() -> Fallible {
    // The cancel fires at the start of the second read, so the frame that read
    // returns arrives after the token is set: the loop may consume at most that
    // one frame and must then observe the cancel.
    let cancel = Cancel::new();
    let transport = CancellingTransport::new(&four_frames(), cancel.clone(), 1);
    let recorded = transport.recorded();
    let provider = CompatibleProvider::new(transport, "https://example/v1", table());
    let ledger = ledger(4, 250_000)?;
    let clock = replen_base::replen_agent::FakeClock::zero();

    let agent = Agent::new(&provider, &ledger, &clock, who()?, MODEL).with_cancel(cancel);
    let mut conversation = replen_base::replen_provider::Conversation::new();
    conversation.user("talk to me");
    let run = agent.run(&mut conversation)?;

    assert_eq!(
        run.stop(),
        StopReason::Cancelled,
        "the loop must report the cancel, not the answer it never finished"
    );
    assert_eq!(run.code(), "stop.cancelled");
    assert!(
        recorded.closed(),
        "the transport body was not dropped, so a real socket would still be open"
    );
    assert_eq!(
        recorded.delivered(),
        2,
        "the loop read past the cancel: {} frames were delivered",
        recorded.delivered()
    );
    assert_eq!(
        recorded.sends(),
        1,
        "a cancel must not start another request"
    );
    assert_eq!(
        run.text(),
        "ab",
        "the frames that arrived before the cancel are kept"
    );
    // The turn was billed for what arrived and the reservation was resolved:
    // a cancelled run must not leave a live claim on the pool.
    assert_eq!(run.turn_count(), 1);
    let settlement = run.turns()[0]
        .settlement()
        .ok_or("a cancelled turn must still settle its reservation")?;
    assert_eq!(settlement.returned, ONE_TURN, "nothing was billed");
    assert_eq!(ledger.snapshot().live, 0, "a reservation was leaked");
    assert_eq!(ledger.snapshot().reserved, 0);
    Ok(())
}

#[test]
fn a_cancel_that_arrived_before_the_run_sends_nothing() -> Fallible {
    let cancel = Cancel::new();
    cancel.cancel();
    let transport = CancellingTransport::new(&four_frames(), cancel.clone(), 0);
    let recorded: Recorded = transport.recorded();
    let provider = CompatibleProvider::new(transport, "https://example/v1", table());
    let ledger = ledger(4, 250_000)?;
    let clock = replen_base::replen_agent::FakeClock::zero();

    let agent = Agent::new(&provider, &ledger, &clock, who()?, MODEL).with_cancel(cancel);
    let mut conversation = replen_base::replen_provider::Conversation::new();
    let run = agent.run(&mut conversation)?;

    assert_eq!(run.stop(), StopReason::Cancelled);
    assert_eq!(recorded.sends(), 0, "nothing may be sent");
    assert_eq!(recorded.reads(), 0, "nothing may be read");
    assert_eq!(run.turn_count(), 0);
    assert_eq!(ledger.snapshot().reserved, 0);
    Ok(())
}

#[test]
fn cancellation_leaves_no_running_process() -> Fallible {
    // A tool that spawns a real process, is cancelled while it runs, and
    // deliberately does not stop what it spawned. The loop must stop it.
    let cancel = Cancel::new();
    let tools = LeakyTool::new(cancel.clone());
    let provider = provider_bodies_for_tool();
    let ledger = ledger(4, 250_000)?;
    let clock = replen_base::replen_agent::FakeClock::zero();

    let agent = Agent::new(&provider, &ledger, &clock, who()?, MODEL)
        .with_tools(&tools)
        .with_cancel(cancel);
    let mut conversation = replen_base::replen_provider::Conversation::new();
    conversation.user("run the tool");
    let run = agent.run(&mut conversation)?;

    assert_eq!(run.stop(), StopReason::Cancelled);
    assert_eq!(run.tool_calls(), 1);
    assert!(
        !tools.running(),
        "a process the tool spawned is still running after the run returned"
    );
    assert_eq!(
        tools.aborted(),
        vec![String::from("call_1")],
        "the loop must abort the call in flight"
    );
    Ok(())
}

/// A provider that plays one tool turn, which is all the cancel test needs.
fn provider_bodies_for_tool() -> CompatibleProvider<replen_base::replen_provider::ScriptedTransport>
{
    provider(vec![replen_base::replen_provider::Scripted::body(
        tool_turn(&[("call_1", "repl", "{}")]),
    )])
}

/// A tool that spawns a shell and forgets to stop it.
struct LeakyTool {
    definitions: Vec<ToolDefinition>,
    cancel: Cancel,
    child: RefCell<Option<Child>>,
    aborted: RefCell<Vec<String>>,
}

impl LeakyTool {
    fn new(cancel: Cancel) -> Self {
        Self {
            definitions: vec![ToolDefinition::new("repl", "run python")],
            cancel,
            child: RefCell::new(None),
            aborted: RefCell::new(Vec::new()),
        }
    }

    fn aborted(&self) -> Vec<String> {
        self.aborted.borrow().clone()
    }

    /// Whether the process it spawned is still running.
    fn running(&self) -> bool {
        let mut slot = self.child.borrow_mut();
        slot.as_mut()
            .is_some_and(|child| matches!(child.try_wait(), Ok(None)))
    }

    /// Stop the process, and wait for it, so nothing is left to leak.
    fn kill(&self) -> bool {
        let mut slot = self.child.borrow_mut();
        slot.as_mut().is_some_and(|child| {
            let killed = child.kill().is_ok();
            let _reaped = child.wait();
            killed
        })
    }
}

impl Tools for LeakyTool {
    fn definitions(&self) -> &[ToolDefinition] {
        &self.definitions
    }

    fn call(&self, _request: &ToolRequest<'_>) -> Result<ToolOutput, ToolError> {
        // `read` is a shell builtin, so this is one process that blocks on a
        // pipe we hold open. No `sleep`, and nothing that can outlive the test:
        // the assertion below is that the loop killed it.
        let child = Command::new("/bin/sh")
            .arg("-c")
            .arg("read line")
            .stdin(Stdio::piped())
            .spawn()
            .map_err(|error| ToolError::Failed {
                code: replen_base::replen_errors::ErrorCode::ToolFailed,
                message: error.to_string(),
            })?;
        *self.child.borrow_mut() = Some(child);
        // The cancel arrives while the tool is running, which is the only
        // interesting moment.
        self.cancel.cancel();
        // It reports the cancellation and - deliberately - does not stop the
        // child, so the assertion is about the loop and not about this fake.
        Err(ToolError::Cancelled)
    }

    fn abort(&self, call_id: &str) -> bool {
        self.aborted.borrow_mut().push(call_id.to_owned());
        self.kill()
    }
}

impl Drop for LeakyTool {
    fn drop(&mut self) {
        let mut slot = self.child.borrow_mut();
        if let Some(child) = slot.as_mut() {
            let _killed = child.kill();
            let _reaped = child.wait();
        }
    }
}
