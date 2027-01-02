// SPDX-License-Identifier: MIT OR Apache-2.0
//! Tailored support for the `cancel` tests.

use replen_base::replen_agent::Cancel;
use replen_base::replen_budget::{Attribution, Ledger, PoolConfig};
use replen_base::replen_core::SessionId;
use replen_base::replen_provider::{
    Capability, CapabilityTable, CompatibleProvider, Error, HttpRequest, Response, Scripted,
    ScriptedTransport, Transport,
};
use std::collections::VecDeque;
use std::fmt::Write as _;
use std::io::{self, Read};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// The model every test registers.
pub const MODEL: &str = "fixture-model";

/// The session every test attributes its spend to.
pub const SESSION: &str = "sess_0000000000000000000000000a";

/// A capability table with the reference record for [`MODEL`].
pub fn table() -> CapabilityTable {
    CapabilityTable::new().with(MODEL, Capability::reference())
}

/// A provider that plays `script`, one answer per request.
pub fn provider(script: Vec<Scripted>) -> CompatibleProvider<ScriptedTransport> {
    CompatibleProvider::new(
        ScriptedTransport::new(script),
        "https://example/v1",
        table(),
    )
}

/// A ledger over a pool of `credits` credits of `tokens_per_credit` weighted
/// tokens.
pub fn ledger(credits: u64, tokens_per_credit: u64) -> Result<Ledger, Box<dyn std::error::Error>> {
    Ok(Ledger::new(PoolConfig::new(credits, tokens_per_credit)?))
}

/// The attribution every run in these tests spends under.
pub fn who() -> Result<Attribution, Box<dyn std::error::Error>> {
    Ok(Attribution::new(SessionId::parse(SESSION)?, "implementer")?)
}

// ---------------------------------------------------------------- SSE bodies

/// A data chunk carrying text.
pub fn text_chunk(fragment: &str) -> String {
    format!("data: {{\"choices\":[{{\"delta\":{{\"content\":\"{fragment}\"}}}}]}}\n\n")
}

/// A data chunk that closes the turn with a reason.
pub fn finish_chunk(reason: &str) -> String {
    format!("data: {{\"choices\":[{{\"delta\":{{}},\"finish_reason\":\"{reason}\"}}]}}\n\n")
}

/// The stream's own terminator.
pub fn done() -> String {
    String::from("data: [DONE]\n\n")
}

/// A turn in which the model asks for tools.
///
/// Each call is `(id, name, arguments)`.
pub fn tool_turn(calls: &[(&str, &str, &str)]) -> String {
    let mut body = String::new();
    for (index, (id, name, arguments)) in calls.iter().enumerate() {
        let _ = write!(
            body,
            "data: {{\"choices\":[{{\"delta\":{{\"tool_calls\":[{{\"index\":{index},\
             \"id\":\"{id}\",\"function\":{{\"name\":\"{name}\",\"arguments\":{}}}}}]}}}}]}}\n\n",
            json_string(arguments)
        );
    }
    body.push_str(&finish_chunk("tool_calls"));
    body.push_str(&done());
    body
}

/// A JSON string literal, escaped enough for the argument blobs these tests
/// write.
fn json_string(text: &str) -> String {
    let escaped = text.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{escaped}\"")
}

// ------------------------------------------------------- the cancelling body

/// What a [`CancellingTransport`] recorded.
#[derive(Clone, Debug, Default)]
pub struct Recorded {
    /// How many reads the body was asked for.
    pub reads: Arc<AtomicUsize>,
    /// How many pieces the body actually handed over.
    pub delivered: Arc<AtomicUsize>,
    /// Whether the body was dropped, which is what closes a real socket.
    pub closed: Arc<AtomicBool>,
    /// How many requests the transport was sent.
    pub sends: Arc<AtomicUsize>,
}

impl Recorded {
    fn new() -> Self {
        Self::default()
    }

    /// How many reads were asked for.
    pub fn reads(&self) -> usize {
        self.reads.load(Ordering::SeqCst)
    }

    /// How many pieces were handed over.
    pub fn delivered(&self) -> usize {
        self.delivered.load(Ordering::SeqCst)
    }

    /// Whether the body was dropped.
    pub fn closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    /// How many requests the transport was sent.
    pub fn sends(&self) -> usize {
        self.sends.load(Ordering::SeqCst)
    }
}

/// A transport whose body cancels the run part way through and records what it
/// was asked to do.
///
/// The cancel fires at the start of read number `cancel_at_read`, so the piece
/// that read returns arrives *after* the token is set: the loop consumes one
/// more frame and then must observe the cancel. The pieces after that are never
/// read, and the body is dropped - which is what "the transport was told" means
/// for a blocking reader.
pub struct CancellingTransport {
    pieces: Mutex<Vec<Vec<u8>>>,
    cancel: Cancel,
    cancel_at_read: usize,
    recorded: Recorded,
}

impl CancellingTransport {
    /// A transport over `body`, split into one piece per SSE event, that cancels
    /// at the start of read number `cancel_at_read` (counting from zero).
    pub fn new(body: &str, cancel: Cancel, cancel_at_read: usize) -> Self {
        let pieces = body
            .split_inclusive("\n\n")
            .map(|piece| piece.as_bytes().to_vec())
            .collect();
        Self {
            pieces: Mutex::new(pieces),
            cancel,
            cancel_at_read,
            recorded: Recorded::new(),
        }
    }

    /// What it recorded.
    pub fn recorded(&self) -> Recorded {
        self.recorded.clone()
    }
}

impl Transport for CancellingTransport {
    fn send(&self, _request: HttpRequest) -> Result<Response, Error> {
        self.recorded.sends.fetch_add(1, Ordering::SeqCst);
        let pieces = match self.pieces.lock() {
            Ok(mut pieces) => std::mem::take(&mut *pieces),
            Err(poisoned) => std::mem::take(&mut *poisoned.into_inner()),
        };
        let reader = CancellingReader {
            pieces: pieces.into(),
            offset: 0,
            cancel: self.cancel.clone(),
            cancel_at_read: self.cancel_at_read,
            recorded: self.recorded.clone(),
        };
        Ok(Response::new(200, Vec::new(), Box::new(reader)))
    }
}

/// The body of a [`CancellingTransport`].
struct CancellingReader {
    pieces: VecDeque<Vec<u8>>,
    offset: usize,
    cancel: Cancel,
    cancel_at_read: usize,
    recorded: Recorded,
}

impl Read for CancellingReader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let index = self.recorded.reads.fetch_add(1, Ordering::SeqCst);
        if index >= self.cancel_at_read {
            self.cancel.cancel();
        }
        loop {
            let Some(piece) = self.pieces.front() else {
                return Ok(0);
            };
            let remaining = piece.len().saturating_sub(self.offset);
            if remaining == 0 {
                self.pieces.pop_front();
                self.offset = 0;
                continue;
            }
            let take = remaining.min(buffer.len());
            if take == 0 {
                return Ok(0);
            }
            buffer[..take].copy_from_slice(&piece[self.offset..self.offset + take]);
            self.offset += take;
            if self.offset == piece.len() {
                self.pieces.pop_front();
                self.offset = 0;
            }
            self.recorded.delivered.fetch_add(1, Ordering::SeqCst);
            return Ok(take);
        }
    }
}

impl Drop for CancellingReader {
    fn drop(&mut self) {
        self.recorded.closed.store(true, Ordering::SeqCst);
    }
}
