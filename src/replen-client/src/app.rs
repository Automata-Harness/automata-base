//! `ai.app`: the one client surface for an application target.
//!
//! Eight functions, one per protocol method, and nothing else. This is the
//! surface a caller uses - `targets()`, `describe(target)`, `inspect`, `act`,
//! `observe`, `step`, `snapshot`, `wait_for(predicate, deadline)` - and it is
//! the same eight for a desktop window, a browser page and a game engine's scene
//! graph, because the vocabulary an application has is data its adapter declares
//! rather than a method this module adds.
//!
//! # A wrapper, not a protocol
//!
//! The method table, the params types and the refusal vocabulary are
//! [`crate::replen_proto`]'s, and the adapter behaviour is `replen-app`'s. This module exists
//! so a caller names one function per verb and cannot send the wrong method with
//! the wrong params - the same reason [`crate::replen_client::graph`] and [`crate::replen_client::workflow`]
//! exist. It adds no frame, no field and no rule.
//!
//! # The wait is the protocol's, and it is bounded
//!
//! [`wait_for`] takes the deadline the caller can afford and sends it. It does
//! not poll, does not retry and does not sleep: a `sleep` used as a
//! synchronisation primitive is forbidden in this tree, in code and in a
//! command, and a client-side loop around `inspect` would be exactly that with
//! extra steps.

use crate::replen_proto::app::{
    AppAct, AppActed, AppDescribe, AppDescribed, AppInspect, AppList, AppListResult, AppObserve,
    AppObserved, AppSnapshot, AppSnapshotTaken, AppStep, AppStepped, AppTree, AppWaitFor,
    AppWaited, Observation, Predicate, PredicateOn,
};
use crate::replen_proto::client::ClientError;
use crate::replen_proto::method::Method;

use crate::replen_client::SocketClient;

/// Every target the daemon can reach.
///
/// # Errors
///
/// The daemon's refusal, or a transport failure: [`ClientError`].
pub fn targets(client: &mut SocketClient) -> Result<AppListResult, ClientError> {
    client.call(Method::AppList, &AppList {})
}

/// One target's declared vocabulary: its actions, observations and permissions.
///
/// # Errors
///
/// The daemon's refusal, or a transport failure: [`ClientError`].
pub fn describe(client: &mut SocketClient, target: &str) -> Result<AppDescribed, ClientError> {
    client.call(
        Method::AppDescribe,
        &AppDescribe {
            target: target.to_owned(),
        },
    )
}

/// One bounded read of a target's tree.
///
/// # Errors
///
/// The daemon's refusal, or a transport failure: [`ClientError`].
pub fn inspect(client: &mut SocketClient, params: &AppInspect) -> Result<AppTree, ClientError> {
    client.call(Method::AppInspect, params)
}

/// Act once, and read the typed postcondition.
///
/// # Errors
///
/// The daemon's refusal, or a transport failure: [`ClientError`].
pub fn act(client: &mut SocketClient, params: &AppAct) -> Result<AppActed, ClientError> {
    client.call(Method::AppAct, params)
}

/// Produce an artifact, or a value.
///
/// # Errors
///
/// The daemon's refusal, or a transport failure: [`ClientError`].
pub fn observe(client: &mut SocketClient, params: &AppObserve) -> Result<AppObserved, ClientError> {
    client.call(Method::AppObserve, params)
}

/// Advance a steppable target.
///
/// # Errors
///
/// The daemon's refusal, or a transport failure: [`ClientError`].
pub fn step(client: &mut SocketClient, params: &AppStep) -> Result<AppStepped, ClientError> {
    client.call(Method::AppStep, params)
}

/// Write a replayable artifact of a target's state.
///
/// # Errors
///
/// The daemon's refusal, or a transport failure: [`ClientError`].
pub fn snapshot(
    client: &mut SocketClient,
    params: &AppSnapshot,
) -> Result<AppSnapshotTaken, ClientError> {
    client.call(Method::AppSnapshot, params)
}

/// Wait for a predicate on a target's tree, until `deadline_ms`.
///
/// It is one call, not a loop: the daemon hands the predicate to the adapter,
/// the adapter waits on its own event source, and the deadline is the only bound.
///
/// # Errors
///
/// The daemon's refusal, or a transport failure: [`ClientError`].
pub fn wait_for(
    client: &mut SocketClient,
    target: &str,
    expect: &str,
    deadline_ms: u64,
) -> Result<AppWaited, ClientError> {
    client.call(
        Method::AppWaitFor,
        &AppWaitFor {
            target: target.to_owned(),
            predicate: Predicate {
                on: PredicateOn::Tree,
                expect: expect.to_owned(),
            },
            deadline_ms,
        },
    )
}

/// The observation word a caller passes to [`observe`].
#[must_use]
pub fn observation(word: &str) -> Option<Observation> {
    match word {
        "screenshot" => Some(Observation::Screenshot),
        "dom" => Some(Observation::Dom),
        "ui_tree" => Some(Observation::UiTree),
        "console" => Some(Observation::Console),
        "network" => Some(Observation::Network),
        "trace" => Some(Observation::Trace),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_function_names_a_method_in_the_table() {
        // The wrapper and the table agree, so a caller cannot reach a verb the
        // protocol does not carry. The names are the ones `docs/protocol.md`
        // lists, and the table's own test proves that list.
        for (method, name) in [
            (Method::AppList, "app.list"),
            (Method::AppDescribe, "app.describe"),
            (Method::AppInspect, "app.inspect"),
            (Method::AppAct, "app.act"),
            (Method::AppObserve, "app.observe"),
            (Method::AppStep, "app.step"),
            (Method::AppSnapshot, "app.snapshot"),
            (Method::AppWaitFor, "app.wait_for"),
        ] {
            assert_eq!(method.name(), name);
            assert_eq!(Method::parse(name), Ok(method));
        }
    }

    #[test]
    fn an_observation_word_outside_the_set_is_none() {
        assert_eq!(observation("screenshot"), Some(Observation::Screenshot));
        assert_eq!(observation("ui_tree"), Some(Observation::UiTree));
        assert_eq!(observation("console"), Some(Observation::Console));
        assert_eq!(observation("network"), Some(Observation::Network));
        assert_eq!(observation("pixels"), None, "the set is closed");
    }
}
