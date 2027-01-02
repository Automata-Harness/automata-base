//! The workflow graph's one typed call.
//!
//! `workflow.graph` is the whole read surface a client has for a run: the
//! graph the daemon resolved from the workflow layer, drawn with the run trace
//! it was given. The daemon owns the shape, so this module returns
//! [`WorkflowGraphView`] rather than a second Rust graph: the TUI draws the
//! document it was sent, and `replen-plan`/`replen-orchestrator` remain the one node
//! and edge vocabulary.
//!
//! This is a thin wrapper over [`crate::replen_client::SocketClient::call`], not a second
//! protocol: the method table, the params struct and the refusal vocabulary
//! are [`crate::replen_proto`]'s.

use crate::replen_proto::client::ClientError;
use crate::replen_proto::method::{Method, WorkflowGraph, WorkflowGraphView};

use crate::replen_client::SocketClient;

/// The bounded graph of a session's current run.
///
/// # Errors
///
/// The daemon's refusal, or a transport failure: [`ClientError`].
pub fn graph(
    client: &mut SocketClient,
    params: &WorkflowGraph,
) -> Result<WorkflowGraphView, ClientError> {
    client.call(Method::WorkflowGraph, params)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_params_are_the_protocols_and_name_one_session() -> Result<(), serde_json::Error> {
        let session = match crate::replen_core::SessionId::parse("sess_0000000000000000000000000a")
        {
            Ok(session) => session,
            Err(error) => panic!("the fixture session must parse: {error}"),
        };
        let params = WorkflowGraph { session };
        let encoded = serde_json::to_value(&params)?;
        assert_eq!(encoded["session"], session.to_string());
        assert_eq!(
            Method::parse("workflow.graph"),
            Ok(Method::WorkflowGraph),
            "the wrapper and the method table agree"
        );
        Ok(())
    }
}
