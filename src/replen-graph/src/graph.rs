//! The graph database: opening it, writing a batch, reading it back.
//!
//! The file lives at `<workspace>/<marker>/index/graph.db` (SPEC section 3, and)
//! ADR-0006: the index is derived and disposable). Losing it costs a rebuild
//! and no knowledge, which is what buys the two choices below that would be
//! wrong for the event log:
//!
//! - **`synchronous = NORMAL`, not `FULL`.** A graph commit that a power loss
//!   eats is a commit that a rebuild produces again. Paying an fsync per batch
//!   for that is paying durability for a cache.
//! - **Migrations may be additive without a compatibility dance.** The file is
//!   disposable, so the fallback for a schema this build cannot migrate is
//!   `rm` and rebuild. The refusal below is still typed, because a refusal that
//!   names the version is what tells the operator to do that.
//!
//! WAL is on for the same reason it is on in the event store: a reader is
//! never blocked by the writer, so `callers` answers while indexing runs.
//!
//! Every write goes through [`Graph::write`], [`Graph::rebuild`],
//! [`Graph::prune_file`] or [`Graph::record_commit`], in one `IMMEDIATE`
//! transaction. There is no row-at-a-time API, because a half applied batch is
//! a graph that answers from a tree that never existed.
//!
//! # Why a prune is an operation and not a batch
//!
//! `write` upserts and `rebuild` empties everything, and neither can express
//! "this file's rows are gone". An upsert leaves a symbol that the file stopped
//! defining, so the graph goes on answering for a definition nobody can find;
//! a rebuild would take the vault's notes, the label registry and the coverage
//! claims with it, because those live in the same database. So removal is its
//! own operation, scoped to one file, and the schema already carries the
//! cascades it needs.

use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use crate::replen_core::WORKSPACE_MARKER;

use crate::replen_graph::error::GraphError;
use crate::replen_graph::model::{
    Confidence, EdgeKind, NodeRef, ProjectKey, Provenance, Site, SymbolKind, SymbolRef,
};
use crate::replen_graph::queries;
use crate::replen_graph::schema;
use crate::replen_graph::snapshot::{Counts, Snapshot};

/// How long a writer waits for another writer's lock before giving up.
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// The directory, under the workspace root, that holds derived state.
///
/// A function rather than a constant because a `const` cannot concatenate
/// [`WORKSPACE_MARKER`] with the rest of the path; this is still the one
/// spelling of the derived-state directory.
#[must_use]
pub fn graph_dir() -> PathBuf {
    Path::new(WORKSPACE_MARKER).join("index")
}

/// The graph database's file name.
pub const GRAPH_FILE: &str = "graph.db";

/// Where the graph database for a workspace lives.
#[must_use]
pub fn path_in(workspace_root: impl AsRef<Path>) -> PathBuf {
    workspace_root.as_ref().join(graph_dir()).join(GRAPH_FILE)
}

/// The `meta` key that records the commit the index was built from.
///
/// It is a fact about the file and not about the graph, which is why it lives
/// in `meta` and not in a table the dump compares: two indexes built from the
/// same rows at different commits hold the same graph. [`crate::replen_graph::tests`] reads
/// it to refuse a selection read from another tree, and
/// [`Graph::record_commit`] is the one writer.
pub const COMMIT_KEY: &str = "index.commit";

/// The `meta` key that records when the index was built, in epoch milliseconds.
///
/// The file's mtime is the fallback a reader falls back to; this key is the
/// writer's own answer and survives a copy that resets mtime.
pub const BUILT_AT_KEY: &str = "index.built_at_ms";

/// The `meta` prefix under which one file's unresolved names are kept.
///
/// A name a file wrote and its extractor could not resolve is not a row: there
/// is no symbol to draw an edge to, and an occurrence names a symbol. It is a
/// fact about what the file failed to name, so it lives beside the commit stamp
/// in `meta`, under `unresolved.<project>:<path>`, one `name<TAB>writer` per
/// line. The canonical dump excludes `meta`, so recording a name does not
/// change the graph's fingerprint; the reader is the only consumer.
pub const UNRESOLVED_PREFIX: &str = "unresolved.";

/// The most unresolved names one file may record.
///
/// The set exists so a query about a symbol a test calls across files can say
/// `cross_file`; it is not a second graph. On this checkout the unbounded set
/// was 52,766 names over 530 files and 4.3 MB, and every `tests_of` parsed all
/// of it. A hundred names in one file is a file whose unplaceable names are
/// dominated by library calls - `unwrap`, `to_string`, `assert_eq` - and the
/// first ones in document order are the ones a reader is most likely to ask
/// about. A file past the bound carries a `!truncated` header, and the reader
/// turns that into a blind spot, so a dropped name is reported rather than
/// silently missing.
pub const UNRESOLVED_LIMIT: usize = 64;

/// The value header that says a file's set was capped.
pub const UNRESOLVED_TRUNCATED: &str = "!truncated";

/// The `meta` key a file's unresolved names live under.
#[must_use]
pub fn unresolved_key(project: &ProjectKey, path: &str) -> String {
    format!("{UNRESOLVED_PREFIX}{project}:{path}")
}

const UPSERT_PROJECT: &str = "
INSERT INTO projects (id, name, root) VALUES (?1, ?2, ?3)
ON CONFLICT (id) DO UPDATE SET name = excluded.name, root = excluded.root";

const UPSERT_FILE: &str = "
INSERT INTO files (project_id, path, language, hash, size)
VALUES (?1, ?2, ?3, ?4, ?5)
ON CONFLICT (project_id, path) DO UPDATE SET
    language = excluded.language,
    hash = excluded.hash,
    size = excluded.size";

// `container` is cleared here and wired after every symbol is in, because a
// batch may name a container that appears later in it. Clearing on conflict is
// what keeps a re-indexed symbol from keeping a container it no longer has.
//
// `scip_id` is kept rather than cleared, and the asymmetry is the point: a
// container is a reference into the batch being written, and `scip_id` is not.
// An approximate symbol has no SCIP identity to offer, so assigning the column
// would erase what the precise tier recorded.
//
// What that erasure breaks is the identity guard, not a semantic query. No
// semantic query reads the column; only `canonical_dump` does. An edge carries
// its own `confidence` and `provenance`, and `edges_identity` keys on
// provenance, so an approximate re-emission adds a second edge row rather than
// touching the exact one, and no edge is demoted. The loss is
// `symbols_scip_id`. That index is unique because one SCIP symbol is one
// definition, and a cleared column leaves the identity unclaimed - so the next
// precise write of the same symbol is accepted on whichever key the producer
// names, which can be a second row claiming one definition or a row that is not
// the definition at all. `COALESCE` keeps the claim in place: an approximate
// write keeps what is there, and a precise write of a different identity still
// replaces it.
const UPSERT_SYMBOL: &str = "
INSERT INTO symbols
    (project_id, key, scip_id, human_key, kind, signature, file_id,
     start_line, start_col, end_line, end_col, container, visibility)
VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, NULL, ?12)
ON CONFLICT (project_id, key) DO UPDATE SET
    scip_id = COALESCE(excluded.scip_id, symbols.scip_id),
    human_key = excluded.human_key,
    kind = excluded.kind,
    signature = excluded.signature,
    file_id = excluded.file_id,
    start_line = excluded.start_line,
    start_col = excluded.start_col,
    end_line = excluded.end_line,
    end_col = excluded.end_col,
    container = NULL,
    visibility = excluded.visibility";

const WIRE_CONTAINER: &str = "UPDATE symbols SET container = ?1 WHERE id = ?2";

const INSERT_OCCURRENCE: &str = "
INSERT INTO occurrences
    (file_id, symbol_id, role, start_line, start_col, end_line, end_col, source)
VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
ON CONFLICT DO NOTHING";

const INSERT_EDGE: &str = "
INSERT INTO edges (src, dst, kind, confidence, provenance, file_id, line)
VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
ON CONFLICT DO NOTHING";

const UPSERT_NOTE: &str = "
INSERT INTO notes (path, title, body, hash) VALUES (?1, ?2, ?3, ?4)
ON CONFLICT (path) DO UPDATE SET
    title = excluded.title,
    body = excluded.body,
    hash = excluded.hash";

const INSERT_NOTE_LINK: &str = "
INSERT INTO note_links (note_id, kind, target, symbol_id) VALUES (?1, ?2, ?3, ?4)
ON CONFLICT DO NOTHING";

const UPSERT_LABEL: &str = "
INSERT INTO labels (name, description) VALUES (?1, ?2)
ON CONFLICT (name) DO UPDATE SET description = excluded.description";

const UPSERT_NODE_LABEL: &str = "
INSERT INTO node_labels (label_id, node_kind, node_id, origin) VALUES (?1, ?2, ?3, ?4)
ON CONFLICT (label_id, node_kind, node_id) DO UPDATE SET origin = excluded.origin";

const INSERT_CLAIM: &str = "
INSERT INTO coverage_claims (note_id, kind, target, symbol_id, anchor)
VALUES (?1, ?2, ?3, ?4, ?5)
ON CONFLICT DO NOTHING";

const UPSERT_COVERAGE: &str = "
INSERT INTO coverage_state (claim_id, status, computed_hash, locked_hash)
VALUES (?1, ?2, ?3, ?4)
ON CONFLICT (claim_id) DO UPDATE SET
    status = excluded.status,
    computed_hash = excluded.computed_hash,
    locked_hash = excluded.locked_hash";

/// The tables a rebuild empties, in an order that never leaves a foreign key
/// pointing at a row that is already gone.
const CLEAR: &[&str] = &[
    "DELETE FROM coverage_state",
    "DELETE FROM coverage_claims",
    "DELETE FROM node_labels",
    "DELETE FROM labels",
    "DELETE FROM note_links",
    "DELETE FROM notes",
    "DELETE FROM edges",
    "DELETE FROM occurrences",
    "DELETE FROM symbols",
    "DELETE FROM files",
    "DELETE FROM projects",
];

const FILE_ID: &str = "SELECT id FROM files WHERE project_id = ?1 AND path = ?2";
const FILE_PATH: &str = "SELECT path FROM files WHERE id = ?1";
const NOTE_ID: &str = "SELECT id FROM notes WHERE path = ?1";
const LABEL_ID: &str = "SELECT id FROM labels WHERE name = ?1";
const CLAIM_ID: &str = "SELECT id FROM coverage_claims WHERE note_id = ?1 AND anchor = ?2";
const PROJECT_EXISTS: &str = "SELECT 1 FROM projects WHERE id = ?1";

// The four statements a prune runs, in the order it runs them. The counts come
// first because after the delete there is nothing left to count, and each one
// counts exactly the rows the cascades below will take: a row that names the
// file, or a row that names a symbol the file defined.
const COUNT_FILE_SYMBOLS: &str = "SELECT COUNT(*) FROM symbols WHERE file_id = ?1";

const COUNT_FILE_OCCURRENCES: &str = "
SELECT COUNT(*) FROM occurrences
WHERE file_id = ?1
   OR symbol_id IN (SELECT id FROM symbols WHERE file_id = ?1)";

const COUNT_FILE_EDGES: &str = "
SELECT COUNT(*) FROM edges
WHERE file_id = ?1
   OR src IN (SELECT id FROM symbols WHERE file_id = ?1)
   OR dst IN (SELECT id FROM symbols WHERE file_id = ?1)";

// `coverage_claims.symbol_id` is `ON DELETE SET NULL`, so a claim that is not
// marked here loses the link that says what it was about. The status is set
// while the symbol is still there to identify the claim.
const ORPHAN_CLAIMS: &str = "
UPDATE coverage_state SET status = 'orphaned'
WHERE status <> 'orphaned'
  AND claim_id IN (
    SELECT id FROM coverage_claims
    WHERE symbol_id IN (SELECT id FROM symbols WHERE file_id = ?1))";

// A claim the coverage compiler has not reached yet has no `coverage_state` row
// at all, and an `UPDATE` cannot mark a row that is not there. Without this the
// claim would keep its text and lose its target with no status saying so, which
// is the one shape ADR-0006 refuses: a claim that names nothing must say
// `orphaned`, never nothing at all. The hashes stay NULL because this crate has
// no hash to offer - `replen-coverage` computes them (V4.7).
const ORPHAN_STATELESS_CLAIMS: &str = "
INSERT INTO coverage_state (claim_id, status, computed_hash, locked_hash)
SELECT c.id, 'orphaned', NULL, NULL FROM coverage_claims c
WHERE c.symbol_id IN (SELECT id FROM symbols WHERE file_id = ?1)
  AND NOT EXISTS (SELECT 1 FROM coverage_state s WHERE s.claim_id = c.id)";

const DELETE_FILE: &str = "DELETE FROM files WHERE id = ?1";

// `node_labels.node_id` is a plain integer with a `node_kind` tag, not a
// foreign key, because SQLite has no union type. Nothing cascades it, so a
// pruned file would leave its own labels and its symbols' labels pointing at
// row ids that are about to be reused - a later symbol would inherit a label
// nobody gave it. The rows are deleted while the symbols still identify them.
const DELETE_FILE_LABELS: &str = "
DELETE FROM node_labels
WHERE (node_kind = 'file' AND node_id = ?1)
   OR (node_kind = 'symbol'
       AND node_id IN (SELECT id FROM symbols WHERE file_id = ?1))";

const SYMBOL_RECORD: &str = "
SELECT s.project_id, s.key, s.human_key, s.kind, s.signature, f.path, s.start_line
FROM symbols s JOIN files f ON f.id = s.file_id
WHERE s.id = ?1";

const NOTE_RECORD: &str = "SELECT path, title FROM notes WHERE id = ?1";

/// The graph database for one workspace.
pub struct Graph {
    conn: Connection,
    journal_mode: String,
}

/// One edge, read back.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct EdgeRecord {
    /// The source symbol.
    pub src: SymbolRef,
    /// The destination symbol.
    pub dst: SymbolRef,
    /// What the edge asserts.
    pub kind: EdgeKind,
    /// How much it can be trusted.
    pub confidence: Confidence,
    /// Which tier produced it.
    pub provenance: Provenance,
    /// Where it was observed, when the producer knew.
    pub site: Option<Site>,
}

/// One symbol, read back.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct SymbolRecord {
    /// The identity.
    pub symbol: SymbolRef,
    /// What a human calls it.
    pub human_key: String,
    /// What it is.
    pub kind: SymbolKind,
    /// The declaration text.
    pub signature: Option<String>,
    /// Where it is defined. Always known: a symbol row names a file, and the
    /// foreign key guarantees the file is there.
    pub site: Site,
}

/// One note, read back.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct NoteRecord {
    /// The vault-relative path.
    pub path: String,
    /// The note's title.
    pub title: String,
}

/// What a prune removed.
///
/// Counts, not ids, for the same reason [`Counts`] is: the caller reports "41
/// symbols, 9 edges, 2 claims orphaned" and asks the graph for an identity by
/// name when it needs one. Every field is what the transaction actually removed,
/// measured before the delete - so a prune that removed nothing reports zeros
/// rather than a hope.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pruned {
    /// How many `files` rows went. `0` or `1`: a prune names one file.
    pub files: usize,
    /// Symbol rows removed.
    pub symbols: usize,
    /// Occurrence rows removed, including references to this file's symbols
    /// from other files.
    pub occurrences: usize,
    /// Edge rows removed, including edges other files drew to this file's
    /// symbols.
    pub edges: usize,
    /// Label attachments removed from this file and its symbols.
    ///
    /// `node_labels` carries a typed `node_id` rather than a foreign key, so
    /// nothing cascades it and a prune has to take the rows explicitly.
    pub node_labels: usize,
    /// Coverage claims this prune marked `orphaned`.
    pub claims_orphaned: usize,
}

impl Graph {
    /// Open the graph at `path`, creating and migrating it if needed.
    ///
    /// # Errors
    ///
    /// [`GraphError::Sqlite`] when SQLite refuses the open or a statement,
    /// [`GraphError::SchemaTooNew`] when the file is newer than this build,
    /// [`GraphError::MigrationEdited`] when an applied migration's text
    /// changed, [`GraphError::WrongFormat`], [`GraphError::ForeignTables`] or
    /// [`GraphError::Unrecorded`] when the file is not a graph, and
    /// [`GraphError::Fts5Unavailable`] when this build of SQLite has no FTS5.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, GraphError> {
        let conn = Connection::open(path)?;
        Self::prepare(conn)
    }

    /// Open the graph a workspace keeps at `index/graph.db` under the marker, creating the
    /// directory if it is not there.
    ///
    /// # Errors
    ///
    /// [`GraphError::Io`] when the index directory cannot be created, and
    /// whatever [`Graph::open`] returns.
    pub fn open_in(workspace_root: impl AsRef<Path>) -> Result<Self, GraphError> {
        let path = path_in(workspace_root);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        Self::open(path)
    }

    /// Open a graph that lives only in memory, for a test or a dry run.
    ///
    /// WAL is not available for an in-memory database; SQLite reports `memory`
    /// and the graph records what it got rather than pretending.
    ///
    /// # Errors
    ///
    /// [`GraphError::Sqlite`] when a pragma or statement fails, and
    /// [`GraphError::Fts5Unavailable`] when this build of SQLite has no FTS5.
    pub fn open_in_memory() -> Result<Self, GraphError> {
        let conn = Connection::open_in_memory()?;
        Self::prepare(conn)
    }

    fn prepare(mut conn: Connection) -> Result<Self, GraphError> {
        // First, before anything that writes. `journal_mode = WAL` below
        // rewrites the header of whatever file it is pointed at, so a guard
        // after it would modify the foreign file it is meant to leave alone.
        schema::refuse_foreign(&conn)?;
        conn.busy_timeout(BUSY_TIMEOUT)?;
        let journal_mode: String =
            conn.query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))?;
        // NORMAL: the graph is derived. A commit lost to a power cut costs a
        // rebuild, not a fact.
        conn.pragma_update(None, "synchronous", 1)?;
        // Foreign keys are off by default in SQLite and per connection, so a
        // graph opened by a tool that forgot this would accept dangling rows.
        conn.pragma_update(None, "foreign_keys", "ON")?;
        // Before the migrations, not after: version 2 creates the FTS tables,
        // and a build without FTS5 should refuse with a name rather than fail
        // halfway through a transaction.
        schema::probe_fts5(&conn)?;
        schema::apply(&mut conn)?;
        // A new file, or one an older build wrote before the tag existed. The
        // guard has already refused a tag that names another format, so this
        // only ever fills in what is missing.
        schema::stamp_format(&conn)?;
        Ok(Self { conn, journal_mode })
    }

    /// The journal mode SQLite actually selected.
    #[must_use]
    pub fn journal_mode(&self) -> &str {
        &self.journal_mode
    }

    /// The connection the query API reads through.
    ///
    /// [`crate::replen_graph::api::subgraph`] takes a `&Connection`, and a caller that already
    /// holds the workspace graph should not open a second one: a second
    /// connection would see a different snapshot, and the page cache the graph
    /// just filled would be paid for twice.
    ///
    /// **Crate-private, deliberately.** rusqlite writes take `&self`, so a
    /// public accessor would be a public SQL surface: any crate could run
    /// `INSERT` or `PRAGMA` through a graph whose schema says writes go through
    /// [`Graph::write`] and [`Graph::rebuild`]. The query API is the one reader,
    /// and it prepares `SELECT`s.
    #[must_use]
    pub(crate) const fn connection(&self) -> &Connection {
        &self.conn
    }

    /// The schema version recorded in the database.
    ///
    /// # Errors
    ///
    /// [`GraphError::Sqlite`] when the pragma read fails.
    pub fn schema_version(&self) -> Result<u32, GraphError> {
        schema::read_version(&self.conn)
    }

    /// Apply a batch of rows, atomically.
    ///
    /// Upserts: a row whose identity is already in the graph is replaced, so an
    /// incremental build hands the rows for the files that changed and nothing
    /// else. An edge or an occurrence that is already there is left alone,
    /// because the same fact observed twice is one fact.
    ///
    /// # Errors
    ///
    /// [`GraphError::Sqlite`] when a statement fails, and the row refusals
    /// [`GraphError::UnknownProject`], [`GraphError::UnknownFile`],
    /// [`GraphError::UnknownSymbol`], [`GraphError::UnknownNote`],
    /// [`GraphError::UnknownLabel`] and [`GraphError::UnknownClaim`] when a row
    /// names something the graph does not hold.
    pub fn write(&mut self, batch: &Snapshot) -> Result<Counts, GraphError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let counts = insert(&tx, batch)?;
        tx.commit()?;
        Ok(counts)
    }

    /// Empty every table and apply `batch`, atomically.
    ///
    /// This is what `replen graph rebuild` runs: the same insert path as an
    /// incremental build, with a `DELETE` in front. The equality of the two is
    /// therefore a property of there being one path, not of two paths being
    /// written carefully.
    ///
    /// # Errors
    ///
    /// As [`Graph::write`], plus [`GraphError::Sqlite`] when a `DELETE`
    /// fails.
    pub fn rebuild(&mut self, batch: &Snapshot) -> Result<Counts, GraphError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        for statement in CLEAR {
            tx.execute(statement, [])?;
        }
        // A rebuild empties the rows, so every recorded unresolved name is about
        // a file that is no longer in the graph. The format tag stays: it is
        // not about a row.
        tx.execute(
            "DELETE FROM meta WHERE key LIKE ?1",
            params![format!("{UNRESOLVED_PREFIX}%")],
        )?;
        let counts = insert(&tx, batch)?;
        tx.commit()?;
        Ok(counts)
    }

    /// Record the commit the index was built from, and when.
    ///
    /// A selection is only an answer about the tree the index saw, so the
    /// producer stamps the commit after a pass and [`crate::replen_graph::tests`] refuses a
    /// caller whose tree names another one. The two keys live in `meta`, which
    /// [`Graph::canonical_dump`] excludes: two indexes built from the same rows
    /// at different commits hold the same graph, and a stamp is a fact about
    /// the file rather than the graph.
    ///
    /// # Errors
    ///
    /// [`GraphError::Sqlite`] when the statement fails.
    pub fn record_commit(&mut self, commit: &str, at_ms: u64) -> Result<(), GraphError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let at = i64::try_from(at_ms).map_err(|_| GraphError::Number {
            field: "built_at_ms",
        })?;
        let built = at.to_string();
        for (key, value) in [(COMMIT_KEY, commit), (BUILT_AT_KEY, built.as_str())] {
            tx.execute(
                "INSERT INTO meta (key, value) VALUES (?1, ?2) \
                 ON CONFLICT (key) DO UPDATE SET value = excluded.value",
                params![key, value],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Record the names one file wrote and could not resolve, or clear them.
    ///
    /// `rows` is `(name, writer)` in the extractor's document order. An empty
    /// slice removes the file's entry, which is what a re-parse that resolved
    /// everything must write: a stale name would keep answering `cross_file`
    /// for a symbol the graph now reaches. Tabs and newlines are flattened to
    /// spaces so one row cannot forge a second.
    ///
    /// # Errors
    ///
    /// [`GraphError::Sqlite`] when the statement fails.
    pub fn record_unresolved(
        &mut self,
        project: &ProjectKey,
        path: &str,
        rows: &[(String, String)],
    ) -> Result<(), GraphError> {
        let key = unresolved_key(project, path);
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if rows.is_empty() {
            tx.execute("DELETE FROM meta WHERE key = ?1", params![key])?;
        } else {
            let truncated = rows.len() > UNRESOLVED_LIMIT;
            let mut lines: Vec<String> = Vec::new();
            if truncated {
                lines.push(UNRESOLVED_TRUNCATED.to_owned());
            }
            lines.extend(
                rows.iter()
                    .take(UNRESOLVED_LIMIT)
                    .map(|(name, from)| format!("{}\t{}", flatten(name), flatten(from))),
            );
            tx.execute(
                "INSERT INTO meta (key, value) VALUES (?1, ?2) \
                 ON CONFLICT (key) DO UPDATE SET value = excluded.value",
                params![key, lines.join("\n")],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Remove every row `path` contributed to `project`, atomically.
    ///
    /// This is the third write operation, beside [`Graph::write`] and
    /// [`Graph::rebuild`], and it exists because an upsert cannot express a
    /// removal: a file that stops defining a symbol would otherwise leave the row
    /// behind and the graph would go on answering for a definition nobody can
    /// find. A rebuild is not the answer either - it clears the whole database,
    /// including the notes, labels and claims that `replen-vault`, `replen-labels` and
    /// `replen-coverage` own.
    ///
    /// # The order is the correctness
    ///
    /// 1. **Claims first, then the delete.** `coverage_claims.symbol_id` is
    ///    `ON DELETE SET NULL`, so a claim that is not marked while the symbol is
    ///    still there loses the link that says what it was about, and afterwards
    ///    nothing can tell which claim the prune affected. The status becomes
    ///    `orphaned` - "the claim names something the graph no longer holds",
    ///    which is ADR-0006's word for exactly this - before the delete runs.
    /// 2. **One delete, and the schema does the rest.** `files` goes, and the
    ///    `ON DELETE CASCADE` clauses in `schema.rs` take `symbols`,
    ///    `occurrences` and `edges` with it. They are not repeated here as
    ///    explicit deletes: a second list would be a second place to forget a
    ///    table, and the schema is where a foreign key belongs.
    ///
    /// A claim the coverage compiler has not reached yet has no `coverage_state`
    /// row for an `UPDATE` to find, so the first step is two statements rather
    /// than one. Without the second, such a claim would keep its text, lose its
    /// target, and carry no status at all - a claim that names nothing and does
    /// not say so, which is the shape ADR-0006 refuses. Its hashes stay `NULL`
    /// because this crate has none to offer: computing them is `replen-coverage`'s
    /// work (V4.7).
    ///
    /// # Idempotence
    ///
    /// A file that is not in the graph is not an error. A caller that retries a
    /// failed pass must not have to know whether the first attempt reached the
    /// delete, and "the rows I asked to remove are not there" is the outcome it
    /// wanted either way.
    ///
    /// # Errors
    ///
    /// [`GraphError::Sqlite`] when a statement fails, and
    /// [`GraphError::Number`] when a counted row does not fit `usize`.
    pub fn prune_file(&mut self, project: &ProjectKey, path: &str) -> Result<Pruned, GraphError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let found: Option<i64> = tx
            .query_row(FILE_ID, params![project.as_str(), path], |row| row.get(0))
            .optional()?;
        let Some(id) = found else {
            return Ok(Pruned::default());
        };

        // Counted before the delete, because afterwards there is nothing left to
        // count and a report of zeros would be a report of a prune that did
        // nothing.
        let symbols = count(&tx, COUNT_FILE_SYMBOLS, id)?;
        let occurrences = count(&tx, COUNT_FILE_OCCURRENCES, id)?;
        let edges = count(&tx, COUNT_FILE_EDGES, id)?;

        let mut claims_orphaned = tx.execute(ORPHAN_CLAIMS, [id])?;
        claims_orphaned += tx.execute(ORPHAN_STATELESS_CLAIMS, [id])?;

        let node_labels = tx.execute(DELETE_FILE_LABELS, [id])?;
        tx.execute(DELETE_FILE, [id])?;
        // The unresolved names are not a table, so nothing cascades them: a
        // pruned file must not keep answering `cross_file` for names nobody
        // writes any more.
        tx.execute(
            "DELETE FROM meta WHERE key = ?1",
            params![unresolved_key(project, path)],
        )?;
        tx.commit()?;

        Ok(Pruned {
            files: 1,
            symbols,
            occurrences,
            edges,
            node_labels,
            claims_orphaned,
        })
    }

    /// The edges that point at `target`, of one kind.
    ///
    /// This is the reverse traversal, and it is the query the `edges_dst_kind`
    /// index exists for. `tests/reverse_index.rs` asserts its plan.
    ///
    /// # Errors
    ///
    /// [`GraphError::UnknownSymbol`] when the target is not in the graph,
    /// [`GraphError::Sqlite`] when a statement fails, and the stored-value
    /// refusals ([`GraphError::Vocabulary`], [`GraphError::InvalidSlug`],
    /// [`GraphError::Number`]) when an edge row no longer parses.
    pub fn references_to(
        &self,
        target: &SymbolRef,
        kind: EdgeKind,
    ) -> Result<Vec<EdgeRecord>, GraphError> {
        let dst = symbol_id(&self.conn, target)?;
        self.traverse(
            queries::REVERSE_TRAVERSAL,
            dst,
            target,
            kind,
            TraversalDirection::Reverse,
        )
    }

    /// The edges that leave `src`, of one kind.
    ///
    /// # Errors
    ///
    /// As [`Graph::references_to`].
    pub fn references_from(
        &self,
        src: &SymbolRef,
        kind: EdgeKind,
    ) -> Result<Vec<EdgeRecord>, GraphError> {
        let id = symbol_id(&self.conn, src)?;
        self.traverse(
            queries::FORWARD_TRAVERSAL,
            id,
            src,
            kind,
            TraversalDirection::Forward,
        )
    }

    fn traverse(
        &self,
        sql: &str,
        id: i64,
        known: &SymbolRef,
        kind: EdgeKind,
        direction: TraversalDirection,
    ) -> Result<Vec<EdgeRecord>, GraphError> {
        let reverse = matches!(direction, TraversalDirection::Reverse);
        let mut statement = self.conn.prepare(sql)?;
        let mut rows = statement.query(params![id, kind.tag()])?;
        let mut found = Vec::new();
        while let Some(row) = rows.next()? {
            let other_id: i64 = row.get(0)?;
            let other = symbol_ref(&self.conn, other_id)?;
            let confidence = Confidence::parse(&row.get::<_, String>(1)?)?;
            let provenance = Provenance::parse(&row.get::<_, String>(2)?)?;
            let file_id: Option<i64> = row.get(3)?;
            let line: Option<i64> = row.get(4)?;
            let site = match (file_id, line) {
                (Some(file_id), Some(line)) => Some(Site {
                    file: file_path(&self.conn, file_id)?,
                    line: u32_of(line, "line")?,
                }),
                _ => None,
            };
            let (src, dst) = if reverse {
                (other, known.clone())
            } else {
                (known.clone(), other)
            };
            found.push(EdgeRecord {
                src,
                dst,
                kind,
                confidence,
                provenance,
                site,
            });
        }
        Ok(found)
    }

    /// Symbols whose human key or signature matches `query`, best first.
    ///
    /// The query is tokenized and every token is a prefix match: `open` finds
    /// `Store::open`, and `sto open` finds it too. Tokens are lowercased so no
    /// token can be mistaken for an FTS5 operator, and nothing else survives
    /// the tokenizer, so a query cannot be a syntax error.
    ///
    /// # Errors
    ///
    /// [`GraphError::Sqlite`] when a statement fails, and the stored-value
    /// refusals ([`GraphError::Vocabulary`], [`GraphError::InvalidSlug`],
    /// [`GraphError::Empty`], [`GraphError::Number`]) when a row no longer
    /// parses.
    pub fn search_symbols(
        &self,
        query: &str,
        limit: usize,
    ) -> Result<Vec<SymbolRecord>, GraphError> {
        let Some(match_expression) = fts_query(query) else {
            return Ok(Vec::new());
        };
        let ids = self.matches(queries::SYMBOL_MATCH, &match_expression, limit)?;
        let mut found = Vec::new();
        let mut statement = self.conn.prepare(SYMBOL_RECORD)?;
        for id in ids {
            let mut rows = statement.query([id])?;
            if let Some(row) = rows.next()? {
                found.push(SymbolRecord {
                    symbol: SymbolRef::new(
                        &ProjectKey::parse(&row.get::<_, String>(0)?)?,
                        row.get::<_, String>(1)?,
                    )?,
                    human_key: row.get(2)?,
                    kind: SymbolKind::parse(&row.get::<_, String>(3)?)?,
                    signature: row.get(4)?,
                    site: Site {
                        file: row.get(5)?,
                        line: u32_of(row.get::<_, i64>(6)?, "start_line")?,
                    },
                });
            }
        }
        Ok(found)
    }

    /// Notes whose title or body matches `query`, best first.
    ///
    /// # Errors
    ///
    /// [`GraphError::Sqlite`] when a statement fails.
    pub fn search_notes(&self, query: &str, limit: usize) -> Result<Vec<NoteRecord>, GraphError> {
        let Some(match_expression) = fts_query(query) else {
            return Ok(Vec::new());
        };
        let ids = self.matches(queries::NOTE_MATCH, &match_expression, limit)?;
        let mut found = Vec::new();
        let mut statement = self.conn.prepare(NOTE_RECORD)?;
        for id in ids {
            let mut rows = statement.query([id])?;
            if let Some(row) = rows.next()? {
                found.push(NoteRecord {
                    path: row.get(0)?,
                    title: row.get(1)?,
                });
            }
        }
        Ok(found)
    }

    fn matches(&self, sql: &str, expression: &str, limit: usize) -> Result<Vec<i64>, GraphError> {
        let limit = i64::try_from(limit).map_err(|_| GraphError::Number { field: "limit" })?;
        let mut statement = self.conn.prepare(sql)?;
        let mut rows = statement.query(params![expression, limit])?;
        let mut ids = Vec::new();
        while let Some(row) = rows.next()? {
            ids.push(row.get(0)?);
        }
        Ok(ids)
    }

    /// A canonical dump of the logical graph.
    ///
    /// # What "logically identical" means
    ///
    /// Row order is not stable and row ids are not identity: a rebuild assigns
    /// different integers to the same symbols. So the comparison is a **dump**:
    /// a fixed table order, rows in a fixed order, one line per row, every
    /// column rendered as text, and every foreign key rendered as the logical
    /// identity it points at rather than the row id that happens to hold it.
    /// Two graphs with the same dump hold the same facts.
    ///
    /// Not in the dump, and each for a reason:
    ///
    /// - `meta` and `migrations`: facts about the file, not about the graph.
    /// - the FTS tables: derived from `symbols` and `notes`, and a difference
    ///   there is a difference in a row that is already compared.
    /// - a note's `body`: multi-line, and the dump is one line per row. The
    ///   body is compared through `notes.hash`, which is the content hash of
    ///   the same bytes.
    ///
    /// Fields are joined by `\u{1f}` and NULL is `\u{1d}`, escaped so that a
    /// path or a signature containing either cannot forge a field boundary.
    ///
    /// # Errors
    ///
    /// [`GraphError::Sqlite`] when a statement fails.
    pub fn canonical_dump(&self) -> Result<String, GraphError> {
        let mut out = String::new();
        for (table, sql) in DUMP {
            out.push_str(table);
            out.push('\n');
            let mut statement = self.conn.prepare(sql)?;
            let columns = statement.column_count();
            let mut rows = statement.query([])?;
            while let Some(row) = rows.next()? {
                for column in 0..columns {
                    if column > 0 {
                        out.push(FIELD);
                    }
                    match row.get::<_, Option<String>>(column)? {
                        Some(text) => out.push_str(&escape(&text)),
                        None => out.push(NULL),
                    }
                }
                out.push('\n');
            }
        }
        Ok(out)
    }

    /// A fingerprint of [`Graph::canonical_dump`], for a log line or a test
    /// assertion that does not want to print a megabyte.
    ///
    /// # Errors
    ///
    /// As [`Graph::canonical_dump`].
    pub fn canonical_fingerprint(&self) -> Result<String, GraphError> {
        Ok(schema::digest(&self.canonical_dump()?))
    }
}

const FIELD: char = '\u{1f}';
const NULL: char = '\u{1d}';

/// One unresolved-name field with its separators flattened.
///
/// The row format is one line of `name<TAB>writer`, so neither character may
/// appear in either field: a name that carried one would forge a second row, and
/// the reader would name a symbol nobody wrote.
fn flatten(text: &str) -> String {
    text.replace(['\t', '\n', '\r'], " ")
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '\\' => out.push_str("\\\\"),
            '\u{1f}' => out.push_str("\\s"),
            '\u{1d}' => out.push_str("\\0"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            other => out.push(other),
        }
    }
    out
}

/// Every table in the dump, in the order the dump lists them, with the
/// statement that renders one row as logical identity.
const DUMP: &[(&str, &str)] = &[
    (
        "projects",
        "SELECT CAST(id AS TEXT), CAST(name AS TEXT), CAST(root AS TEXT)
         FROM projects ORDER BY id, name, root",
    ),
    (
        "files",
        "SELECT CAST(project_id AS TEXT), CAST(path AS TEXT), CAST(language AS TEXT),
                CAST(hash AS TEXT), CAST(size AS TEXT)
         FROM files ORDER BY project_id, path, language, hash, size",
    ),
    (
        "symbols",
        "SELECT CAST(s.project_id AS TEXT), CAST(s.key AS TEXT), CAST(s.scip_id AS TEXT),
                CAST(s.human_key AS TEXT), CAST(s.kind AS TEXT), CAST(s.signature AS TEXT),
                CAST(f.path AS TEXT), CAST(s.start_line AS TEXT), CAST(s.start_col AS TEXT),
                CAST(s.end_line AS TEXT), CAST(s.end_col AS TEXT), CAST(c.key AS TEXT),
                CAST(s.visibility AS TEXT)
         FROM symbols s
         JOIN files f ON f.id = s.file_id
         LEFT JOIN symbols c ON c.id = s.container
         ORDER BY s.project_id, s.key",
    ),
    (
        "occurrences",
        "SELECT CAST(f.project_id AS TEXT), CAST(f.path AS TEXT), CAST(s.key AS TEXT),
                CAST(o.role AS TEXT), CAST(o.start_line AS TEXT), CAST(o.start_col AS TEXT),
                CAST(o.end_line AS TEXT), CAST(o.end_col AS TEXT), CAST(o.source AS TEXT)
         FROM occurrences o
         JOIN files f ON f.id = o.file_id
         JOIN symbols s ON s.id = o.symbol_id
         ORDER BY f.project_id, f.path, s.key, o.role, o.start_line, o.start_col,
                  o.end_line, o.end_col, o.source",
    ),
    (
        "edges",
        "SELECT CAST(sp.project_id AS TEXT), CAST(sp.key AS TEXT),
                CAST(dp.project_id AS TEXT), CAST(dp.key AS TEXT),
                CAST(e.kind AS TEXT), CAST(e.confidence AS TEXT),
                CAST(e.provenance AS TEXT), CAST(f.project_id AS TEXT),
                CAST(f.path AS TEXT), CAST(e.line AS TEXT)
         FROM edges e
         JOIN symbols sp ON sp.id = e.src
         JOIN symbols dp ON dp.id = e.dst
         LEFT JOIN files f ON f.id = e.file_id
         ORDER BY sp.project_id, sp.key, dp.project_id, dp.key, e.kind, e.confidence,
                  e.provenance, f.project_id, f.path, e.line",
    ),
    (
        "notes",
        "SELECT CAST(path AS TEXT), CAST(title AS TEXT), CAST(hash AS TEXT)
         FROM notes ORDER BY path, title, hash",
    ),
    (
        "note_links",
        "SELECT CAST(n.path AS TEXT), CAST(l.kind AS TEXT), CAST(l.target AS TEXT),
                CAST(s.project_id AS TEXT), CAST(s.key AS TEXT)
         FROM note_links l
         JOIN notes n ON n.id = l.note_id
         LEFT JOIN symbols s ON s.id = l.symbol_id
         ORDER BY n.path, l.kind, l.target",
    ),
    (
        "labels",
        "SELECT CAST(name AS TEXT), CAST(description AS TEXT)
         FROM labels ORDER BY name",
    ),
    (
        "node_labels",
        "SELECT CAST(l.name AS TEXT), CAST(nl.node_kind AS TEXT),
                CAST(CASE nl.node_kind
                       WHEN 'symbol' THEN s.project_id || ':' || s.key
                       WHEN 'file'   THEN f.project_id || ':' || f.path
                       WHEN 'note'   THEN n.path
                     END AS TEXT),
                CAST(nl.origin AS TEXT)
         FROM node_labels nl
         JOIN labels l ON l.id = nl.label_id
         LEFT JOIN symbols s ON nl.node_kind = 'symbol' AND s.id = nl.node_id
         LEFT JOIN files f ON nl.node_kind = 'file' AND f.id = nl.node_id
         LEFT JOIN notes n ON nl.node_kind = 'note' AND n.id = nl.node_id
         ORDER BY 1, 2, 3, 4",
    ),
    (
        "coverage_claims",
        "SELECT CAST(n.path AS TEXT), CAST(c.anchor AS TEXT), CAST(c.kind AS TEXT),
                CAST(c.target AS TEXT), CAST(s.project_id AS TEXT), CAST(s.key AS TEXT)
         FROM coverage_claims c
         JOIN notes n ON n.id = c.note_id
         LEFT JOIN symbols s ON s.id = c.symbol_id
         ORDER BY n.path, c.anchor",
    ),
    (
        "coverage_state",
        "SELECT CAST(n.path AS TEXT), CAST(c.anchor AS TEXT), CAST(st.status AS TEXT),
                CAST(st.computed_hash AS TEXT), CAST(st.locked_hash AS TEXT)
         FROM coverage_state st
         JOIN coverage_claims c ON c.id = st.claim_id
         JOIN notes n ON n.id = c.note_id
         ORDER BY n.path, c.anchor",
    ),
];

fn insert(conn: &Connection, batch: &Snapshot) -> Result<Counts, GraphError> {
    // Files before symbols, notes before links, claims before statuses: the
    // categories are ordered by dependency, so the order the caller added rows
    // in never matters. A struct literal evaluates its fields in the order
    // they are written, so this is the same sequence of statements it looks
    // like.
    Ok(Counts {
        projects: insert_projects(conn, batch)?,
        files: insert_files(conn, batch)?,
        symbols: insert_symbols(conn, batch)?,
        occurrences: insert_occurrences(conn, batch)?,
        edges: insert_edges(conn, batch)?,
        notes: insert_notes(conn, batch)?,
        note_links: insert_note_links(conn, batch)?,
        labels: insert_labels(conn, batch)?,
        node_labels: insert_node_labels(conn, batch)?,
        claims: insert_claims(conn, batch)?,
        coverage: insert_coverage(conn, batch)?,
    })
}

fn insert_projects(conn: &Connection, batch: &Snapshot) -> Result<usize, GraphError> {
    let mut count = 0;
    for project in &batch.projects {
        conn.execute(
            UPSERT_PROJECT,
            params![project.key.as_str(), project.name, project.root],
        )?;
        count += 1;
    }
    Ok(count)
}

fn insert_files(conn: &Connection, batch: &Snapshot) -> Result<usize, GraphError> {
    let mut count = 0;
    for file in &batch.files {
        require_project(conn, &file.project)?;
        conn.execute(
            UPSERT_FILE,
            params![
                file.project.as_str(),
                file.path,
                file.language,
                file.hash,
                file.size
            ],
        )?;
        count += 1;
    }
    Ok(count)
}

fn insert_symbols(conn: &Connection, batch: &Snapshot) -> Result<usize, GraphError> {
    let mut count = 0;
    let mut containers = Vec::new();
    for symbol in &batch.symbols {
        let file_id = file_id(conn, &symbol.project, &symbol.file)?;
        conn.execute(
            UPSERT_SYMBOL,
            params![
                symbol.project.as_str(),
                symbol.key,
                symbol.scip_id,
                symbol.human_key,
                symbol.kind.tag(),
                symbol.signature,
                file_id,
                i64::from(symbol.range.start_line),
                i64::from(symbol.range.start_col),
                i64::from(symbol.range.end_line),
                i64::from(symbol.range.end_col),
                symbol.visibility.tag()
            ],
        )?;
        if let Some(container) = &symbol.container {
            containers.push((symbol.symbol_ref()?, container.clone()));
        }
        count += 1;
    }
    for (member, container) in containers {
        let member = symbol_id(conn, &member)?;
        let container = symbol_id(conn, &container)?;
        conn.execute(WIRE_CONTAINER, params![container, member])?;
    }
    Ok(count)
}

fn insert_occurrences(conn: &Connection, batch: &Snapshot) -> Result<usize, GraphError> {
    let mut count = 0;
    for occurrence in &batch.occurrences {
        let file = file_id(conn, &occurrence.project, &occurrence.file)?;
        let symbol = symbol_id(conn, &occurrence.symbol)?;
        conn.execute(
            INSERT_OCCURRENCE,
            params![
                file,
                symbol,
                occurrence.role.tag(),
                i64::from(occurrence.range.start_line),
                i64::from(occurrence.range.start_col),
                i64::from(occurrence.range.end_line),
                i64::from(occurrence.range.end_col),
                occurrence.source.tag()
            ],
        )?;
        count += 1;
    }
    Ok(count)
}

fn insert_edges(conn: &Connection, batch: &Snapshot) -> Result<usize, GraphError> {
    let mut count = 0;
    for edge in &batch.edges {
        let src = symbol_id(conn, edge.src())?;
        let dst = symbol_id(conn, edge.dst())?;
        let (file, line) = match edge.site() {
            Some(site) => (
                Some(file_id(conn, edge.src().project(), &site.file)?),
                Some(i64::from(site.line)),
            ),
            None => (None, None),
        };
        conn.execute(
            INSERT_EDGE,
            params![
                src,
                dst,
                edge.kind().tag(),
                edge.confidence().tag(),
                edge.provenance().tag(),
                file,
                line
            ],
        )?;
        count += 1;
    }
    Ok(count)
}

fn insert_notes(conn: &Connection, batch: &Snapshot) -> Result<usize, GraphError> {
    let mut count = 0;
    for note in &batch.notes {
        conn.execute(
            UPSERT_NOTE,
            params![note.path, note.title, note.body, note.hash],
        )?;
        count += 1;
    }
    Ok(count)
}

fn insert_note_links(conn: &Connection, batch: &Snapshot) -> Result<usize, GraphError> {
    let mut count = 0;
    for link in &batch.note_links {
        let note = note_id(conn, &link.note)?;
        let symbol = match &link.symbol {
            Some(symbol) => Some(symbol_id(conn, symbol)?),
            None => None,
        };
        conn.execute(
            INSERT_NOTE_LINK,
            params![note, link.kind.tag(), link.target, symbol],
        )?;
        count += 1;
    }
    Ok(count)
}

fn insert_labels(conn: &Connection, batch: &Snapshot) -> Result<usize, GraphError> {
    let mut count = 0;
    for label in &batch.labels {
        conn.execute(UPSERT_LABEL, params![label.name, label.description])?;
        count += 1;
    }
    Ok(count)
}

fn insert_node_labels(conn: &Connection, batch: &Snapshot) -> Result<usize, GraphError> {
    // Before the new rows: a re-indexed node's previous projected labels are
    // stale the moment its columns changed. Only the names the batch declared
    // as its scope are removed, so a human's label and another writer's term
    // survive.
    clear_replaced_labels(conn, batch)?;
    let mut count = 0;
    for attachment in &batch.node_labels {
        let label = label_id(conn, &attachment.label)?;
        let (node_kind, node) = node_id(conn, &attachment.node)?;
        conn.execute(
            UPSERT_NODE_LABEL,
            params![label, node_kind, node, attachment.origin.tag()],
        )?;
        count += 1;
    }
    Ok(count)
}

fn insert_claims(conn: &Connection, batch: &Snapshot) -> Result<usize, GraphError> {
    let mut count = 0;
    for claim in &batch.claims {
        let note = note_id(conn, &claim.note)?;
        let symbol = match &claim.symbol {
            Some(symbol) => Some(symbol_id(conn, symbol)?),
            None => None,
        };
        conn.execute(
            INSERT_CLAIM,
            params![note, claim.kind.tag(), claim.target, symbol, claim.anchor],
        )?;
        count += 1;
    }
    Ok(count)
}

fn insert_coverage(conn: &Connection, batch: &Snapshot) -> Result<usize, GraphError> {
    let mut count = 0;
    for state in &batch.coverage {
        let claim = claim_id(conn, &state.note, &state.anchor)?;
        conn.execute(
            UPSERT_COVERAGE,
            params![
                claim,
                state.status.tag(),
                state.computed_hash,
                state.locked_hash
            ],
        )?;
        count += 1;
    }
    Ok(count)
}

fn require_project(conn: &Connection, project: &ProjectKey) -> Result<(), GraphError> {
    let found: Option<i64> = conn
        .query_row(PROJECT_EXISTS, [project.as_str()], |row| row.get(0))
        .optional()?;
    match found {
        Some(_) => Ok(()),
        None => Err(GraphError::UnknownProject {
            project: project.to_string(),
        }),
    }
}

fn file_id(conn: &Connection, project: &ProjectKey, path: &str) -> Result<i64, GraphError> {
    conn.query_row(FILE_ID, params![project.as_str(), path], |row| row.get(0))
        .optional()?
        .ok_or_else(|| GraphError::UnknownFile {
            project: project.to_string(),
            path: path.to_owned(),
        })
}

fn file_path(conn: &Connection, id: i64) -> Result<String, GraphError> {
    // Not `.optional()`: an edge's `file_id` is a foreign key, so a missing row
    // is a corrupt database rather than a case to describe. A fabricated
    // project name in the refusal would hide that.
    Ok(conn.query_row(FILE_PATH, [id], |row| row.get(0))?)
}

#[derive(Clone, Copy)]
enum TraversalDirection {
    Forward,
    Reverse,
}

fn symbol_id(conn: &Connection, symbol: &SymbolRef) -> Result<i64, GraphError> {
    conn.query_row(
        queries::SYMBOL_ID_BY_KEY,
        params![symbol.project().as_str(), symbol.key()],
        |row| row.get(0),
    )
    .optional()?
    .ok_or_else(|| GraphError::UnknownSymbol {
        project: symbol.project().to_string(),
        key: symbol.key().to_owned(),
    })
}

fn symbol_ref(conn: &Connection, id: i64) -> Result<SymbolRef, GraphError> {
    let (project, key) = conn.query_row(queries::SYMBOL_REF_BY_ID, [id], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    SymbolRef::new(&ProjectKey::parse(&project)?, key)
}

fn note_id(conn: &Connection, path: &str) -> Result<i64, GraphError> {
    conn.query_row(NOTE_ID, [path], |row| row.get(0))
        .optional()?
        .ok_or_else(|| GraphError::UnknownNote {
            path: path.to_owned(),
        })
}

fn label_id(conn: &Connection, name: &str) -> Result<i64, GraphError> {
    conn.query_row(LABEL_ID, [name], |row| row.get(0))
        .optional()?
        .ok_or_else(|| GraphError::UnknownLabel {
            name: name.to_owned(),
        })
}

fn claim_id(conn: &Connection, note: &str, anchor: &str) -> Result<i64, GraphError> {
    let id = note_id(conn, note)?;
    conn.query_row(CLAIM_ID, params![id, anchor], |row| row.get(0))
        .optional()?
        .ok_or_else(|| GraphError::UnknownClaim {
            note: note.to_owned(),
            anchor: anchor.to_owned(),
        })
}

/// Remove the scoped labels of every node the batch replaces.
///
/// Two scopes, both declared by the caller:
///
/// - an exact name in [`Snapshot::label_scope`] removes that one term;
/// - a prefix in [`Snapshot::label_prefix_scope`] removes every term of a facet
///   the projection owns, including a term the vocabulary no longer holds. A
///   projection normally declares the facet by name through
///   [`Snapshot::label_facet_scope`], which expands it to that prefix. That is
///   what makes a retired term leave the node on the next pass: the old name is
///   not in today's vocabulary, so only the facet prefix names it.
///
/// The graph never splits a label name into a facet, and a prefix is matched as
/// a literal string rather than as a SQL pattern: the caller that owns the
/// vocabulary says which words and which prefixes it is replacing, so the graph
/// cannot grow a second naming rule.
fn clear_replaced_labels(conn: &Connection, batch: &Snapshot) -> Result<(), GraphError> {
    if batch.replaced_nodes.is_empty() {
        return Ok(());
    }
    let names: Vec<&str> = batch.label_scope.iter().map(String::as_str).collect();
    // An empty prefix would match every label; it is not a facet the caller
    // owns, so it is not a scope.
    let prefixes: Vec<&str> = batch
        .label_prefix_scope
        .iter()
        .map(String::as_str)
        .filter(|prefix| !prefix.is_empty())
        .collect();
    if names.is_empty() && prefixes.is_empty() {
        return Ok(());
    }

    let mut conditions: Vec<String> = Vec::with_capacity(2);
    let mut next = 3; // ?1 is the node kind and ?2 the node id.
    if !names.is_empty() {
        let placeholders: Vec<String> = names
            .iter()
            .map(|_| {
                let placeholder = format!("?{next}");
                next += 1;
                placeholder
            })
            .collect();
        conditions.push(format!(
            "label_id IN (SELECT id FROM labels WHERE name IN ({}))",
            placeholders.join(",")
        ));
    }
    if !prefixes.is_empty() {
        let mut clauses: Vec<String> = Vec::with_capacity(prefixes.len());
        for _ in &prefixes {
            clauses.push(format!("instr(name, ?{next}) = 1"));
            next += 1;
        }
        conditions.push(format!(
            "label_id IN (SELECT id FROM labels WHERE {})",
            clauses.join(" OR ")
        ));
    }
    let sql = format!(
        "DELETE FROM node_labels
         WHERE node_kind = ?1 AND node_id = ?2 AND ({})",
        conditions.join(" OR ")
    );
    let mut statement = conn.prepare_cached(&sql)?;
    for node in &batch.replaced_nodes {
        let (node_kind, node) = node_id(conn, node)?;
        let mut parameters: Vec<&dyn rusqlite::ToSql> =
            Vec::with_capacity(2 + names.len() + prefixes.len());
        parameters.push(&node_kind);
        parameters.push(&node);
        parameters.extend(names.iter().map(|name| name as &dyn rusqlite::ToSql));
        parameters.extend(prefixes.iter().map(|prefix| prefix as &dyn rusqlite::ToSql));
        statement.execute(parameters.as_slice())?;
    }
    Ok(())
}

fn node_id(conn: &Connection, node: &NodeRef) -> Result<(&'static str, i64), GraphError> {
    match node {
        NodeRef::Symbol(symbol) => Ok(("symbol", symbol_id(conn, symbol)?)),
        NodeRef::File { project, path } => Ok(("file", file_id(conn, project, path)?)),
        NodeRef::Note { path } => Ok(("note", note_id(conn, path)?)),
    }
}

fn u32_of(value: i64, field: &'static str) -> Result<u32, GraphError> {
    u32::try_from(value).map_err(|_| GraphError::Number { field })
}

/// One `COUNT(*)` for one file id.
fn count(conn: &Connection, sql: &str, id: i64) -> Result<usize, GraphError> {
    let found: i64 = conn.query_row(sql, [id], |row| row.get(0))?;
    usize::try_from(found).map_err(|_| GraphError::Number { field: "count" })
}

/// Turn a user's words into an FTS5 match expression.
///
/// Every token becomes a prefix match and the tokens are `ANDed`. Lowercasing is
/// what keeps a token from being read as an FTS5 operator, and the tokenizer
/// keeps nothing but letters, digits and `_`, so no query text can reach the
/// grammar as syntax. A query with no token matches nothing.
#[must_use]
pub fn fts_query(query: &str) -> Option<String> {
    let tokens: Vec<String> = query
        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .filter(|token| !token.is_empty())
        .map(|token| format!("{}*", token.to_lowercase()))
        .collect();
    if tokens.is_empty() {
        None
    } else {
        Some(tokens.join(" AND "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replen_graph::model::{
        ClaimKind, ClaimSpec, ClaimState, CoverageStatus, Edge, EdgeKind, EdgeSource, FileSpec,
        NoteSpec, OccurrenceDraft, OccurrenceRole, ProjectSpec, Range, SymbolDraft, SymbolKind,
        local_key,
    };

    #[test]
    fn unresolved_names_are_replaced_pruned_and_cleared_by_a_rebuild() -> Result<(), GraphError> {
        let project = ProjectKey::parse("core")?;
        let mut batch = Snapshot::new();
        batch.project(ProjectSpec::new(project.clone(), "Core", "core")?);
        batch.file(FileSpec::new(&project, "src/a.rs", "rust", "hash-a")?);
        let mut graph = Graph::open_in_memory()?;
        graph.write(&batch)?;
        let key = unresolved_key(&project, "src/a.rs");

        // A write records the set, and a second write replaces it rather than
        // accumulating: a name that was resolved later must not linger.
        graph.record_unresolved(
            &project,
            "src/a.rs",
            &[
                ("external".to_owned(), "src/a.rs#tests::one".to_owned()),
                ("other".to_owned(), "src/a.rs#tests::two".to_owned()),
            ],
        )?;
        assert_eq!(
            schema::read_meta(&graph.conn, &key)?,
            Some("external\tsrc/a.rs#tests::one\nother\tsrc/a.rs#tests::two".to_owned())
        );
        graph.record_unresolved(
            &project,
            "src/a.rs",
            &[("external".to_owned(), "src/a.rs#tests::one".to_owned())],
        )?;
        assert_eq!(
            schema::read_meta(&graph.conn, &key)?,
            Some("external\tsrc/a.rs#tests::one".to_owned())
        );

        // A separator inside a field cannot forge a second row.
        graph.record_unresolved(
            &project,
            "src/a.rs",
            &[("a\tb".to_owned(), "c\nd".to_owned())],
        )?;
        assert_eq!(
            schema::read_meta(&graph.conn, &key)?,
            Some("a b\tc d".to_owned())
        );

        // An empty slice removes the entry: the file resolved everything.
        graph.record_unresolved(&project, "src/a.rs", &[])?;
        assert_eq!(schema::read_meta(&graph.conn, &key)?, None);

        // A prune takes the entry with the file's rows, because nothing else
        // will: it is a `meta` key, not a table row a cascade reaches.
        graph.record_unresolved(
            &project,
            "src/a.rs",
            &[("external".to_owned(), "src/a.rs#tests::one".to_owned())],
        )?;
        graph.prune_file(&project, "src/a.rs")?;
        assert_eq!(schema::read_meta(&graph.conn, &key)?, None);

        // A rebuild empties the rows and every recorded name with them.
        graph.write(&batch)?;
        graph.record_unresolved(
            &project,
            "src/a.rs",
            &[("external".to_owned(), "src/a.rs#tests::one".to_owned())],
        )?;
        graph.rebuild(&batch)?;
        assert_eq!(schema::read_meta(&graph.conn, &key)?, None);
        Ok(())
    }

    /// A graph with one project, two files, and `b.rs` calling into `a.rs`.
    ///
    /// The shape is the one a prune has to survive: a symbol of `a.rs` that
    /// `b.rs` references through an occurrence and an edge, and a claim that
    /// names it. Removing `a.rs` must take the occurrence and the edge with it
    /// and leave the claim saying so.
    fn two_files() -> Result<Graph, GraphError> {
        let project = ProjectKey::parse("core")?;
        let mut batch = Snapshot::new();
        batch.project(ProjectSpec::new(project.clone(), "Core", "core")?);
        batch.file(FileSpec::new(&project, "src/a.rs", "rust", "hash-a")?);
        batch.file(FileSpec::new(&project, "src/b.rs", "rust", "hash-b")?);
        let a = batch.symbol(SymbolDraft::new(
            &project,
            local_key("src/a.rs", "a"),
            "a",
            SymbolKind::Function,
            "src/a.rs",
            Range::new(0, 0, 1, 1)?,
        )?)?;
        let b = batch.symbol(SymbolDraft::new(
            &project,
            local_key("src/b.rs", "b"),
            "b",
            SymbolKind::Function,
            "src/b.rs",
            Range::new(0, 0, 1, 1)?,
        )?)?;
        batch.occurrence(OccurrenceDraft::new(
            &project,
            "src/b.rs",
            a.clone(),
            OccurrenceRole::Reference,
            Range::point(1, 4),
            Provenance::TreeSitter,
        )?);
        // An edge from b.rs to a.rs: `src` survives the prune, `dst` does not.
        batch.edge(
            Edge::new(
                b,
                a.clone(),
                EdgeKind::Calls,
                EdgeSource::heuristic(Provenance::TreeSitter),
            )
            .at("src/b.rs", 1),
        );
        batch.note(NoteSpec::new("notes/a.md", "A", "about a", "hash-note")?);
        batch.claim(ClaimSpec::new("notes/a.md", ClaimKind::Symbol, "a", "symbol:a")?.about(a));
        batch.coverage(
            ClaimState::new("notes/a.md", "symbol:a", CoverageStatus::Fresh)?
                .computed("h1")
                .locked("h1"),
        );
        let mut graph = Graph::open_in_memory()?;
        graph.write(&batch)?;
        Ok(graph)
    }

    #[test]
    fn a_prune_takes_the_symbols_occurrences_and_edges_with_it() -> Result<(), GraphError> {
        let mut graph = two_files()?;
        let project = ProjectKey::parse("core")?;

        let pruned = graph.prune_file(&project, "src/a.rs")?;
        assert_eq!(pruned.files, 1);
        assert_eq!(pruned.symbols, 1, "one symbol of a.rs");
        assert_eq!(
            pruned.occurrences, 1,
            "the reference b.rs made to a.rs's symbol"
        );
        assert_eq!(pruned.edges, 1, "the edge b.rs drew to a.rs's symbol");
        assert_eq!(pruned.claims_orphaned, 1);

        // The rows are gone from the tables, not merely reported as pruned.
        assert!(graph.search_symbols("a", 10)?.is_empty(), "no symbol a");
        assert_eq!(graph.search_symbols("b", 10)?.len(), 1, "b.rs is untouched");
        let b = SymbolRef::new(&project, local_key("src/b.rs", "b"))?;
        assert!(
            graph.references_from(&b, EdgeKind::Calls)?.is_empty(),
            "the edge out of b.rs to a.rs went with its destination"
        );
        Ok(())
    }

    #[test]
    fn a_prune_leaves_the_knowledge_layer_alone() -> Result<(), GraphError> {
        let mut graph = two_files()?;
        let project = ProjectKey::parse("core")?;
        graph.prune_file(&project, "src/a.rs")?;

        // The note is `replen-vault`'s, the label registry is `replen-labels`', and a
        // rebuild would have erased both. A prune must not.
        assert_eq!(
            graph.search_notes("a", 10)?.len(),
            1,
            "the note survives a prune of a file it describes"
        );
        Ok(())
    }

    #[test]
    fn a_prune_marks_the_claim_orphaned_and_keeps_its_text() -> Result<(), GraphError> {
        let mut graph = two_files()?;
        let project = ProjectKey::parse("core")?;
        graph.prune_file(&project, "src/a.rs")?;

        // Two rows carry the claim, and they answer different questions. The
        // claim keeps the text that says what it was about and loses the target
        // (`symbol_id` is `ON DELETE SET NULL`); the status says it now names
        // nothing.
        let dump = graph.canonical_dump()?;
        let rows: Vec<&str> = dump
            .lines()
            .filter(|line| line.starts_with("notes/a.md\u{1f}symbol:a"))
            .collect();
        assert_eq!(rows.len(), 2, "the claim and its status: {rows:?}");
        assert!(
            rows.iter().any(|row| row.contains("\u{1f}orphaned\u{1f}")),
            "the status says the claim names nothing: {rows:?}"
        );
        assert!(
            rows.iter().any(|row| row.ends_with("\u{1d}\u{1f}\u{1d}")),
            "the claim keeps its text and loses its target: {rows:?}"
        );
        Ok(())
    }

    #[test]
    fn a_prune_of_a_file_that_is_not_there_removes_nothing() -> Result<(), GraphError> {
        let mut graph = two_files()?;
        let project = ProjectKey::parse("core")?;
        assert_eq!(
            graph.prune_file(&project, "src/none.rs")?,
            Pruned::default()
        );
        // And the graph still holds what it held.
        assert_eq!(graph.search_symbols("a", 10)?.len(), 1);
        Ok(())
    }

    #[test]
    fn a_prune_leaves_no_entry_in_the_full_text_index() -> Result<(), GraphError> {
        let mut graph = two_files()?;
        let project = ProjectKey::parse("core")?;
        graph.prune_file(&project, "src/a.rs")?;

        // Asked of the index, not of `search_symbols`. The search joins a match
        // back to `symbols`, so a stale index entry is invisible there until a
        // row id is reused and the search returns the wrong symbol. This query
        // reads the index directly, and the control below shows it can see an
        // entry that no longer belongs.
        assert_eq!(
            index_hits(&graph, "a")?,
            0,
            "the cascade fired the delete trigger, so the token is gone"
        );
        assert_eq!(index_hits(&graph, "b")?, 1, "b.rs is untouched");
        Ok(())
    }

    /// Control for the assertion above: an index entry the content table does
    /// not have is visible to the same query, so "0 hits" means the trigger ran
    /// rather than the query being blind.
    #[test]
    fn a_stale_index_entry_is_visible_to_the_same_query() -> Result<(), GraphError> {
        let graph = two_files()?;
        graph.conn.execute(
            "INSERT INTO fts_symbols (rowid, human_key, signature) VALUES (999, 'ghost', '')",
            [],
        )?;
        assert_eq!(
            index_hits(&graph, "ghost")?,
            1,
            "a row the table does not have is still matched by the index"
        );
        Ok(())
    }

    /// How many index entries match `token`, read from the FTS index itself.
    fn index_hits(graph: &Graph, token: &str) -> Result<i64, GraphError> {
        let sql = "SELECT COUNT(*) FROM fts_symbols WHERE fts_symbols MATCH ?1";
        Ok(graph.conn.query_row(sql, [token], |row| row.get(0))?)
    }

    #[test]
    fn a_query_is_tokens_and_prefixes() {
        assert_eq!(fts_query("open").as_deref(), Some("open*"));
        assert_eq!(
            fts_query("Store::open").as_deref(),
            Some("store* AND open*")
        );
        assert_eq!(fts_query("  "), None);
        assert_eq!(fts_query("!!!"), None);
        // Nothing survives that could be read as grammar.
        assert_eq!(fts_query("a\" OR b").as_deref(), Some("a* AND or* AND b*"));
    }
}
