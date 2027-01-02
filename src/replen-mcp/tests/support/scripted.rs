// SPDX-License-Identifier: MIT OR Apache-2.0
//! A scripted transport and the canned initialize and tool-list results.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use replen_base::replen_mcp::{Id, McpError, Message, Outcome, PROTOCOL_VERSION, Transport};
use serde_json::{Value, json};

/// The `initialize` result the stand-ins answer with.
pub fn info_result() -> Value {
    json!({
        "protocolVersion": PROTOCOL_VERSION,
        "capabilities": {"tools": {}},
        "serverInfo": {"name": "stand-in", "version": "0.1.0"},
    })
}

/// A two-tool list: one read-only, one destructive by silence.
pub fn tools_result() -> Value {
    json!({"tools": [
        {
            "name": "echo",
            "description": "Echo the text back.",
            "inputSchema": {"type": "object", "properties": {"text": {"type": "string"}}},
            "annotations": {"readOnlyHint": true},
        },
        {
            "name": "write_note",
            "description": "Write a note into the vault.",
            "inputSchema": {"type": "object"},
        },
    ]})
}

/// A transport that answers from a script and counts what was sent.
///
/// The replies are results for the ids the client assigns in order, starting at
/// one, so a client that sends `initialize` and `tools/list` needs exactly two.
/// A request past the script is [`replen_base::replen_mcp::McpError::Unavailable`], which is what
/// a server that stopped answering looks like.
pub struct ScriptedTransport {
    server: String,
    replies: VecDeque<Message>,
    sent: Arc<AtomicUsize>,
}

impl ScriptedTransport {
    /// A transport, and the counter of what it was sent.
    pub fn pair(server: &str, results: Vec<Value>) -> (Box<dyn Transport>, Arc<AtomicUsize>) {
        let sent = Arc::new(AtomicUsize::new(0));
        let mut replies = VecDeque::new();
        for (index, result) in results.into_iter().enumerate() {
            replies.push_back(Message::Response {
                id: Id::Number(index as u64 + 1),
                outcome: Outcome::Ok(result),
            });
        }
        (
            Box::new(Self {
                server: server.to_owned(),
                replies,
                sent: Arc::clone(&sent),
            }),
            sent,
        )
    }
}

impl Transport for ScriptedTransport {
    fn server(&self) -> &str {
        &self.server
    }

    fn send(&mut self, _message: &Message) -> Result<(), McpError> {
        self.sent.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn next(&mut self) -> Result<Message, McpError> {
        self.replies
            .pop_front()
            .ok_or_else(|| McpError::Unavailable {
                server: self.server.clone(),
                reason: "the script is spent".to_owned(),
            })
    }

    fn close(&mut self) -> Result<(), McpError> {
        Ok(())
    }
}
