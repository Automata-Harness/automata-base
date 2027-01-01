//! The test map, proved over the graph's own answer instead of a live index.
//!
//! Every test here hands [`TestMap::of`] one answer in the shape
//! `TestSelection` serialises and asserts what the map says about it. Nothing
//! builds an index or reads a workspace: the selection is the graph's, and this
//! module's whole claim is what it does with one.
//!
//! The tests that carry the item are the ones that distinguish an answer from a
//! hole. A stale index, a missing index and a graph refusal are three
//! `unknown` states, each carrying the sentence that says what to do next, and
//! none of them carries a test list - an empty list would be the claim that
//! nothing runs. `unattributed` is the opposite claim: those tests always run,
//! so a map that dropped them would shorten the loop by hiding the tests the
//! gate cannot do without.

use serde_json::{Value, json};

use replen_base::replen_lsp::test_map::{GraphAnswer, TestMap, TestMapState};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// One test row as the graph serialises it, so a row's anchor is the test's own
/// file and name.
fn row(file: &str, name: &str, via: &str, hops: u32) -> Value {
    json!({
        "test": {
            "symbol": {"project": "replen", "key": format!("{file}#{name}")},
            "file": file,
            "name": name,
            "runner": "cargo",
        },
        "via": via,
        "hops": hops,
        "confidence": "resolved",
    })
}

/// One test as the graph lists an unattributed one.
fn unattributed(file: &str, name: &str) -> Value {
    json!({
        "symbol": {"project": "replen", "key": format!("{file}#{name}")},
        "file": file,
        "name": name,
        "runner": "cargo",
    })
}

/// A blind spot as the graph names one.
fn blind_spot(kind: &str, detail: &str) -> Value {
    json!({"kind": kind, "subject": null, "detail": detail})
}

/// An answer in `TestSelection`'s serialised shape.
fn answer(direct: &[Value], transitive: &[Value], unattributed: &[Value]) -> Value {
    json!({
        "direct": direct,
        "transitive": transitive,
        "unattributed": unattributed,
        "unknown": [
            blind_spot("dispatch_table", "a dispatch table or a value passed at run time is a reference, not a call"),
            blind_spot("fixture", "fixture and conftest code runs through setup the graph may not model"),
        ],
        "graph_commit": "9f2c1ab",
        "indexed_at_ms": 1_700_000_000_000_u64,
        "depth": 2,
        "suite": 412,
        "cut": Value::Null,
        "warn": Value::Null,
        "claim": "A subset for iteration; the merge gate runs the full suite.",
    })
}

#[test]
fn test_map_carries_the_unattributed_tests_that_always_run() -> TestResult {
    // A symbol one test reaches directly, and a suite test the graph cannot
    // attribute to anything. The second must survive: those tests always run,
    // and a map that returned only the attributed row would shorten the loop by
    // hiding them.
    let graph = answer(
        &[row("tests/binding.rs", "a_bound_binding", "calls", 1)],
        &[],
        &[
            unattributed("tests/cli.rs", "a_spawned_binary"),
            unattributed("tests/fixture.rs", "a_fixture_driven_suite"),
        ],
    );
    let map = TestMap::of("Counter::increment", GraphAnswer::Answered(graph.clone()))?;

    assert_eq!(map.state, TestMapState::Mapped);
    assert!(map.mapped(), "the answer is about this tree");
    assert_eq!(map.attributed().len(), 1);
    assert_eq!(
        map.always_runs().len(),
        2,
        "the unattributed tests are the ones that always run"
    );
    let value = map.to_json();
    assert_eq!(
        value["unattributed"], graph["unattributed"],
        "the graph's list, unchanged"
    );
    assert_eq!(value["direct"], graph["direct"]);
    assert_eq!(
        value["claim"], graph["claim"],
        "the gate sentence travels with the answer, or the surface may not answer"
    );
    Ok(())
}

#[test]
fn test_map_of_a_stale_index_is_unknown_and_carries_no_test_list() -> TestResult {
    // The index was built at another commit. The rows it holds describe that
    // tree, and a test set from another tree is worse than none: the map says
    // `stale` and carries no `direct`, `transitive` or `unattributed` member at
    // all. An empty list would be the claim that nothing runs.
    let map = TestMap::of(
        "Counter::increment",
        GraphAnswer::Stale {
            indexed: "9f2c1ab".to_owned(),
            head: "3f577915".to_owned(),
        },
    )?;

    assert_eq!(map.state, TestMapState::Stale);
    assert!(map.state.is_unknown(), "a stale graph is unknown");
    assert!(map.selection.is_none());
    assert_eq!(map.attributed().len(), 0, "a stale answer has no rows");
    assert!(map.always_runs().is_empty(), "nothing is known to run");
    assert_eq!(map.claim(), None, "no selection, so no gate sentence");

    let value = map.to_json();
    assert_eq!(value["state"], json!("stale"));
    assert_eq!(value["symbol"], json!("Counter::increment"));
    for member in ["direct", "transitive", "unattributed"] {
        assert!(
            value.get(member).is_none(),
            "a stale answer carries no `{member}` list: {value}"
        );
    }
    let reason = value["reason"]
        .as_str()
        .ok_or("a stale answer says why: the reason is the answer")?;
    assert!(
        reason.contains("9f2c1ab") && reason.contains("3f577915"),
        "the reason names both commits, so a caller knows which one to reindex at: {reason}"
    );
    Ok(())
}

#[test]
fn test_map_of_a_workspace_without_an_index_names_the_path() -> TestResult {
    // The blind spot the graph itself cannot name, because it was never asked:
    // there is no index to ask. That is `unindexed`, and it names the path so a
    // caller knows what to build, rather than answering with an empty suite.
    let map = TestMap::of(
        "Counter::increment",
        GraphAnswer::Unindexed {
            index: std::path::PathBuf::from(format!(
                "{}/graph.sqlite",
                replen_base::replen_core::WORKSPACE_MARKER
            )),
        },
    )?;

    assert_eq!(map.state, TestMapState::Unindexed);
    assert!(map.state.is_unknown());
    let value = map.to_json();
    assert_eq!(value["state"], json!("unindexed"));
    assert!(value.get("direct").is_none(), "{value}");
    let reason = value["reason"]
        .as_str()
        .ok_or("an unindexed answer says why")?;
    assert!(
        reason.contains(&format!(
            "{}/graph.sqlite",
            replen_base::replen_core::WORKSPACE_MARKER
        )),
        "the reason names the index that is not there: {reason}"
    );
    Ok(())
}

#[test]
fn test_map_refuses_a_symbol_the_graph_does_not_hold() -> TestResult {
    // `tests_of` refuses a symbol it does not hold rather than answering with an
    // empty selection. The map keeps that refusal as its own state, carrying the
    // graph's code and sentence unchanged, so a caller can tell "not in the
    // graph" from "no test reaches it".
    let map = TestMap::of(
        "Counter::increment",
        GraphAnswer::Refused {
            code: "graph-unknown-symbol".to_owned(),
            reason: "no symbol `Counter::increment` in project `replen`".to_owned(),
        },
    )?;

    assert_eq!(map.state, TestMapState::Refused);
    assert!(map.state.is_unknown());
    assert_eq!(map.code.as_deref(), Some("graph-unknown-symbol"));
    let value = map.to_json();
    assert_eq!(value["state"], json!("refused"));
    assert_eq!(
        value["code"],
        json!("graph-unknown-symbol"),
        "the graph's own spelling, carried rather than translated"
    );
    assert!(value.get("unattributed").is_none(), "{value}");
    assert!(
        value["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("Counter::increment")),
        "the graph's sentence, unchanged: {value}"
    );
    Ok(())
}

#[test]
fn test_map_adds_no_position_to_a_derived_edge() -> TestResult {
    // The derived edge is `symbol -> test`, and the test's address is the one
    // the graph wrote: its file and its name. This map writes no line of its own
    // and no path of its own, because a second position for one test would
    // disagree with the first as soon as the file moved.
    let graph = answer(
        &[row("tests/binding.rs", "a_bound_binding", "calls", 1)],
        &[row("tests/tidy.rs", "a_tidy_run", "tests", 2)],
        &[unattributed("tests/cli.rs", "a_spawned_binary")],
    );
    let map = TestMap::of("Counter::increment", GraphAnswer::Answered(graph.clone()))?;
    let value = map.to_json();

    assert_eq!(value["direct"], graph["direct"]);
    assert_eq!(value["transitive"], graph["transitive"]);
    for (member, original) in [
        ("direct", &graph["direct"]),
        ("transitive", &graph["transitive"]),
    ] {
        let rows = value[member].as_array().ok_or("the rows are a list")?;
        let expected = original.as_array().ok_or("the fixture rows are a list")?;
        assert_eq!(rows, expected, "`{member}` is the graph's, row for row");
        for row in rows {
            assert!(
                row.get("line").is_none() && row.get("path").is_none(),
                "the map adds no position to a row: {row}"
            );
            assert!(
                row["test"]["file"].is_string() && row["test"]["name"].is_string(),
                "the row's anchor is the test's own file and name: {row}"
            );
        }
    }
    for member in ["line", "path", "file"] {
        assert!(
            value.get(member).is_none(),
            "the map has no position of its own: `{member}` in {value}"
        );
    }
    assert_eq!(
        map.blind_spots(),
        graph["unknown"]
            .as_array()
            .ok_or("the fixture names blind spots")?
            .as_slice(),
        "the graph's blind spots, unchanged"
    );
    Ok(())
}

#[test]
fn test_map_of_an_index_that_holds_no_tests_names_that_hole() -> TestResult {
    // The parent item's missing input, for this tool: an index with no tests in
    // it. `tests_of` answers an empty selection for every symbol, which is
    // vacuously true and useful to nobody, so the map names the hole instead of
    // answering with an empty suite.
    let graph = answer(&[], &[], &[]);
    let mut empty = graph;
    if let Some(object) = empty.as_object_mut() {
        object.insert("suite".to_owned(), json!(0));
    }
    let map = TestMap::of("Counter::increment", GraphAnswer::Answered(empty))?;

    assert_eq!(map.state, TestMapState::NoTests);
    assert!(
        map.state.is_unknown(),
        "an index with no tests knows nothing"
    );
    assert!(map.selection.is_none());
    let value = map.to_json();
    assert_eq!(value["state"], json!("no-tests"));
    assert!(value.get("unattributed").is_none(), "{value}");
    let reason = value["reason"]
        .as_str()
        .ok_or("a `no-tests` answer says why")?;
    assert!(
        reason.contains("holds no tests"),
        "the reason names the hole rather than reporting no tests: {reason}"
    );
    Ok(())
}

#[test]
fn test_map_of_an_answer_that_is_not_the_graphs_shape_refuses_by_member() -> TestResult {
    // The failure this guards: a member the map cannot find read as an empty
    // list, which reports "no tests" about an answer nobody could read.
    let mut truncated = answer(&[], &[], &[]);
    let object = truncated
        .as_object_mut()
        .ok_or("the fixture is an object")?;
    object.remove("unattributed");
    let refused = TestMap::of("Counter::increment", GraphAnswer::Answered(truncated))
        .err()
        .ok_or("an answer with no `unattributed` member is refused")?;
    assert_eq!(refused.code(), "lsp-test-map-input");
    assert_eq!(
        refused.details()["member"],
        json!("unattributed"),
        "the refusal names the member: {refused}"
    );
    Ok(())
}
