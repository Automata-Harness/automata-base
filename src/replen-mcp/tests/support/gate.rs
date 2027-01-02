// SPDX-License-Identifier: MIT OR Apache-2.0
//! A gate that records every permission question.

use std::sync::{Arc, Mutex};

use replen_base::replen_mcp::{Call, Gate, Verdict};

/// A gate that answers the same verdict every time and records the questions.
pub struct RecorderGate {
    verdict: Verdict,
    seen: Arc<Mutex<Vec<Call>>>,
}

impl RecorderGate {
    /// A recording gate.
    pub fn pair(verdict: Verdict) -> (Arc<Self>, Arc<Mutex<Vec<Call>>>) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let gate = Arc::new(Self {
            verdict,
            seen: Arc::clone(&seen),
        });
        (gate, seen)
    }
}

impl Gate for RecorderGate {
    fn decide(&self, call: &Call) -> Verdict {
        if let Ok(mut seen) = self.seen.lock() {
            seen.push(call.clone());
        }
        self.verdict
    }
}
