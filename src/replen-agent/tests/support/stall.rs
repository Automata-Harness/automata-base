// SPDX-License-Identifier: MIT OR Apache-2.0
//! Tailored support for the `stall` tests.

use replen_base::replen_budget::{Attribution, Ledger, PoolConfig};
use replen_base::replen_core::SessionId;
use replen_base::replen_provider::{Capability, CapabilityTable};

/// The model every test registers.
pub const MODEL: &str = "fixture-model";

/// The session every test attributes its spend to.
pub const SESSION: &str = "sess_0000000000000000000000000a";

/// A capability table with the reference record for [`MODEL`].
#[must_use]
pub fn table() -> CapabilityTable {
    CapabilityTable::new().with(MODEL, Capability::reference())
}

/// A ledger over a pool of `credits` credits of `tokens_per_credit` weighted
/// tokens.
///
/// # Errors
///
/// Returns an error when the pool configuration is invalid.
pub fn ledger(credits: u64, tokens_per_credit: u64) -> Result<Ledger, Box<dyn std::error::Error>> {
    Ok(Ledger::new(PoolConfig::new(credits, tokens_per_credit)?))
}

/// The attribution every run in these tests spends under.
///
/// # Errors
///
/// Returns an error when the session id cannot be parsed.
pub fn who() -> Result<Attribution, Box<dyn std::error::Error>> {
    Ok(Attribution::new(SessionId::parse(SESSION)?, "implementer")?)
}

// ---------------------------------------------------------------- SSE bodies

/// A data chunk carrying text.
#[must_use]
pub fn text_chunk(fragment: &str) -> String {
    format!("data: {{\"choices\":[{{\"delta\":{{\"content\":\"{fragment}\"}}}}]}}\n\n")
}

/// A data chunk that closes the turn with a reason.
#[must_use]
pub fn finish_chunk(reason: &str) -> String {
    format!("data: {{\"choices\":[{{\"delta\":{{}},\"finish_reason\":\"{reason}\"}}]}}\n\n")
}

/// The stream's own terminator.
#[must_use]
pub fn done() -> String {
    String::from("data: [DONE]\n\n")
}

/// A complete answer.
#[must_use]
pub fn answer(text: &str) -> String {
    format!("{}{}{}", text_chunk(text), finish_chunk("stop"), done())
}
