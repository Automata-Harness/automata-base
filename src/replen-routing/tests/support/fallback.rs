// SPDX-License-Identifier: MIT OR Apache-2.0
//! Scripted provider and transport helpers for the fallback tests.

use std::io::{self, Read};
use std::sync::atomic::{AtomicUsize, Ordering};

use replen_base::replen_budget::{Attribution, Ledger, PoolConfig};
use replen_base::replen_core::SessionId;
use replen_base::replen_provider::{
    Capability, CapabilityTable, CompatibleProvider, Error, HttpRequest, Response, Scripted,
    ScriptedTransport, Transport,
};

/// The session every test attributes its spend to.
pub const SESSION: &str = "sess_0000000000000000000000000a";

/// The attribution every cascade spends under.
pub fn who() -> Result<Attribution, Box<dyn std::error::Error>> {
    Ok(Attribution::new(SessionId::parse(SESSION)?, "implementer")?)
}

/// A ledger over a pool of `credits` credits of `tokens_per_credit` weighted
/// tokens.
pub fn ledger(credits: u64, tokens_per_credit: u64) -> Result<Ledger, Box<dyn std::error::Error>> {
    Ok(Ledger::new(PoolConfig::new(credits, tokens_per_credit)?))
}

/// A capability table with the reference record for every model a test names.
pub fn table(models: &[&str]) -> CapabilityTable {
    let mut table = CapabilityTable::new();
    for model in models {
        table.insert(*model, Capability::reference());
    }
    table
}

/// A provider that plays `script`, one answer per request, for `models`.
pub fn provider(models: &[&str], script: Vec<Scripted>) -> CompatibleProvider<ScriptedTransport> {
    CompatibleProvider::new(
        ScriptedTransport::new(script),
        "https://example/v1",
        table(models),
    )
}

/// A provider that answers each request with one whole body.
pub fn provider_bodies(
    models: &[&str],
    bodies: Vec<String>,
) -> CompatibleProvider<ScriptedTransport> {
    provider(models, bodies.into_iter().map(Scripted::body).collect())
}

/// A transport whose connection drops part way through the first stream.
///
/// The body hands over `head` on the first read and then fails the way a reset
/// socket does, which is the one failure a scripted transport cannot produce:
/// a status is decided before the body is read, so a 500 arrives as a pre-call
/// refusal and never as a mid-stream one. This is what makes the "a fallback is
/// a spend" test sharp - the first model was billed for the tokens that arrived
/// before the drop.
pub struct CuttingTransport {
    head: Vec<u8>,
    sends: AtomicUsize,
}

impl CuttingTransport {
    /// A transport whose body carries `head` and then drops.
    pub const fn new(head: String) -> Self {
        Self {
            head: head.into_bytes(),
            sends: AtomicUsize::new(0),
        }
    }

    /// How many requests reached it.
    pub fn sends(&self) -> usize {
        self.sends.load(Ordering::SeqCst)
    }
}

impl Transport for CuttingTransport {
    fn send(&self, _request: HttpRequest) -> Result<Response, Error> {
        self.sends.fetch_add(1, Ordering::SeqCst);
        Ok(Response::new(
            200,
            Vec::new(),
            Box::new(Cut {
                head: self.head.clone(),
                at: 0,
            }),
        ))
    }
}

/// A provider whose connection drops part way through the first stream.
pub fn cutting(models: &[&str], head: String) -> CompatibleProvider<CuttingTransport> {
    CompatibleProvider::new(
        CuttingTransport::new(head),
        "https://example/v1",
        table(models),
    )
}

/// The reader that delivers `head` and then fails.
struct Cut {
    head: Vec<u8>,
    at: usize,
}

impl Read for Cut {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.at >= self.head.len() {
            return Err(io::Error::new(
                io::ErrorKind::ConnectionReset,
                "the connection dropped mid-stream",
            ));
        }
        let remaining = self.head.len().saturating_sub(self.at);
        let take = remaining.min(buffer.len());
        if take == 0 {
            return Ok(0);
        }
        buffer[..take].copy_from_slice(&self.head[self.at..self.at + take]);
        self.at = self.at.saturating_add(take);
        Ok(take)
    }
}

// ---------------------------------------------------------------- SSE bodies

/// A data chunk carrying text.
pub fn text_chunk(fragment: &str) -> String {
    format!("data: {{\"choices\":[{{\"delta\":{{\"content\":\"{fragment}\"}}}}]}}\n\n")
}

/// A data chunk carrying usage.
pub fn usage_chunk(input: u64, output: u64) -> String {
    format!(
        "data: {{\"choices\":[],\"usage\":{{\"prompt_tokens\":{input},\"completion_tokens\":{output}}}}}\n\n"
    )
}

/// A data chunk that closes the turn with a reason.
pub fn finish_chunk(reason: &str) -> String {
    format!("data: {{\"choices\":[{{\"delta\":{{}},\"finish_reason\":\"{reason}\"}}]}}\n\n")
}

/// The stream's own terminator.
pub fn done() -> String {
    String::from("data: [DONE]\n\n")
}

/// A complete answer that carries usage.
pub fn answer_with_usage(text: &str, input: u64, output: u64) -> String {
    format!(
        "{}{}{}{}",
        text_chunk(text),
        usage_chunk(input, output),
        finish_chunk("stop"),
        done()
    )
}
