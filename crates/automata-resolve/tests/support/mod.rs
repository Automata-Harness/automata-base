//! Shared helpers for the resolution tests.
//!
//! Every project, path, name and line here is fixed, and nothing reads a clock
//! or a temporary directory: resolution is a pure function over these values,
//! and a fixture that moved between runs would make the determinism test
//! meaningless.
//!
//! `dead_code` is allowed because each test file includes this module and uses
//! a different part of it; the crate denies warnings, so the alternative is
//! three near-copies of the same helpers.

#![allow(dead_code)]

use std::error::Error;

use automata_graph::{Edge, EdgeKind, ProjectKey, Range, SymbolKind};
use automata_resolve::{Definition, Reference};

/// A project key, or a parse error.
pub fn project(id: &str) -> Result<ProjectKey, Box<dyn Error>> {
    Ok(ProjectKey::parse(id)?)
}

/// A function named `qualified` declared in `file` at `line`.
pub fn definition(
    project: &ProjectKey,
    file: &str,
    qualified: &str,
    line: u32,
) -> Result<Definition, Box<dyn Error>> {
    let key = automata_graph::local_key(file, qualified);
    Ok(Definition::new(
        project,
        key,
        qualified,
        SymbolKind::Function,
        file,
        Range::point(line, 0),
    )?)
}

/// A reference to `name`, written inside `src` in `file` at `line`.
pub fn reference(
    src: &Definition,
    name: &str,
    file: &str,
    line: u32,
) -> Result<Reference, Box<dyn Error>> {
    Ok(Reference::new(
        src.symbol_ref().clone(),
        name,
        EdgeKind::Calls,
        file,
        line,
    )?)
}

/// One line per edge, in the order given, spelling every field that matters.
///
/// A determinism test compares these strings rather than the edges themselves,
/// because `Edge`'s fields are private and a comparison of values would not
/// print the difference when it failed.
pub fn edge_lines(edges: &[Edge]) -> Vec<String> {
    edges
        .iter()
        .map(|edge| {
            format!(
                "{} -> {} {} {} {} @{}:{}",
                edge.src(),
                edge.dst(),
                edge.kind(),
                edge.confidence(),
                edge.provenance(),
                edge.site().map_or("-", |site| site.file.as_str()),
                edge.site().map_or(0, |site| site.line),
            )
        })
        .collect()
}
