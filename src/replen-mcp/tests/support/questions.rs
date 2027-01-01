// SPDX-License-Identifier: MIT OR Apache-2.0
//! Reading the questions a recording gate was asked.

use std::sync::{Arc, Mutex};

use replen_base::replen_mcp::Call;

/// The questions a gate was asked, cloned out of the log.
///
/// # Errors
///
/// Returns a reason when the log's mutex is poisoned.
pub fn questions(seen: &Arc<Mutex<Vec<Call>>>) -> Result<Vec<Call>, Box<dyn std::error::Error>> {
    let guard = seen
        .lock()
        .map_err(|error| format!("the question log is poisoned: {error}"))?;
    Ok(guard.clone())
}
