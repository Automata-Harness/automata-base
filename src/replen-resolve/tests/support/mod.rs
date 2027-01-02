//! Shared helpers for the resolution tests.
//!
//! Every project, path, name and line here is fixed, and nothing reads a clock
//! or a temporary directory: resolution is a pure function over these values,
//! and a fixture that moved between runs would make the determinism test
//! meaningless.

use std::error::Error;

use replen_base::replen_graph::ProjectKey;

/// A project key, or a parse error.
///
/// # Errors
///
/// Returns the parse refusal from [`ProjectKey::parse`].
pub fn project(id: &str) -> Result<ProjectKey, Box<dyn Error>> {
    Ok(ProjectKey::parse(id)?)
}
