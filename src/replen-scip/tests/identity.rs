//! The precise tier's properties, against fixtures recorded in the shape the
//! indexers emit.
//!
//! # Why the fixtures are built rather than committed as bytes
//!
//! No test in this tree may invoke a real indexer: `rust-analyzer`, `scip-clang`,
//! `scip-python` and `scip-typescript` are not gate prerequisites, and a test
//! that needed one would be a test that passes on the machine that has it. So the
//! index a real run produces is *recorded here as data* - the same protobuf
//! messages, the same symbol strings, the same ranges - and the assertions are
//! about the compiler's answers rather than about a file's digest. A fixture that
//! drifted from an indexer's output would have to be edited by hand, which is a
//! change a reviewer can see.
//!
//! # What is asserted, and why it is the whole point
//!
//! - [`rust_scip_matches_ra`] runs the real approximate tier over the same
//!   source, imports the recorded index, and asserts that the two tiers produce
//!   **one row per definition** - not two - while the approximate tier alone
//!   cannot tell `Store::len` from `Cache::len`.
//! - [`cpp_scip_matches_clang`] does the same for a C++ fixture where the same
//!   method name is declared in two classes and defined out of line.
//! - The rest pin the refusals: a dirty document falls back and is named, an
//!   external symbol is not a definition, two overloads are reported rather than
//!   collapsed, and no edge the approximate tier produces is ever `exact`.

use std::collections::BTreeMap;

use replen_base::replen_extract::{Language, extract};
use replen_base::replen_graph::{
    Confidence, FileSpec, Graph, ProjectKey, ProjectSpec, Provenance, Snapshot, local_key,
};
use replen_base::replen_scip::{
    Approximate, ApproximateSymbol, Encoding, Freshness, Importer, Roles, ScipDrafts, ScipError,
    ScipIndex, separator,
};

/// The Rust fixture. The same `open` and `len` on two types, and a caller that
/// names both: the case a name match cannot resolve and a compiler can.
const RUST: &str = r"pub struct Store {
    items: Vec<String>,
}

impl Store {
    pub fn open() -> Store {
        Store { items: Vec::new() }
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }
}

pub struct Cache {
    items: Vec<String>,
}

impl Cache {
    pub fn open() -> Cache {
        Cache { items: Vec::new() }
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }
}

pub fn build() -> usize {
    Store::open().len() + Cache::open().len()
}
";

/// The C++ fixture: one method name, declared in two classes, defined out of
/// line, and called on both.
const CPP: &str = r"struct Circle {
    double radius;
    double area() const;
};

struct Square {
    double side;
    double area() const;
};

double Circle::area() const { return 3.14 * radius * radius; }

double Square::area() const { return side * side; }

double total(const Circle& circle, const Square& square) {
    return circle.area() + square.area();
}
";

/// The SCIP symbol of a Rust definition in the fixture crate.
fn rust_symbol(descriptor: &str) -> String {
    format!("rust-analyzer cargo fixture 0.1.0 {descriptor}")
}

/// The SCIP symbol of a C++ definition in the fixture.
fn cpp_symbol(descriptor: &str) -> String {
    format!("scip-clang cxx . . {descriptor}")
}

/// A definition or reference at `range` naming `symbol`.
fn occurrence(symbol: &str, range: [i32; 4], roles: i32) -> scip::types::Occurrence {
    let mut occurrence = scip::types::Occurrence::new();
    occurrence.symbol.push_str(symbol);
    occurrence.range = range.to_vec();
    occurrence.symbol_roles = roles;
    occurrence
}

/// What an indexer says about a symbol.
fn information(
    symbol: &str,
    display: &str,
    kind: scip::types::symbol_information::Kind,
) -> scip::types::SymbolInformation {
    let mut information = scip::types::SymbolInformation::new();
    information.symbol.push_str(symbol);
    information.display_name.push_str(display);
    information.kind = protobuf::EnumOrUnknown::new(kind);
    information
}

/// A document, with the encoding the indexer would have set.
fn document(
    path: &str,
    language: &str,
    encoding: scip::types::PositionEncoding,
    occurrences: Vec<scip::types::Occurrence>,
    symbols: Vec<scip::types::SymbolInformation>,
) -> scip::types::Document {
    let mut document = scip::types::Document::new();
    document.relative_path.push_str(path);
    document.language.push_str(language);
    document.position_encoding = protobuf::EnumOrUnknown::new(encoding);
    document.occurrences = occurrences;
    document.symbols = symbols;
    document
}

/// An index, with the metadata every indexer writes.
fn index(
    tool: &str,
    documents: Vec<scip::types::Document>,
    external: Vec<scip::types::SymbolInformation>,
) -> scip::types::Index {
    let mut metadata = scip::types::Metadata::new();
    metadata.version =
        protobuf::EnumOrUnknown::new(scip::types::ProtocolVersion::UnspecifiedProtocolVersion);
    metadata.project_root = String::from("file:///workspace");
    let mut info = scip::types::ToolInfo::new();
    info.name.push_str(tool);
    info.version = String::from("2026-11-01");
    metadata.tool_info = protobuf::MessageField::some(info);
    let mut index = scip::types::Index::new();
    index.metadata = protobuf::MessageField::some(metadata);
    index.documents = documents;
    index.external_symbols = external;
    index
}

/// Encode an index the way an indexer writes it.
fn encode(index: &scip::types::Index) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    Ok(protobuf::Message::write_to_bytes(index)?)
}

/// The index a `rust-analyzer scip` run over [`RUST`] produces.
///
/// Every range is the identifier's, which is what the protocol asks for, and the
/// references in `build` name `Store#len().` and `Cache#len().` - two different
/// symbols whose spelling is one word.
fn rust_index() -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    use scip::types::symbol_information::Kind;
    let store = rust_symbol("Store#");
    let cache = rust_symbol("Cache#");
    let store_items = rust_symbol("Store#items.");
    let cache_items = rust_symbol("Cache#items.");
    let store_open = rust_symbol("Store#open().");
    let cache_open = rust_symbol("Cache#open().");
    let store_len = rust_symbol("Store#len().");
    let cache_len = rust_symbol("Cache#len().");
    let build = rust_symbol("build().");
    let vec_new = String::from("rust-analyzer cargo alloc 1.0.0 Vec#new().");

    let occurrences = vec![
        // definitions
        occurrence(&store, [0, 11, 0, 16], Roles::DEFINITION),
        occurrence(&store_items, [1, 4, 1, 9], Roles::DEFINITION),
        occurrence(&store_open, [5, 11, 5, 15], Roles::DEFINITION),
        occurrence(&store_len, [9, 11, 9, 14], Roles::DEFINITION),
        occurrence(&cache, [14, 11, 14, 16], Roles::DEFINITION),
        occurrence(&cache_items, [15, 4, 15, 9], Roles::DEFINITION),
        occurrence(&cache_open, [19, 11, 19, 15], Roles::DEFINITION),
        occurrence(&cache_len, [23, 11, 23, 14], Roles::DEFINITION),
        occurrence(&build, [28, 7, 28, 12], Roles::DEFINITION),
        // Store::open
        occurrence(&store, [5, 21, 5, 26], Roles::READ),
        occurrence(&store, [6, 8, 6, 13], Roles::READ),
        occurrence(&store_items, [6, 16, 6, 21], Roles::WRITE),
        occurrence(&vec_new, [6, 23, 6, 31], Roles::READ),
        // Store::len
        occurrence(&store_items, [10, 13, 10, 18], Roles::READ),
        occurrence(&store_len, [10, 19, 10, 22], Roles::READ),
        // Cache::open
        occurrence(&cache, [19, 21, 19, 26], Roles::READ),
        occurrence(&cache, [20, 8, 20, 13], Roles::READ),
        occurrence(&cache_items, [20, 16, 20, 21], Roles::WRITE),
        occurrence(&vec_new, [20, 23, 20, 31], Roles::READ),
        // Cache::len
        occurrence(&cache_items, [24, 13, 24, 18], Roles::READ),
        occurrence(&cache_len, [24, 19, 24, 22], Roles::READ),
        // build: the two calls a name match cannot tell apart
        occurrence(&store, [29, 4, 29, 9], Roles::READ),
        occurrence(&store_open, [29, 11, 29, 15], Roles::READ),
        occurrence(&store_len, [29, 18, 29, 21], Roles::READ),
        occurrence(&cache, [29, 26, 29, 31], Roles::READ),
        occurrence(&cache_open, [29, 33, 29, 37], Roles::READ),
        occurrence(&cache_len, [29, 40, 29, 43], Roles::READ),
    ];
    let symbols = vec![
        information(&store, "Store", Kind::Struct),
        information(&store_items, "items", Kind::Field),
        information(&store_open, "open", Kind::Function),
        information(&store_len, "len", Kind::Method),
        information(&cache, "Cache", Kind::Struct),
        information(&cache_items, "items", Kind::Field),
        information(&cache_open, "open", Kind::Function),
        information(&cache_len, "len", Kind::Method),
        information(&build, "build", Kind::Function),
    ];
    let external = vec![information(&vec_new, "new", Kind::Function)];
    encode(&index(
        "rust-analyzer",
        vec![document(
            "src/store.rs",
            "rust",
            scip::types::PositionEncoding::UTF8CodeUnitOffsetFromLineStart,
            occurrences,
            symbols,
        )],
        external,
    ))
}

/// The index a `scip-clang` run over [`CPP`] produces.
fn cpp_index() -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    use scip::types::symbol_information::Kind;
    let circle = cpp_symbol("Circle#");
    let square = cpp_symbol("Square#");
    let circle_radius = cpp_symbol("Circle#radius.");
    let square_side = cpp_symbol("Square#side.");
    let circle_area = cpp_symbol("Circle#area().");
    let square_area = cpp_symbol("Square#area().");
    let total = cpp_symbol("total().");
    let declaration = Roles::DEFINITION | Roles::FORWARD;

    let occurrences = vec![
        occurrence(&circle, [0, 7, 0, 13], Roles::DEFINITION),
        occurrence(&circle_radius, [1, 11, 1, 17], Roles::DEFINITION),
        // declared in the class, defined on line 11
        occurrence(&circle_area, [2, 11, 2, 15], declaration),
        occurrence(&circle_area, [10, 15, 10, 19], Roles::DEFINITION),
        occurrence(&square, [5, 7, 5, 13], Roles::DEFINITION),
        occurrence(&square_side, [6, 11, 6, 15], Roles::DEFINITION),
        occurrence(&square_area, [7, 11, 7, 15], declaration),
        occurrence(&square_area, [12, 15, 12, 19], Roles::DEFINITION),
        occurrence(&total, [14, 7, 14, 12], Roles::DEFINITION),
        // the signature of `total`
        occurrence(&circle, [14, 19, 14, 25], Roles::READ),
        occurrence(&square, [14, 41, 14, 47], Roles::READ),
        // the calls, which name two different definitions
        occurrence(&circle_area, [15, 18, 15, 22], Roles::READ),
        occurrence(&square_area, [15, 34, 15, 38], Roles::READ),
    ];
    let symbols = vec![
        information(&circle, "Circle", Kind::Struct),
        information(&circle_radius, "radius", Kind::Field),
        information(&circle_area, "area", Kind::Method),
        information(&square, "Square", Kind::Struct),
        information(&square_side, "side", Kind::Field),
        information(&square_area, "area", Kind::Method),
        information(&total, "total", Kind::Function),
    ];
    encode(&index(
        "scip-clang",
        vec![document(
            "src/shape.cpp",
            "cpp",
            scip::types::PositionEncoding::UTF8CodeUnitOffsetFromLineStart,
            occurrences,
            symbols,
        )],
        Vec::new(),
    ))
}

/// The approximate tier's view of one document, built from a real extraction.
fn approximate_of(
    path: &str,
    language: Language,
    source: &str,
) -> Result<Approximate, Box<dyn std::error::Error>> {
    let mut approximate = Approximate::new();
    let outline = extract(language, path, source)?;
    for symbol in &outline.symbols {
        approximate.add(
            path,
            ApproximateSymbol::new(
                symbol.name.clone(),
                symbol.qualified.clone(),
                symbol.kind,
                symbol.span.start(),
                symbol.span.end(),
            ),
        );
    }
    Ok(approximate)
}

/// One document's source, keyed the way the importer wants it.
fn sources(path: &str, source: &str) -> BTreeMap<String, String> {
    let mut sources = BTreeMap::new();
    sources.insert(path.to_owned(), source.to_owned());
    sources
}

/// A batch holding the project and the file row, which every draft names.
fn batch(
    project: &ProjectKey,
    path: &str,
    language: &str,
) -> Result<Snapshot, Box<dyn std::error::Error>> {
    let mut batch = Snapshot::new();
    batch.project(ProjectSpec::new(project.clone(), "Fixture", ".")?);
    batch.file(FileSpec::new(project, path, language, "hash")?);
    Ok(batch)
}

/// The rows of one table of a graph's canonical dump.
///
/// The dump is the graph's own idea of logical identity - foreign keys resolved,
/// `NULL` spelled out - so an assertion over it is an assertion over what the
/// graph holds, not over what a query happens to return.
fn table<'a>(dump: &'a str, name: &str) -> Vec<Vec<&'a str>> {
    let mut rows = Vec::new();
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

/// The exact edges of a dump, and the assertion that they all came from SCIP.
///
/// The schema carries this rule as a `CHECK`; this is the same rule read back
/// out of the rows, because a test that only asserted the type would pass on a
/// writer that bypassed it.
fn exact_edges(dump: &str) -> Vec<Vec<&str>> {
    let edges = table(dump, "edges");
    for row in &edges {
        assert!(
            row[5] != "exact" || row[6] == "scip",
            "an exact edge from {}: {}",
            row[6],
            row.join("|")
        );
    }
    edges.into_iter().filter(|row| row[5] == "exact").collect()
}

/// Whether a dotted name's last segment is `len`.
fn names_len(name: &str) -> bool {
    name.rsplit_once('.')
        .is_some_and(|(_, field)| field == "len")
}

#[test]
fn rust_scip_matches_ra() -> Result<(), Box<dyn std::error::Error>> {
    let project = ProjectKey::parse("fixture")?;
    let path = "src/store.rs";
    let index = ScipIndex::decode(&rust_index()?)?;
    let sources = sources(path, RUST);
    let approximate = approximate_of(path, Language::Rust, RUST)?;

    // The index itself: nine definitions, and two references that share a name
    // and do not share a definition.
    assert_eq!(index.definitions(), 9);
    let document = index.document(path).ok_or("the document is missing")?;
    assert_eq!(document.language, "rust");
    assert_eq!(document.encoding, Encoding::Utf8);
    assert!(index.symbol(&rust_symbol("Store#len().")).is_some());
    assert!(index.symbol(&rust_symbol("Cache#len().")).is_some());

    let drafts = Importer::new(&project, &index)
        .with_sources(&sources)
        .with_approximate(&approximate)
        .drafts()?;

    // One row per definition, and every one of them matched the approximate
    // tier rather than falling back to a SCIP spelling.
    assert_eq!(drafts.report.definitions, 9);
    assert_eq!(drafts.report.definitions, drafts.report.matched);
    assert_eq!(drafts.report.precise_only, 0);
    assert_eq!(drafts.report.external, 2, "two references to `Vec::new`");
    assert_eq!(drafts.report.exact_edges, 16);
    assert!(!drafts.report.is_degraded());

    // Every key is the approximate tier's, which is what makes one definition
    // one row: the graph's identity is `path#qualified_name`.
    let outline = extract(Language::Rust, path, RUST)?;
    let mut found: Vec<String> = drafts
        .symbols
        .iter()
        .map(|draft| Ok(draft.symbol_ref()?.key().to_owned()))
        .collect::<Result<Vec<String>, replen_base::replen_graph::GraphError>>()?;
    let mut expected: Vec<String> = outline
        .symbols
        .iter()
        .map(|symbol| local_key(path, &symbol.qualified))
        .collect();
    found.sort();
    expected.sort();
    assert_eq!(found, expected);

    // Every edge is exact, and every one came from SCIP.
    for edge in &drafts.edges {
        assert_eq!(edge.confidence(), Confidence::Exact);
        assert_eq!(edge.provenance(), Provenance::Scip);
    }

    // The approximate tier alone cannot say which `len` is meant: the two call
    // sites are spelled with the same word, and only one of them names
    // `Cache::len`.
    let lens: Vec<&str> = outline
        .references
        .iter()
        .filter(|reference| names_len(&reference.name))
        .map(|reference| reference.name.as_str())
        .collect();
    assert_eq!(
        lens,
        [
            "self.items.len",
            "self.items.len",
            "Store::open().len",
            "Cache::open().len"
        ]
    );

    // Write both tiers, approximate first. The order no longer matters - the
    // upsert coalesces `scip_id` rather than assigning it - but this test keeps
    // writing it in this order because it is checking identity, not ordering.
    // `replen-graph`'s tests/write_order.rs is where the ordering property lives.
    let mut batch = batch(&project, path, "rust")?;
    let file = FileSpec::new(&project, path, "rust", "hash")?;
    outline.drafts(&project)?.append_to(&mut batch, &file);
    drafts.append_to(&mut batch);
    let mut graph = Graph::open_in_memory()?;
    graph.write(&batch)?;

    let dump = graph.canonical_dump()?;
    let symbols = table(&dump, "symbols");
    assert_eq!(symbols.len(), 9, "one row per definition, not two:\n{dump}");
    for row in &symbols {
        assert_ne!(row[2], "\u{1d}", "{} has no scip_id", row[1]);
    }
    let store_len = symbols
        .iter()
        .find(|row| row[1] == "src/store.rs#Store::len")
        .ok_or("Store::len is missing")?;
    let cache_len = symbols
        .iter()
        .find(|row| row[1] == "src/store.rs#Cache::len")
        .ok_or("Cache::len is missing")?;
    assert_eq!(store_len[2], rust_symbol("Store#len()."));
    assert_eq!(cache_len[2], rust_symbol("Cache#len()."));
    assert_ne!(store_len[2], cache_len[2], "one name, two definitions");
    // The precise tier adds an identity; it does not churn the row it confirms.
    // The name a human searches for and the kind stay the approximate tier's,
    // so a re-index does not flip `Store::len` to `len` and `method` to
    // whatever the indexer called it.
    assert_eq!(store_len[3], "Store::len");
    assert_eq!(store_len[4], "method");
    let store = symbols
        .iter()
        .find(|row| row[1] == "src/store.rs#Store")
        .ok_or("Store is missing")?;
    assert_eq!((store[3], store[4]), ("Store", "class"));

    let exact = exact_edges(&dump);
    assert_eq!(exact.len(), 16);
    let from_build: Vec<&str> = exact
        .iter()
        .filter(|row| row[1] == "src/store.rs#build")
        .map(|row| row[3])
        .collect();
    assert!(
        from_build.contains(&"src/store.rs#Store::len"),
        "{from_build:?}"
    );
    assert!(
        from_build.contains(&"src/store.rs#Cache::len"),
        "{from_build:?}"
    );
    Ok(())
}

#[test]
fn cpp_scip_matches_clang() -> Result<(), Box<dyn std::error::Error>> {
    let project = ProjectKey::parse("fixture")?;
    let path = "src/shape.cpp";
    let index = ScipIndex::decode(&cpp_index()?)?;
    let sources = sources(path, CPP);
    let approximate = approximate_of(path, Language::Cpp, CPP)?;

    assert_eq!(index.definitions(), 7);
    let drafts = Importer::new(&project, &index)
        .with_sources(&sources)
        .with_approximate(&approximate)
        .drafts()?;

    assert_eq!(drafts.report.definitions, 7);
    // The out-of-line definitions are matched through their declarations: the
    // approximate tier saw the declaration, and the match reaches it.
    assert_eq!(drafts.report.matched, 7);
    assert_eq!(drafts.report.precise_only, 0);
    assert_eq!(drafts.report.duplicates, 0);
    assert_eq!(drafts.report.external, 0);

    // `total` calls two methods that share a spelling and are two symbols.
    let calls: Vec<&str> = drafts
        .edges
        .iter()
        .filter(|edge| edge.src().key() == "src/shape.cpp#total")
        .map(|edge| edge.dst().key())
        .collect();
    assert!(calls.contains(&"src/shape.cpp#Circle::area"), "{calls:?}");
    assert!(calls.contains(&"src/shape.cpp#Square::area"), "{calls:?}");
    for edge in &drafts.edges {
        assert_eq!(edge.confidence(), Confidence::Exact);
        assert_eq!(edge.provenance(), Provenance::Scip);
    }

    // One row per definition once both tiers are written.
    let mut batch = batch(&project, path, "cpp")?;
    let file = FileSpec::new(&project, path, "cpp", "hash")?;
    extract(Language::Cpp, path, CPP)?
        .drafts(&project)?
        .append_to(&mut batch, &file);
    drafts.append_to(&mut batch);
    let mut graph = Graph::open_in_memory()?;
    graph.write(&batch)?;
    let dump = graph.canonical_dump()?;
    assert_eq!(table(&dump, "symbols").len(), 7, "{dump}");
    assert_eq!(exact_edges(&dump).len(), 6);
    Ok(())
}

/// The project-local key each draft symbol claims, in draft order.
fn keys_of(drafts: &ScipDrafts) -> Result<Vec<String>, replen_base::replen_graph::GraphError> {
    drafts
        .symbols
        .iter()
        .map(|draft| Ok(draft.symbol_ref()?.key().to_owned()))
        .collect()
}

#[test]
fn the_match_path_and_the_fallback_path_are_told_apart() -> Result<(), Box<dyn std::error::Error>> {
    // A `rust-analyzer` symbol carries the module path from the crate root, so
    // a method in this file is `store/Store#open().`; the approximate tier only
    // knows containers inside one file, so it spells `Store::open`. The two
    // spellings differ here, and which one a definition is keyed by is the
    // difference between one row and two.
    //
    // The two fixtures above cannot see it: there the descriptor chain and the
    // file-local containers spell the same thing, so a key forced to the SCIP
    // path would agree with a matched key on every row they assert. This is the
    // fixture that tells the two paths apart.
    let project = ProjectKey::parse("fixture")?;
    let path = "src/store.rs";
    let source =
        "pub struct Store;\nimpl Store {\n    pub fn open() -> Store {\n        Store\n    }\n}\n";
    let store = String::from("rust-analyzer cargo fixture 0.1.0 store/Store#");
    let open = String::from("rust-analyzer cargo fixture 0.1.0 store/Store#open().");
    let bytes = encode(&index(
        "rust-analyzer",
        vec![document(
            path,
            "rust",
            scip::types::PositionEncoding::UTF8CodeUnitOffsetFromLineStart,
            vec![
                occurrence(&store, [0, 11, 0, 16], Roles::DEFINITION),
                occurrence(&open, [2, 11, 2, 15], Roles::DEFINITION),
            ],
            Vec::new(),
        )],
        Vec::new(),
    ))?;
    let index = ScipIndex::decode(&bytes)?;
    let sources = sources(path, source);
    let approximate = approximate_of(path, Language::Rust, source)?;

    // Matched: the approximate tier saw both definitions, so both keys are its
    // spelling, and neither carries the module path from the descriptor chain.
    let matched = Importer::new(&project, &index)
        .with_sources(&sources)
        .with_approximate(&approximate)
        .drafts()?;
    assert_eq!(matched.report.matched, 2);
    assert_eq!(matched.report.precise_only, 0);
    let mut keys = keys_of(&matched)?;
    keys.sort();
    assert_eq!(
        keys,
        ["src/store.rs#Store", "src/store.rs#Store::open"],
        "a matched definition was not keyed by the approximate tier"
    );

    // Unmatched: the approximate tier saw nothing, so the key is the descriptor
    // path joined with the language's separator. That is the fallback, and it is
    // a different key on purpose.
    let fallback = Importer::new(&project, &index)
        .with_sources(&sources)
        .drafts()?;
    assert_eq!(fallback.report.matched, 0);
    assert_eq!(fallback.report.precise_only, 2);
    let mut keys = keys_of(&fallback)?;
    keys.sort();
    assert_eq!(
        keys,
        [
            "src/store.rs#store::Store",
            "src/store.rs#store::Store::open"
        ]
    );
    Ok(())
}

#[test]
fn a_dirty_document_falls_back_and_says_so() -> Result<(), Box<dyn std::error::Error>> {
    let project = ProjectKey::parse("fixture")?;
    let path = "src/store.rs";
    let index = ScipIndex::decode(&rust_index()?)?;
    let sources = sources(path, RUST);
    let fresh = Freshness::at("abc").with_dirty(path);

    let drafts = Importer::new(&project, &index)
        .with_sources(&sources)
        .with_freshness(&fresh)
        .drafts()?;

    // Nothing precise was written for the dirty document, and the report says
    // which document it was: a dirty tree is reported, not hidden.
    assert!(drafts.is_empty());
    assert_eq!(drafts.report.documents, 0);
    assert_eq!(drafts.report.dirty, vec![String::from(path)]);
    assert!(drafts.report.is_degraded());
    Ok(())
}

#[test]
fn an_external_symbol_is_not_a_definition() -> Result<(), Box<dyn std::error::Error>> {
    let project = ProjectKey::parse("fixture")?;
    let path = "src/store.rs";
    let index = ScipIndex::decode(&rust_index()?)?;
    let sources = sources(path, RUST);
    let drafts = Importer::new(&project, &index)
        .with_sources(&sources)
        .drafts()?;

    // `Vec::new` is defined in a package this index does not cover: it is
    // counted as an unresolved reference and never becomes a row.
    assert_eq!(drafts.report.external, 2);
    assert!(
        !index
            .documents()
            .iter()
            .flat_map(replen_base::replen_scip::Document::definitions)
            .any(|occurrence| occurrence.symbol.contains("Vec#new"))
    );
    assert!(
        index
            .external()
            .iter()
            .any(|symbol| symbol.symbol.contains("Vec#new"))
    );
    Ok(())
}

#[test]
fn two_overloads_in_one_file_are_reported() -> Result<(), Box<dyn std::error::Error>> {
    // Two C++ overloads of one name in one file. The approximate tier collapses
    // them to one key, so the precise tier cannot give them two rows without
    // breaking the agreement that makes one definition one row. It reports the
    // collision instead of picking a winner; K3.4b is the item that fixes it.
    let project = ProjectKey::parse("fixture")?;
    let path = "src/overload.cpp";
    let source = "int f(int a) { return a; }\nint f(long a) { return 1; }\n";
    let first = cpp_symbol("f(+1).");
    let second = cpp_symbol("f(+2).");
    let bytes = encode(&index(
        "scip-clang",
        vec![document(
            path,
            "cpp",
            scip::types::PositionEncoding::UTF8CodeUnitOffsetFromLineStart,
            vec![
                occurrence(&first, [0, 4, 0, 5], Roles::DEFINITION),
                occurrence(&second, [1, 4, 1, 5], Roles::DEFINITION),
            ],
            Vec::new(),
        )],
        Vec::new(),
    ))?;
    let index = ScipIndex::decode(&bytes)?;
    let sources = sources(path, source);
    let error = Importer::new(&project, &index)
        .with_sources(&sources)
        .drafts();
    assert!(
        matches!(
            &error,
            Err(ScipError::Collision { document, key, .. })
                if document == path && key == "src/overload.cpp#f"
        ),
        "unexpected: {error:?}"
    );
    Ok(())
}

#[test]
fn no_tree_sitter_edge_is_exact() -> Result<(), Box<dyn std::error::Error>> {
    // The approximate tier's rows, on their own, never claim exactness: the type
    // will not hold the claim without a precise occurrence.
    let project = ProjectKey::parse("fixture")?;
    let path = "src/store.rs";
    let outline = extract(Language::Rust, path, RUST)?;
    let drafts = outline.drafts(&project)?;
    assert_ne!(drafts.edges, [] as [replen_base::replen_graph::Edge; 0]);
    for edge in &drafts.edges {
        assert_ne!(edge.confidence(), Confidence::Exact);
        assert_eq!(edge.provenance(), Provenance::TreeSitter);
    }
    Ok(())
}

#[test]
fn separators_agree_with_the_extractor() -> Result<(), Box<dyn std::error::Error>> {
    // The fallback key is only useful when it is spelled the way the extractor
    // spells it, so the two tables are held to each other here rather than
    // discovered to differ in production.
    for (language, path, source) in [
        (
            Language::Rust,
            "src/a.rs",
            "pub struct S { }\nimpl S { fn f(&self) {} }\n",
        ),
        (Language::Cpp, "src/a.cpp", "struct S { void f(); };\n"),
        (
            Language::Python,
            "a.py",
            "class S:\n    def f(self):\n        pass\n",
        ),
        (Language::TypeScript, "a.ts", "class S { f(): void {} }\n"),
    ] {
        let outline = extract(language, path, source)?;
        let nested = outline
            .symbols
            .iter()
            .find(|symbol| symbol.qualified.contains(separator(language.name())))
            .ok_or("the fixture has no nested symbol")?;
        let parts = nested.qualified.split(separator(language.name())).count();
        assert!(parts > 1, "{}", nested.qualified);
    }
    Ok(())
}

#[test]
fn a_document_without_source_is_refused() -> Result<(), Box<dyn std::error::Error>> {
    // Positions are in the indexer's units and the graph stores bytes, so a
    // document with no text cannot be placed. The refusal is typed rather than a
    // guess that the columns were bytes all along.
    let project = ProjectKey::parse("fixture")?;
    let index = ScipIndex::decode(&rust_index()?)?;
    let error = Importer::new(&project, &index).drafts();
    assert!(
        matches!(&error, Err(ScipError::MissingSource { document }) if document == "src/store.rs"),
        "unexpected: {error:?}"
    );
    Ok(())
}
