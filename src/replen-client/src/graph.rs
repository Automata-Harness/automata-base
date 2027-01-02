//! The knowledge map's three typed calls.
//!
//! `graph.overview`, `graph.view` and `graph.node` are the map's whole
//! read surface. The daemon owns the documents they return, so this module
//! returns [`serde_json::Value`] rather than a second Rust shape: the TUI parses
//! the document it was sent, exactly as it does for a `graph_view` display fact,
//! and the graph crate remains the one owner of the fields.
//!
//! This is a thin wrapper over [`crate::replen_client::SocketClient::call`], not a second
//! protocol: the method table, the params structs and the refusal vocabulary
//! are [`crate::replen_proto`]'s. It exists so every caller of the map names one function
//! per level and cannot send the wrong method with the wrong params.

use crate::replen_proto::Value;
use crate::replen_proto::client::ClientError;
use crate::replen_proto::method::{GraphNode, GraphOverview, GraphView, Method};

use crate::replen_client::SocketClient;

/// The L0 cluster summary.
///
/// # Errors
///
/// The daemon's refusal, or a transport failure: [`ClientError`].
pub fn overview(client: &mut SocketClient, params: &GraphOverview) -> Result<Value, ClientError> {
    client.call(Method::GraphOverview, params)
}

/// One cluster's bounded subgraph, subclusters and degrees.
///
/// # Errors
///
/// The daemon's refusal, or a transport failure: [`ClientError`].
pub fn view(client: &mut SocketClient, params: &GraphView) -> Result<Value, ClientError> {
    client.call(Method::GraphView, params)
}

/// One node's facts and its ego.
///
/// # Errors
///
/// The daemon's refusal, or a transport failure: [`ClientError`].
pub fn node(client: &mut SocketClient, params: &GraphNode) -> Result<Value, ClientError> {
    client.call(Method::GraphNode, params)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replen_proto::method::GraphFilters;

    #[test]
    fn the_params_are_the_protocols_and_carry_their_defaults()
    -> Result<(), Box<dyn std::error::Error>> {
        let overview = GraphOverview::default();
        let encoded = serde_json::to_value(&overview)?;
        assert_eq!(encoded["filters"]["kinds"], serde_json::json!([]));
        assert!(encoded.get("limit").is_none(), "an unset page is absent");

        let view = GraphView {
            cluster: String::from("crates/replen-tui"),
            filters: GraphFilters {
                kinds: vec![String::from("symbol")],
                depth: 2,
                ..GraphFilters::default()
            },
            limit: Some(1_000),
        };
        let encoded = serde_json::to_value(&view)?;
        assert_eq!(encoded["cluster"], "crates/replen-tui");
        assert_eq!(encoded["filters"]["kinds"][0], "symbol");
        assert_eq!(encoded["filters"]["depth"], 2);
        assert_eq!(encoded["limit"], 1_000);

        let node = GraphNode {
            node: String::from("symbol:core:main"),
            ..GraphNode::default()
        };
        let encoded = serde_json::to_value(&node)?;
        assert_eq!(encoded["node"], "symbol:core:main");
        assert!(
            encoded.get("path_to").is_none() && encoded.get("impact").is_none(),
            "a plain node page asks for neither lens"
        );
        assert_eq!(
            Method::parse("graph.node"),
            Ok(Method::GraphNode),
            "the wrapper and the method table agree"
        );

        // The lens is two optional members of the same call, and the method's
        // field table accepts them; the daemon, not the client, does the walk.
        let lens = GraphNode {
            node: String::from("symbol:core:main"),
            path_to: Some(String::from("symbol:core:far")),
            impact: true,
            ..GraphNode::default()
        };
        let encoded = serde_json::to_value(&lens)?;
        assert_eq!(encoded["path_to"], "symbol:core:far");
        assert_eq!(encoded["impact"], true);
        assert!(
            Method::GraphNode.allowed_fields().contains(&"path_to")
                && Method::GraphNode.allowed_fields().contains(&"impact"),
            "the decoder's field table accepts the lens members"
        );
        let decoded = Method::GraphNode.decode::<GraphNode>(Some(&encoded))?;
        assert_eq!(decoded.path_to.as_deref(), Some("symbol:core:far"));
        assert!(decoded.impact);
        Ok(())
    }
}
