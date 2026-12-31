//! Internal Rust bindings for Python REPL modules.
//!
//! Public callers see Python modules with typed Python entrypoints. A module
//! may optionally import this extension as an internal implementation detail,
//! without changing its public Python API.

use pyo3::prelude::*;

/// Echo text through Rust with a deterministic prefix.
#[pyfunction]
fn echo(text: &str) -> String {
    format!("echo:{text}")
}

/// Add two integers in Rust.
#[pyfunction]
const fn add(left: i64, right: i64) -> i64 {
    left + right
}

#[pymodule]
fn automata_native(module: &Bound<'_, PyModule>) -> PyResult<()> {
    module.add_function(wrap_pyfunction!(echo, module)?)?;
    module.add_function(wrap_pyfunction!(add, module)?)?;
    Ok(())
}
