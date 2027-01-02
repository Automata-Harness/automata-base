//! `ai.knowledge` through the generated stub, with and without its budget.
//!
//! The parity test in `replen-knowledge` proves that the handler answers; it cannot
//! prove that a model reaches it, because it never crosses the Python surface.
//! The stub is that surface: `install()` binds `ai.knowledge` from
//! `_stubs.NAMESPACES`, and `knowledge.py` is the module it binds. A call
//! written the way a cell writes it is therefore the only proof that the
//! capability is *installable* rather than merely declared.
//!
//! The optional budget is the shape `R2.10` fixed. The generator used to write
//! every declared parameter into the call, so `ai.knowledge.symbol_search(
//! query=...)` arrived as `{"query": ..., "budget_tokens": null}` and
//! `ValueKind::Integer` refused it. Both forms run here, as two cells, so the
//! status that broke is named rather than inferred.
//!
//! The whole route is the real one: `python3 -m replen_runtime`, a cell, a `call`
//! frame, `Bridge::call`, `CapabilityRegistry::invoke`, the handler, and the
//! answer back in the cell.

#[path = "support/knowledge.rs"]
mod support;

use replen_base::replen_bridge::Bridge;
use replen_base::replen_bridge::capabilities::stub_bridge;
use replen_base::replen_graph::{
    FileSpec, Graph, ProjectKey, ProjectSpec, Range, Snapshot, SymbolDraft, SymbolKind,
};
use replen_base::replen_kernel::Kernel;
use replen_base::replen_kernel::deadline::Deadline;
use replen_base::replen_kernel::protocol::CellStatus;
use replen_base::replen_knowledge::tools::{self, Knowledge};

use support::{Fixture, TEST_TIMEOUT, kernel, stdout_of};

/// The workspace the calls read: one project, one file, one symbol.
///
/// It is built here rather than borrowed from `replen-knowledge`'s own test
/// fixture, which is `cfg(test)` and crate-private: a fixture another crate
/// cannot see is not a fixture this test can share. The rows are the smallest
/// that make `symbol_search` answer with something, so an `Ok` from an empty
/// answer cannot stand in for an `Ok` from an answered one.
fn workspace(fixture: &Fixture) -> Result<Knowledge, Box<dyn std::error::Error>> {
    let project = ProjectKey::parse("core")?;
    let mut batch = Snapshot::new();
    batch.project(ProjectSpec::new(project.clone(), "Core", "core")?);
    batch.file(FileSpec::new(&project, "src/store.rs", "rust", "hash")?);
    batch.symbol(SymbolDraft::new(
        &project,
        "src/store.rs#Store::open",
        "Store::open",
        SymbolKind::Method,
        "src/store.rs",
        Range::new(10, 0, 14, 1)?,
    )?)?;
    let mut graph = Graph::open_in(fixture.path())?;
    graph.write(&batch)?;
    // The writer is closed before anything reads: a WAL reader would work
    // beside it, but a test that leaves a write lock open invites the flake it
    // cannot see.
    drop(graph);
    Ok(Knowledge::open(fixture.path())?)
}

/// The bridge the kernel answers through: the stub table, with the workspace.
fn bridge(knowledge: &Knowledge) -> Result<Bridge, Box<dyn std::error::Error>> {
    Ok(stub_bridge(|bridge| tools::declare(bridge, knowledge))?)
}

/// Run one cell through the fixture's bridge.
fn cell(
    kernel: &mut Kernel,
    bridge: &mut Bridge,
    code: &str,
) -> Result<replen_base::replen_kernel::CellOutcome, Box<dyn std::error::Error>> {
    Ok(kernel.execute_with(code, Deadline::after(TEST_TIMEOUT), bridge)?)
}

/// The suite as one test, because an evidence command may select by name.
///
/// `cargo test -p replen-bridge -- knowledge_stub` is a *name* filter: without a
/// test carrying this name the command matches nothing and exits 0, which is the
/// vacuous pass the evidence contract forbids. The individual cases below stay
/// their own tests and this driver runs them all.
#[test]
fn knowledge_stub() -> Result<(), Box<dyn std::error::Error>> {
    the_generated_knowledge_stub_is_the_installed_namespace()?;
    the_generated_knowledge_stub_reaches_the_bridge_without_a_budget()?;
    the_generated_knowledge_stub_reaches_the_bridge_with_a_budget()?;
    Ok(())
}

#[test]
fn the_generated_knowledge_stub_is_the_installed_namespace()
-> Result<(), Box<dyn std::error::Error>> {
    // `_Dynamic` is what a namespace resolves for a member no stub covers; the
    // generated module binds a function with a docstring and type hints. The
    // type is the difference between "declared and reachable" and "installable",
    // and it is the half a Python module that was hand-written cannot buy,
    // because `install()` reads `_stubs.NAMESPACES` and nothing else.
    let fixture = Fixture::new("bridge-knowledge-installed")?;
    let knowledge = workspace(&fixture)?;
    let mut bridge = bridge(&knowledge)?;
    let mut kernel = kernel(&fixture, "out")?;
    let outcome = cell(
        &mut kernel,
        &mut bridge,
        "print(type(ai.knowledge.symbol_search).__name__)\n\
         print(bool(ai.knowledge.symbol_search.__doc__))\n",
    )?;
    assert_eq!(outcome.status, CellStatus::Ok, "{:?}", outcome.error);
    assert_eq!(
        stdout_of(&outcome)?,
        "function\nTrue\n",
        "`ai.knowledge` is the dynamic fallback, not the generated module"
    );
    assert_eq!(outcome.calls, 0, "reading the attribute made no call");
    drop(kernel);
    fixture.close()?;
    Ok(())
}

#[test]
fn the_generated_knowledge_stub_reaches_the_bridge_without_a_budget()
-> Result<(), Box<dyn std::error::Error>> {
    // The documented no-argument form sends `{"query": ...}`, not
    // `{"query": ..., "budget_tokens": None}`: the key is absent, the handler
    // applies `DEFAULT_BUDGET_TOKENS`, and the answer carries the row.
    let fixture = Fixture::new("bridge-knowledge-plain")?;
    let knowledge = workspace(&fixture)?;
    let mut bridge = bridge(&knowledge)?;
    let mut kernel = kernel(&fixture, "out")?;
    let outcome = cell(
        &mut kernel,
        &mut bridge,
        "found = ai.knowledge.symbol_search(query='open')\n\
         print(found['envelope']['budget'])\n\
         print(found['envelope']['returned'])\n\
         print(found['items'][0]['human_key'])\n",
    )?;
    assert_eq!(outcome.status, CellStatus::Ok, "{:?}", outcome.error);
    assert_eq!(
        stdout_of(&outcome)?,
        format!(
            "{}\n1\nStore::open\n",
            replen_base::replen_knowledge::tools::DEFAULT_BUDGET_TOKENS
        ),
        "the stub reached the handler without the optional key"
    );
    assert_eq!(outcome.calls, 1, "one call, one answer, one door");
    drop(kernel);
    fixture.close()?;
    Ok(())
}

#[test]
fn the_generated_knowledge_stub_reaches_the_bridge_with_a_budget()
-> Result<(), Box<dyn std::error::Error>> {
    // The other half: the same stub splices `budget_tokens` in only when it is
    // not None, so the number the cell wrote is the number the envelope carries.
    // A stub that always sent the key would be refused `tool.invalid_argument`
    // on the first cell above; one that never sent it would answer the default
    // here.
    let fixture = Fixture::new("bridge-knowledge-budget")?;
    let knowledge = workspace(&fixture)?;
    let mut bridge = bridge(&knowledge)?;
    let mut kernel = kernel(&fixture, "out")?;
    let outcome = cell(
        &mut kernel,
        &mut bridge,
        "found = ai.knowledge.symbol_search(query='open', budget_tokens=200)\n\
         print(found['envelope']['budget'])\n\
         print(found['envelope']['returned'])\n\
         print(found['items'][0]['human_key'])\n",
    )?;
    assert_eq!(outcome.status, CellStatus::Ok, "{:?}", outcome.error);
    assert_eq!(
        stdout_of(&outcome)?,
        "200\n1\nStore::open\n",
        "the stub dropped the budget the cell did pass"
    );
    assert_eq!(outcome.calls, 1, "one call, one answer, one door");
    drop(kernel);
    fixture.close()?;
    Ok(())
}
