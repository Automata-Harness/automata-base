//! Regenerate the Python stubs from the Rust schema.
//!
//! `cargo run -p replen-bridge --example generate_stubs` writes
//! `python/replen_runtime/ai/<namespace>.py` and `_stubs.py` from
//! [`replen_base::replen_bridge::Bridge`]'s own declaration. It is a step a person runs and a
//! test that checks: `crates/replen-bridge/tests/stub_drift.rs` calls the same
//! generator and compares the bytes, so running this is how you *fix* a red
//! drift test and never how you avoid one.
//!
//! # Why the table is composed here
//!
//! `ai.knowledge` is `replen-knowledge`'s namespace, and it is declared on a bridge
//! that has a workspace. This crate cannot declare it itself without a
//! dependency cycle, so the composition goes through
//! [`replen_base::replen_bridge::capabilities::stub_bridge`]: the default table plus the
//! namespace's own `tools::declare`. The drift test composes the same table, so
//! a stub generated here and a schema compared there cannot disagree.
//!
//! The `Knowledge` the handlers close over is never called - the generator only
//! reads the schema table - and it is opened over this crate's directory because
//! that is a root that exists whether or not the command is run from a
//! workspace. It reads nothing at construction: `Knowledge::open` resolves the
//! root and builds an empty policy.

use std::fs;
use std::path::PathBuf;

use replen_base::replen_bridge::capabilities::stub_bridge;
use replen_base::replen_bridge::stub;
use replen_base::replen_knowledge::tools::{self, Knowledge};
use replen_base::replen_research::Research;
use replen_base::replen_research::tools as research;

/// The bridge the stubs are generated from, with every owned namespace on it.
fn table() -> Result<replen_base::replen_bridge::Bridge, Box<dyn std::error::Error>> {
    let knowledge = Knowledge::open(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-bridge"))?;
    let research_surface =
        Research::declared(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-bridge"))?;
    Ok(stub_bridge(|bridge| {
        tools::declare(bridge, &knowledge)?;
        research::declare(bridge, &research_surface)
    })?)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let bridge = table()?;
    // The package directory, from this crate's own manifest: an example has no
    // other way to know where the checkout is, and a relative path from the
    // working directory would depend on where cargo was run.
    let root = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-bridge"))
        .join("..")
        .join("..")
        .join("python")
        .join("replen_runtime")
        .join("ai");
    for file in stub::generated(&bridge) {
        let path = root.join(&file.path);
        fs::write(&path, &file.contents)?;
        println!("wrote {}", path.display());
    }
    Ok(())
}
