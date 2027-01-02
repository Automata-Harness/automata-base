// SPDX-License-Identifier: MIT OR Apache-2.0
//! Graph-level helpers shared by the resolution tests that build edges.

use std::error::Error;

use replen_base::replen_graph::{Edge, EdgeKind, ProjectKey, Range, SymbolKind};
use replen_base::replen_resolve::{Definition, Reference};

/// A function named `qualified` declared in `file` at `line`.
pub fn definition(
    project: &ProjectKey,
    file: &str,
    qualified: &str,
    line: u32,
) -> Result<Definition, Box<dyn Error>> {
    let key = replen_base::replen_graph::local_key(file, qualified);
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
