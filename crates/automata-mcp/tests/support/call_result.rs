// SPDX-License-Identifier: MIT OR Apache-2.0
//! The canned tools/call result.

use serde_json::{Value, json};

/// A `tools/call` result.
pub fn call_result() -> Value {
    json!({"content": [{"type": "text", "text": "ok"}], "isError": false})
}
