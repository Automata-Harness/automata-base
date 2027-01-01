//! Binding usage, proved against a fixture bridge instead of a real one.
//!
//! Every test writes two C++ sources into its own fixture root and scans them:
//! a `luaL_Reg` table the Luau side registers, and a pybind11 module. Nothing
//! here reads the host's C++ or runs a compiler, so the answers are the scan's
//! and never a toolchain's.
//!
//! The tests that carry the item are the ones that distinguish an answer from a
//! refusal. A name the relation does not hold is refused by name; a name it
//! holds with no binding is a state; a declared pair it cannot resolve is a
//! blind spot and never an edge. A forward answer and a reverse answer are
//! checked against each other over the same edge, because two independent
//! lookups that happen to work are not a relation.

use std::path::{Path, PathBuf};

use replen_base::replen_lsp::LspError;
use replen_base::replen_lsp::binding::{BindingState, Bindings, Name, SymbolState};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// The Luau side: three registered rows - one of them pointing at a function no
/// scanned source defines - and two functions nothing registers.
const LUAU: &str = r#"#include <lua.hpp>

static int _geometry_create(lua_State* L) {
    return 1;
}

static int _geometry_destroy(lua_State* L) {
    return 0;
}

// Defined here and registered nowhere: a C++ symbol with no binding.
static int _geometry_internal(lua_State* L) {
    return 0;
}

// Also defined and registered nowhere, and named by no other test, so the
// summed edge count cannot lean on a test that happens to query one symbol.
static int _geometry_lookup(lua_State* L) {
    return 0;
}

static const luaL_Reg geometry_funcs[] = {
    {"create", _geometry_create},
    {"destroy", _geometry_destroy},
    {"resolve", _geometry_missing},
    {nullptr, nullptr},
};

int luaopen_geometry(lua_State* L) {
    luaL_register(L, "ggeometry", geometry_funcs);
    return 1;
}
"#;

/// The Python side: one member whose target is defined here, and one lambda
/// that names no C++ symbol at all.
const PYBIND: &str = r#"#include <pybind11/pybind11.h>

namespace py = pybind11;

int Counter::increment() {
    return ++count;
}

void bind_counter(py::module_& m) {
    m.def("increment", &Counter::increment);
    m.def("add", [](int a, int b) { return a + b; });
}
"#;

/// The cut both tests scan, in the order it is named.
const SOURCES: [&str; 2] = ["luau_bindings.cpp", "pybind_bindings.cpp"];

/// One of two definitions of the same symbol: `alpha` registers it and sorts
/// first in path order.
const ALPHA_DEFINITION: &str = r#"#include <lua.hpp>

static int _shared_probe(lua_State* L) {
    return 1;
}

static const luaL_Reg alpha_funcs[] = {
    {"probe", _shared_probe},
    {nullptr, nullptr},
};

int luaopen_alpha(lua_State* L) {
    luaL_register(L, "alpha", alpha_funcs);
    return 1;
}
"#;

/// The other definition: named first, and it defines the same symbol.
const BETA_DEFINITION: &str = r"#include <lua.hpp>

static int _shared_probe(lua_State* L) {
    return 2;
}
";

/// A pybind module whose second registration names its target in a form the
/// scan cannot read, and whose third names no C++ symbol at all.
const OVERLOAD: &str = r#"#include <pybind11/pybind11.h>

namespace py = pybind11;

int Counter::increment() {
    return ++count;
}

void bind_counter(py::module_& m) {
    m.def("increment", py::overload_cast<>(&Counter::increment));
    m.def("add", [](int a, int b) { return a + b; });
}
"#;

/// A pybind module whose registration names its target, but computes the
/// binding's name with a `std::string` call the scan cannot read.
const COMPUTED_NAME: &str = r#"#include <pybind11/pybind11.h>

namespace py = pybind11;

int Counter::increment() {
    return ++count;
}

void bind_counter(py::module_& m) {
    m.def(std::string("increment"), &Counter::increment);
}
"#;

/// A Luau table whose row computes its name with a macro, and whose target is
/// defined in the same source.
const MACRO_NAME: &str = r#"#include <lua.hpp>

static int _geometry_create(lua_State* L) {
    return 1;
}

static const luaL_Reg geometry_funcs[] = {
    {NAME(create), _geometry_create},
    {nullptr, nullptr},
};

int luaopen_geometry(lua_State* L) {
    luaL_register(L, "ggeometry", geometry_funcs);
    return 1;
}
"#;

/// Two registrations whose targets the scan cannot read, one of them a strict
/// prefix of the other, so a mention has to be a whole token.
const NEIGHBOURS: &str = r#"#include <pybind11/pybind11.h>

namespace py = pybind11;

void bind_counter(py::module_& m) {
    m.def("increment", py::overload_cast<>(&Counter::increment));
    m.def("increment_all", py::overload_cast<>(&Counter::increment_all));
}
"#;

/// Every C++ symbol the two fixture sources of [`workspace`] name: five
/// definitions and the one target nothing defines.
const SYMBOLS: [&str; 6] = [
    "_geometry_create",
    "_geometry_destroy",
    "_geometry_internal",
    "_geometry_lookup",
    "Counter::increment",
    "_geometry_missing",
];

/// A fixture root with both sources written, and the relation over them.
fn workspace(
    label: &str,
) -> Result<(replen_base::replen_testkit::TempDir, Bindings), Box<dyn std::error::Error>> {
    workspace_of(
        label,
        &[("luau_bindings.cpp", LUAU), ("pybind_bindings.cpp", PYBIND)],
    )
}

/// A fixture root with `files` written, scanned in the order they are named.
fn workspace_of(
    label: &str,
    files: &[(&str, &str)],
) -> Result<(replen_base::replen_testkit::TempDir, Bindings), Box<dyn std::error::Error>> {
    let root = replen_base::replen_testkit::TempDir::new(label)?;
    let mut sources = Vec::with_capacity(files.len());
    for (name, text) in files {
        std::fs::write(root.join(name), text)?;
        sources.push(PathBuf::from(name));
    }
    let bindings = Bindings::scan(root.path(), &sources)?;
    Ok((root, bindings))
}

/// The 1-based line of the first line of `source` that holds `needle`.
fn line_of(source: &str, needle: &str) -> Option<u64> {
    source
        .lines()
        .position(|line| line.contains(needle))
        .and_then(|index| u64::try_from(index + 1).ok())
}

#[test]
fn binding_forward_answers_the_bindings_that_reach_a_cpp_symbol() -> TestResult {
    let (_root, bindings) = workspace("lsp-binding-forward")?;
    let answer = bindings.bindings_of("_geometry_create")?;
    assert_eq!(answer.state, SymbolState::Reached);
    assert_eq!(answer.edges.len(), 1, "{}", answer.to_json());
    let edge = answer.edges.first().ok_or("the symbol has one binding")?;
    assert_eq!(edge.binding, "ggeometry.create");
    assert_eq!(edge.symbol, "_geometry_create");
    assert_eq!(edge.registration.path, Path::new("luau_bindings.cpp"));
    assert_eq!(
        Some(edge.registration.line),
        line_of(LUAU, "{\"create\", _geometry_create}"),
        "the registration site is the row, not the table"
    );
    assert_eq!(edge.definition.path, Path::new("luau_bindings.cpp"));
    assert_eq!(
        Some(edge.definition.line),
        line_of(LUAU, "_geometry_create(lua_State* L) {")
    );
    assert_eq!(
        answer.to_json()["edges"][0]["registration"],
        format!("luau_bindings.cpp:{}", edge.registration.line)
    );
    Ok(())
}

#[test]
fn binding_reverse_answers_the_cpp_symbol_a_binding_wraps() -> TestResult {
    let (_root, bindings) = workspace("lsp-binding-reverse")?;
    let answer = bindings.symbol_of("ggeometry.create")?;
    assert_eq!(answer.state, BindingState::Bound);
    assert_eq!(answer.symbol.as_deref(), Some("_geometry_create"));
    assert_eq!(answer.target.as_deref(), Some("_geometry_create"));
    assert_eq!(answer.registration.path, Path::new("luau_bindings.cpp"));
    let definition = answer.definition.as_ref().ok_or("a bound answer has one")?;
    assert_eq!(definition.path, Path::new("luau_bindings.cpp"));
    assert_eq!(
        Some(definition.line),
        line_of(LUAU, "_geometry_create(lua_State* L) {")
    );
    Ok(())
}

#[test]
fn binding_both_directions_agree_on_every_edge() -> TestResult {
    let (_root, bindings) = workspace("lsp-binding-both")?;
    let relation = bindings.to_json();
    assert_eq!(bindings.edges().len(), 3, "the resolved edges: {relation}");
    assert_eq!(
        bindings.blind_spots().len(),
        1,
        "the one unresolved row: {relation}"
    );
    for edge in bindings.edges() {
        let forward = bindings.bindings_of(&edge.symbol)?;
        assert_eq!(forward.state, SymbolState::Reached);
        assert!(
            forward.edges.iter().any(|candidate| candidate == edge),
            "the forward answer for `{}` holds {edge:?}: {relation}",
            edge.symbol
        );
        let stored = bindings
            .edges()
            .iter()
            .filter(|candidate| candidate.symbol == edge.symbol)
            .count();
        assert_eq!(
            forward.edges.len(),
            stored,
            "the forward answer for `{}` holds every stored edge and nothing \
             else ({stored} stored): {relation}",
            edge.symbol
        );
        let reverse = bindings.symbol_of(&edge.binding)?;
        assert_eq!(
            reverse.state,
            BindingState::Bound,
            "the reverse answer for `{}`",
            edge.binding
        );
        assert_eq!(reverse.symbol.as_deref(), Some(edge.symbol.as_str()));
        assert_eq!(reverse.definition.as_ref(), Some(&edge.definition));
        assert_eq!(&reverse.registration, &edge.registration);
    }
    Ok(())
}

#[test]
fn binding_unknown_symbol_is_refused_by_name() -> TestResult {
    let (_root, bindings) = workspace("lsp-binding-unknown")?;
    let symbol = bindings
        .bindings_of("Counter::decrement")
        .err()
        .ok_or("an unknown C++ symbol is refused, not answered empty")?;
    assert_eq!(symbol.code(), "lsp-unknown-symbol");
    assert!(
        symbol.to_string().contains("Counter::decrement"),
        "the refusal names the symbol: {symbol}"
    );
    assert!(
        symbol.to_string().contains("C++ symbol"),
        "the refusal names what kind of name it was: {symbol}"
    );
    assert_eq!(symbol.details()["name"], "Counter::decrement");
    assert_eq!(symbol.details()["role"], "C++ symbol");

    let binding = bindings
        .symbol_of("ggeometry.teleport")
        .err()
        .ok_or("an unknown binding is refused, not answered empty")?;
    assert_eq!(binding.code(), "lsp-unknown-symbol");
    assert!(
        binding.to_string().contains("ggeometry.teleport"),
        "the refusal names the binding: {binding}"
    );
    assert_eq!(binding.details()["role"], "binding");
    Ok(())
}

#[test]
fn binding_without_a_cpp_symbol_is_unbound_not_an_error() -> TestResult {
    let (_root, bindings) = workspace("lsp-binding-unbound")?;
    let answer = bindings.symbol_of("add")?;
    assert_eq!(answer.state, BindingState::Unbound);
    assert_eq!(answer.symbol, None);
    assert_eq!(answer.target, None);
    assert_eq!(answer.definition, None);
    assert_eq!(answer.registration.path, Path::new("pybind_bindings.cpp"));
    assert_eq!(
        Some(answer.registration.line),
        line_of(PYBIND, "m.def(\"add\"")
    );
    assert_eq!(answer.to_json()["state"], "unbound");
    Ok(())
}

#[test]
fn binding_blind_spot_is_named_and_never_becomes_an_edge() -> TestResult {
    let (_root, bindings) = workspace("lsp-binding-blind-spot")?;
    let answer = bindings.symbol_of("ggeometry.resolve")?;
    assert_eq!(answer.state, BindingState::BlindSpot);
    assert_eq!(answer.target.as_deref(), Some("_geometry_missing"));
    assert_eq!(answer.symbol, None, "a blind spot names no C++ symbol");
    assert_eq!(answer.definition, None);
    assert_eq!(answer.to_json()["state"], "blind-spot");

    assert!(
        bindings
            .edges()
            .iter()
            .all(|edge| edge.symbol != "_geometry_missing"),
        "an unresolved pair is not an edge: {}",
        bindings.to_json()
    );

    let forward = bindings.bindings_of("_geometry_missing")?;
    assert_eq!(forward.state, SymbolState::BlindSpot);
    assert_eq!(forward.edges.len(), 0, "a blind spot is not an edge");
    let spot = forward
        .blind_spots
        .first()
        .ok_or("the forward answer carries the blind spot")?;
    assert_eq!(spot.binding, "ggeometry.resolve");
    assert_eq!(spot.target, "_geometry_missing");
    Ok(())
}

#[test]
fn binding_symbol_without_a_binding_is_a_real_state() -> TestResult {
    let (_root, bindings) = workspace("lsp-binding-none")?;
    let answer = bindings.bindings_of("_geometry_internal")?;
    assert_eq!(answer.state, SymbolState::NoBindings);
    assert_eq!(answer.edges.len(), 0, "no binding reaches it");
    assert_eq!(answer.blind_spots.len(), 0, "and nothing failed to resolve");
    assert_eq!(answer.to_json()["state"], "no-bindings");
    Ok(())
}

#[test]
fn binding_the_cut_names_the_sources_it_read() -> TestResult {
    let (_root, bindings) = workspace("lsp-binding-cut")?;
    let expected: Vec<PathBuf> = SOURCES.iter().map(PathBuf::from).collect();
    assert_eq!(bindings.sources(), expected.as_slice());
    assert_eq!(
        bindings.to_json()["sources"],
        serde_json::json!(["luau_bindings.cpp", "pybind_bindings.cpp"])
    );
    Ok(())
}

#[test]
fn binding_a_target_the_scan_cannot_read_is_a_blind_spot() -> TestResult {
    let (_root, bindings) = workspace_of("lsp-binding-unreadable", &[("overload.cpp", OVERLOAD)])?;

    // The reverse answer: the registration named something, and the scan could
    // not place it, so the target text is carried and the state is a blind spot
    // rather than a claim that the binding wraps nothing.
    let answer = bindings.symbol_of("increment")?;
    assert_eq!(answer.state, BindingState::BlindSpot);
    assert_eq!(
        answer.target.as_deref(),
        Some("py::overload_cast<>(&Counter::increment)"),
        "the text the registration wrote is what is known"
    );
    assert_eq!(answer.symbol, None, "a blind spot names no C++ symbol");
    assert_eq!(answer.definition, None);
    assert_eq!(answer.to_json()["state"], "blind-spot");

    // The forward answer: a binding does declare this symbol, so "no binding
    // reaches it" would be false. The hole is named instead.
    let forward = bindings.bindings_of("Counter::increment")?;
    assert_eq!(forward.state, SymbolState::BlindSpot);
    assert_eq!(forward.edges.len(), 0, "an unresolved pair is not an edge");
    let spot = forward
        .blind_spots
        .first()
        .ok_or("the forward answer carries the blind spot")?;
    assert_eq!(spot.binding, "increment");
    assert_eq!(spot.target, "py::overload_cast<>(&Counter::increment)");
    assert!(
        bindings
            .edges()
            .iter()
            .all(|edge| edge.symbol != "Counter::increment"),
        "the unreadable pair never becomes an edge: {}",
        bindings.to_json()
    );

    // The lambda is the other case and it must stay the other case: it names no
    // C++ symbol at all, so it is unbound and not a blind spot.
    let lambda = bindings.symbol_of("add")?;
    assert_eq!(lambda.state, BindingState::Unbound);
    assert_eq!(lambda.target, None, "a lambda names no target text");
    assert_eq!(lambda.symbol, None);
    Ok(())
}

#[test]
fn binding_a_computed_name_is_a_blind_spot_not_a_missing_registration() -> TestResult {
    let (_root, bindings) = workspace_of(
        "lsp-binding-computed-name",
        &[("computed.cpp", COMPUTED_NAME)],
    )?;

    // The registration is kept. Dropping it is what makes the forward answer
    // below say `no-bindings` about a pair the source declares.
    assert_eq!(
        bindings.registrations().len(),
        1,
        "the registration is read, whatever its name: {}",
        bindings.to_json()
    );
    assert!(
        matches!(bindings.registrations()[0].name, Name::Unreadable(_)),
        "the name is kept as text, never as a binding name: {:?}",
        bindings.registrations()[0]
    );

    // The name was never read, so the relation does not hold it by name: the
    // reverse query is a refusal, not an empty answer.
    let refused = bindings
        .symbol_of("increment")
        .err()
        .ok_or("the scan never read a binding called `increment`")?;
    assert_eq!(refused.code(), "lsp-unknown-symbol");

    // The target is readable, so the forward query knows a registration names
    // this symbol - and the definition of it does not make the pair resolved.
    let forward = bindings.bindings_of("Counter::increment")?;
    assert_eq!(
        forward.state,
        SymbolState::BlindSpot,
        "a declared pair the scan cannot place is a hole: {}",
        forward.to_json()
    );
    assert_eq!(forward.edges.len(), 0, "an unresolved pair is not an edge");
    assert_eq!(
        forward.blind_spots.len(),
        1,
        "the hole is named: {}",
        forward.to_json()
    );
    let spot = &forward.blind_spots[0];
    assert_eq!(spot.target, "Counter::increment");
    assert_eq!(
        spot.binding, "std::string(\"increment\")",
        "the text the registration wrote is all that is known"
    );
    assert_eq!(
        Some(spot.site.line),
        line_of(COMPUTED_NAME, "m.def(std::string"),
        "the blind spot names the registration site"
    );

    let relation = bindings.to_json();
    assert_eq!(
        relation["edges"],
        serde_json::json!([]),
        "the relation holds no edge: {relation}"
    );
    assert_eq!(
        relation["blind_spots"].as_array().map(Vec::len),
        Some(1),
        "the relation holds the hole: {relation}"
    );
    assert_eq!(
        relation["unbound"],
        serde_json::json!([]),
        "the registration named a C++ symbol, so it is not unbound: {relation}"
    );
    Ok(())
}

#[test]
fn binding_a_macro_name_in_a_lua_row_is_a_blind_spot() -> TestResult {
    let (_root, bindings) = workspace_of("lsp-binding-macro-name", &[("macro.cpp", MACRO_NAME)])?;

    assert_eq!(
        bindings.registrations().len(),
        1,
        "the row is read, whatever its name: {}",
        bindings.to_json()
    );

    let refused = bindings
        .symbol_of("ggeometry.create")
        .err()
        .ok_or("the scan never read a row called `create`")?;
    assert_eq!(refused.code(), "lsp-unknown-symbol");

    let forward = bindings.bindings_of("_geometry_create")?;
    assert_eq!(
        forward.state,
        SymbolState::BlindSpot,
        "a row that names a defined symbol is a hole, not `no-bindings`: {}",
        forward.to_json()
    );
    assert_eq!(forward.edges.len(), 0, "an unresolved pair is not an edge");
    assert_eq!(
        forward.blind_spots.len(),
        1,
        "the hole is named: {}",
        forward.to_json()
    );
    let spot = &forward.blind_spots[0];
    assert_eq!(spot.target, "_geometry_create");
    assert_eq!(spot.binding, "NAME(create)");
    assert_eq!(
        Some(spot.site.line),
        line_of(MACRO_NAME, "{NAME(create), _geometry_create}"),
        "the blind spot names the row"
    );
    Ok(())
}

#[test]
fn binding_a_blind_spot_is_one_whole_name_and_not_a_prefix() -> TestResult {
    let (_root, bindings) =
        workspace_of("lsp-binding-neighbours", &[("neighbours.cpp", NEIGHBOURS)])?;

    // `Counter::increment` is a prefix of `Counter::increment_all`. Each query
    // gets the registration that wrote its own name and no other.
    for (symbol, binding) in [
        ("Counter::increment", "increment"),
        ("Counter::increment_all", "increment_all"),
    ] {
        let answer = bindings.bindings_of(symbol)?;
        assert_eq!(
            answer.state,
            SymbolState::BlindSpot,
            "`{symbol}`: {}",
            answer.to_json()
        );
        assert_eq!(
            answer.blind_spots.len(),
            1,
            "`{symbol}` is named by exactly one registration: {}",
            answer.to_json()
        );
        assert_eq!(answer.blind_spots[0].binding, binding);
        assert!(
            answer.blind_spots[0].target.contains(symbol),
            "`{symbol}`: {}",
            answer.to_json()
        );
    }

    // The unqualified tail is a name no registration wrote. Substring
    // containment would answer it with both holes.
    let tail = bindings
        .bindings_of("increment")
        .err()
        .ok_or("`increment` is not a name any registration wrote")?;
    assert_eq!(tail.code(), "lsp-unknown-symbol", "{tail}");
    Ok(())
}

#[test]
fn binding_the_forward_answers_sum_to_the_stored_edges() -> TestResult {
    let (_root, bindings) = workspace("lsp-binding-edge-count")?;
    let relation = bindings.to_json();
    let mut summed = 0usize;
    for symbol in SYMBOLS {
        summed += bindings.bindings_of(symbol)?.edges.len();
    }
    assert_eq!(
        summed,
        bindings.edges().len(),
        "every symbol the sources name answers exactly the edges stored for it, \
         and nothing is invented for a symbol with none: {relation}"
    );
    Ok(())
}

#[test]
fn binding_two_definitions_of_one_symbol_answer_the_first_in_path_order() -> TestResult {
    // `beta` is named first and `alpha` sorts first, so an answer that followed
    // the cut's order instead of path order would pick the wrong site.
    let (_root, bindings) = workspace_of(
        "lsp-binding-two-definitions",
        &[
            ("beta_bindings.cpp", BETA_DEFINITION),
            ("alpha_bindings.cpp", ALPHA_DEFINITION),
        ],
    )?;
    assert_eq!(
        bindings.registrations().len(),
        1,
        "one row, and both definitions are kept: {}",
        bindings.to_json()
    );
    let answer = bindings.symbol_of("alpha.probe")?;
    assert_eq!(answer.state, BindingState::Bound);
    let definition = answer.definition.as_ref().ok_or("a bound answer has one")?;
    assert_eq!(definition.path, Path::new("alpha_bindings.cpp"));
    assert_eq!(
        Some(definition.line),
        line_of(ALPHA_DEFINITION, "_shared_probe(lua_State* L) {"),
        "the first site in path order answers"
    );

    // The forward answer reads the same edge, so it names the same site.
    let forward = bindings.bindings_of("_shared_probe")?;
    assert_eq!(forward.state, SymbolState::Reached);
    assert_eq!(forward.edges.len(), 1, "one edge, whichever site answers");
    assert_eq!(
        forward.edges.first().map(|edge| &edge.definition),
        Some(definition)
    );
    Ok(())
}

#[test]
fn binding_a_source_that_is_not_there_is_refused() -> TestResult {
    let root = replen_base::replen_testkit::TempDir::new("lsp-binding-missing")?;
    let error = Bindings::scan(root.path(), &[PathBuf::from("nope.cpp")])
        .err()
        .ok_or("a missing source is refused, not scanned as empty")?;
    assert_eq!(error.code(), "lsp-path");
    assert!(matches!(error, LspError::Path { .. }), "{error:?}");
    Ok(())
}
