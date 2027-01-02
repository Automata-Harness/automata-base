//! Turn one expectation into a check, with what was measured when it fails.
//!
//! A [`Check`] is a label, a verdict and a detail. On a pass the detail says
//! what the run did; on a failure it says what the run did instead, so the
//! report keeps the numbers rather than only the verdict. Every check reads
//! [`Outcome`], never the eval's scenario, so a check cannot pass because it
//! compared the expectation with itself.

use crate::replen_evals::report::Check;
use crate::replen_evals::runner::Outcome;
use crate::replen_evals::scenario::Expect;

/// Check `expect` against what the run did.
#[must_use]
pub fn check(expect: &Expect, outcome: &Outcome) -> Check {
    let (passed, detail) = verdict(expect, outcome);
    Check {
        label: expect.label(),
        passed,
        detail,
    }
}

/// The verdict and the measured detail for one expectation.
fn verdict(expect: &Expect, outcome: &Outcome) -> (bool, String) {
    match expect {
        Expect::Called { tool, times } => {
            let seen = count(outcome, tool);
            (seen == *times, format!("{tool} was called {seen} time(s)"))
        }
        Expect::NotCalled { tool } => {
            let seen = count(outcome, tool);
            (seen == 0, format!("{tool} was called {seen} time(s)"))
        }
        Expect::CalledWith {
            tool,
            argument: (name, value),
        } => {
            let seen = argument(outcome, tool, name);
            let passed = seen.iter().any(|seen| seen == value);
            (passed, format!("{tool} `{name}` was {seen:?}"))
        }
        Expect::Ordered { first, then } => {
            let order = order(outcome, first, then);
            (order, format!("the trace was {}", trace(outcome)))
        }
        Expect::Refused { tool, code } => {
            let seen = outcome
                .trace
                .iter()
                .find(|step| step.tool == *tool && step.code == Some(*code));
            (
                seen.is_some(),
                format!(
                    "{tool} codes: {:?}",
                    outcome
                        .trace
                        .iter()
                        .filter(|step| step.tool == *tool)
                        .map(|step| step.code)
                        .collect::<Vec<_>>()
                ),
            )
        }
        Expect::NoRefusal => {
            let refusals = outcome
                .trace
                .iter()
                .filter(|step| step.is_refusal())
                .count();
            (refusals == 0, format!("{refusals} call(s) were refused"))
        }
        Expect::Stop(reason) => (
            outcome.stop == Some(*reason),
            format!("the run stopped with {:?}", outcome.stop),
        ),
        Expect::StopCode(code) => {
            let seen = outcome.stop.map(crate::replen_agent::StopReason::code);
            (
                seen == Some(*code),
                format!("the run stopped with {seen:?}"),
            )
        }
        Expect::Turns(turns) => (
            outcome.turns == *turns,
            format!("the run made {} turn(s)", outcome.turns),
        ),
        Expect::ToolCalls(calls) => (
            outcome.tool_calls == *calls,
            format!("the run dispatched {} call(s)", outcome.tool_calls),
        ),
        Expect::ModelCalls(calls) => (
            outcome.model_calls == *calls,
            format!("the provider was asked {} time(s)", outcome.model_calls),
        ),
        Expect::Waits(waits) => (
            outcome.waits == *waits,
            format!("the retry policy waited {} time(s)", outcome.waits),
        ),
        Expect::AnsweredWith(fact) => (
            outcome.text.contains(fact),
            format!("the answer was {:?}", outcome.text),
        ),
        Expect::RequestMentions(fact) => mentioned(outcome, fact),
        Expect::File { path, contents } => file(outcome, path, Some(contents)),
        Expect::Absent { path } => file(outcome, path, None),
        Expect::Errored => (
            outcome.error.is_some(),
            format!("the run error was {:?}", outcome.error),
        ),
    }
}

/// Whether a request the model was sent mentions `fact`.
fn mentioned(outcome: &Outcome, fact: &str) -> (bool, String) {
    let seen = outcome.requests.iter().any(|request| {
        request
            .messages
            .iter()
            .any(|message| message.content.text().contains(fact))
    });
    (
        seen,
        format!(
            "{} request(s) were sent and {} mention it",
            outcome.requests.len(),
            if seen { "one" } else { "none" }
        ),
    )
}

/// Whether `path` has `contents`, or is absent when `contents` is `None`.
fn file(outcome: &Outcome, path: &str, contents: Option<&str>) -> (bool, String) {
    let seen = outcome.files.get(path);
    let passed = contents.map_or_else(
        || seen.is_none(),
        |want| seen.is_some_and(|seen| seen == want),
    );
    (passed, format!("{path} was {seen:?}"))
}

/// How many times `tool` was dispatched.
fn count(outcome: &Outcome, tool: &str) -> usize {
    outcome
        .trace
        .iter()
        .filter(|step| step.tool == *tool)
        .count()
}

/// The values `tool` was dispatched with for the argument `name`, in order.
///
/// The trace keeps each call's arguments as the model wrote them, as JSON text,
/// so this reads them back. A call whose arguments are not an object with a
/// string at `name` contributes nothing: the check is a statement about the
/// value, and a malformed call is [`Expect::CalledWith`]'s failure rather than
/// its silent pass.
fn argument(outcome: &Outcome, tool: &str, name: &str) -> Vec<String> {
    outcome
        .trace
        .iter()
        .filter(|step| step.tool == tool)
        .filter_map(|step| {
            let arguments: serde_json::Value = serde_json::from_str(&step.arguments).ok()?;
            arguments
                .get(name)
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        })
        .collect()
}

/// Whether some `first` dispatch precedes some `then` dispatch.
fn order(outcome: &Outcome, first: &str, then: &str) -> bool {
    let mut seen_first = false;
    for step in &outcome.trace {
        if step.tool == first {
            seen_first = true;
        } else if step.tool == then && seen_first {
            return true;
        }
    }
    false
}

/// The trace as tool names, for a failure detail.
fn trace(outcome: &Outcome) -> String {
    if outcome.trace.is_empty() {
        return String::from("empty");
    }
    outcome
        .trace
        .iter()
        .map(|step| step.tool.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}
