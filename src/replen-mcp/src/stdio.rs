//! The stdio transport: newline-framed JSON-RPC over a sandboxed child's pipes.
//!
//! The child is [`crate::replen_mcp::ChildSpec`]'s: a launcher with a profile, an
//! allowlisted environment, and a stderr artifact. This module adds only the
//! framing - one message per line in each direction - and the two conversions
//! between a line and a [`Message`]. Nothing here decides anything about a
//! process, which is the reason the spec is a separate type.
//!
//! # A dead child is a closed pipe, and that is the whole health check
//!
//! A server that exits closes its stdout. [`StdioTransport::next`] reads end of
//! stream and answers [`McpError::Unavailable`], which the client turns into
//! [`crate::replen_mcp::Health::Dead`]. There is no separate liveness probe on this
//! transport and there should not be one: a probe that says "alive" while the
//! pipe is shut is a probe that lies.

use std::path::Path;
use std::time::Duration;

use crate::replen_mcp::child::{ChildSpec, SpawnedChild};
use crate::replen_mcp::error::McpError;
use crate::replen_mcp::message::Message;
use crate::replen_mcp::transport::Transport;

/// How long a stdio child is given to exit after its stdin closes.
///
/// The same two seconds `crate::replen_kernel::DEFAULT_SHUTDOWN_GRACE` gives a runtime
/// that has been asked to drain: a server answering `shutdown` answers in
/// milliseconds, and a child still running after the grace is killed rather than
/// waited for.
pub const SHUTDOWN_GRACE: Duration = Duration::from_secs(2);

/// A server reached over its stdin and stdout.
#[derive(Debug)]
pub struct StdioTransport {
    server: String,
    child: SpawnedChild,
}

impl StdioTransport {
    /// Start the child the spec describes.
    ///
    /// # Errors
    ///
    /// Returns [`McpError::Spawn`] or [`McpError::Config`] from
    /// [`ChildSpec::spawn`].
    pub fn spawn(spec: &ChildSpec) -> Result<Self, McpError> {
        let child = spec.spawn()?;
        Ok(Self {
            server: spec.server().to_owned(),
            child,
        })
    }

    /// The file the child's stderr is written to.
    #[must_use]
    pub fn stderr_path(&self) -> &Path {
        self.child.stderr_path()
    }

    /// The child's process id.
    #[must_use]
    pub fn pid(&self) -> u32 {
        self.child.pid()
    }

    /// Kill the child rather than closing its stdin.
    ///
    /// # Errors
    ///
    /// Returns [`McpError::Unavailable`] when the kill or the reap fails.
    pub fn kill(&mut self) -> Result<(), McpError> {
        self.child.kill()
    }

    /// Close stdin and reap, bounded by `grace`.
    ///
    /// [`Transport::close`] uses [`SHUTDOWN_GRACE`]; this is the same operation
    /// with a grace the caller chose, for a caller that knows its server.
    ///
    /// # Errors
    ///
    /// Returns [`McpError::Unavailable`] when the status cannot be read or the
    /// kill fails.
    pub fn shutdown(&mut self, grace: Duration) -> Result<(), McpError> {
        self.child.shutdown(grace)
    }
}

impl Transport for StdioTransport {
    fn server(&self) -> &str {
        &self.server
    }

    fn send(&mut self, message: &Message) -> Result<(), McpError> {
        let text = message.to_value().to_string();
        self.child.write_line(&text)
    }

    fn next(&mut self) -> Result<Message, McpError> {
        let line = self
            .child
            .read_line()?
            .ok_or_else(|| McpError::Unavailable {
                server: self.server.clone(),
                reason: "the child closed its stdout".to_owned(),
            })?;
        Message::parse(&line).map_err(|error| McpError::Frame {
            server: self.server.clone(),
            reason: error.to_string(),
        })
    }

    fn close(&mut self) -> Result<(), McpError> {
        self.child.shutdown(SHUTDOWN_GRACE)
    }
}
