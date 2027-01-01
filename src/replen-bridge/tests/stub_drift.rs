//! The Python stubs against the Rust schema: drift is a red test, not a review.
//!
//! The stubs in `python/replen_runtime/ai/` are generated from the capability schema
//! by `replen_base::replen_bridge::stub`. A generator nobody checks is a generator that is run
//! once and then edited around, so this file regenerates everything and compares
//! the bytes: a capability added to the host without regenerating its stub is a
//! failure here, and so is a stub edited by hand.
//!
//! [`the_drift_check_notices_a_capability_that_was_never_regenerated`] is the
//! test of the test: it generates a stub set from a bridge with one extra
//! capability and asserts the committed bytes differ, so a drift check that had
//! quietly stopped comparing anything would fail here rather than pass everywhere.

#[path = "support/stub_drift.rs"]
mod support;

use std::fs;
use std::path::PathBuf;

use replen_base::replen_bridge::capabilities::stub_bridge;
use replen_base::replen_bridge::stub;
use replen_base::replen_bridge::{Bridge, CapabilitySchema, NativeHandler, ValueKind};
use replen_base::replen_kernel::capability::CallContext;
use replen_base::replen_kernel::capability::Determinism;
use replen_base::replen_kernel::protocol::CallEvent;
use replen_base::replen_knowledge::tools::{self, Knowledge};
use replen_base::replen_research::Research;
use replen_base::replen_research::tools as research;
use serde_json::{Value, json};

use support::Fixture;

/// The `ai` package the stubs are written into.
fn package() -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-bridge"))
        .join("..")
        .join("..")
        .join("python")
        .join("replen_runtime")
        .join("ai")
}

fn echo_handler() -> NativeHandler {
    Box::new(
        |arguments: &Value,
         _context: &CallContext|
         -> Result<Value, replen_base::replen_bridge::ErrorEnvelope> {
            Ok(arguments.clone())
        },
    )
}

/// The table the stubs are generated from: this crate's defaults, plus the
/// `ai.knowledge` namespace `replen-knowledge` owns.
///
/// The generator composes the same table, which is the whole point: the
/// committed module and the schema it is compared against are one declaration.
/// The `Knowledge` is opened over this crate's directory and never called - only
/// the schema table is read - and `Knowledge::open` reads no file at
/// construction.
fn table() -> Result<Bridge, Box<dyn std::error::Error>> {
    let knowledge = Knowledge::open(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-bridge"))?;
    let research_surface =
        Research::declared(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-bridge"))?;
    Ok(stub_bridge(|bridge| {
        tools::declare(bridge, &knowledge)?;
        research::declare(bridge, &research_surface)
    })?)
}

/// Every capability the generated table declares documents itself.
#[test]
fn every_generated_capability_documents_itself() -> Result<(), Box<dyn std::error::Error>> {
    let bridge = table()?;
    let violations: Vec<String> = bridge
        .schemas()
        .flat_map(replen_base::replen_bridge::schema::documentation_violations)
        .collect();
    assert!(
        violations.is_empty(),
        "generated capability documentation gaps:\n{}",
        violations.join("\n")
    );
    Ok(())
}

/// A bridge with one extra capability, to prove the drift check compares.
fn extended() -> Result<Bridge, Box<dyn std::error::Error>> {
    let mut bridge = table()?;
    let schema = CapabilitySchema::new("fs.read", Determinism::Deterministic, "Read a file.")?
        .described("Reads a file from the workspace.")
        .parameter("path", ValueKind::String, "The file.")?
        .optional_parameter("limit", ValueKind::Integer, "The most bytes.")?
        .returns("dict", "`text` and `bytes`.");
    bridge.declare(schema, echo_handler())?;
    Ok(bridge)
}

/// The generated files, read from the tree, by path.
fn committed() -> Result<Vec<(PathBuf, String)>, Box<dyn std::error::Error>> {
    let root = package();
    let mut files = Vec::new();
    for entry in fs::read_dir(&root)? {
        let path = entry?.path();
        if path.extension().is_some_and(|extension| extension == "py") {
            files.push((path.clone(), fs::read_to_string(&path)?));
        }
    }
    files.sort();
    Ok(files)
}

#[test]
fn the_generated_stubs_match_the_declared_schema() -> Result<(), Box<dyn std::error::Error>> {
    let bridge = table()?;
    let root = package();
    let generated = stub::generated(&bridge);
    assert!(
        !generated.is_empty(),
        "the generator produced nothing, so this test proves nothing"
    );
    for file in &generated {
        let path = root.join(&file.path);
        let committed = fs::read_to_string(&path).map_err(|error| {
            format!(
                "{} is missing ({error}); run \
                 `cargo run -p replen-bridge --example generate_stubs`",
                path.display()
            )
        })?;
        assert_eq!(
            committed,
            file.contents,
            "{} is stale; run `cargo run -p replen-bridge --example generate_stubs`",
            path.display()
        );
    }
    Ok(())
}

#[test]
fn a_stub_module_the_generator_no_longer_produces_is_a_red_test()
-> Result<(), Box<dyn std::error::Error>> {
    // The other direction: a namespace removed from the schema leaves a file
    // behind, and a file nobody generates is a module a model can still call
    // that the host will refuse. Every generated module is one the generator
    // names, and the hand-written modules are the ones with no generated header.
    let bridge = table()?;
    let produced: Vec<String> = stub::generated(&bridge)
        .iter()
        .map(|file| {
            file.path
                .file_name()
                .map_or_default(|name| name.to_string_lossy().into_owned())
        })
        .collect();
    for (path, contents) in committed()? {
        if contents.contains("Generated by `cargo run -p replen-bridge --example generate_stubs`") {
            let name = path
                .file_name()
                .map_or_default(|name| name.to_string_lossy().into_owned());
            assert!(
                produced.contains(&name),
                "{} carries the generated header and the generator does not produce it",
                path.display()
            );
        }
    }
    Ok(())
}

#[test]
fn the_drift_check_notices_a_capability_that_was_never_regenerated()
-> Result<(), Box<dyn std::error::Error>> {
    // The test of the test: with one more capability declared, the generated
    // bytes are not the committed bytes. If this ever passes, the comparison
    // above has stopped comparing.
    let bridge = extended()?;
    let root = package();
    let generated = stub::generated(&bridge);
    let mut differed = false;
    for file in &generated {
        let path = root.join(&file.path);
        let Ok(committed) = fs::read_to_string(&path) else {
            differed = true;
            continue;
        };
        if committed != file.contents {
            differed = true;
        }
    }
    assert!(
        differed,
        "a declared capability that was never regenerated did not change the stubs"
    );
    // And the extra capability is in the manifest the index would carry.
    let index = stub::generated(&bridge)
        .into_iter()
        .find(|file| file.path.as_os_str() == "_stubs.py")
        .ok_or("the generator wrote no index")?;
    assert!(
        index.contents.contains("\"fs.read\": {"),
        "{}",
        index.contents
    );
    assert!(
        index
            .contents
            .contains("from replen_runtime.ai import fs as fs")
    );
    Ok(())
}

#[test]
fn the_manifest_carries_every_declared_capability() -> Result<(), Box<dyn std::error::Error>> {
    // What the Python suite compares the stubs against: one entry per capability,
    // with the determinism and the summary the host declares.
    let bridge = table()?;
    let index = stub::generated(&bridge)
        .into_iter()
        .find(|file| file.path.as_os_str() == "_stubs.py")
        .ok_or("the generator wrote no index")?;
    for schema in bridge.schemas() {
        assert!(
            index.contents.contains(&format!("\"{}\": {{", schema.name)),
            "the manifest has no entry for `{}`",
            schema.name
        );
        assert!(
            index.contents.contains(&format!(
                "\"determinism\": \"{}\"",
                schema.determinism.as_str()
            )),
            "the manifest does not carry `{}`'s determinism",
            schema.name
        );
    }
    // The count comes from the descriptor table, so a correctly declared
    // capability is a regeneration, not a red test on a stale literal.
    // The manifest side is counted rather than assumed: one `determinism` row
    // per capability, no more and no fewer.
    let declared = bridge.schemas().count();
    assert!(declared > 0, "the bridge declared no capability to carry");
    let entries = index.contents.matches("\"determinism\": \"").count();
    assert_eq!(
        entries, declared,
        "the manifest carries {entries} entries for {declared} declared capabilities"
    );
    Ok(())
}

#[test]
fn the_stub_table_is_the_default_table_plus_the_foreign_namespaces()
-> Result<(), Box<dyn std::error::Error>> {
    // "Declared once", as a count and as a set. The default table is this
    // crate's four; `ai.knowledge`'s thirteen schemas and `ai.research`'s four
    // are read from the crates that own them, so a second declaration of them
    // here would be a count this sum does not reach or a schema this loop
    // cannot find.
    let defaults = Bridge::new()?.schemas().count();
    let knowledge = tools::schemas()?;
    let research_schemas = research::schemas()?;
    let bridge = table()?;
    assert_eq!(
        bridge.schemas().count(),
        defaults + knowledge.len() + research_schemas.len(),
        "the stub table is not the default table plus the foreign namespaces"
    );
    for schema in knowledge.iter().chain(&research_schemas) {
        assert!(
            bridge.schemas().any(|declared| declared == schema),
            "`{}` is not in the stub table",
            schema.name
        );
    }
    // And each generated module covers every one of its namespace's
    // capabilities, which is what makes the committed file the stub of this
    // table rather than a list of four and a leftover.
    let generated = stub::generated(&bridge);
    for (namespace, schemas) in [("knowledge", &knowledge), ("research", &research_schemas)] {
        let module = generated
            .iter()
            .find(|file| file.path == format!("{namespace}.py"))
            .ok_or_else(|| format!("the generator wrote no `{namespace}` module"))?;
        for schema in schemas {
            assert!(
                module
                    .contents
                    .contains(&format!("def {}(", schema.member())),
                "`{}` has no generated stub",
                schema.name
            );
        }
    }
    Ok(())
}

#[test]
fn a_stub_body_is_one_bridge_call_through_the_generated_module()
-> Result<(), Box<dyn std::error::Error>> {
    // The shape the Python suite also asserts, checked here so a change to the
    // generator cannot quietly produce a stub that computes something locally.
    let bridge = table()?;
    for file in stub::generated(&bridge) {
        if file.path.as_os_str() == "_stubs.py" {
            continue;
        }
        for line in file.contents.lines() {
            if line.trim_start().starts_with("return ") {
                assert!(
                    line.contains("_call(\""),
                    "{}: `{line}` is not a bridge call",
                    file.path.display()
                );
            }
        }
    }
    Ok(())
}

#[test]
fn a_bridge_with_a_duplicate_capability_is_refused() -> Result<(), Box<dyn std::error::Error>> {
    let mut bridge = Bridge::new()?;
    let again = CapabilitySchema::new(
        "capability.list",
        Determinism::Deterministic,
        "Declared twice.",
    )?;
    assert!(bridge.declare(again, echo_handler()).is_err());
    Ok(())
}

#[test]
fn the_built_in_catalog_lists_itself() -> Result<(), Box<dyn std::error::Error>> {
    // The catalog is a capability like any other: it goes through the registry,
    // which is why this test can call it without a kernel at all.
    //
    // The bridge is `Bridge::new()`, not `table()`: `ai.knowledge` is declared
    // by `replen-knowledge` on a bridge that has a workspace, so it is not part of
    // the default table and must not appear in a catalog this host publishes
    // with no workspace handle. `the_stub_table_is_the_default_table_plus_the_
    // foreign_namespace` is the other half: what the stubs cover is that table
    // plus the owned namespace.
    let fixture = Fixture::new("catalog")?;
    let mut bridge = Bridge::new()?;
    let call = CallEvent {
        id: replen_base::replen_kernel::protocol::CellId::new("cell-1")?,
        call: replen_base::replen_kernel::protocol::CallId::new("call-1")?,
        capability: "capability.list".to_owned(),
        arguments: json!({}),
        background: false,
    };
    let context = CallContext::new(
        replen_base::replen_kernel::protocol::CellId::new("cell-1")?,
        replen_base::replen_kernel::deadline::Deadline::after(support::TEST_TIMEOUT),
        std::sync::Arc::new(replen_base::replen_kernel::capability::CallCancels::new()),
    );
    let declared = bridge.schemas().count();
    let value = bridge.call(&call, &context)?;
    // The count comes from the table; the names below are the claim, because a
    // count alone cannot say which capability joined.
    assert_eq!(value["count"], declared, "{value}");
    let names: Vec<&str> = value["capabilities"]
        .as_array()
        .ok_or("the catalog is a list")?
        .iter()
        .filter_map(|entry| entry["name"].as_str())
        .collect();
    assert_eq!(
        names,
        [
            "capability.describe",
            "capability.list",
            "error.catalog",
            "labels.suggest"
        ]
    );
    fixture.close()?;
    Ok(())
}
