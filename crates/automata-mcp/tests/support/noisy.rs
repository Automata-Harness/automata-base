// SPDX-License-Identifier: MIT OR Apache-2.0
//! A stand-in server that writes one stderr banner before serving.

use std::fs;
use std::path::PathBuf;

use crate::fixture::{Fixture, stand_in_server};
use serde_json::Value;

/// A stand-in server that writes one line to stderr before it serves.
///
/// # Errors
///
/// Returns the operating system's reason when a file cannot be written.
pub fn noisy_server(
    fixture: &Fixture,
    tools: &Value,
    banner: &str,
) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let server = stand_in_server(fixture, tools)?;
    let path = fixture.join("noisy.py");
    fs::write(
        &path,
        format!(
            "import runpy\nimport sys\nsys.stderr.write({banner:?} + \"\\n\")\nsys.stderr.flush()\nrunpy.run_path({server:?}, run_name=\"__main__\")\n",
            server = server.to_string_lossy(),
        ),
    )?;
    Ok(path)
}
