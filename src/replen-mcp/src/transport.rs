//! The transport seam: one trait, two implementations, one client.
//!
//! A [`Transport`] moves [`Message`]s and knows nothing about the protocol above
//! it. [`crate::replen_mcp::Client`] owns the handshake, the id counter, the response
//! correlation and the tool index, so a second transport is a second `impl` and
//! never a second client. That is the whole answer to "one client, no second
//! transport implementation": the client is written once, over this trait, and
//! `stdio` and `http` are two ways to move a message.
//!
//! # Why `send` and `next`, and not `request`
//!
//! MCP over stdio is a duplex stream: a message goes out, and messages come back
//! until the one with the matching id arrives - possibly with notifications in
//! between. MCP over streamable HTTP is one POST per message, whose body carries
//! the reply, possibly as several SSE events. Both are "write a message, then
//! read messages until the reply", so [`Transport::send`] writes and
//! [`Transport::next`] reads one message at a time. A `request` method on the
//! trait would be a second place that matches ids to replies, and the two would
//! disagree about a notification.
//!
//! # What a transport must not do
//!
//! It must not decide whether a call may happen. That is [`crate::replen_mcp::Gate`]'s
//! question, asked by the client before [`Transport::send`] is reached, and a
//! transport that asked it too would be a second policy. It must not retry: a
//! retry is a second call, and a second call is a second question.

use crate::replen_mcp::error::McpError;
use crate::replen_mcp::message::Message;

/// One way to move MCP messages to and from a server.
pub trait Transport: Send {
    /// The server this transport talks to.
    fn server(&self) -> &str;

    /// Send one message.
    ///
    /// # Errors
    ///
    /// Returns a [`McpError`] naming the server when the message cannot be
    /// written or the endpoint refused it.
    fn send(&mut self, message: &Message) -> Result<(), McpError>;

    /// Read the next message the server sent.
    ///
    /// # Errors
    ///
    /// Returns [`McpError::Unavailable`] when the stream is closed,
    /// [`McpError::NoReply`] when the exchange produced no message, and a
    /// [`McpError::Frame`] when a frame cannot be read.
    fn next(&mut self) -> Result<Message, McpError>;

    /// Close the transport.
    ///
    /// # Errors
    ///
    /// Returns a [`McpError`] naming the server when the close fails.
    fn close(&mut self) -> Result<(), McpError>;
}
