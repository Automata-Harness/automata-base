//! Shared wiring for the routing integration tests.
//!
//! Not a test crate of its own: `tests/support/mod.rs` is compiled into each
//! file that says `mod support;`, so a helper here is used by some of them and
//! not by others. The `dead_code` allow is for that, and it is the only
//! allowance in this crate's tests.
//!
//! Everything here is a double: a scripted transport that plays a recorded
//! answer, a transport whose connection drops part way through a stream, and the
//! builders that produce the bodies. No socket, no clock, no host state, and no
//! test reaches a real provider.
//!
//! The catalogue every test starts from is the owner's rule in data form -
//! `synthetic` approved first, `refuseless` second, nothing else - because the
//! property under test is that the rule survives a 429 and a dropped connection.

#![allow(dead_code)]

use std::collections::BTreeMap;
use std::io::{self, Read};
use std::sync::atomic::{AtomicUsize, Ordering};

use automata_budget::{Attribution, Ledger, PoolConfig};
use automata_config::CostTier;
use automata_core::SessionId;
use automata_provider::{
    Capability, CapabilityTable, CompatibleProvider, Error, HttpRequest, Response, Scripted,
    ScriptedTransport, Transport,
};
use automata_routing::{Catalog, Entry};

/// The session every test attributes its spend to.
pub const SESSION: &str = "sess_0000000000000000000000000a";

/// The approved default's provider.
pub const FIRST: &str = "synthetic";

/// The approved fallback's provider.
pub const SECOND: &str = "refuseless";

/// The model the first provider is asked for.
pub const FIRST_MODEL: &str = "fixture-primary";

/// The model the second provider is asked for.
pub const SECOND_MODEL: &str = "fixture-fallback";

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

/// A complete answer with no usage reported.
pub fn answer(text: &str) -> String {
    format!("{}{}{}", text_chunk(text), finish_chunk("stop"), done())
}

// --------------------------------------------------------------- the catalog

/// An entry for a model on `provider`, good for everything a test asks.
pub fn entry(provider: &str, model: &str) -> Result<Entry, Box<dyn std::error::Error>> {
    Ok(Entry::new(
        model,
        automata_routing::ModelFacts {
            provider: provider.to_owned(),
            model: model.to_owned(),
            context: 200_000,
            cost: CostTier::Standard,
            languages: vec![String::from("rust")],
            vision: true,
            max_size: 6,
        },
    )?)
}

/// The owner's rule as a catalogue: `synthetic` first, `refuseless` second, and
/// one role that may use both.
pub fn catalog() -> Result<Catalog, Box<dyn std::error::Error>> {
    let mut models = BTreeMap::new();
    models.insert(String::from(FIRST_MODEL), entry(FIRST, FIRST_MODEL)?);
    models.insert(String::from(SECOND_MODEL), entry(SECOND, SECOND_MODEL)?);
    let mut roles = BTreeMap::new();
    roles.insert(
        String::from("implementation"),
        vec![String::from(FIRST_MODEL), String::from(SECOND_MODEL)],
    );
    Ok(Catalog::new(
        vec![String::from(FIRST), String::from(SECOND)],
        roles,
        models,
    ))
}
