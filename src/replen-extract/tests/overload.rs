//! Two overloads of one name in one file are two symbols.
//!
//! # The defect this pins
//!
//! `model::local_key` is the path and the qualified name, and an overloaded
//! function's qualified name does not carry its parameter list. So `int
//! load(int)` and `std::string load(const std::string&)` both became
//! `src/x.cc#load`, `symbols_project_key` is unique on `(project_id, key)`, and
//! the second write collided with the first: one row standing for two
//! definitions, and every consumer - callers, callees, impact, the coverage
//! compiler's per-symbol status - inheriting it.
//!
//! The fix is in the producer: the qualified name carries the parameter list
//! when the file gives the name more than one shape. That makes the name the
//! identity *and* keeps it readable. The precise tier does not spell that key
//! itself - `ScipSymbol::qualified` drops the disambiguator, so its own key for
//! both overloads is `src/x.cc#load` - and lands on the row by matching the
//! definition's position to the approximate symbol and copying its key.
//!
//! # Why the tests are shaped this way
//!
//! Asserting "two symbols" would pass on a graph that holds two rows for one
//! definition and one row for another. So the tests go through the real graph:
//! the rows are read back out of `canonical_dump`, a search runs over the
//! full-text index the graph maintains, and the precise tier is written on top
//! of the approximate one and must not add a row.

use std::collections::BTreeMap;

use replen_base::replen_extract::{Language, extract};
use replen_base::replen_graph::{
    FileSpec, Graph, ProjectKey, ProjectSpec, ScipOccurrence, Snapshot, SymbolDraft, SymbolKind,
    local_key,
};
use replen_base::replen_scip::{Approximate, ApproximateSymbol, Importer, ScipIndex};

/// A C++ file with one name and two definitions.
const CPP: &str = "\
#include <string>

int load(int value) { return value; }

std::string load(const std::string& value) { return value; }
";

/// A Python file that redeclares one name with two shapes. Python has no
/// overloading, so this is a bug in the source - and it must still not merge
/// two definitions into one row.
const PYTHON: &str = "\
def load(first):
    return first

def load(first, second):
    return first or second
";

/// A Rust file whose first declaration carries parentheses in a trait bound
/// before its parameter list. The parameter list is the node the grammar names,
/// not the first `(` in the text.
const RUST: &str = "\
pub fn load<T: Fn(u8)>(first: T) -> u32 {
    0
}

pub fn load(first: u8, second: u8) -> u32 {
    1
}
";

/// A C++ pair whose return types differ, and each carries a parenthesised
/// function type of its own.
///
/// The return type is the declaration's *first* child, so a walk that descends
/// into the declaration in document order meets `(int)` and `(char)` before it
/// meets the declarator, and builds `g(int)` and `g(char)` - two keys naming
/// declarations that do not exist, for functions whose parameters are `double
/// d` and `char c, char e`.
const CPP_RETURN_TYPES_DIFFER: &str = "\
std::function<void(int)> g(double d);
std::function<void(char)> g(char c, char e);
";

/// The same pair with one return type between them.
///
/// This is the collapse the item exists to remove, reachable through the return
/// type alone: both declarations would read the return type's `(int)`, so both
/// parameters would be `int`, `overloaded_names` would see one shape, append
/// nothing, and the two definitions would become one row.
const CPP_RETURN_TYPES_AGREE: &str = "\
std::function<void(int)> g(double d);
std::function<void(int)> g(char c);
";

/// A prototype and its definition that spell the parameter differently.
///
/// The parameter list is not canonicalised, so these are two keys and therefore
/// two rows. That is the documented trade-off: guessing which identifier in
/// `unsigned long` is a name would merge `unsigned long` with `unsigned int`,
/// which is worse than a duplicate a compiler can settle.
const CPP_PROTOTYPE_AND_DEFINITION: &str = "\
int f(int);

int f(int a) { return a; }
";

const CPP_PATH: &str = "src/overload.cpp";
const PYTHON_PATH: &str = "src/overload.py";
const RUST_PATH: &str = "src/overload.rs";

/// A TypeScript file that declares one name twice, each time as an arrow
/// function with a different parameter list.
///
/// The parameter list hangs off a *sibling* of the name here: a
/// `variable_declarator` holds `name` and `value` as fields, and the arrow
/// function's `formal_parameters` is under the value. An upward walk from the
/// name therefore reaches the declaration without passing a list, both
/// declarations share one shape, and `by_name` dedups them - the collapse this
/// item exists to remove, in a language it names.
const TYPESCRIPT: &str = "\
var f = (a: number) => a;

var f = (b: number, c: number) => b + c;
";

/// The same shape in Luau: `local f = function(a) ... end` twice.
const LUAU: &str = "\
local f = function(a) return a end

local f = function(a, b) return a end
";

/// And in Python, where the name and the lambda are direct children of the
/// `assignment` rather than of a declarator below it.
const PYTHON_LAMBDA: &str = "\
f = lambda a: a

f = lambda a, b: a
";

const TYPESCRIPT_PATH: &str = "src/overload.ts";
const LUAU_PATH: &str = "src/overload.luau";

/// A batch holding the project row, and the file row the drafts name.
///
/// The file row is returned rather than added because [`replen_base::replen_extract::Drafts::append_to`]
/// adds it, and adding it twice in one batch is a row the graph would have to
/// de-duplicate for no reason.
fn batch(
    project: &ProjectKey,
    path: &str,
    language: &str,
) -> Result<(Snapshot, FileSpec), Box<dyn std::error::Error>> {
    let file = FileSpec::new(project, path, language, "0123456789abcdef")?;
    let mut batch = Snapshot::new();
    batch.project(ProjectSpec::new(project.clone(), "Demo", "demo")?);
    Ok((batch, file))
}

/// The rows of one table of a graph's canonical dump.
///
/// The dump is the graph's own idea of logical identity - foreign keys resolved
/// and `NULL` spelled out - so a row read here is a row the graph holds, not a
/// row a query happened to return. Fields are separated by `\u{1f}` and `NULL`
/// is `\u{1d}`, which is why a header line is the one without either.
fn table<'a>(dump: &'a str, name: &str) -> Vec<Vec<&'a str>> {
    let mut rows: Vec<Vec<&str>> = Vec::new();
    let mut inside = false;
    for line in dump.lines() {
        let header = !line.contains('\u{1f}') && !line.contains('\u{1d}');
        if header {
            inside = line == name;
            continue;
        }
        if inside {
            rows.push(line.split('\u{1f}').collect());
        }
    }
    rows
}

#[test]
fn two_overloads_in_one_file_are_two_symbols() -> Result<(), Box<dyn std::error::Error>> {
    for (language, path, source, expected) in [
        (
            Language::Cpp,
            CPP_PATH,
            CPP,
            ["load(int value)", "load(const std::string& value)"],
        ),
        (
            Language::Python,
            PYTHON_PATH,
            PYTHON,
            ["load(first)", "load(first, second)"],
        ),
        (
            Language::Rust,
            RUST_PATH,
            RUST,
            ["load(first: T)", "load(first: u8, second: u8)"],
        ),
    ] {
        let outline = extract(language, path, source)?;
        let names: Vec<&str> = outline
            .symbols
            .iter()
            .map(|symbol| symbol.qualified.as_str())
            .collect();
        assert_eq!(
            names, expected,
            "{path} collapsed or misspelled its overloads"
        );

        // Distinct names, each carrying its own parameter list, and distinct
        // signatures: a human still reads the name and the declaration.
        let first = &outline.symbols[0];
        let second = &outline.symbols[1];
        assert_ne!(first.qualified, second.qualified, "{path}");
        assert_ne!(first.signature, second.signature, "{path}");
        assert!(
            first.qualified.starts_with(&first.name) && second.qualified.starts_with(&second.name),
            "{path}: a qualified name must still begin with the name"
        );
        // Not the arity spelling SCIP's descriptor uses: that is what a reader
        // cannot read.
        assert!(!first.qualified.contains("+1"), "{path}");
        assert!(!second.qualified.contains("+1"), "{path}");
    }
    Ok(())
}

#[test]
fn a_function_valued_variable_is_not_merged_with_its_redeclaration()
-> Result<(), Box<dyn std::error::Error>> {
    // The second mechanism, and the shape it exists for: the parameter list is
    // a descendant of a *sibling* of the name, so the upward walk finds nothing
    // and the descent from the declarator is what disambiguates. All three of
    // these collapsed into one row before it landed.
    for (language, path, source, expected) in [
        (
            Language::TypeScript,
            TYPESCRIPT_PATH,
            TYPESCRIPT,
            ["f(a: number)", "f(b: number, c: number)"],
        ),
        (Language::Luau, LUAU_PATH, LUAU, ["f(a)", "f(a, b)"]),
        (
            Language::Python,
            PYTHON_PATH,
            PYTHON_LAMBDA,
            ["f(a)", "f(a, b)"],
        ),
    ] {
        let project = ProjectKey::parse("demo")?;
        let outline = extract(language, path, source)?;
        let names: Vec<&str> = outline
            .symbols
            .iter()
            .map(|symbol| symbol.qualified.as_str())
            .collect();
        assert_eq!(names, expected, "{path} collapsed its two declarations");

        let drafts = outline.drafts(&project)?;
        assert_eq!(drafts.symbols.len(), 2, "{path}: one draft per declaration");
        let mut keys: Vec<String> = Vec::new();
        for draft in &drafts.symbols {
            keys.push(draft.symbol_ref()?.key().to_owned());
        }
        assert_ne!(keys[0], keys[1], "{path}: two declarations, one key");

        // And the graph holds two rows, which is the defect stated in the terms
        // the item measures it in: one row standing for two definitions.
        let (mut batch, file) = batch(&project, path, language.name())?;
        drafts.append_to(&mut batch, &file);
        let mut graph = Graph::open_in_memory()?;
        graph.write(&batch)?;
        assert_eq!(
            table(&graph.canonical_dump()?, "symbols").len(),
            2,
            "{path}: one row per declaration"
        );
        let found = graph.search_symbols("f", 10)?;
        assert_eq!(found.len(), 2, "{path}: a search for `f` answers with both");
        for record in &found {
            // Readable, and never the arity spelling a SCIP descriptor uses.
            assert!(record.human_key.starts_with("f("), "{}", record.human_key);
        }
    }
    Ok(())
}

#[test]
fn a_return_type_is_not_the_parameter_list() -> Result<(), Box<dyn std::error::Error>> {
    // A return type is the declaration's first child, so a depth-first walk in
    // document order meets its argument list before the declarator's. The key
    // must carry the parameters as declared, because a key that names `g(int)`
    // for `g(double d)` names a declaration no query can find.
    let outline = extract(Language::Cpp, CPP_PATH, CPP_RETURN_TYPES_DIFFER)?;
    let names: Vec<&str> = outline
        .symbols
        .iter()
        .map(|symbol| symbol.qualified.as_str())
        .collect();
    assert_eq!(
        names,
        ["g(double d)", "g(char c, char e)"],
        "the key carries the return type's argument list, not the declarator's"
    );
    for symbol in &outline.symbols {
        assert!(
            !symbol.qualified.ends_with("(int)") && !symbol.qualified.ends_with("(char)"),
            "{} is the return type's list, not a parameter list",
            symbol.qualified
        );
        // The return type is still what a reader sees: only the identity
        // changed, not the declaration.
        let signature = symbol.signature.as_deref().unwrap_or_default();
        assert!(
            signature.starts_with("std::function<"),
            "{} lost its return type",
            symbol.qualified
        );
    }
    Ok(())
}

#[test]
fn one_return_type_does_not_merge_two_overloads() -> Result<(), Box<dyn std::error::Error>> {
    // Two definitions of one name whose return types agree. If the return type
    // supplied the parameter list, both would read `int`, `overloaded_names`
    // would see one shape, append nothing, and the two rows would become one -
    // the defect this item exists to remove, alive in the shape where only the
    // return type is in the way.
    let project = ProjectKey::parse("demo")?;
    let outline = extract(Language::Cpp, CPP_PATH, CPP_RETURN_TYPES_AGREE)?;
    let names: Vec<&str> = outline
        .symbols
        .iter()
        .map(|symbol| symbol.qualified.as_str())
        .collect();
    assert_eq!(
        names,
        ["g(double d)", "g(char c)"],
        "one return type made two definitions one symbol"
    );

    let drafts = outline.drafts(&project)?;
    assert_eq!(drafts.symbols.len(), 2, "one draft per definition");
    let mut keys: Vec<String> = Vec::new();
    for draft in &drafts.symbols {
        keys.push(draft.symbol_ref()?.key().to_owned());
    }
    assert_ne!(keys[0], keys[1], "two definitions, one key: {keys:?}");

    let (mut batch, file) = batch(&project, CPP_PATH, Language::Cpp.name())?;
    drafts.append_to(&mut batch, &file);
    let mut graph = Graph::open_in_memory()?;
    graph.write(&batch)?;
    let dump = graph.canonical_dump()?;
    let rows = table(&dump, "symbols");
    assert_eq!(rows.len(), 2, "one row per definition");
    let found = graph.search_symbols("g", 10)?;
    assert_eq!(found.len(), 2, "a search for `g` answers with both");
    Ok(())
}

#[test]
fn a_generic_bound_is_not_the_parameter_list() -> Result<(), Box<dyn std::error::Error>> {
    // Rust's grammar puts a `parameters` node inside a trait bound too, so the
    // bound is the same hazard the C++ return type is. The list a declaration
    // owns is the one a nearest ancestor of the *name* owns, which is the
    // item's own `parameters` and never the bound's.
    //
    // This shape alone cannot tell the two walks apart: a Rust `function_item`
    // carries its `parameters` as a direct child, which the depth-first walk
    // checked before it descended, so it was always right here - for a
    // tree-sitter reason, not because the walk was. The Rust case that *does*
    // tell them apart is a declaration whose only parentheses are a bound, and
    // it is pinned in `hints::tests::a_parameter_list_belongs_to_the_name_that_owns_it`.
    let outline = extract(Language::Rust, RUST_PATH, RUST)?;
    let names: Vec<&str> = outline
        .symbols
        .iter()
        .map(|symbol| symbol.qualified.as_str())
        .collect();
    assert_eq!(names, ["load(first: T)", "load(first: u8, second: u8)"]);
    for symbol in &outline.symbols {
        assert!(
            !symbol.qualified.ends_with("(u8)") && !symbol.qualified.contains("Fn("),
            "{} is the trait bound's list, not a parameter list",
            symbol.qualified
        );
    }
    Ok(())
}

#[test]
fn a_prototype_and_its_definition_are_two_rows() -> Result<(), Box<dyn std::error::Error>> {
    // The documented trade-off, exercised rather than discovered: the parameter
    // list is not canonicalised, so a prototype and a definition that spell one
    // parameter differently are two keys and therefore two rows. The precise
    // tier is what settles them, and a compiler settles them correctly.
    let project = ProjectKey::parse("demo")?;
    let outline = extract(Language::Cpp, CPP_PATH, CPP_PROTOTYPE_AND_DEFINITION)?;
    let names: Vec<&str> = outline
        .symbols
        .iter()
        .map(|symbol| symbol.qualified.as_str())
        .collect();
    assert_eq!(
        names,
        ["f(int)", "f(int a)"],
        "a differently spelled prototype and definition are two keys"
    );
    assert_eq!(
        outline.drafts(&project)?.symbols.len(),
        2,
        "two rows for one function, which is the price of not guessing"
    );
    Ok(())
}

#[test]
fn overloads_are_two_keys_and_a_search_returns_both() -> Result<(), Box<dyn std::error::Error>> {
    let project = ProjectKey::parse("demo")?;
    let outline = extract(Language::Cpp, CPP_PATH, CPP)?;
    let drafts = outline.drafts(&project)?;
    assert_eq!(drafts.symbols.len(), 2, "one draft per definition");

    // The key is `local_key(path, qualified)`, which is the expression a
    // precise indexer computes for a definition it matched (`replen-scip`'s
    // importer). Two overloads are therefore two keys by construction, and this
    // is the assertion that they are.
    let mut keys: Vec<String> = Vec::new();
    for (at, draft) in drafts.symbols.iter().enumerate() {
        let key = draft.symbol_ref()?.key().to_owned();
        assert_eq!(key, local_key(CPP_PATH, &outline.symbols[at].qualified));
        keys.push(key);
    }
    assert_ne!(keys[0], keys[1], "two definitions, one key: {keys:?}");

    // Written into the graph, the two drafts are two rows, and the full-text
    // index a human searches answers the bare name with both of them.
    let (mut batch, file) = batch(&project, CPP_PATH, Language::Cpp.name())?;
    drafts.append_to(&mut batch, &file);
    let mut graph = Graph::open_in_memory()?;
    graph.write(&batch)?;

    let dump = graph.canonical_dump()?;
    let rows = table(&dump, "symbols");
    assert_eq!(rows.len(), 2, "one row per definition");

    let found = graph.search_symbols("load", 10)?;
    assert_eq!(found.len(), 2, "a search for `load` answers with both");
    let signatures: Vec<Option<&str>> = found
        .iter()
        .map(|record| record.signature.as_deref())
        .collect();
    assert_ne!(signatures[0], signatures[1], "distinct signatures");
    for record in &found {
        assert_eq!(record.kind, SymbolKind::Function);
        assert!(
            record.human_key.starts_with("load("),
            "{} is not the readable name",
            record.human_key
        );
    }
    Ok(())
}

#[test]
fn the_precise_tier_lands_on_the_overload_rows() -> Result<(), Box<dyn std::error::Error>> {
    // The approximate tier first, then the real importer over a recorded index
    // on top of it, which is the order a real index pass uses. Nothing here is
    // cloned from an approximate draft: the importer keys its own rows from the
    // SCIP symbols, and the property under test is that those keys are the
    // approximate tier's keys. If they were not, the precise write would add a
    // second row per definition and the graph would hold four rows for two
    // definitions.
    let project = ProjectKey::parse("demo")?;
    let outline = extract(Language::Cpp, CPP_PATH, CPP)?;
    let drafts = outline.drafts(&project)?;

    let (mut approximate, file) = batch(&project, CPP_PATH, Language::Cpp.name())?;
    drafts.append_to(&mut approximate, &file);
    let mut graph = Graph::open_in_memory()?;
    graph.write(&approximate)?;

    let index = ScipIndex::read(recorded_index_path())?;
    let descriptors = check_recorded_index(&index)?;
    assert_eq!(
        descriptors,
        [
            "scip-clang cxx . . load(int).",
            "scip-clang cxx . . load(`const std::string&`).",
        ],
        "the descriptors do not carry the two parameter lists"
    );

    let view = approximate_view(&outline);
    let mut sources = BTreeMap::new();
    sources.insert(CPP_PATH.to_owned(), CPP.to_owned());
    let precise = Importer::new(&project, &index)
        .with_approximate(&view)
        .with_sources(&sources)
        .drafts()?;
    assert_eq!(
        precise.report.matched, 2,
        "the importer matched no definition by position: {:?}",
        precise.report
    );
    assert_eq!(
        precise.report.precise_only, 0,
        "a definition fell back to its descriptor key: {:?}",
        precise.report
    );

    // The keys the precise tier produced are the approximate tier's, spelled
    // with the parameter list, and distinct from each other. Hard-coded rather
    // than derived from `outline`: a vector compared to one built from the same
    // outline is equal by construction, and would stay equal if the spelling
    // moved under both.
    let mut precise_keys: Vec<String> = Vec::new();
    for draft in &precise.symbols {
        precise_keys.push(draft.symbol_ref()?.key().to_owned());
    }
    precise_keys.sort();
    assert_eq!(
        precise_keys,
        [
            "src/overload.cpp#load(const std::string& value)",
            "src/overload.cpp#load(int value)",
        ],
        "the precise tier keyed a definition differently from the approximate tier"
    );

    let (mut precise_batch, _) = batch(&project, CPP_PATH, Language::Cpp.name())?;
    precise_batch.file(file);
    precise.append_to(&mut precise_batch);
    graph.write(&precise_batch)?;

    let dump = graph.canonical_dump()?;
    let rows = table(&dump, "symbols");
    assert_eq!(
        rows.len(),
        2,
        "the precise tier added a row instead of landing on the approximate one: {rows:?}"
    );
    let mut precise_seen: Vec<&str> = Vec::new();
    for row in &rows {
        let scip_id = row[2];
        assert_ne!(scip_id, "\u{1d}", "{} has no scip_id", row[1]);
        precise_seen.push(scip_id);
    }
    assert_ne!(
        precise_seen[0], precise_seen[1],
        "two definitions share one scip_id"
    );

    // And a human still reads the name: the readable spelling the approximate
    // tier wrote, not the descriptor's.
    let found = graph.search_symbols("load", 10)?;
    assert_eq!(found.len(), 2, "a search for `load` answers with both");
    for record in &found {
        assert!(
            record.human_key.starts_with("load("),
            "{} is not the readable name",
            record.human_key
        );
    }
    Ok(())
}

/// Assert the recorded index is the fixture the test imports, and return the
/// descriptors it carries.
fn check_recorded_index(index: &ScipIndex) -> Result<Vec<&str>, Box<dyn std::error::Error>> {
    // The index a `scip-clang` run over [`CPP`] produces: one definition
    // occurrence per overload, at the identifier's own range, with the
    // parameter list in the descriptor - which is what SCIP's disambiguator is
    // for, and why the precise tier's own key for both is `src/overload.cpp#load`.
    assert_eq!(
        index.definitions(),
        2,
        "the recorded index holds two definitions"
    );

    // The fixture itself, asserted rather than trusted: one document, in `cpp`,
    // whose two definition occurrences sit on the two `load` identifiers and
    // name each with the parameter list of the declaration it is on. Without
    // this a fixture whose descriptors read `load(x).` and `load(y).` would
    // satisfy every other assertion in this test.
    assert_eq!(
        index.documents().len(),
        1,
        "the recorded index holds a document the fixture is not for"
    );
    let document = index
        .document(CPP_PATH)
        .ok_or("the recorded index has no document at CPP_PATH")?;
    assert_eq!(document.language, "cpp", "the document's language");
    let lines: Vec<&str> = CPP.lines().collect();
    let mut descriptors: Vec<&str> = Vec::new();
    for occurrence in document.definitions() {
        let range = occurrence.range;
        assert_eq!(
            range.start_line, range.end_line,
            "a definition occurrence spans more than the identifier"
        );
        let line = lines
            .get(usize::try_from(range.start_line)?)
            .ok_or("a definition is on a line the fixture does not have")?;
        let text = line
            .get(usize::try_from(range.start_col)?..usize::try_from(range.end_col)?)
            .ok_or("a definition's range is not on the line it names")?;
        assert_eq!(
            text, "load",
            "a definition occurrence is not on the identifier"
        );
        descriptors.push(occurrence.symbol.as_str());
    }
    Ok(descriptors)
}

/// The approximate tier's view of the same document, built from a real
/// extraction. This is the input the importer matches a definition against; it
/// is not the drafts it is meant to agree with.
fn approximate_view(outline: &replen_base::replen_extract::Outline) -> Approximate {
    let mut view = Approximate::new();
    for symbol in &outline.symbols {
        view.add(
            CPP_PATH,
            ApproximateSymbol::new(
                symbol.name.clone(),
                symbol.qualified.clone(),
                symbol.kind,
                symbol.span.start(),
                symbol.span.end(),
            ),
        );
    }
    view
}

/// The recorded index the test above imports.
///
/// `tests/index/overload.scip` is a protobuf `Index` in `scip-clang`'s format,
/// so it is bytes rather than a readable fixture; `ScipIndex::read` is the
/// reader.
///
/// It is **constructed in that format, not captured from a run**: no
/// `scip-clang` is installed on the machines this tree is built on, so a capture
/// could not be reproduced and a reviewer could not re-derive it. [`index_bytes`]
/// is the generator, `regenerate_recorded_index` rewrites the file from it, and
/// `the_recorded_index_is_what_its_generator_writes` holds the two to each
/// other, so the committed bytes cannot drift from the code that produces them.
///
/// What it holds is pinned by assertions rather than by trust: one `cpp`
/// document at [`CPP_PATH`], and two definition occurrences, each at the range
/// of one `load` identifier and each naming a descriptor that carries that
/// declaration's parameter list (`load(int).` and
/// ``load(`const std::string&`).``).
fn recorded_index_path() -> std::path::PathBuf {
    std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-extract"))
        .join("tests/index/overload.scip")
}

/// A protobuf writer: the wire format, as much of it as an index needs.
///
/// The generator below would be `replen-scip`'s code if this crate's test target
/// depended on the `scip` and `protobuf` crates; it does not, because those are
/// `replen-scip`'s dependencies and adding them here would be a change to the crate
/// census, which is not this item's. So the fields are written by hand - an
/// index is a handful of nested messages, each a tag and a length or a varint -
/// and the result is checked against the committed file rather than trusted.
#[derive(Default)]
struct Wire(Vec<u8>);

impl Wire {
    /// A base-128 varint, low group first.
    fn varint(&mut self, mut value: u64) {
        loop {
            let low = u8::try_from(value & 0x7f).unwrap_or(0x7f);
            value >>= 7;
            if value == 0 {
                self.0.push(low);
                return;
            }
            self.0.push(low | 0x80);
        }
    }

    /// A length-delimited field (wire type 2).
    fn bytes(&mut self, field: u32, value: &[u8]) {
        self.varint(u64::from(field) << 3 | 2);
        self.varint(u64::try_from(value.len()).unwrap_or(u64::MAX));
        self.0.extend_from_slice(value);
    }

    /// A varint field (wire type 0). Proto3 omits a zero, and so does this.
    fn uint(&mut self, field: u32, value: u64) {
        if value == 0 {
            return;
        }
        self.varint(u64::from(field) << 3);
        self.varint(value);
    }

    /// A nested message.
    fn message(&mut self, field: u32, inner: &Self) {
        self.bytes(field, &inner.0);
    }
}

/// The line and byte columns of each `load` identifier in [`CPP`].
///
/// Written out rather than searched for, and tied back to the source by
/// `the_precise_tier_lands_on_the_overload_rows`, which reads the text under
/// each range and asserts it spells `load`. A range that drifted from [`CPP`]
/// would fail there rather than quietly record an occurrence on `int`.
const LOAD_RANGES: [[u64; 4]; 2] = [[2, 4, 2, 8], [4, 12, 4, 16]];

/// The bytes of `tests/index/overload.scip`, field by field.
///
/// The shape a `scip-clang` run over [`CPP`] writes: `metadata.tool_info` naming
/// the indexer, one document in `cpp` with positions in UTF-8 bytes, and one
/// `Definition` occurrence per overload at the identifier's range. The version
/// string is the one the other recorded fixtures in this tree carry
/// (`replen-scip`'s `tests/identity.rs` writes the same value).
///
/// A real run also emits a `SymbolInformation` table for the symbols it defines.
/// It is omitted here because the importer reads occurrences, and a table would
/// assert a display name and a kind that nothing in this test checks.
fn index_bytes() -> Vec<u8> {
    /// One definition occurrence: a packed range, the SCIP symbol, and the
    /// `Definition` role.
    fn occurrence(range: [u64; 4], symbol: &str) -> Wire {
        let mut packed = Wire::default();
        for value in range {
            packed.varint(value);
        }
        let mut occurrence = Wire::default();
        occurrence.bytes(1, &packed.0); // range, as line/col pairs
        occurrence.bytes(2, symbol.as_bytes()); // symbol
        occurrence.uint(3, 1); // symbol_roles: SymbolRole::Definition
        occurrence
    }

    let mut tool = Wire::default();
    tool.bytes(1, b"scip-clang"); // name
    tool.bytes(2, b"2026-11-01"); // version

    let mut metadata = Wire::default();
    metadata.message(2, &tool); // tool_info
    metadata.bytes(3, b"file:///workspace"); // project_root

    let mut document = Wire::default();
    document.bytes(1, CPP_PATH.as_bytes()); // relative_path
    document.message(
        2,
        &occurrence(LOAD_RANGES[0], "scip-clang cxx . . load(int)."),
    );
    document.message(
        2,
        &occurrence(
            LOAD_RANGES[1],
            "scip-clang cxx . . load(`const std::string&`).",
        ),
    );
    document.bytes(4, b"cpp"); // language
    document.uint(6, 1); // position_encoding: UTF8CodeUnitOffsetFromLineStart

    let mut index = Wire::default();
    index.message(1, &metadata); // metadata
    index.message(2, &document); // documents
    index.0
}

#[test]
fn the_recorded_index_is_what_its_generator_writes() -> Result<(), Box<dyn std::error::Error>> {
    // The provenance check: the committed bytes are a function of this file, not
    // a binary nobody can rebuild. An edit to [`CPP`] that moved the two
    // identifiers would fail here, and the fix is to run
    // `regenerate_recorded_index` and review the diff.
    assert_eq!(
        std::fs::read(recorded_index_path())?,
        index_bytes(),
        "tests/index/overload.scip is not what `index_bytes` writes; run \
         `cargo test -p replen-extract --test overload -- --ignored regenerate_recorded_index` \
         and review the diff"
    );
    Ok(())
}

/// Rewrite `tests/index/overload.scip` from [`index_bytes`].
///
/// Ignored by default, for the reason `golden::regenerate` is: a test that
/// rewrites its own expectation passes no matter what. This is a tool a human
/// runs and reviews.
#[test]
#[ignore = "rewrites the committed index; run it and review the diff"]
fn regenerate_recorded_index() -> Result<(), Box<dyn std::error::Error>> {
    let path = recorded_index_path();
    std::fs::write(&path, index_bytes())?;
    println!("wrote {}", path.display());
    Ok(())
}

#[test]
fn a_precise_row_whose_key_differs_is_a_second_row() -> Result<(), Box<dyn std::error::Error>> {
    // The control for the test above, and the reason its two rows are worth
    // something. The graph keys a symbol by `(project, key)` and not by
    // scip_id, so a precise draft written under a *different* key becomes a row
    // of its own: this test writes one, spelled the way a SCIP descriptor
    // spells the same parameters, and the graph holds a third row. The write
    // path can therefore tell two spellings apart; the test above passes
    // because the importer copied the approximate key, not because nothing
    // could have differed.
    let project = ProjectKey::parse("demo")?;
    let outline = extract(Language::Cpp, CPP_PATH, CPP)?;
    let drafts = outline.drafts(&project)?;
    let (mut approximate, file) = batch(&project, CPP_PATH, Language::Cpp.name())?;
    drafts.append_to(&mut approximate, &file);
    let mut graph = Graph::open_in_memory()?;
    graph.write(&approximate)?;

    // `scip-clang` writes a C++ function's descriptor as `load(int).`: the
    // parameter list as the declaration wrote it, without the parameter name.
    // The approximate tier spells the same parameters with their names, so the
    // two spellings of one definition differ, which is exactly the disagreement
    // a precise pass has to reconcile by position rather than by text.
    let occurrence = ScipOccurrence::new(
        "scip-clang cxx . . load(int).",
        CPP_PATH,
        outline.symbols[0].range,
    )?;
    let key = local_key(CPP_PATH, "load(int)");
    assert_ne!(
        key,
        drafts.symbols[0].symbol_ref()?.key(),
        "the two tiers spell one definition differently"
    );
    let (mut precise, _) = batch(&project, CPP_PATH, Language::Cpp.name())?;
    precise.file(file);
    precise.symbol(
        SymbolDraft::new(
            &project,
            key,
            "load",
            SymbolKind::Function,
            CPP_PATH,
            outline.symbols[0].range,
        )?
        .precise(&occurrence),
    )?;
    graph.write(&precise)?;

    let dump = graph.canonical_dump()?;
    let rows = table(&dump, "symbols");
    assert_eq!(
        rows.len(),
        3,
        "a precise row spelled differently did not become its own row: {rows:?}"
    );
    Ok(())
}
