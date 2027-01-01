//! Shared fixtures for the graph's integration tests.
//!
//! Every identifier, path, range and hash is fixed. A fixture that changed
//! between runs would make the canonical dump impossible to compare and would
//! hide the drift these tests exist to catch, so nothing here mints a value or
//! reads a clock.
//!
//! The one piece of host state a file-backed test cannot avoid is a temporary
//! directory. [`replen_base::replen_testkit::TempDir`] owns it: the root is `REPLEN_TEST_TMPDIR`
//! when set and `/tmp/opencode` otherwise, and each test gets its own directory
//! named from its label, the process id, a counter and the clock, so two
//! concurrent runs cannot collide. The guard is shared with every other crate
//! in this tree rather than copied, because four copies of it is how the
//! fixtures ended up in `/tmp` in the first place.
//!
//! The fixture is delivered as a sequence of batches, because that is what an
//! incremental build is: projects and files, then symbols and occurrences,
//! then the edges and the knowledge layer. `fixture()` merges them into one for
//! a rebuild, and [`Fixture::batches`] hands them over one at a time.
//!
//! `dead_code` is allowed because each test file includes this module and uses
//! a different part of it; the crate denies warnings, so the alternative is
//! five near-copies of the same fixture.

use std::error::Error;

use replen_base::replen_graph::{
    ClaimKind, ClaimSpec, ClaimState, CoverageStatus, Edge, EdgeKind, EdgeSource, FileSpec,
    LabelOrigin, LabelSpec, NodeLabelSpec, NodeRef, NoteLink, NoteLinkKind, NoteSpec,
    OccurrenceDraft, OccurrenceRole, ProjectKey, ProjectSpec, Provenance, Range, ScipOccurrence,
    Site, Snapshot, SymbolDraft, SymbolKind, SymbolRef, Visibility, local_key,
};

/// The project the fixture's symbols mostly live in.
pub const CORE: &str = "core";

/// A second project, so the fixture proves the graph is not single-project.
pub const APP: &str = "app";

/// The note the fixture's claims are in.
pub const NOTE: &str = "notes/store.md";

/// The SCIP symbol of `Store::open`, as an indexer would spell it.
pub const OPEN_SCIP: &str = "scip-rust cargo . . Store#open().";

/// The fixture, in the order an incremental build would apply it.
pub struct Fixture {
    /// The batches, in dependency order.
    pub batches: Vec<Snapshot>,
    /// `core:src/store.rs#Store`.
    pub store: SymbolRef,
    /// `core:src/store.rs#Store::open`.
    pub open: SymbolRef,
    /// `core:src/store.rs#Store::close`.
    pub close: SymbolRef,
    /// `core:src/main.rs#main`.
    pub main: SymbolRef,
    /// `app:src/lib.rs#run`.
    pub run: SymbolRef,
}

impl Fixture {
    /// Every batch merged into one, which is what a rebuild replays.
    #[must_use]
    pub fn merged(&self) -> Snapshot {
        let mut merged = Snapshot::new();
        for batch in &self.batches {
            merged.merge(batch);
        }
        merged
    }
}

/// The projects and the files discovery found.
fn project_batch(core: &ProjectKey, app: &ProjectKey) -> Result<Snapshot, Box<dyn Error>> {
    let mut first = Snapshot::new();
    first.project(ProjectSpec::new(core.clone(), "Core", "crates/core")?);
    first.project(ProjectSpec::new(app.clone(), "App", "crates/app")?);
    first.file(FileSpec::new(core, "src/store.rs", "rust", "hash-store")?.sized(1_200)?);
    first.file(FileSpec::new(core, "src/main.rs", "rust", "hash-main")?.sized(300)?);
    first.file(FileSpec::new(app, "src/lib.rs", "rust", "hash-lib")?.sized(90)?);
    Ok(first)
}

/// The five symbols, one of them carrying the precise evidence.
fn symbol_batch(
    core: &ProjectKey,
    app: &ProjectKey,
    store: &SymbolRef,
    occurrence: &ScipOccurrence,
) -> Result<Snapshot, Box<dyn Error>> {
    let mut second = Snapshot::new();
    second.symbol(
        SymbolDraft::new(
            core,
            local_key("src/store.rs", "Store"),
            "Store",
            SymbolKind::Type,
            "src/store.rs",
            Range::new(2, 0, 40, 1)?,
        )?
        .signed("pub struct Store")
        .with_visibility(Visibility::Public),
    )?;
    second.symbol(
        SymbolDraft::new(
            core,
            local_key("src/store.rs", "Store::open"),
            "Store::open",
            SymbolKind::Function,
            "src/store.rs",
            Range::new(6, 4, 9, 5)?,
        )?
        .precise(occurrence)
        .signed("pub fn open(path: &Path) -> Result<Self>")
        .in_container(store.clone())
        .with_visibility(Visibility::Public),
    )?;
    second.symbol(
        SymbolDraft::new(
            core,
            local_key("src/store.rs", "Store::close"),
            "Store::close",
            SymbolKind::Function,
            "src/store.rs",
            Range::new(11, 4, 13, 5)?,
        )?
        .signed("fn close(&mut self)")
        .in_container(store.clone())
        .with_visibility(Visibility::Private),
    )?;
    second.symbol(
        SymbolDraft::new(
            core,
            local_key("src/main.rs", "main"),
            "main",
            SymbolKind::Function,
            "src/main.rs",
            Range::new(1, 0, 5, 1)?,
        )?
        .signed("fn main()"),
    )?;
    second.symbol(
        SymbolDraft::new(
            app,
            local_key("src/lib.rs", "run"),
            "run",
            SymbolKind::Function,
            "src/lib.rs",
            Range::new(0, 0, 2, 1)?,
        )?
        .with_visibility(Visibility::Public),
    )?;
    Ok(second)
}

/// The two occurrences of `open`.
fn occurrence_batch(core: &ProjectKey, open: &SymbolRef) -> Result<Snapshot, Box<dyn Error>> {
    let mut occurrences = Snapshot::new();
    occurrences.occurrence(OccurrenceDraft::new(
        core,
        "src/store.rs",
        open.clone(),
        OccurrenceRole::Definition,
        Range::new(6, 4, 6, 16)?,
        Provenance::Scip,
    )?);
    occurrences.occurrence(OccurrenceDraft::new(
        core,
        "src/main.rs",
        open.clone(),
        OccurrenceRole::Reference,
        Range::new(3, 4, 3, 16)?,
        Provenance::TreeSitter,
    )?);
    Ok(occurrences)
}

/// The four edges.
fn edge_batch(
    main: &SymbolRef,
    open: &SymbolRef,
    close: &SymbolRef,
    run: &SymbolRef,
    store: &SymbolRef,
    occurrence: &ScipOccurrence,
) -> Snapshot {
    let mut third = Snapshot::new();
    third.edge(
        Edge::new(
            main.clone(),
            open.clone(),
            EdgeKind::Calls,
            EdgeSource::heuristic(Provenance::TreeSitter),
        )
        .at("src/main.rs", 3),
    );
    third.edge(
        Edge::new(
            main.clone(),
            store.clone(),
            EdgeKind::References,
            EdgeSource::resolved(Provenance::Resolver),
        )
        .at("src/main.rs", 2),
    );
    third.edge(
        Edge::new(
            open.clone(),
            close.clone(),
            EdgeKind::Calls,
            EdgeSource::precise(occurrence),
        )
        .at("src/store.rs", 8),
    );
    third.edge(
        Edge::new(
            run.clone(),
            open.clone(),
            EdgeKind::Calls,
            EdgeSource::unresolved(Provenance::TreeSitter),
        )
        .at("src/lib.rs", 1),
    );
    third
}

/// The knowledge layer: a note, its link, labels and a claim.
///
/// `core` is taken by value because the file label is the last row that needs
/// the project, so the caller can hand its copy over.
fn knowledge_batch(core: ProjectKey, open: &SymbolRef) -> Result<Snapshot, Box<dyn Error>> {
    let mut third = Snapshot::new();
    third.note(NoteSpec::new(
        NOTE,
        "The store",
        "# The store\n\n`Store::open` reads the log.",
        "hash-note",
    )?);
    third.note_link(NoteLink::new(
        NOTE,
        NoteLinkKind::Symbol,
        "Store::open",
        Some(open.clone()),
    )?);
    third.label(LabelSpec::new(
        "persistence",
        Some(String::from("anything that touches the disk")),
    )?);
    third.node_label(NodeLabelSpec::new(
        NodeRef::Symbol(open.clone()),
        "persistence",
        LabelOrigin::Human,
    ));
    third.node_label(NodeLabelSpec::new(
        NodeRef::File {
            project: core,
            path: String::from("src/store.rs"),
        },
        "persistence",
        LabelOrigin::Rule,
    ));
    third.node_label(NodeLabelSpec::new(
        NodeRef::Note {
            path: String::from(NOTE),
        },
        "persistence",
        LabelOrigin::Model,
    ));
    third.claim(
        ClaimSpec::new(NOTE, ClaimKind::Symbol, "Store::open", "symbol:Store::open")?
            .about(open.clone()),
    );
    third.coverage(
        ClaimState::new(NOTE, "symbol:Store::open", CoverageStatus::Fresh)?
            .computed("semantic-hash-1")
            .locked("semantic-hash-1"),
    );
    Ok(third)
}

/// Build the fixture.
///
/// # Errors
///
/// Returns an error when a fixture key or snapshot entry cannot be constructed.
pub fn fixture() -> Result<Fixture, Box<dyn Error>> {
    let core = ProjectKey::parse(CORE)?;
    let app = ProjectKey::parse(APP)?;

    let store = SymbolRef::new(&core, local_key("src/store.rs", "Store"))?;
    let open = SymbolRef::new(&core, local_key("src/store.rs", "Store::open"))?;
    let close = SymbolRef::new(&core, local_key("src/store.rs", "Store::close"))?;
    let main = SymbolRef::new(&core, local_key("src/main.rs", "main"))?;
    let run = SymbolRef::new(&app, local_key("src/lib.rs", "run"))?;

    // The one precise fact in the fixture: a SCIP indexer saw `Store::open`
    // defined here.
    let open_occurrence = ScipOccurrence::new(OPEN_SCIP, "src/store.rs", Range::new(6, 4, 6, 16)?)?;

    let first = project_batch(&core, &app)?;
    let mut second = symbol_batch(&core, &app, &store, &open_occurrence)?;
    second.merge(&occurrence_batch(&core, &open)?);
    let mut third = edge_batch(&main, &open, &close, &run, &store, &open_occurrence);
    third.merge(&knowledge_batch(core, &open)?);

    Ok(Fixture {
        batches: vec![first, second, third],
        store,
        open,
        close,
        main,
        run,
    })
}

/// A directory that deletes itself when the test ends, and raises when it
/// cannot: a cleanup that cannot fail is a leak that reports as a pass.
pub use replen_base::replen_testkit::TempDir;

/// The site a fixture edge was observed at, for an assertion that has one.
#[must_use]
pub fn site(file: &str, line: u32) -> Site {
    Site {
        file: file.to_owned(),
        line,
    }
}
