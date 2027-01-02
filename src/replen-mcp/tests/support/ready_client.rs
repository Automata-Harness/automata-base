// SPDX-License-Identifier: MIT OR Apache-2.0
//! A handshaken client whose script answers many tool calls.

use std::sync::Arc;
use std::sync::atomic::AtomicUsize;

use replen_base::replen_mcp::{Client, Gate};

use crate::call_result::call_result;
use crate::scripted::{ScriptedTransport, info_result, tools_result};

/// A client that has handshaken and discovered the two-tool list.
///
/// The script carries six `tools/call` results, so a test may call a tool more
/// than once; the counter it returns counts every message sent, including the
/// `notifications/initialized` that ends the handshake.
///
/// # Errors
///
/// Returns the client's refusals when the script does not fit.
pub fn ready_client(
    gate: Arc<dyn Gate>,
) -> Result<(Client, Arc<AtomicUsize>), Box<dyn std::error::Error>> {
    let mut results = vec![info_result(), tools_result()];
    results.extend(std::iter::repeat_n(call_result(), 6));
    let (transport, sent) = ScriptedTransport::pair("stand-in", results);
    let mut client = Client::new("stand-in", transport, gate);
    client.initialize()?;
    client.discover()?;
    Ok((client, sent))
}
