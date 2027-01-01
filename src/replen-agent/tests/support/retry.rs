// SPDX-License-Identifier: MIT OR Apache-2.0
//! Tailored support for the `retry` tests.

use replen_base::replen_budget::{Attribution, Ledger, PoolConfig};
use replen_base::replen_core::SessionId;
use replen_base::replen_provider::{Capability, CapabilityTable};

/// The model every test registers.
pub const MODEL: &str = "fixture-model";

/// The session every test attributes its spend to.
pub const SESSION: &str = "sess_0000000000000000000000000a";

/// A capability table with the reference record for [`MODEL`].
pub fn table() -> CapabilityTable {
    CapabilityTable::new().with(MODEL, Capability::reference())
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

/// A data chunk the provider failed on.
pub fn error_chunk(message: &str) -> String {
    format!("data: {{\"error\":{{\"message\":\"{message}\"}}}}\n\n")
}

/// The stream's own terminator.
pub fn done() -> String {
    String::from("data: [DONE]\n\n")
}

/// A complete answer.
pub fn answer(text: &str) -> String {
    format!("{}{}{}", text_chunk(text), finish_chunk("stop"), done())
}

/// A complete answer that carries usage as well.
pub fn answer_with_usage(text: &str, input: u64, output: u64) -> String {
    format!(
        "{}{}{}{}",
        text_chunk(text),
        usage_chunk(input, output),
        finish_chunk("stop"),
        done()
    )
}
