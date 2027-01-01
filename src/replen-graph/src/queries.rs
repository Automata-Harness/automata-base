//! The query layer: the statements whose access path is a contract, and the
//! traversals that run them.
//!
//! Two things in this crate are load-bearing beyond their return value: the
//! reverse traversal must use `edges_dst_kind` rather than scanning `edges`,
//! and a symbol must be resolvable by its project-local key. Both are asserted
//! by `EXPLAIN QUERY PLAN` in `tests/reverse_index.rs` and in the tests below,
//! and a test can only assert the plan of a statement it can name.
//!
//! So the statements live here, public, and [`crate::replen_graph::Graph`] runs these exact
//! strings. A copy in the test would prove the schema has the index; these
//! constants prove the code uses it.
//!
//! The reverse step deliberately touches one table. A join to `symbols` would
//! let the planner choose the other order - scan `symbols`, probe `edges` by
//! `src` - which is a correct plan that answers the wrong question, and the
//! question this module is judged on is the reverse one. Endpoints are resolved
//! from the returned ids with one primary-key lookup each.
//!
//! # The ten questions
//!
//! [`definition`], [`referrers`], [`callers`], [`callees`], [`contained`],
//! [`imports`], [`implementers`], [`impact`], [`path`], [`neighbourhood`] - one
//! function each, and every one of them answers against the schema as it
//! stands. Nothing here needed a migration, a column or an index that was not
//! already there: `definition` and `containment` read `symbols` and `files`,
//! `imports` reads edges of kind `imports`, and the rest read `edges` through
//! one of the two mandatory indices.
//!
//! # The traversals, and what bounds them
//!
//! [`definition`], [`referrers`], [`callers`], [`callees`], [`contained`],
//! [`imports`] and [`implementers`] are one hop: a bounded fan-in or fan-out
//! read of one node, and the cap is the only bound they need. [`impact`],
//! [`neighbourhood`] and [`path`] walk, and a walk over a large graph is
//! unbounded work unless something says otherwise. Three things say so, and
//! each is visible in the answer:
//!
//! 1. **A depth bound.** [`Budget`] carries it, [`Budget::MAX_DEPTH`] is the
//!    ceiling, and there is no way to ask for an unbounded walk: the type
//!    cannot spell one. A request above the ceiling is clamped and
//!    [`Envelope::clamped`] says so. A depth of zero is raised to one, and so
//!    is a row cap of zero: "answer nothing" is not a question this crate
//!    answers, and an empty answer would look like a graph fact.
//! 2. **A row cap**, reported in [`Envelope::limit`] and applied by the
//!    statement itself. A one-hop query reads at most `limit` rows and counts
//!    the total with a second statement; a walk applies the cap with `LIMIT`
//!    over rows that are already bounded by its depth.
//! 3. **A truncation envelope.** [`Envelope::total`] is the number of rows the
//!    query actually found, measured before the cap, so `total` with `returned`
//!    tells a caller whether it is holding the whole answer.
//!    [`Envelope::frontier`] is the other half of that honesty: how many edges
//!    the depth bound refused to follow. A walk that stopped at its depth with
//!    nothing left to explore is complete; one that stopped with a frontier is
//!    not, and `truncated` is the single bit that says which.
//!
//! # Cycles
//!
//! Every walk is a recursive CTE that terminates for a reason it can name.
//! `impact` and `neighbourhood` keep `(node, depth, evidence)` distinct with
//! `UNION`, so a cycle adds rows only up to the depth bound and the walk is
//! `nodes x depth x 24` at worst - twenty-four being the number of distinct
//! evidence keys, four confidences by six provenances, so one `(node, depth)`
//! holds at most one row per key and not one row. `nodes x depth` is the count
//! only where every edge carries the same `(confidence, provenance)` pair, which
//! a fixture with one tier can be and a graph that mixed a resolver pass with a
//! SCIP pass is not; the honest bound is "by the number of distinct evidence
//! keys". `path` searches the same way - `(node, depth)` distinct, no evidence
//! column - and rebuilds its route from that layer set by walking backwards
//! from the target, one hop at a time, so the route cannot revisit a node and
//! no second cycle guard is needed. A cyclic graph terminates in both cases;
//! the tests assert it rather than the comment, and the fixture contains a
//! two-node cycle precisely so every walk test is also a termination test.
//!
//! # Confidence and provenance, never flattened
//!
//! Every row this module returns carries both, and the query that produced it
//! ([`Answer::query`], also on [`Envelope::query`]).
//!
//! A walk crosses several edges, and the trust of a route is the trust of its
//! weakest edge - a conclusion drawn through one `heuristic` hop is not
//! `exact`. So the walks carry an *evidence key*: one integer holding the
//! confidence rank in the high bits and the provenance rank in the low ones
//! (see the `CASE` in [`IMPACT_WALK`], and `evidence_of` for the inverse), and
//! they take `MIN` along the way. Because the confidence is the high part, `MIN`
//! picks the weakest edge first and breaks ties by provenance rank, which means
//! the `(confidence, provenance)` an [`ImpactRow`] reports is one edge that
//! really exists on the route - never a composite of two.
//!
//! Rows shaped like an edge ([`EdgeRecord`], [`Step`]) carry the edge's own
//! confidence and provenance. Rows shaped like a symbol ([`SymbolRow`]) carry
//! the evidence behind the definition itself: `exact`/`scip` when a precise
//! indexer recorded the symbol's identity, `heuristic`/`tree-sitter` when only
//! the structural tier found it. A definition is a claim too, and a query that
//! returned a name with no word about how it was found would be the flattening
//! this module exists to avoid.
//!
//! # Determinism, with stated tie-breakers
//!
//! Every result is ordered by logical identity, never by row id, and each
//! query's order is written down where the query is:
//!
//! - edges: `(kind, src project, src key, dst project, dst key, provenance,
//!   line)`, so two callers from one file order by the line they were written
//!   on and two identical edges from different tiers order by tier;
//! - walk rows: `(depth, direction, project, key)`, so the nearest affected
//!   symbol comes first and the depth is the tie-breaker before the name;
//! - containment: `(file path, start line, start column, key)`, which is source
//!   order;
//! - a route: shortest first, and two routes of one length are separated by the
//!   identity of the nodes they pass through, compared from the target
//!   backwards, so the answer is a rule rather than the order SQLite happened
//!   to visit them.
//!
//! Two symbols that share a human name are separated by their project-local
//! keys, which are unique per project; two projects that share a key are
//! separated by the project. No order depends on a hash, on insertion order, or
//! on a row id, which the tests check by running every query twice.
//!
//! # Why these are functions and not `Graph` methods
//!
//! [`crate::replen_graph::Graph`]'s connection is private to its module, so a traversal that
//! lives beside it cannot reach it, and this item's scope is
//! `crates/replen-graph/src/queries.rs`.
//! The traversals therefore take a `&rusqlite::Connection`, and [`reader`] is
//! the entry point that opens one: read-write rather than read-only, because a
//! read-only connection cannot initialise a WAL database that no writer has
//! open, and WAL is what lets these queries answer while indexing runs
//! (`graph.rs` says exactly that). The five small helpers below are twins of
//! private functions in `graph.rs`; they belong in one place as soon as that
//! file is in an item's scope.
//!
//! The twin that costs something today is [`REVERSE_TRAVERSAL`] and its forward
//! sibling: [`crate::replen_graph::Graph::references_to`] and `references_from` run those two
//! uncapped statements, so the one reverse read a caller can reach without a
//! [`Budget`] is still unbounded on a symbol with many referrers. That is a debt
//! to retire when `graph.rs` enters an item's scope - those two methods then run
//! [`REVERSE_PAGE`] and [`FORWARD_PAGE`] with a budget, and the uncapped pair
//! goes away - and not an arrangement anyone should build on.

use std::collections::HashSet;
use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, OpenFlags, params};

use crate::replen_graph::error::GraphError;
use crate::replen_graph::graph::{EdgeRecord, SymbolRecord, path_in};
use crate::replen_graph::model::{
    Confidence, EdgeKind, ProjectKey, Provenance, Site, SymbolKind, SymbolRef,
};
use crate::replen_graph::schema;

/// The connection every query in this module takes.
///
/// Re-exported because a caller outside this crate has to name the type to hold
/// one, and `rusqlite` is in this crate's manifest and not in every caller's.
/// Adding it to another crate's manifest is a plan amendment with an exclusive
/// claim, which is a lot of ceremony for a type alias, so the alias lives here.
pub use rusqlite::Connection as Reader;

/// How long a reader waits for another writer's lock before giving up.
///
/// The same value `graph.rs` uses; a reader that gave up sooner would turn a
/// checkpoint into a failed query.
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// Which edges point at a symbol, of one kind.
///
/// Parameters: the destination symbol id, the edge kind.
///
/// `Graph::references_to` runs this, and it has no budget: it answers with every
/// row. The budgeted read of the same rows is [`REVERSE_PAGE`], which is this
/// seek plus the order the answer is returned in and the cap.
///
/// That is a debt and not a design. `Graph::references_to` is therefore still
/// unbounded on a symbol with many referrers, and it stays so only because
/// `crates/replen-graph/src/graph.rs` is outside this item's scope; when that file
/// is in scope, the two methods run [`REVERSE_PAGE`] and [`FORWARD_PAGE`] with a
/// [`Budget`], and this constant and its forward twin go away. Nothing new
/// should call them.
pub const REVERSE_TRAVERSAL: &str =
    "SELECT src, confidence, provenance, file_id, line FROM edges WHERE dst = ?1 AND kind = ?2";

/// The budgeted reverse read: the seek of [`REVERSE_TRAVERSAL`], ordered and
/// capped.
///
/// Parameters: the destination symbol id, the edge kind, the row cap.
///
/// The `ORDER BY` is the order `sort_edges` names - the identity of the other
/// end, then the tier, then the line - so the rows the cap keeps are the rows
/// the answer would have shown first. Without it the cut would be by row id,
/// which is insertion order, and two graphs with the same content would keep
/// different rows.
///
/// The key is read with scalar subqueries rather than a join to `symbols`: a
/// join would let the planner drive from `symbols` and probe `edges` by `src`,
/// which is the correct plan for the wrong question (see the module header).
///
/// The order is not free - there is no index on the other end's identity, so
/// the key is looked up once per candidate row - but it is one statement, and
/// only `limit` of those rows become [`EdgeRecord`]s. What the cap removes is
/// the per-row work after the statement: a symbol with a hundred thousand
/// referrers used to cost two hundred thousand statements to describe.
pub const REVERSE_PAGE: &str = "
SELECT src, confidence, provenance, file_id, line
FROM edges WHERE dst = ?1 AND kind = ?2
ORDER BY (SELECT project_id FROM symbols WHERE id = src),
         (SELECT key FROM symbols WHERE id = src),
         provenance,
         CASE WHEN file_id IS NOT NULL AND line IS NOT NULL THEN line ELSE 0 END
LIMIT ?3";

/// Which edges leave a symbol, of one kind.
///
/// Parameters: the source symbol id, the edge kind.
///
/// `Graph::references_from` runs this, and it has no budget; [`FORWARD_PAGE`]
/// is the budgeted read of the same rows. The unbounded twin is the same debt
/// [`REVERSE_TRAVERSAL`] describes.
pub const FORWARD_TRAVERSAL: &str =
    "SELECT dst, confidence, provenance, file_id, line FROM edges WHERE src = ?1 AND kind = ?2";

/// The budgeted forward read: the seek of [`FORWARD_TRAVERSAL`], ordered and
/// capped.
///
/// Parameters: the source symbol id, the edge kind, the row cap.
///
/// The same order and the same reason as [`REVERSE_PAGE`], over the other end.
pub const FORWARD_PAGE: &str = "
SELECT dst, confidence, provenance, file_id, line
FROM edges WHERE src = ?1 AND kind = ?2
ORDER BY (SELECT project_id FROM symbols WHERE id = dst),
         (SELECT key FROM symbols WHERE id = dst),
         provenance,
         CASE WHEN file_id IS NOT NULL AND line IS NOT NULL THEN line ELSE 0 END
LIMIT ?3";

/// Which edges point at a symbol, of every kind.
///
/// The "refs" question: a caller that does not yet know what kind of reference
/// it is looking for. `dst = ?1` alone is a prefix of `edges_dst_kind`, so the
/// statement is an index seek.
///
/// Parameters: the destination symbol id, the row cap.
///
/// Ordered by kind first, then by the order `sort_edges` names, so the cap
/// keeps the same rows the answer would have shown first.
pub const REVERSE_ALL: &str = "
SELECT src, kind, confidence, provenance, file_id, line
FROM edges WHERE dst = ?1
ORDER BY kind,
         (SELECT project_id FROM symbols WHERE id = src),
         (SELECT key FROM symbols WHERE id = src),
         provenance,
         CASE WHEN file_id IS NOT NULL AND line IS NOT NULL THEN line ELSE 0 END
LIMIT ?2";

/// Which symbols a symbol lexically contains.
///
/// Containment is the `symbols.container` column, not the `contains` edge kind:
/// the column is what the writer wires from `SymbolDraft::in_container`, it is
/// indexed, and it is one row per member rather than one per observation.
///
/// Parameters: the container symbol id, the row cap.
pub const CONTAINED: &str = "
SELECT s.project_id, s.key, s.human_key, s.kind, s.signature, f.path, s.start_line, s.scip_id
FROM symbols s JOIN files f ON f.id = s.file_id
WHERE s.container = ?1
ORDER BY f.path, s.start_line, s.start_col, s.key
LIMIT ?2";

/// How many edges point at a symbol, of one kind.
///
/// Parameters: the destination symbol id, the edge kind.
///
/// The total is counted by its own statement because the paged read stops at
/// the cap: a window function over the capped rows would report the cap as the
/// total, which is the silent cut the envelope exists to prevent.
pub const REVERSE_COUNT: &str = "SELECT COUNT(*) FROM edges WHERE dst = ?1 AND kind = ?2";

/// How many edges point at a symbol, of every kind.
///
/// Parameters: the destination symbol id.
pub const REVERSE_ALL_COUNT: &str = "SELECT COUNT(*) FROM edges WHERE dst = ?1";

/// How many edges leave a symbol, of one kind.
///
/// Parameters: the source symbol id, the edge kind.
pub const FORWARD_COUNT: &str = "SELECT COUNT(*) FROM edges WHERE src = ?1 AND kind = ?2";

/// How many symbols a symbol lexically contains.
///
/// Parameters: the container symbol id.
pub const CONTAINED_COUNT: &str = "SELECT COUNT(*) FROM symbols WHERE container = ?1";

/// The row id of a symbol, by project and key.
///
/// Parameters: the project key, the project-local symbol key.
pub const SYMBOL_ID_BY_KEY: &str = "SELECT id FROM symbols WHERE project_id = ?1 AND key = ?2";

/// The identity of a symbol, by row id.
///
/// Parameters: the symbol id.
pub const SYMBOL_REF_BY_ID: &str = "SELECT project_id, key FROM symbols WHERE id = ?1";

/// One symbol with the file it is defined in, by row id.
///
/// Parameters: the symbol id.
pub const SYMBOL_BY_ID: &str = "
SELECT s.project_id, s.key, s.human_key, s.kind, s.signature, f.path, s.start_line, s.scip_id
FROM symbols s JOIN files f ON f.id = s.file_id
WHERE s.id = ?1";

/// The path of a file, by row id.
///
/// Parameters: the file id.
pub const FILE_PATH_BY_ID: &str = "SELECT path FROM files WHERE id = ?1";

/// The transitive reverse walk: everything that reaches a symbol.
///
/// Parameters: the symbol id, the depth bound, the row cap.
///
/// `walk` is the reachable set with the evidence behind the route that reached
/// each node; `layer` reduces it to one row per `(node, depth)` keeping the
/// weakest route at that depth, and `nearest` keeps the smallest depth per node.
/// The join of the two is therefore "the weakest route among the shortest ones" -
/// one real route, not a composite of two. `depth > 0` drops the origin, whose
/// own shortest route is the empty one.
///
/// The evidence is one integer: the confidence rank times sixteen, plus the
/// provenance rank. `MIN` therefore compares confidence first and breaks ties by
/// provenance, and the pair it lands on is always a pair that some real edge on
/// the route actually had. `63` is the origin's own key - exact confidence with a
/// provenance rank no edge can hold - so `MIN(origin, edge)` is always the edge.
/// See `evidence_of` for the inverse and `ORIGIN_EVIDENCE` for the constant.
///
/// `COUNT(*) OVER ()` is the real total: a window is computed before `LIMIT`,
/// so the cap cuts the rows without hiding how many there were.
pub const IMPACT_WALK: &str = "
WITH RECURSIVE walk(id, depth, evidence) AS (
    SELECT ?1, 0, 63
    UNION
    SELECT e.src, w.depth + 1,
           MIN(w.evidence,
               (CASE e.confidence
                  WHEN 'exact' THEN 3
                  WHEN 'resolved' THEN 2
                  WHEN 'heuristic' THEN 1
                  ELSE 0 END) * 16
             + (CASE e.provenance
                  WHEN 'scip' THEN 1
                  WHEN 'tree-sitter' THEN 2
                  WHEN 'resolver' THEN 3
                  WHEN 'import' THEN 4
                  WHEN 'vault' THEN 5
                  ELSE 6 END))
    FROM walk w JOIN edges e ON e.dst = w.id
    WHERE w.depth < ?2
),
layer(id, depth, evidence) AS (
    SELECT id, depth, MIN(evidence) FROM walk GROUP BY id, depth
),
nearest(id, depth) AS (
    SELECT id, MIN(depth) FROM layer GROUP BY id
)
SELECT s.project_id, s.key, s.human_key, f.path, s.start_line, l.depth, l.evidence,
       COUNT(*) OVER () AS total
FROM nearest n
JOIN layer l ON l.id = n.id AND l.depth = n.depth
JOIN symbols s ON s.id = l.id
JOIN files f ON f.id = s.file_id
WHERE l.depth > 0
ORDER BY l.depth, s.project_id, s.key
LIMIT ?3";

/// What the depth bound of [`IMPACT_WALK`] refused to follow.
///
/// Parameters: the symbol id, the depth bound.
///
/// The edges leaving the deepest layer of the walk whose other end the walk
/// never reached. `CROSS JOIN` is not decoration: without it the planner scans
/// `edges` and probes the walk, which answers the same question in a hundred
/// thousand steps instead of one per frontier node.
pub const IMPACT_FRONTIER: &str = "
WITH RECURSIVE walk(id, depth) AS (
    SELECT ?1, 0
    UNION
    SELECT e.src, w.depth + 1
    FROM walk w JOIN edges e ON e.dst = w.id
    WHERE w.depth < ?2
)
SELECT COUNT(*)
FROM walk w CROSS JOIN edges e ON e.dst = w.id
WHERE w.depth = ?2 AND NOT EXISTS (SELECT 1 FROM walk x WHERE x.id = e.src)";

/// The walk in both directions: the neighbourhood of a symbol.
///
/// Parameters: the symbol id, the depth bound, the row cap.
///
/// The two recursive arms are the two directions, and `dir` is the direction of
/// the *edge that reached the node*, not a property of the whole route: at
/// depth two and beyond the walk is undirected, and a single word for the route
/// would be a lie. A node that both references and is referenced by the origin
/// appears once per direction, which is what a neighbourhood of edges is.
pub const NEIGHBOURHOOD_WALK: &str = "
WITH RECURSIVE walk(id, depth, evidence, dir) AS (
    SELECT ?1, 0, 63, ''
    UNION
    SELECT e.src, w.depth + 1,
           MIN(w.evidence,
               (CASE e.confidence
                  WHEN 'exact' THEN 3
                  WHEN 'resolved' THEN 2
                  WHEN 'heuristic' THEN 1
                  ELSE 0 END) * 16
             + (CASE e.provenance
                  WHEN 'scip' THEN 1
                  WHEN 'tree-sitter' THEN 2
                  WHEN 'resolver' THEN 3
                  WHEN 'import' THEN 4
                  WHEN 'vault' THEN 5
                  ELSE 6 END)),
           'in'
    FROM walk w JOIN edges e ON e.dst = w.id
    WHERE w.depth < ?2
    UNION
    SELECT e.dst, w.depth + 1,
           MIN(w.evidence,
               (CASE e.confidence
                  WHEN 'exact' THEN 3
                  WHEN 'resolved' THEN 2
                  WHEN 'heuristic' THEN 1
                  ELSE 0 END) * 16
             + (CASE e.provenance
                  WHEN 'scip' THEN 1
                  WHEN 'tree-sitter' THEN 2
                  WHEN 'resolver' THEN 3
                  WHEN 'import' THEN 4
                  WHEN 'vault' THEN 5
                  ELSE 6 END)),
           'out'
    FROM walk w JOIN edges e ON e.src = w.id
    WHERE w.depth < ?2
),
layer(id, depth, dir, evidence) AS (
    SELECT id, depth, dir, MIN(evidence) FROM walk GROUP BY id, depth, dir
),
nearest(id, dir, depth) AS (
    SELECT id, dir, MIN(depth) FROM layer GROUP BY id, dir
)
SELECT s.project_id, s.key, s.human_key, f.path, s.start_line, l.depth, l.dir, l.evidence,
       COUNT(*) OVER () AS total
FROM nearest n
JOIN layer l ON l.id = n.id AND l.dir = n.dir AND l.depth = n.depth
JOIN symbols s ON s.id = l.id
JOIN files f ON f.id = s.file_id
WHERE l.depth > 0
ORDER BY l.depth, l.dir, s.project_id, s.key
LIMIT ?3";

/// What the depth bound of [`NEIGHBOURHOOD_WALK`] refused to follow.
///
/// Parameters: the symbol id, the depth bound.
pub const NEIGHBOURHOOD_FRONTIER: &str = "
WITH RECURSIVE walk(id, depth) AS (
    SELECT ?1, 0
    UNION
    SELECT e.src, w.depth + 1 FROM walk w JOIN edges e ON e.dst = w.id WHERE w.depth < ?2
    UNION
    SELECT e.dst, w.depth + 1 FROM walk w JOIN edges e ON e.src = w.id WHERE w.depth < ?2
)
SELECT COUNT(*)
FROM walk w CROSS JOIN edges e ON (e.dst = w.id OR e.src = w.id)
WHERE w.depth = ?2
  AND NOT EXISTS (SELECT 1 FROM walk x WHERE x.id = e.src)
  AND NOT EXISTS (SELECT 1 FROM walk x WHERE x.id = e.dst)";

/// The breadth-first layer set of a walk: one row per `(node, depth)`.
///
/// Parameters: the source id, the depth bound.
///
/// This is the whole search, and the reason [`path`] is bounded. A walk that
/// carries the route it took and refuses to re-enter a node enumerates every
/// simple route, which on a layered call graph is exponential in the fan-out: a
/// 72-node graph with a fan-out of eight costs tens of millions of steps, and
/// the fan-out is ordinary. `UNION` on `(id, depth)` keeps one row per pair
/// instead, so the walk is `nodes x depth` index seeks at worst.
///
/// The shortest distance to the target is the smallest depth it appears at. The
/// route itself is rebuilt from this set by [`PREDECESSORS`], one hop at a time
/// backwards from the target: every node on a shortest route has a predecessor
/// at the depth below it, so the route cannot revisit a node and needs no cycle
/// guard of its own.
pub const PATH_LAYERS: &str = "
WITH RECURSIVE walk(id, depth) AS (
    SELECT ?1, 0
    UNION
    SELECT e.dst, w.depth + 1
    FROM walk w JOIN edges e ON e.src = w.id
    WHERE w.depth < ?2
)
SELECT id, depth FROM walk";

/// The other end of every edge into a symbol, with the identity a route
/// tie-breaks on.
///
/// Parameters: the destination symbol id.
///
/// Scalar subqueries rather than a join, for the reason [`REVERSE_PAGE`] gives:
/// the seek is on `dst` and the identity is read per row.
pub const PREDECESSORS: &str = "
SELECT src,
       (SELECT project_id FROM symbols WHERE id = src),
       (SELECT key FROM symbols WHERE id = src)
FROM edges WHERE dst = ?1";

/// What the depth bound of [`PATH_LAYERS`] refused to follow.
///
/// Parameters: the source id, the depth bound.
///
/// The unit is one edge, not one route: every edge leaving a node of the deepest
/// layer the walk reached, whose destination the walk never reached, counted
/// once - so a fan-out of eight at the bound counts eight, and two routes that
/// would both have crossed the same edge count one. [`IMPACT_FRONTIER`] and
/// [`NEIGHBOURHOOD_FRONTIER`] count the same unit, so the three are comparable.
///
/// Zero therefore means "there is no route" rather than "there is no route
/// within the bound", and the difference is the one thing a caller of [`path`]
/// must not have to guess. The reason is that a breadth-first walk's reachable
/// set is complete as soon as a layer adds nothing: if no edge leaves the
/// deepest reached layer towards an unreached node, no deeper layer exists, so
/// the target is not in the reachable set at any depth.
pub const PATH_FRONTIER: &str = "
WITH RECURSIVE walk(id, depth) AS (
    SELECT ?1, 0
    UNION
    SELECT e.dst, w.depth + 1 FROM walk w JOIN edges e ON e.src = w.id WHERE w.depth < ?2
)
SELECT COUNT(*)
FROM walk w CROSS JOIN edges e ON e.src = w.id
WHERE w.depth = ?2 AND NOT EXISTS (SELECT 1 FROM walk x WHERE x.id = e.dst)";

/// The edge between two symbols, when the graph holds one.
///
/// Parameters: the source id, the destination id.
///
/// Used to label a route's hops after [`PATH_LAYERS`] has found the route by
/// id. Ordered so that two edges between one pair - a `calls` and a
/// `references` - give the same label every time.
pub const EDGE_BETWEEN: &str = "
SELECT kind, confidence, provenance FROM edges WHERE src = ?1 AND dst = ?2
ORDER BY kind, confidence, provenance LIMIT 1";

/// Symbols matching a full-text query, best first.
///
/// Parameters: the FTS5 query, the row limit.
pub const SYMBOL_MATCH: &str =
    "SELECT rowid FROM fts_symbols WHERE fts_symbols MATCH ?1 ORDER BY rank LIMIT ?2";

/// Notes matching a full-text query, best first.
///
/// Parameters: the FTS5 query, the row limit.
pub const NOTE_MATCH: &str =
    "SELECT rowid FROM fts_notes WHERE fts_notes MATCH ?1 ORDER BY rank LIMIT ?2";

/// Open a connection the traversals can read a workspace's graph through.
///
/// The graph is derived and disposable, and a query never writes it, so this is
/// a reader: it refuses a database this build cannot answer from instead of
/// migrating it, because a reader that migrated would be a second writer racing
/// the indexer. An older graph is opened by [`crate::replen_graph::Graph::open`], which
/// migrates, and then read through here.
///
/// `SQLITE_OPEN_READ_WRITE` rather than `SQLITE_OPEN_READ_ONLY`, and not for
/// the write permission: a read-only connection cannot create the `-shm` file
/// of a WAL database that no writer currently holds open, so a read-only reader
/// fails on a quiet workspace. Nothing here issues a statement that writes.
///
/// # Errors
///
/// [`GraphError::Sqlite`] when the file is missing or not a database,
/// [`GraphError::SchemaTooNew`] when it is at any version but this build's.
pub fn reader(workspace_root: impl AsRef<Path>) -> Result<Reader, GraphError> {
    let conn =
        Connection::open_with_flags(path_in(workspace_root), OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    conn.busy_timeout(BUSY_TIMEOUT)?;
    let found = schema::read_version(&conn)?;
    let supported = schema::supported_version();
    if found != supported {
        return Err(GraphError::SchemaTooNew { found, supported });
    }
    Ok(conn)
}

/// Which question a result answers.
///
/// Carried on every [`Answer`] so a caller that receives one from somewhere
/// else can say what it is holding without being told.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum Query {
    /// What this symbol is, and where it is defined.
    Definition,
    /// Who references this symbol, of every kind.
    Referrers,
    /// Who calls this symbol.
    Callers,
    /// What this symbol calls.
    Callees,
    /// What this symbol lexically contains.
    Containment,
    /// What this symbol imports.
    Imports,
    /// Who implements this symbol.
    Implementers,
    /// Everything that transitively reaches this symbol.
    Impact,
    /// How one symbol is connected to another.
    Path,
    /// What is one walk away from this symbol, in either direction.
    Neighbourhood,
}

impl Query {
    /// Every question, in declaration order.
    pub const ALL: &'static [Self] = &[
        Self::Definition,
        Self::Referrers,
        Self::Callers,
        Self::Callees,
        Self::Containment,
        Self::Imports,
        Self::Implementers,
        Self::Impact,
        Self::Path,
        Self::Neighbourhood,
    ];

    /// The name a log line or a caller uses for this question.
    #[must_use]
    pub const fn tag(self) -> &'static str {
        match self {
            Self::Definition => "definition",
            Self::Referrers => "referrers",
            Self::Callers => "callers",
            Self::Callees => "callees",
            Self::Imports => "imports",
            Self::Implementers => "implementers",
            Self::Containment => "containment",
            Self::Impact => "impact",
            Self::Path => "path",
            Self::Neighbourhood => "neighbourhood",
        }
    }
}

impl core::fmt::Display for Query {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.tag())
    }
}

/// How much of the graph a query may read.
///
/// There is no constructor for an unbounded budget: [`Budget::walk`] clamps to
/// [`Budget::MAX_DEPTH`] and [`Budget::MAX_LIMIT`], and [`Budget::clamped`]
/// reports that it did, so a caller cannot silently ask for a walk that never
/// ends and cannot be handed one without being told.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Budget {
    depth: u32,
    limit: usize,
    clamped: bool,
}

impl Budget {
    /// The deepest walk this crate will run.
    ///
    /// Eight, because a dependency chain deeper than eight is a graph a person
    /// should ask about in steps, and because the walk's cost is bounded by
    /// `nodes x depth x 24` - the distinct evidence keys a `(node, depth)` pair
    /// can hold, see the module header - and a bound that is not small is not a
    /// bound.
    pub const MAX_DEPTH: u32 = 8;

    /// The largest page this crate will return.
    pub const MAX_LIMIT: usize = 1000;

    /// A one-hop budget: `limit` rows, no walk.
    #[must_use]
    pub fn hops(limit: usize) -> Self {
        Self::walk(1, limit)
    }

    /// The same cap, at one hop.
    ///
    /// What a query that cannot walk uses, so its envelope reports the depth it
    /// really used rather than the one the caller offered. A caller that hands
    /// `callers` a depth of five is not asking for five hops; it is reusing one
    /// budget across several questions, and the answer must not claim a walk it
    /// did not take.
    #[must_use]
    pub const fn one_hop(self) -> Self {
        Self { depth: 1, ..self }
    }

    /// A walk budget, clamped to what this crate will run.
    ///
    /// A depth below one is raised to one rather than returning the empty set:
    /// "walk nowhere" is not a question this crate answers, and an empty answer
    /// would look like a graph fact. A row cap below one is raised for the same
    /// reason, and the reason is not aesthetic: `LIMIT 0` suppresses every row,
    /// so a walk whose total comes from a window function - `COUNT(*) OVER ()`,
    /// which SQLite never evaluates when no row survives - would report a graph
    /// that contains nothing rather than a cap that cut everything.
    #[must_use]
    pub fn walk(depth: u32, limit: usize) -> Self {
        let depth_ok = (1..=Self::MAX_DEPTH).contains(&depth);
        let limit_ok = (1..=Self::MAX_LIMIT).contains(&limit);
        Self {
            depth: depth.clamp(1, Self::MAX_DEPTH),
            limit: limit.clamp(1, Self::MAX_LIMIT),
            clamped: !depth_ok || !limit_ok,
        }
    }

    /// The depth the walk will use.
    #[must_use]
    pub const fn depth(&self) -> u32 {
        self.depth
    }

    /// The row cap the query will apply.
    #[must_use]
    pub const fn limit(&self) -> usize {
        self.limit
    }

    /// Whether the request was clamped to what this crate will run.
    #[must_use]
    pub const fn clamped(&self) -> bool {
        self.clamped
    }
}

/// What a query returned, and what it cut.
///
/// Every query returns one of these beside its rows, because a result that
/// quietly leaves rows out teaches its caller to trust an incomplete answer.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Envelope {
    /// The question that produced the answer.
    pub query: Query,
    /// The depth the walk was allowed, `1` for a one-hop query.
    pub depth: u32,
    /// The row cap that was applied.
    ///
    /// For every query but [`path`] this is the cap on the rows in
    /// [`Answer::rows`]. A route is one answer whose rows are its steps, so
    /// [`path`] reports the cap it was given and never cuts the route: half a
    /// route is not a shorter answer, it is a wrong one.
    pub limit: usize,
    /// How many rows are in the answer.
    pub returned: usize,
    /// How many rows the query found, counted before the cap.
    pub total: usize,
    /// How many edges the depth bound refused to follow, each edge counted
    /// once: the unit is an edge, not a route across it. [`PATH_FRONTIER`] and
    /// its two siblings say which edges those are. Zero means the walk ran out
    /// of graph rather than out of depth.
    pub frontier: usize,
    /// Whether this answer is incomplete: rows were cut, or the walk stopped
    /// with a frontier.
    pub truncated: bool,
    /// Whether the caller's budget was clamped to what this crate will run.
    pub clamped: bool,
}

/// One query's answer: the rows, and the envelope that says what they are.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Answer<T> {
    /// The question that produced the answer.
    pub query: Query,
    /// What was returned and what was cut.
    pub envelope: Envelope,
    /// The rows, in a deterministic order.
    pub rows: Vec<T>,
}

/// Which way an edge in a [`Neighbourhood`](Query::Neighbourhood) walk points.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum Direction {
    /// The edge points at the node the walk had already reached: this node
    /// references it.
    ReferencedBy,
    /// The edge leaves the node the walk had already reached: this node is
    /// referenced by it.
    References,
}

impl Direction {
    /// The tag stored in the walk, and the text a caller prints.
    #[must_use]
    pub const fn tag(self) -> &'static str {
        match self {
            Self::ReferencedBy => "in",
            Self::References => "out",
        }
    }

    /// Read a tag back.
    ///
    /// # Errors
    ///
    /// [`GraphError::Vocabulary`] when `text` is neither `in` nor `out`.
    pub fn parse(text: &str) -> Result<Self, GraphError> {
        match text {
            "in" => Ok(Self::ReferencedBy),
            "out" => Ok(Self::References),
            other => Err(GraphError::Vocabulary {
                field: "Direction",
                found: other.to_owned(),
            }),
        }
    }
}

/// A symbol the graph defines, with the evidence behind that definition.
///
/// [`definition`] returns one of these and [`contained`] a list of them. The
/// evidence is about the symbol's own row, not about an edge: `exact` and
/// `scip` when a precise indexer recorded the symbol's identity (`scip_id` is
/// set), `heuristic` and `tree-sitter` when only the structural tier found it.
/// `heuristic` rather than `resolved` because a structural match is a match by
/// name and position, not a resolution against a scope; `heuristic` rather than
/// `unresolved` because the definition does exist and the graph holds it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct SymbolRow {
    /// The symbol, its signature and its site.
    pub record: SymbolRecord,
    /// How sure the graph is that this row is the definition it claims.
    pub confidence: Confidence,
    /// Which tier put it there.
    pub provenance: Provenance,
}

/// One node a change reaches, and how far away it is.
///
/// `depth` is the shortest distance in edges, and `confidence` with
/// `provenance` are the weakest edge on a shortest route to it - the walk
/// crosses tiers, so the answer is a floor, never an average. The pair is one
/// edge that is really on the route; see the module header.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ImpactRow {
    /// The affected symbol.
    pub symbol: SymbolRef,
    /// What a human calls it.
    pub human_key: String,
    /// Where it is defined.
    pub site: Site,
    /// How many edges away it is. Always at least one.
    pub depth: u32,
    /// The trust of the weakest edge on the route that reached it.
    pub confidence: Confidence,
    /// Which tier produced that weakest edge.
    pub provenance: Provenance,
}

/// One node one walk away from a symbol, in one direction.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct NeighbourRow {
    /// The neighbouring symbol.
    pub symbol: SymbolRef,
    /// What a human calls it.
    pub human_key: String,
    /// Where it is defined.
    pub site: Site,
    /// Which way the edge that reached it pointed.
    pub direction: Direction,
    /// How many edges away it is. Always at least one.
    pub depth: u32,
    /// The trust of the weakest edge on the route that reached it.
    pub confidence: Confidence,
    /// Which tier produced that weakest edge.
    pub provenance: Provenance,
}

/// One hop of a route from one symbol to another.
///
/// The first step is the origin: it has no `via`, and its confidence and
/// provenance are those of its own definition (see [`SymbolRow`]) rather than of
/// an edge, because no edge reached it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Step {
    /// The symbol at this step.
    pub symbol: SymbolRef,
    /// What a human calls it.
    pub human_key: String,
    /// Where it is defined.
    pub site: Site,
    /// The edge kind that reached this step, `None` for the origin.
    pub via: Option<EdgeKind>,
    /// That edge's trust, or the origin's own definition evidence.
    pub confidence: Confidence,
    /// That edge's tier, or the origin's own definition evidence.
    pub provenance: Provenance,
}

/// What this symbol is, and where it is defined.
///
/// # Errors
///
/// [`GraphError::UnknownSymbol`] when the graph does not hold the symbol.
pub fn definition(conn: &Connection, symbol: &SymbolRef) -> Result<Answer<SymbolRow>, GraphError> {
    let id = symbol_id(conn, symbol)?;
    let record = symbol_at(conn, id)?;
    Ok(cut(Query::Definition, Budget::hops(1), vec![record], 1, 0))
}

/// Who references this symbol, of every kind - the "refs" question.
///
/// # Errors
///
/// [`GraphError::UnknownSymbol`] when the graph does not hold the symbol.
pub fn referrers(
    conn: &Connection,
    target: &SymbolRef,
    budget: Budget,
) -> Result<Answer<EdgeRecord>, GraphError> {
    let budget = budget.one_hop();
    let (found, total) = incoming_any(conn, target, budget.limit)?;
    Ok(cut(Query::Referrers, budget, found, total, 0))
}

/// Who calls this symbol.
///
/// # Errors
///
/// [`GraphError::UnknownSymbol`] when the graph does not hold the symbol.
pub fn callers(
    conn: &Connection,
    target: &SymbolRef,
    budget: Budget,
) -> Result<Answer<EdgeRecord>, GraphError> {
    let budget = budget.one_hop();
    let (found, total) = incoming(conn, target, EdgeKind::Calls, budget.limit)?;
    Ok(cut(Query::Callers, budget, found, total, 0))
}

/// What this symbol calls.
///
/// # Errors
///
/// [`GraphError::UnknownSymbol`] when the graph does not hold the symbol.
pub fn callees(
    conn: &Connection,
    source: &SymbolRef,
    budget: Budget,
) -> Result<Answer<EdgeRecord>, GraphError> {
    let budget = budget.one_hop();
    let (found, total) = outgoing(conn, source, EdgeKind::Calls, budget.limit)?;
    Ok(cut(Query::Callees, budget, found, total, 0))
}

/// What this symbol imports.
///
/// # Errors
///
/// [`GraphError::UnknownSymbol`] when the graph does not hold the symbol.
pub fn imports(
    conn: &Connection,
    source: &SymbolRef,
    budget: Budget,
) -> Result<Answer<EdgeRecord>, GraphError> {
    let budget = budget.one_hop();
    let (found, total) = outgoing(conn, source, EdgeKind::Imports, budget.limit)?;
    Ok(cut(Query::Imports, budget, found, total, 0))
}

/// Who implements, extends or overrides this symbol.
///
/// The three kinds are one question - "who depends on this contract" - and the
/// answer is one sorted list rather than three, so a caller cannot accidentally
/// report a trait as implemented by half its implementers.
///
/// # Errors
///
/// [`GraphError::UnknownSymbol`] when the graph does not hold the symbol.
pub fn implementers(
    conn: &Connection,
    target: &SymbolRef,
    budget: Budget,
) -> Result<Answer<EdgeRecord>, GraphError> {
    let budget = budget.one_hop();
    let mut found = Vec::new();
    let mut total = 0;
    // Each kind is read capped, and the merge is capped again below. That is
    // exact, not approximate: the first `limit` rows of the merged order are
    // each inside the first `limit` of their own kind, so a row the merge would
    // have shown cannot have been cut from its group first.
    for kind in [EdgeKind::Implements, EdgeKind::Extends, EdgeKind::Overrides] {
        let (rows, counted) = incoming(conn, target, kind, budget.limit)?;
        found.extend(rows);
        total += counted;
    }
    sort_edges(&mut found);
    Ok(cut(Query::Implementers, budget, found, total, 0))
}

/// What this symbol lexically contains.
///
/// Containment is the `symbols.container` column rather than the `contains` edge
/// kind: the column is what the writer wires from `SymbolDraft::in_container`,
/// it is indexed by `symbols_container`, and it holds one row per member rather
/// than one per observation. The order is source order.
///
/// # Errors
///
/// [`GraphError::UnknownSymbol`] when the graph does not hold the symbol.
pub fn contained(
    conn: &Connection,
    parent: &SymbolRef,
    budget: Budget,
) -> Result<Answer<SymbolRow>, GraphError> {
    let budget = budget.one_hop();
    let id = symbol_id(conn, parent)?;
    let total = count(conn, CONTAINED_COUNT, [id])?;
    let cap = i64::try_from(budget.limit).map_err(|_| GraphError::Number { field: "limit" })?;
    let mut statement = conn.prepare(CONTAINED)?;
    let mut rows = statement.query(params![id, cap])?;
    let mut found = Vec::new();
    while let Some(row) = rows.next()? {
        found.push(symbol_row(row)?);
    }
    Ok(cut(Query::Containment, budget, found, total, 0))
}

/// Everything that transitively reaches this symbol.
///
/// The transitive reverse dependency set: if this symbol changes, these are the
/// symbols whose edges into it may no longer hold. Every edge kind is walked,
/// including `contains`, because excluding one would be a judgement this query
/// cannot defend: a container whose member changed is affected too.
///
/// # Errors
///
/// [`GraphError::UnknownSymbol`] when the graph does not hold the symbol.
pub fn impact(
    conn: &Connection,
    symbol: &SymbolRef,
    budget: Budget,
) -> Result<Answer<ImpactRow>, GraphError> {
    let id = symbol_id(conn, symbol)?;
    let depth = i64::from(budget.depth);
    let limit = i64::try_from(budget.limit).map_err(|_| GraphError::Number { field: "limit" })?;

    let mut statement = conn.prepare(IMPACT_WALK)?;
    let mut rows = statement.query(params![id, depth, limit])?;
    let mut found = Vec::new();
    let mut total = 0;
    while let Some(row) = rows.next()? {
        total = count_of(row.get::<_, i64>(7)?, "total")?;
        let (confidence, provenance) = evidence_of(row.get::<_, i64>(6)?)?;
        found.push(ImpactRow {
            symbol: symbol_ref_of(&row.get::<_, String>(0)?, row.get::<_, String>(1)?)?,
            human_key: row.get(2)?,
            site: Site {
                file: row.get(3)?,
                line: u32_of(row.get::<_, i64>(4)?, "start_line")?,
            },
            depth: u32_of(row.get::<_, i64>(5)?, "depth")?,
            confidence,
            provenance,
        });
    }
    drop(rows);
    drop(statement);

    let frontier = count(conn, IMPACT_FRONTIER, params![id, depth])?;
    Ok(cut(Query::Impact, budget, found, total, frontier))
}

/// What is one walk away from this symbol, in either direction.
///
/// # Errors
///
/// [`GraphError::UnknownSymbol`] when the graph does not hold the symbol.
pub fn neighbourhood(
    conn: &Connection,
    symbol: &SymbolRef,
    budget: Budget,
) -> Result<Answer<NeighbourRow>, GraphError> {
    let id = symbol_id(conn, symbol)?;
    let depth = i64::from(budget.depth);
    let limit = i64::try_from(budget.limit).map_err(|_| GraphError::Number { field: "limit" })?;

    let mut statement = conn.prepare(NEIGHBOURHOOD_WALK)?;
    let mut rows = statement.query(params![id, depth, limit])?;
    let mut found = Vec::new();
    let mut total = 0;
    while let Some(row) = rows.next()? {
        total = count_of(row.get::<_, i64>(8)?, "total")?;
        let (confidence, provenance) = evidence_of(row.get::<_, i64>(7)?)?;
        found.push(NeighbourRow {
            symbol: symbol_ref_of(&row.get::<_, String>(0)?, row.get::<_, String>(1)?)?,
            human_key: row.get(2)?,
            site: Site {
                file: row.get(3)?,
                line: u32_of(row.get::<_, i64>(4)?, "start_line")?,
            },
            depth: u32_of(row.get::<_, i64>(5)?, "depth")?,
            direction: Direction::parse(&row.get::<_, String>(6)?)?,
            confidence,
            provenance,
        });
    }
    drop(rows);
    drop(statement);

    let frontier = count(conn, NEIGHBOURHOOD_FRONTIER, params![id, depth])?;
    Ok(cut(Query::Neighbourhood, budget, found, total, frontier))
}

/// How one symbol is connected to another.
///
/// A shortest route, and an envelope that distinguishes "there is no route"
/// from "there is no route within the depth bound": the second sets
/// [`Envelope::truncated`] and reports the frontier the bound left behind.
///
/// The search is [`PATH_LAYERS`], a breadth-first walk with one row per
/// `(node, depth)`, and the route is rebuilt from it by `route_back`. The
/// obvious alternative - carry the route and refuse to re-enter a node - is
/// exponential in the fan-out, and the fan-out of an ordinary call graph is
/// enough to turn one question into a minute of work; the hundred-thousand-node
/// test measures a layered graph with a fan-out of eight for exactly that.
///
/// The answer is one route, so there is nothing for the row cap to page: it
/// bounds how many routes come back, which is at most one, and it never cuts
/// the steps of the route it found. A partial route is not a shorter answer,
/// it is a wrong one, which is the same reason [`Budget::walk`] raises a cap
/// of zero to one instead of letting `LIMIT 0` report an empty graph.
///
/// # Errors
///
/// [`GraphError::UnknownSymbol`] when the graph does not hold either endpoint.
pub fn path(
    conn: &Connection,
    from: &SymbolRef,
    to: &SymbolRef,
    budget: Budget,
) -> Result<Answer<Step>, GraphError> {
    let from_id = symbol_id(conn, from)?;
    let to_id = symbol_id(conn, to)?;
    let depth = i64::from(budget.depth);

    let layers = path_layers(conn, from_id, depth)?;
    let distance = layers
        .iter()
        .filter(|(id, _)| *id == to_id)
        .map(|(_, depth)| *depth)
        .min();

    let (found, total, frontier) = match distance {
        Some(distance) => {
            let steps = walk_steps(conn, &route_back(conn, &layers, to_id, distance)?)?;
            let counted = steps.len();
            (steps, counted, 0)
        }
        None => (
            Vec::new(),
            0,
            count(conn, PATH_FRONTIER, params![from_id, depth])?,
        ),
    };
    // A route is one answer and its rows are the steps of that answer, so the
    // row cap cannot be applied to them the way it is applied to a page of
    // edges: half a route is not a shorter answer, it is a wrong one. The cap
    // bounds how many routes come back, which is one, and the envelope reports
    // the cap it was given.
    let returned = found.len();
    Ok(Answer {
        query: Query::Path,
        envelope: Envelope {
            query: Query::Path,
            depth: budget.depth,
            limit: budget.limit,
            returned,
            total,
            frontier,
            truncated: frontier > 0,
            clamped: budget.clamped,
        },
        rows: found,
    })
}

/// The layer set of a breadth-first walk from `from`, to `depth`.
fn path_layers(conn: &Connection, from: i64, depth: i64) -> Result<Vec<(i64, u32)>, GraphError> {
    let mut statement = conn.prepare(PATH_LAYERS)?;
    let mut rows = statement.query(params![from, depth])?;
    let mut layers = Vec::new();
    while let Some(row) = rows.next()? {
        layers.push((row.get(0)?, u32_of(row.get(1)?, "depth")?));
    }
    Ok(layers)
}

/// Rebuild a shortest route from the layer set, backwards from the target.
///
/// Every node at depth `d > 0` has at least one predecessor at depth `d - 1`,
/// because that is how the walk reached it; taking the smallest such
/// predecessor by project-local identity, one depth at a time, therefore always
/// lands on the source, and the depths strictly decrease so the route cannot
/// revisit a node. Two routes of one length are separated by the identity of
/// their nodes read from the target backwards, which is a rule and not the
/// order SQLite happened to visit them in.
fn route_back(
    conn: &Connection,
    layers: &[(i64, u32)],
    target: i64,
    distance: u32,
) -> Result<Vec<i64>, GraphError> {
    let reached: HashSet<(i64, u32)> = layers.iter().copied().collect();
    let mut route = Vec::new();
    route.push(target);
    let mut node = target;
    for depth in (0..distance).rev() {
        node = predecessor_at(conn, &reached, node, depth)?;
        route.push(node);
    }
    route.reverse();
    Ok(route)
}

/// The smallest predecessor of `node` that the walk reached at `depth`.
fn predecessor_at(
    conn: &Connection,
    reached: &HashSet<(i64, u32)>,
    node: i64,
    depth: u32,
) -> Result<i64, GraphError> {
    let mut statement = conn.prepare(PREDECESSORS)?;
    let mut rows = statement.query([node])?;
    let mut best: Option<(String, String, i64)> = None;
    while let Some(row) = rows.next()? {
        let src: i64 = row.get(0)?;
        if !reached.contains(&(src, depth)) {
            continue;
        }
        let candidate = (row.get::<_, String>(1)?, row.get::<_, String>(2)?, src);
        let smaller = best
            .as_ref()
            .is_none_or(|current| (&candidate.0, &candidate.1) < (&current.0, &current.1));
        if smaller {
            best = Some(candidate);
        }
    }
    // A layer row without a predecessor at the depth below it is a corrupt
    // walk, not an unknown symbol: the walk put the row there itself.
    best.map(|(_, _, src)| src)
        .ok_or(GraphError::Sqlite(rusqlite::Error::QueryReturnedNoRows))
}

/// The edges that point at `target`, of one kind, through the reverse index.
///
/// Returns at most `limit` rows and the real total, counted by its own
/// statement. The rows come back already ordered, and the order is the one
/// `sort_edges` names, so the cap keeps the rows the answer would have shown
/// first rather than the rows the index happened to hold first.
fn incoming(
    conn: &Connection,
    target: &SymbolRef,
    kind: EdgeKind,
    limit: usize,
) -> Result<(Vec<EdgeRecord>, usize), GraphError> {
    let dst = symbol_id(conn, target)?;
    let cap = i64::try_from(limit).map_err(|_| GraphError::Number { field: "limit" })?;
    let total = count(conn, REVERSE_COUNT, params![dst, kind.tag()])?;
    let mut statement = conn.prepare(REVERSE_PAGE)?;
    let mut rows = statement.query(params![dst, kind.tag(), cap])?;
    let mut found = Vec::new();
    while let Some(row) = rows.next()? {
        found.push(EdgeRecord {
            src: symbol_ref(conn, row.get(0)?)?,
            dst: target.clone(),
            kind,
            confidence: Confidence::parse(&row.get::<_, String>(1)?)?,
            provenance: Provenance::parse(&row.get::<_, String>(2)?)?,
            site: site_of(conn, row.get(3)?, row.get(4)?)?,
        });
    }
    sort_edges(&mut found);
    Ok((found, total))
}

/// The edges that point at `target`, of every kind.
fn incoming_any(
    conn: &Connection,
    target: &SymbolRef,
    limit: usize,
) -> Result<(Vec<EdgeRecord>, usize), GraphError> {
    let dst = symbol_id(conn, target)?;
    let cap = i64::try_from(limit).map_err(|_| GraphError::Number { field: "limit" })?;
    let total = count(conn, REVERSE_ALL_COUNT, [dst])?;
    let mut statement = conn.prepare(REVERSE_ALL)?;
    let mut rows = statement.query(params![dst, cap])?;
    let mut found = Vec::new();
    while let Some(row) = rows.next()? {
        found.push(EdgeRecord {
            src: symbol_ref(conn, row.get(0)?)?,
            dst: target.clone(),
            kind: EdgeKind::parse(&row.get::<_, String>(1)?)?,
            confidence: Confidence::parse(&row.get::<_, String>(2)?)?,
            provenance: Provenance::parse(&row.get::<_, String>(3)?)?,
            site: site_of(conn, row.get(4)?, row.get(5)?)?,
        });
    }
    sort_edges(&mut found);
    Ok((found, total))
}

/// The edges that leave `source`, of one kind, through the forward index.
fn outgoing(
    conn: &Connection,
    source: &SymbolRef,
    kind: EdgeKind,
    limit: usize,
) -> Result<(Vec<EdgeRecord>, usize), GraphError> {
    let src = symbol_id(conn, source)?;
    let cap = i64::try_from(limit).map_err(|_| GraphError::Number { field: "limit" })?;
    let total = count(conn, FORWARD_COUNT, params![src, kind.tag()])?;
    let mut statement = conn.prepare(FORWARD_PAGE)?;
    let mut rows = statement.query(params![src, kind.tag(), cap])?;
    let mut found = Vec::new();
    while let Some(row) = rows.next()? {
        found.push(EdgeRecord {
            src: source.clone(),
            dst: symbol_ref(conn, row.get(0)?)?,
            kind,
            confidence: Confidence::parse(&row.get::<_, String>(1)?)?,
            provenance: Provenance::parse(&row.get::<_, String>(2)?)?,
            site: site_of(conn, row.get(3)?, row.get(4)?)?,
        });
    }
    sort_edges(&mut found);
    Ok((found, total))
}

/// Order edges by logical identity, so two runs of one query agree.
fn sort_edges(found: &mut [EdgeRecord]) {
    found.sort_by(|left, right| {
        (
            left.kind.tag(),
            left.src.project().as_str(),
            left.src.key(),
            left.dst.project().as_str(),
            left.dst.key(),
            left.provenance.tag(),
            left.site.as_ref().map_or(0, |site| site.line),
        )
            .cmp(&(
                right.kind.tag(),
                right.src.project().as_str(),
                right.src.key(),
                right.dst.project().as_str(),
                right.dst.key(),
                right.provenance.tag(),
                right.site.as_ref().map_or(0, |site| site.line),
            ))
    });
}

/// Apply a budget's row cap to rows already in memory, and report what it cut.
///
/// Every statement above is capped already, so this is the belt to that
/// braces: it is the one place an answer can never hold more rows than the
/// envelope says, and the one place the envelope is computed.
fn cut<T>(
    query: Query,
    budget: Budget,
    mut rows: Vec<T>,
    total: usize,
    frontier: usize,
) -> Answer<T> {
    rows.truncate(budget.limit);
    let returned = rows.len();
    Answer {
        query,
        envelope: Envelope {
            query,
            depth: budget.depth,
            limit: budget.limit,
            returned,
            total,
            frontier,
            truncated: returned < total || frontier > 0,
            clamped: budget.clamped,
        },
        rows,
    }
}

/// Turn a route's ids into steps, with the edge that joined each pair.
fn walk_steps(conn: &Connection, ids: &[i64]) -> Result<Vec<Step>, GraphError> {
    let mut steps = Vec::with_capacity(ids.len());
    let mut previous: Option<i64> = None;
    for id in ids {
        let row = symbol_at(conn, *id)?;
        let (via, confidence, provenance) = match previous {
            Some(previous) => {
                let (kind, confidence, provenance) = edge_between(conn, previous, *id)?;
                (Some(kind), confidence, provenance)
            }
            // The origin was reached by no edge, so its evidence is the
            // evidence behind its own definition rather than an edge's.
            None => (None, row.confidence, row.provenance),
        };
        steps.push(Step {
            symbol: row.record.symbol,
            human_key: row.record.human_key,
            site: row.record.site,
            via,
            confidence,
            provenance,
        });
        previous = Some(*id);
    }
    Ok(steps)
}

/// The edge between two ids, as the route's label for that hop.
fn edge_between(
    conn: &Connection,
    src: i64,
    dst: i64,
) -> Result<(EdgeKind, Confidence, Provenance), GraphError> {
    // Not `.optional()`: the route was walked over these edges, so a hop with
    // no edge is a corrupt graph rather than a case to describe. A fabricated
    // label would hide that.
    let (kind, confidence, provenance) =
        conn.query_row(EDGE_BETWEEN, params![src, dst], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?;
    Ok((
        EdgeKind::parse(&kind)?,
        Confidence::parse(&confidence)?,
        Provenance::parse(&provenance)?,
    ))
}

/// One symbol, with the file it is defined in, by row id.
fn symbol_at(conn: &Connection, id: i64) -> Result<SymbolRow, GraphError> {
    let mut statement = conn.prepare(SYMBOL_BY_ID)?;
    let mut rows = statement.query([id])?;
    rows.next()?.map_or_else(
        // The id came from the graph a statement ago, so a missing row is a
        // corrupt graph rather than an unknown symbol.
        || Err(GraphError::Sqlite(rusqlite::Error::QueryReturnedNoRows)),
        symbol_row,
    )
}

/// Read one symbol row into a record, with the evidence behind it.
fn symbol_row(row: &rusqlite::Row<'_>) -> Result<SymbolRow, GraphError> {
    let record = SymbolRecord {
        symbol: symbol_ref_of(&row.get::<_, String>(0)?, row.get::<_, String>(1)?)?,
        human_key: row.get(2)?,
        kind: SymbolKind::parse(&row.get::<_, String>(3)?)?,
        signature: row.get(4)?,
        site: Site {
            file: row.get(5)?,
            line: u32_of(row.get::<_, i64>(6)?, "start_line")?,
        },
    };
    let (confidence, provenance) = definition_evidence(row.get::<_, Option<String>>(7)?.as_deref());
    Ok(SymbolRow {
        record,
        confidence,
        provenance,
    })
}

/// The evidence behind a symbol's definition, from its `scip_id`.
///
/// A SCIP identity is a compiler's own answer about where a definition is, and
/// the schema already refuses to store one it did not get from the precise tier.
/// Its absence means the structural tier found the definition by name and
/// position, which is a real claim and a weaker one.
const fn definition_evidence(scip_id: Option<&str>) -> (Confidence, Provenance) {
    match scip_id {
        Some(_) => (Confidence::Exact, Provenance::Scip),
        None => (Confidence::Heuristic, Provenance::TreeSitter),
    }
}

/// The row id of a symbol, by its identity.
fn symbol_id(conn: &Connection, symbol: &SymbolRef) -> Result<i64, GraphError> {
    conn.query_row(
        SYMBOL_ID_BY_KEY,
        params![symbol.project().as_str(), symbol.key()],
        |row| row.get(0),
    )
    .map_err(|error| match error {
        rusqlite::Error::QueryReturnedNoRows => GraphError::UnknownSymbol {
            project: symbol.project().to_string(),
            key: symbol.key().to_owned(),
        },
        other => GraphError::Sqlite(other),
    })
}

/// The identity of a symbol, by row id.
fn symbol_ref(conn: &Connection, id: i64) -> Result<SymbolRef, GraphError> {
    let (project, key) = conn.query_row(SYMBOL_REF_BY_ID, [id], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    symbol_ref_of(&project, key)
}

/// A symbol identity from the two strings a row carries.
fn symbol_ref_of(project: &str, key: String) -> Result<SymbolRef, GraphError> {
    SymbolRef::new(&ProjectKey::parse(project)?, key)
}

/// Where an edge was observed, when the producer knew.
fn site_of(
    conn: &Connection,
    file_id: Option<i64>,
    line: Option<i64>,
) -> Result<Option<Site>, GraphError> {
    match (file_id, line) {
        (Some(file_id), Some(line)) => Ok(Some(Site {
            file: conn.query_row(FILE_PATH_BY_ID, [file_id], |row| row.get(0))?,
            line: u32_of(line, "line")?,
        })),
        _ => Ok(None),
    }
}

/// One `COUNT(*)` with the parameters a statement needs.
fn count(
    conn: &Connection,
    sql: &str,
    parameters: impl rusqlite::Params,
) -> Result<usize, GraphError> {
    let found: i64 = conn.query_row(sql, parameters, |row| row.get(0))?;
    count_of(found, "count")
}

/// Turn a stored count into a `usize`.
fn count_of(value: i64, field: &'static str) -> Result<usize, GraphError> {
    usize::try_from(value).map_err(|_| GraphError::Number { field })
}

/// Turn a stored integer into a `u32`.
fn u32_of(value: i64, field: &'static str) -> Result<u32, GraphError> {
    u32::try_from(value).map_err(|_| GraphError::Number { field })
}

/// Read an evidence key back into the confidence and provenance it stands for.
///
/// The inverse of the arithmetic in [`IMPACT_WALK`] and [`NEIGHBOURHOOD_WALK`]:
/// the key is `confidence rank * 16 + provenance rank`, where the confidence
/// ranks follow [`Confidence`]'s declaration order (three is `exact`) and the
/// provenance ranks follow [`Provenance::ALL`] (one is `scip`, six is `manual`).
/// A key the encoding cannot produce is refused rather than guessed at.
fn evidence_of(key: i64) -> Result<(Confidence, Provenance), GraphError> {
    let confidence = match key / 16 {
        3 => Confidence::Exact,
        2 => Confidence::Resolved,
        1 => Confidence::Heuristic,
        0 => Confidence::Unresolved,
        _ => {
            return Err(GraphError::Number {
                field: "confidence",
            });
        }
    };
    let rank = usize::try_from(key % 16).map_err(|_| GraphError::Number {
        field: "provenance",
    })?;
    // Ranks are one-based; `Provenance::ALL` is in declaration order, so the
    // rank is the index plus one and `checked_sub` is what refuses rank zero.
    let provenance = rank
        .checked_sub(1)
        .and_then(|index| Provenance::ALL.get(index).copied())
        .ok_or(GraphError::Number {
            field: "provenance",
        })?;
    Ok((confidence, provenance))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replen_graph::Snapshot;
    use crate::replen_graph::graph::Graph;
    use crate::replen_graph::model::{
        Edge, EdgeSource, FileSpec, ProjectSpec, Range, ScipOccurrence, SymbolDraft, local_key,
    };
    use crate::replen_testkit::TempDir;
    use rusqlite::StatementStatus;
    use rusqlite::ToSql;
    use std::error::Error;

    /// The project every fixture symbol lives in.
    const CORE: &str = "core";

    /// `core:src/store.rs#Store`.
    const STORE: &str = "src/store.rs#Store";
    /// `core:src/store.rs#Store::open`.
    const OPEN: &str = "src/store.rs#Store::open";
    /// `core:src/store.rs#Store::close`.
    const CLOSE: &str = "src/store.rs#Store::close";
    /// `core:src/main.rs#main`.
    const MAIN: &str = "src/main.rs#main";
    /// `core:src/main.rs#entry`.
    const ENTRY: &str = "src/main.rs#entry";
    /// `core:src/main.rs#helper`.
    const HELPER: &str = "src/main.rs#helper";
    /// `core:src/util.rs#Trace`.
    const TRACE: &str = "src/util.rs#Trace";
    /// `core:src/util.rs#Tracer`.
    const TRACER: &str = "src/util.rs#Tracer";

    /// A graph with a cycle, a chain, both directions and all four confidences.
    ///
    /// `entry -> main -> helper -> open -> helper` is the cycle, and the reason
    /// every walk test below is also a termination test. `main -> open` is
    /// `exact` through a SCIP occurrence and `helper -> open` is `heuristic`, so
    /// a query that flattened confidence would fail here; `entry -> close` is
    /// `unresolved`, which is the fourth rung and the one a walk must not
    /// mistake for a guess that was resolved.
    ///
    /// One symbol carries a SCIP identity and the rest do not, so the evidence
    /// behind a definition is exercised in both directions.
    ///
    /// `close` is reached by two `references` edges and one `calls` edge from
    /// three different sources, so `callers` and `referrers` disagree about it;
    /// `trace` is implemented, extended and overridden, so `implementers` is a
    /// union of three kinds and not a loop over one.
    /// The symbols of the query fixture.
    struct FixtureSymbols {
        open: SymbolRef,
        close: SymbolRef,
        main: SymbolRef,
        entry: SymbolRef,
        helper: SymbolRef,
        trace: SymbolRef,
        tracer: SymbolRef,
        verbose: SymbolRef,
        write: SymbolRef,
    }

    /// The store's three symbols, one of them precise.
    fn store_symbols(
        project: &ProjectKey,
        batch: &mut Snapshot,
        occurrence: &ScipOccurrence,
    ) -> Result<(SymbolRef, SymbolRef), Box<dyn Error>> {
        let store = batch.symbol(
            SymbolDraft::new(
                project,
                local_key("src/store.rs", "Store"),
                "Store",
                SymbolKind::Type,
                "src/store.rs",
                Range::new(0, 0, 9, 1)?,
            )?
            .signed("pub struct Store"),
        )?;
        let open = batch.symbol(
            SymbolDraft::new(
                project,
                local_key("src/store.rs", "Store::open"),
                "Store::open",
                SymbolKind::Method,
                "src/store.rs",
                Range::new(2, 4, 4, 5)?,
            )?
            .in_container(store.clone())
            .signed("pub fn open(path: &Path) -> Result<Self>")
            .precise(occurrence),
        )?;
        let close = batch.symbol(
            SymbolDraft::new(
                project,
                local_key("src/store.rs", "Store::close"),
                "Store::close",
                SymbolKind::Method,
                "src/store.rs",
                Range::new(6, 4, 8, 5)?,
            )?
            .in_container(store),
        )?;
        Ok((open, close))
    }

    /// The symbols outside the store.
    fn other_symbols(
        project: &ProjectKey,
        batch: &mut Snapshot,
    ) -> Result<[SymbolRef; 7], Box<dyn Error>> {
        let main = batch.symbol(SymbolDraft::new(
            project,
            local_key("src/main.rs", "main"),
            "main",
            SymbolKind::Function,
            "src/main.rs",
            Range::new(0, 0, 4, 1)?,
        )?)?;
        let entry = batch.symbol(SymbolDraft::new(
            project,
            local_key("src/main.rs", "entry"),
            "entry",
            SymbolKind::Function,
            "src/main.rs",
            Range::new(6, 0, 8, 1)?,
        )?)?;
        let helper = batch.symbol(SymbolDraft::new(
            project,
            local_key("src/main.rs", "helper"),
            "helper",
            SymbolKind::Function,
            "src/main.rs",
            Range::new(10, 0, 12, 1)?,
        )?)?;
        let trace = batch.symbol(SymbolDraft::new(
            project,
            local_key("src/util.rs", "Trace"),
            "Trace",
            SymbolKind::Trait,
            "src/util.rs",
            Range::new(0, 0, 3, 1)?,
        )?)?;
        let tracer = batch.symbol(SymbolDraft::new(
            project,
            local_key("src/util.rs", "Tracer"),
            "Tracer",
            SymbolKind::Class,
            "src/util.rs",
            Range::new(5, 0, 9, 1)?,
        )?)?;
        // The other two halves of `implementers`: a trait is extended and its
        // methods are overridden as well as implemented, and a fixture with
        // only an `implements` edge cannot tell a three-kind union from a
        // one-kind loop.
        let verbose = batch.symbol(SymbolDraft::new(
            project,
            local_key("src/util.rs", "Verbose"),
            "Verbose",
            SymbolKind::Class,
            "src/util.rs",
            Range::new(11, 0, 15, 1)?,
        )?)?;
        let write = batch.symbol(
            SymbolDraft::new(
                project,
                local_key("src/util.rs", "Tracer::write"),
                "Tracer::write",
                SymbolKind::Method,
                "src/util.rs",
                Range::new(6, 4, 8, 5)?,
            )?
            .in_container(tracer.clone()),
        )?;
        Ok([main, entry, helper, trace, tracer, verbose, write])
    }

    /// Every symbol the fixture's edges join.
    fn fixture_symbols(
        project: &ProjectKey,
        batch: &mut Snapshot,
        occurrence: &ScipOccurrence,
    ) -> Result<FixtureSymbols, Box<dyn Error>> {
        let (open, close) = store_symbols(project, batch, occurrence)?;
        let [main, entry, helper, trace, tracer, verbose, write] = other_symbols(project, batch)?;
        Ok(FixtureSymbols {
            open,
            close,
            main,
            entry,
            helper,
            trace,
            tracer,
            verbose,
            write,
        })
    }

    /// The calling edges, including the fixture's only precise one.
    fn call_edges(symbols: &FixtureSymbols, occurrence: &ScipOccurrence) -> Vec<Edge> {
        vec![
            Edge::new(
                symbols.main.clone(),
                symbols.open.clone(),
                EdgeKind::Calls,
                EdgeSource::precise(occurrence),
            )
            .at("src/main.rs", 1),
            Edge::new(
                symbols.helper.clone(),
                symbols.open.clone(),
                EdgeKind::Calls,
                EdgeSource::heuristic(Provenance::TreeSitter),
            )
            .at("src/main.rs", 11),
            Edge::new(
                symbols.main.clone(),
                symbols.helper.clone(),
                EdgeKind::Calls,
                EdgeSource::resolved(Provenance::Resolver),
            )
            .at("src/main.rs", 2),
            Edge::new(
                symbols.entry.clone(),
                symbols.main.clone(),
                EdgeKind::Calls,
                EdgeSource::heuristic(Provenance::TreeSitter),
            )
            .at("src/main.rs", 7),
            // The cycle: `open` calls `helper`, which calls `open`.
            Edge::new(
                symbols.open.clone(),
                symbols.helper.clone(),
                EdgeKind::Calls,
                EdgeSource::heuristic(Provenance::TreeSitter),
            )
            .at("src/store.rs", 3),
        ]
    }

    /// The non-call edges: imports, the three implementer kinds, references.
    fn mention_edges(symbols: &FixtureSymbols) -> Vec<Edge> {
        vec![
            Edge::new(
                symbols.main.clone(),
                symbols.trace.clone(),
                EdgeKind::Imports,
                EdgeSource::resolved(Provenance::Resolver),
            )
            .at("src/main.rs", 3),
            Edge::new(
                symbols.tracer.clone(),
                symbols.trace.clone(),
                EdgeKind::Implements,
                EdgeSource::resolved(Provenance::Resolver),
            )
            .at("src/util.rs", 5),
            Edge::new(
                symbols.verbose.clone(),
                symbols.trace.clone(),
                EdgeKind::Extends,
                EdgeSource::resolved(Provenance::Resolver),
            )
            .at("src/util.rs", 11),
            Edge::new(
                symbols.write.clone(),
                symbols.trace.clone(),
                EdgeKind::Overrides,
                EdgeSource::resolved(Provenance::Resolver),
            )
            .at("src/util.rs", 6),
            Edge::new(
                symbols.main.clone(),
                symbols.close.clone(),
                EdgeKind::References,
                EdgeSource::heuristic(Provenance::TreeSitter),
            )
            .at("src/main.rs", 4),
            // The fourth rung: a reference whose target nothing confirmed. It
            // is a real row - the graph holds the edge - and it is worth less
            // than a guess, which is what `unresolved` means.
            Edge::new(
                symbols.entry.clone(),
                symbols.close.clone(),
                EdgeKind::References,
                EdgeSource::unresolved(Provenance::TreeSitter),
            )
            .at("src/main.rs", 7),
            // `close` is reached two ways from different sources: `main` and
            // `entry` reference it, and `helper` calls it. That is the only
            // symbol where "callers" and "referrers" have different answers
            // with more than one row, so it is the one that catches a `callers`
            // that stopped filtering by kind.
            Edge::new(
                symbols.helper.clone(),
                symbols.close.clone(),
                EdgeKind::Calls,
                EdgeSource::heuristic(Provenance::TreeSitter),
            )
            .at("src/main.rs", 12),
        ]
    }

    /// The fixture's edges, in their original order.
    fn fixture_edges(symbols: &FixtureSymbols, occurrence: &ScipOccurrence) -> Vec<Edge> {
        let mut edges = call_edges(symbols, occurrence);
        edges.extend(mention_edges(symbols));
        edges
    }

    fn fixture() -> Result<TempDir, Box<dyn Error>> {
        let dir = TempDir::new("query")?;
        let project = ProjectKey::parse(CORE)?;
        let mut batch = Snapshot::new();
        batch.project(ProjectSpec::new(project.clone(), "Core", "core")?);
        for file in ["src/store.rs", "src/main.rs", "src/util.rs"] {
            batch.file(FileSpec::new(&project, file, "rust", "hash")?);
        }

        // The one precise fact in the fixture: a SCIP indexer saw `Store::open`
        // defined here. It is what makes both the symbol and `main`'s call to it
        // `exact`, and `exact` is unreachable from any other source.
        let occurrence = ScipOccurrence::new(
            "scip-rust cargo . . Store#open().",
            "src/store.rs",
            Range::point(2, 4),
        )?;
        let symbols = fixture_symbols(&project, &mut batch, &occurrence)?;
        for edge in fixture_edges(&symbols, &occurrence) {
            batch.edge(edge);
        }
        let mut graph = Graph::open_in(dir.path())?;
        graph.write(&batch)?;
        Ok(dir)
    }

    /// A graph whose shortest route between two nodes is not unique.
    ///
    /// `a -> b -> d` and `a -> c -> d` are both two hops. `c -> d` is the losing
    /// edge and it is written first, so it holds the lower row id and is the row
    /// the reverse index reaches first; `b` orders before `c` by project-local
    /// key, which is the rule [`route_back`] claims to follow. An answer that
    /// kept the first row it saw, or the largest identity, would return
    /// `[a, c, d]` on this graph, so the two rules are told apart by one
    /// assertion instead of by the order SQLite happened to visit them in.
    fn tie_fixture() -> Result<TempDir, Box<dyn Error>> {
        let dir = TempDir::new("query-tie")?;
        let project = ProjectKey::parse(CORE)?;
        let mut batch = Snapshot::new();
        batch.project(ProjectSpec::new(project.clone(), "Core", "core")?);
        batch.file(FileSpec::new(&project, "src/tie.rs", "rust", "hash")?);

        let mut nodes = Vec::new();
        for (name, line) in [("a", 0), ("b", 2), ("c", 4), ("d", 6)] {
            nodes.push(batch.symbol(SymbolDraft::new(
                &project,
                local_key("src/tie.rs", name),
                name,
                SymbolKind::Function,
                "src/tie.rs",
                Range::new(line, 0, line + 1, 1)?,
            )?)?);
        }
        let [a, b, c, d] = <[_; 4]>::try_from(nodes).map_err(|_| "four fixture nodes")?;

        // The order is the fixture's point: `c -> d` precedes `b -> d`.
        for (from, to, line) in [(&a, &b, 1), (&a, &c, 1), (&c, &d, 5), (&b, &d, 3)] {
            batch.edge(
                Edge::new(
                    from.clone(),
                    to.clone(),
                    EdgeKind::Calls,
                    EdgeSource::heuristic(Provenance::TreeSitter),
                )
                .at("src/tie.rs", line),
            );
        }
        let mut graph = Graph::open_in(dir.path())?;
        graph.write(&batch)?;
        Ok(dir)
    }

    /// The fixture's graph, read through the same entry point a caller uses.
    fn opened(dir: &TempDir) -> Result<Connection, Box<dyn Error>> {
        Ok(reader(dir.path())?)
    }

    /// A symbol of the fixture, by key.
    fn symbol(key: &str) -> Result<SymbolRef, Box<dyn Error>> {
        Ok(SymbolRef::new(&ProjectKey::parse(CORE)?, key)?)
    }

    /// The rows of an answer, rendered as text, for an assertion message.
    fn rendered<T>(answer: &Answer<T>, row: impl Fn(&T) -> String) -> Vec<String> {
        answer.rows.iter().map(row).collect()
    }

    /// The question an answer names, and how many rows it actually holds.
    fn counted<T>(answer: &Answer<T>) -> (Query, usize) {
        (answer.query, answer.rows.len())
    }

    /// The plan SQLite gives a statement, one row per step.
    fn plan(
        conn: &Connection,
        sql: &str,
        parameters: &[&dyn ToSql],
    ) -> Result<Vec<String>, Box<dyn Error>> {
        let mut statement = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?;
        let mut rows = statement.query(parameters)?;
        let mut steps = Vec::new();
        while let Some(row) = rows.next()? {
            steps.push(row.get::<_, String>(3)?);
        }
        Ok(steps)
    }

    /// How many virtual-machine steps a statement takes.
    ///
    /// The work counter, not the clock: `SQLITE_STMTSTATUS_VM_STEP` counts the
    /// instructions the statement executed, so a budget expressed in it is the
    /// same number on every machine and in every load.
    fn steps(
        conn: &Connection,
        sql: &str,
        parameters: &[&dyn ToSql],
    ) -> Result<i64, Box<dyn Error>> {
        let mut statement = conn.prepare(sql)?;
        let _ = statement.reset_status(StatementStatus::VmStep);
        {
            let mut rows = statement.query(parameters)?;
            while rows.next()?.is_some() {}
        }
        Ok(i64::from(statement.get_status(StatementStatus::VmStep)))
    }

    #[test]
    fn query_referrers_carry_confidence_and_provenance() -> Result<(), Box<dyn Error>> {
        let dir = fixture()?;
        let conn = opened(&dir)?;
        let open = symbol(OPEN)?;
        let answer = referrers(&conn, &open, Budget::hops(10))?;

        assert_eq!(answer.query, Query::Referrers);
        assert_eq!(
            rendered(&answer, |edge| format!(
                "{}:{}:{}",
                edge.src.key(),
                edge.confidence.tag(),
                edge.provenance.tag()
            )),
            vec![
                // The heuristic edge first: `src/main.rs#helper` sorts before
                // `src/main.rs#main`, and the order is identity, not row id.
                "src/main.rs#helper:heuristic:tree-sitter".to_owned(),
                "src/main.rs#main:exact:scip".to_owned(),
            ]
        );
        assert_eq!(answer.envelope.total, 2);
        assert!(!answer.envelope.truncated);

        // "Refs" is every kind, not just calls: `main` references `close`
        // without calling it, `entry` references it with an edge nothing
        // confirmed, and `helper` calls it. A query that only walked `calls`
        // would report a symbol nobody touches, and one that flattened
        // confidence would report the unconfirmed reference as equal to the
        // guessed one.
        let close = referrers(&conn, &symbol(CLOSE)?, Budget::hops(10))?;
        assert_eq!(
            rendered(&close, |edge| format!(
                "{}:{}:{}",
                edge.src.key(),
                edge.kind.tag(),
                edge.confidence.tag()
            )),
            vec![
                // Kind first, then identity: `calls` sorts before `references`.
                "src/main.rs#helper:calls:heuristic".to_owned(),
                "src/main.rs#entry:references:unresolved".to_owned(),
                "src/main.rs#main:references:heuristic".to_owned(),
            ]
        );
        assert_eq!(close.envelope.total, 3);
        Ok(())
    }

    #[test]
    fn query_callers_and_callees_are_one_hop_of_one_kind() -> Result<(), Box<dyn Error>> {
        let dir = fixture()?;
        let conn = opened(&dir)?;
        let open = symbol(OPEN)?;
        let main = symbol(MAIN)?;

        let open_callers = callers(&conn, &open, Budget::hops(10))?;
        assert_eq!(
            rendered(&open_callers, |edge| edge.src.key().to_owned()),
            vec![
                "src/main.rs#helper".to_owned(),
                "src/main.rs#main".to_owned()
            ]
        );
        assert!(
            open_callers
                .rows
                .iter()
                .all(|edge| edge.kind == EdgeKind::Calls),
            "a `references` edge is not a call: {:?}",
            open_callers.rows
        );

        // `close` is the symbol the two questions disagree about: three edges
        // point at it, one of them a call, and `callers` must return the call
        // alone. Dropping the kind filter - reading every kind and calling it
        // "who calls this" - fails here, and the two references above are what
        // make that failure visible.
        let close_callers = callers(&conn, &symbol(CLOSE)?, Budget::hops(10))?;
        assert_eq!(
            rendered(&close_callers, |edge| format!(
                "{}:{}",
                edge.src.key(),
                edge.kind.tag()
            )),
            vec!["src/main.rs#helper:calls".to_owned()],
            "`callers` returned a reference: the kind filter is not applied"
        );
        assert_eq!(
            close_callers.envelope.total, 1,
            "the total is the count of calls, not of every edge into `close`"
        );
        assert_eq!(
            referrers(&conn, &symbol(CLOSE)?, Budget::hops(10))?
                .envelope
                .total,
            3,
            "the same symbol, asked the other question, has three referrers"
        );

        let callees = callees(&conn, &main, Budget::hops(10))?;
        assert_eq!(
            rendered(&callees, |edge| edge.dst.key().to_owned()),
            vec![
                "src/main.rs#helper".to_owned(),
                "src/store.rs#Store::open".to_owned()
            ]
        );
        Ok(())
    }

    #[test]
    fn query_imports_and_implementers_answer_their_own_kinds() -> Result<(), Box<dyn Error>> {
        let dir = fixture()?;
        let conn = opened(&dir)?;
        let main = symbol(MAIN)?;
        let trace = symbol(TRACE)?;

        let imports = imports(&conn, &main, Budget::hops(10))?;
        assert_eq!(
            rendered(&imports, |edge| edge.dst.key().to_owned()),
            vec!["src/util.rs#Trace".to_owned()]
        );

        let implementers = implementers(&conn, &trace, Budget::hops(10))?;
        assert_eq!(
            rendered(&implementers, |edge| format!(
                "{}:{}",
                edge.src.key(),
                edge.kind.tag()
            )),
            vec![
                // One sorted list, three kinds: the union is the question, and
                // a loop over `implements` alone would answer two thirds of it.
                "src/util.rs#Verbose:extends".to_owned(),
                "src/util.rs#Tracer:implements".to_owned(),
                "src/util.rs#Tracer::write:overrides".to_owned(),
            ]
        );
        assert_eq!(
            implementers
                .rows
                .iter()
                .map(|edge| edge.kind)
                .collect::<Vec<_>>(),
            vec![EdgeKind::Extends, EdgeKind::Implements, EdgeKind::Overrides]
        );
        assert_eq!(implementers.envelope.total, 3);
        assert_eq!(implementers.rows[1].src, symbol(TRACER)?);
        Ok(())
    }

    #[test]
    fn query_definition_reports_the_site_the_signature_and_its_evidence()
    -> Result<(), Box<dyn Error>> {
        let dir = fixture()?;
        let conn = opened(&dir)?;
        let answer = definition(&conn, &symbol(OPEN)?)?;
        assert_eq!(answer.query, Query::Definition);
        assert_eq!(answer.rows.len(), 1);
        let row = &answer.rows[0];
        assert_eq!(row.record.human_key, "Store::open");
        assert_eq!(row.record.kind, SymbolKind::Method);
        assert_eq!(row.record.site.file, "src/store.rs");
        assert_eq!(row.record.site.line, 2);
        assert_eq!(
            row.record.signature.as_deref(),
            Some("pub fn open(path: &Path) -> Result<Self>")
        );
        assert_eq!(
            (row.confidence, row.provenance),
            (Confidence::Exact, Provenance::Scip),
            "a SCIP identity is a compiler's answer about where the definition is"
        );

        // The other half: a symbol only the structural tier found says so.
        let approximate = definition(&conn, &symbol(HELPER)?)?;
        assert_eq!(
            (
                approximate.rows[0].confidence,
                approximate.rows[0].provenance
            ),
            (Confidence::Heuristic, Provenance::TreeSitter)
        );
        Ok(())
    }

    #[test]
    fn query_definition_refuses_a_symbol_the_graph_does_not_hold() -> Result<(), Box<dyn Error>> {
        let dir = fixture()?;
        let conn = opened(&dir)?;
        let absent = symbol("src/nowhere.rs#ghost")?;
        let error = definition(&conn, &absent);
        assert!(
            matches!(error, Err(GraphError::UnknownSymbol { .. })),
            "unexpected: {error:?}"
        );
        Ok(())
    }

    #[test]
    fn query_reader_refuses_an_unbuilt_or_old_graph() -> Result<(), Box<dyn Error>> {
        // A reader that created the database would turn a typo in a workspace
        // path into an empty graph that answers "no such symbol" for every
        // question, which is the silent lie this crate refuses.
        let empty = TempDir::new("query-reader-empty")?;
        let error = reader(empty.path());
        assert!(
            matches!(error, Err(GraphError::Sqlite(_))),
            "a missing graph is refused: {error:?}"
        );
        assert!(
            !path_in(empty.path()).exists(),
            "the reader created a graph file it was only supposed to read"
        );

        // An older graph is refused by the reader rather than migrated by it: a
        // reader that migrated would be a second writer racing the indexer, and
        // `Graph::open` is where a migration belongs.
        let old = TempDir::new("query-reader-old")?;
        {
            let path = path_in(old.path());
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let mut conn = Connection::open(path)?;
            crate::replen_graph::schema::apply_to(&mut conn, 1)?;
        }
        let error = reader(old.path());
        assert!(
            matches!(
                error,
                Err(GraphError::SchemaTooNew {
                    found: 1,
                    supported: 2
                })
            ),
            "an older graph is refused: {error:?}"
        );
        Ok(())
    }

    #[test]
    fn query_containment_lists_members_in_source_order() -> Result<(), Box<dyn Error>> {
        let dir = fixture()?;
        let conn = opened(&dir)?;
        let store = symbol(STORE)?;
        let answer = contained(&conn, &store, Budget::hops(10))?;
        assert_eq!(
            rendered(&answer, |row| row.record.human_key.clone()),
            vec!["Store::open".to_owned(), "Store::close".to_owned()]
        );
        assert_eq!(answer.envelope.total, 2);
        // Each member carries the evidence behind its own definition, and the
        // two differ: `open` was seen by the precise tier and `close` was not.
        assert_eq!(
            answer.rows[0].confidence,
            Confidence::Exact,
            "Store::open has a SCIP identity"
        );
        assert_eq!(answer.rows[1].confidence, Confidence::Heuristic);
        Ok(())
    }

    #[test]
    fn query_impact_reaches_transitively_and_reports_depth() -> Result<(), Box<dyn Error>> {
        let dir = fixture()?;
        let conn = opened(&dir)?;
        let open = symbol(OPEN)?;
        let answer = impact(&conn, &open, Budget::walk(3, 10))?;

        assert_eq!(
            rendered(&answer, |row| format!("{}:{}", row.symbol.key(), row.depth)),
            vec![
                // `helper` reaches `open` through a `heuristic` edge and `main`
                // through an `exact` one, so the two are one hop away and are
                // *not* equally trustworthy. `entry` is two hops away and its
                // route runs through the guessed edge, so the answer is
                // `heuristic` even though the last hop is exact. That is the
                // point of carrying confidence along the walk.
                "src/main.rs#helper:1".to_owned(),
                "src/main.rs#main:1".to_owned(),
                "src/main.rs#entry:2".to_owned(),
            ]
        );
        assert_eq!(
            answer.rows[0].confidence,
            Confidence::Heuristic,
            "a guessed hop makes the route a guess"
        );
        assert_eq!(
            answer.rows[1].confidence,
            Confidence::Exact,
            "a compiler's answer stays exact"
        );
        assert_eq!(
            answer.rows[2].confidence,
            Confidence::Heuristic,
            "the weakest edge on the route is what the route is worth"
        );
        assert_eq!(
            answer.rows[0].provenance,
            Provenance::TreeSitter,
            "the guessed edge is the one the row reports"
        );
        assert_eq!(
            answer.rows[1].provenance,
            Provenance::Scip,
            "a compiler's edge reports the compiler"
        );
        assert_eq!(answer.envelope.total, 3);
        // The cycle `open -> helper -> open` terminated and did not report
        // `open` as affected by itself.
        assert!(
            answer.rows.iter().all(|row| row.symbol != open),
            "the origin is not its own impact: {:?}",
            answer.rows
        );
        Ok(())
    }

    #[test]
    fn query_impact_reports_the_real_total_when_it_truncates() -> Result<(), Box<dyn Error>> {
        let dir = fixture()?;
        let conn = opened(&dir)?;
        let open = symbol(OPEN)?;
        let answer = impact(&conn, &open, Budget::walk(3, 2))?;

        assert_eq!(answer.envelope.returned, 2);
        assert_eq!(
            answer.envelope.total, 3,
            "the cap cut a row, and the envelope still counts it"
        );
        assert!(answer.envelope.truncated);
        assert_eq!(answer.rows.len(), 2);
        Ok(())
    }

    #[test]
    fn query_impact_reports_what_the_depth_bound_left_behind() -> Result<(), Box<dyn Error>> {
        let dir = fixture()?;
        let conn = opened(&dir)?;
        let open = symbol(OPEN)?;
        let shallow = impact(&conn, &open, Budget::walk(1, 10))?;

        assert_eq!(
            shallow.envelope.returned, 2,
            "one hop reaches `helper` and `main`"
        );
        assert_eq!(
            shallow.envelope.frontier, 1,
            "`entry` points at `main` and was not followed"
        );
        assert!(
            shallow.envelope.truncated,
            "a walk that stopped at its depth with a frontier is not complete"
        );

        let deep = impact(&conn, &open, Budget::walk(Budget::MAX_DEPTH, 10))?;
        assert_eq!(
            deep.envelope.frontier, 0,
            "nothing is left to follow at the deepest bound"
        );
        assert!(!deep.envelope.truncated);
        Ok(())
    }

    #[test]
    fn query_path_finds_the_shortest_route_with_its_hops() -> Result<(), Box<dyn Error>> {
        let dir = fixture()?;
        let conn = opened(&dir)?;
        let answer = path(&conn, &symbol(ENTRY)?, &symbol(OPEN)?, Budget::walk(8, 10))?;

        assert_eq!(answer.query, Query::Path);
        assert_eq!(
            rendered(&answer, |step| format!(
                "{}:{}:{}",
                step.symbol.key(),
                step.via.map_or("-", EdgeKind::tag),
                step.confidence.tag()
            )),
            vec![
                // `entry -> main -> open` is shorter than
                // `entry -> main -> helper -> open`, so the walk takes it.
                "src/main.rs#entry:-:heuristic".to_owned(),
                "src/main.rs#main:calls:heuristic".to_owned(),
                "src/store.rs#Store::open:calls:exact".to_owned(),
            ]
        );
        assert_eq!(
            answer.rows[0].provenance,
            Provenance::TreeSitter,
            "the origin has no edge, so its evidence is its own definition's"
        );
        assert_eq!(answer.rows[1].provenance, Provenance::TreeSitter);
        assert_eq!(answer.rows[2].provenance, Provenance::Scip);
        assert!(!answer.envelope.truncated);
        Ok(())
    }

    // Both routes are two hops, so neither is shorter and the answer is the
    // tie-break and nothing else.
    #[test]
    fn query_path_breaks_a_tie_by_node_identity() -> Result<(), Box<dyn Error>> {
        let dir = tie_fixture()?;
        let conn = opened(&dir)?;
        let a = symbol("src/tie.rs#a")?;
        let b = symbol("src/tie.rs#b")?;
        let c = symbol("src/tie.rs#c")?;
        let d = symbol("src/tie.rs#d")?;

        // `a -> c` and `c -> d` are one hop each, so `[a, c, d]` is a route of
        // the same length as the answer below; the only thing that makes one of
        // them the answer is the tie-break.
        for (from, to) in [(&a, &c), (&c, &d)] {
            let half = path(&conn, from, to, Budget::walk(8, 10))?;
            assert_eq!(half.rows.len(), 2, "one hop is an origin and one step");
        }

        let answer = path(&conn, &a, &d, Budget::walk(8, 10))?;
        assert_eq!(
            rendered(&answer, |step| step.symbol.key().to_owned()),
            vec![
                "src/tie.rs#a".to_owned(),
                "src/tie.rs#b".to_owned(),
                "src/tie.rs#d".to_owned(),
            ],
            "`b` orders before `c`, so the route through `b` wins the tie - \
             and `c -> d` is the edge written first, so an answer that kept \
             the first row, or the largest identity, would say `[a, c, d]`"
        );
        assert_eq!(answer.rows[1].symbol.key(), b.key());
        assert!(!answer.envelope.truncated);
        Ok(())
    }

    #[test]
    fn query_path_says_when_the_bound_hid_the_answer() -> Result<(), Box<dyn Error>> {
        let dir = fixture()?;
        let conn = opened(&dir)?;
        let entry = symbol(ENTRY)?;
        let open = symbol(OPEN)?;

        let cut_short = path(&conn, &entry, &open, Budget::walk(1, 10))?;
        assert_eq!(cut_short.rows, Vec::new());
        assert!(
            cut_short.envelope.truncated,
            "the route is longer than the bound, so the answer is not 'no route'"
        );
        // The frontier's unit is an edge, not a route: `main` is the only node
        // at the bound and four edges leave it, but only three are counted -
        // those to `open`, `helper` and `trace`. `main -> close` is not a
        // frontier edge, because `entry` reaches `close` directly at the same
        // depth, so the walk already holds its destination.
        assert_eq!(cut_short.envelope.frontier, 3);

        // A pair with no route at all, on the same graph: the walk runs out of
        // edges rather than out of depth, and the envelope says which happened.
        // `entry -> main -> open` exists, and nothing leaves `open` that leads
        // back, so the reverse question has no answer at any depth.
        let nowhere = path(&conn, &open, &entry, Budget::walk(Budget::MAX_DEPTH, 10))?;
        assert_eq!(nowhere.rows, Vec::new());
        assert_eq!(
            nowhere.envelope.frontier, 0,
            "every edge out of `open` leads back into the route"
        );
        assert!(
            !nowhere.envelope.truncated,
            "no route is a complete answer, not a cut one"
        );

        // A node is zero hops from itself: one step, the origin, with no edge
        // that reached it. It is the empty route plus its origin rather than
        // the empty answer, because "where is this node" has an answer.
        let itself = path(&conn, &entry, &entry, Budget::walk(4, 10))?;
        assert_eq!(itself.rows.len(), 1);
        assert_eq!(itself.rows[0].symbol.key(), ENTRY);
        assert!(
            itself.rows[0].via.is_none(),
            "no edge reached the origin, so there is no edge kind to name"
        );
        assert_eq!(itself.envelope.total, 1);
        assert!(!itself.envelope.truncated);

        // Neither endpoint may be a symbol the graph does not hold, and the
        // refusal names it rather than answering "no route": an absent symbol
        // and an unreachable one are different facts.
        let ghost = symbol("src/nowhere.rs#ghost")?;
        for (from, to) in [(&ghost, &entry), (&entry, &ghost)] {
            let error = path(&conn, from, to, Budget::walk(4, 10));
            assert!(
                matches!(error, Err(GraphError::UnknownSymbol { .. })),
                "unexpected: {error:?}"
            );
        }
        Ok(())
    }

    #[test]
    fn query_neighbourhood_walks_both_ways() -> Result<(), Box<dyn Error>> {
        let dir = fixture()?;
        let conn = opened(&dir)?;
        let helper = symbol(HELPER)?;
        let answer = neighbourhood(&conn, &helper, Budget::walk(1, 10))?;

        assert_eq!(
            rendered(&answer, |row| format!(
                "{}:{}",
                row.symbol.key(),
                row.direction.tag()
            )),
            vec![
                // `main` and `open` point at `helper`; `helper` points at
                // `open` and, since the callers fixture, at `close` too.
                "src/main.rs#main:in".to_owned(),
                "src/store.rs#Store::open:in".to_owned(),
                "src/store.rs#Store::close:out".to_owned(),
                "src/store.rs#Store::open:out".to_owned(),
            ]
        );
        assert_eq!(answer.envelope.total, 4);
        assert_eq!(
            answer.rows[0].provenance,
            Provenance::Resolver,
            "`main -> helper` was resolved, and it is the weakest edge into `main`"
        );
        Ok(())
    }

    #[test]
    fn query_budget_clamps_and_says_so() -> Result<(), Box<dyn Error>> {
        let clamped = Budget::walk(99, 10_000);
        assert_eq!(clamped.depth(), Budget::MAX_DEPTH);
        assert_eq!(clamped.limit(), Budget::MAX_LIMIT);
        assert!(clamped.clamped());

        let exact = Budget::walk(2, 10);
        assert!(!exact.clamped());
        assert_eq!(Budget::hops(5).depth(), 1);

        // A depth of zero is a walk that cannot answer anything, so it is
        // raised to one rather than silently returning the empty set.
        assert_eq!(Budget::walk(0, 10).depth(), 1);

        // A cap of zero is the same lie one axis over. `LIMIT 0` suppresses
        // every row, and `COUNT(*) OVER ()` is never evaluated when no row
        // survives, so a walk that reported the window's value would say the
        // graph is empty. It is raised to one, and the clamp is announced.
        let no_rows = Budget::walk(3, 0);
        assert_eq!(no_rows.limit(), 1);
        assert!(no_rows.clamped(), "a raised cap is a clamped budget");

        let dir = fixture()?;
        let conn = opened(&dir)?;
        let answer = impact(&conn, &symbol(OPEN)?, clamped)?;
        assert!(answer.envelope.clamped);
        assert_eq!(answer.envelope.depth, Budget::MAX_DEPTH);

        // Every walk, asked for no rows at all, answers one row and says the
        // rest were cut - never "the graph holds nothing".
        let walked = impact(&conn, &symbol(OPEN)?, no_rows)?;
        assert_eq!(walked.envelope.returned, 1);
        assert_eq!(walked.envelope.total, 3, "the real total survives the cap");
        assert!(walked.envelope.truncated);

        let around = neighbourhood(&conn, &symbol(HELPER)?, Budget::walk(1, 0))?;
        assert_eq!(around.envelope.returned, 1);
        assert_eq!(around.envelope.total, 4);
        assert!(around.envelope.truncated);

        let calling = callers(&conn, &symbol(OPEN)?, no_rows)?;
        assert_eq!(calling.envelope.returned, 1);
        assert_eq!(calling.envelope.total, 2);
        assert!(calling.envelope.truncated);

        // A one-hop query given a walk budget reports the depth it used, not the
        // one it was offered: reusing one budget across several questions must
        // not make `callers` claim a walk it never took.
        let one_hop = callers(&conn, &symbol(OPEN)?, Budget::walk(5, 10))?;
        assert_eq!(one_hop.envelope.depth, 1);
        assert_eq!(one_hop.envelope.limit, 10);
        Ok(())
    }

    #[test]
    fn query_answers_are_the_same_twice() -> Result<(), Box<dyn Error>> {
        let dir = fixture()?;
        let conn = opened(&dir)?;
        let open = symbol(OPEN)?;
        let entry = symbol(ENTRY)?;
        let store = symbol(STORE)?;

        for _ in 0..2 {
            assert_eq!(
                referrers(&conn, &open, Budget::hops(10))?,
                referrers(&conn, &open, Budget::hops(10))?,
                "referrers must not depend on row order"
            );
            assert_eq!(
                impact(&conn, &open, Budget::walk(4, 10))?,
                impact(&conn, &open, Budget::walk(4, 10))?,
                "impact must not depend on row order"
            );
            assert_eq!(
                neighbourhood(&conn, &store, Budget::walk(2, 10))?,
                neighbourhood(&conn, &store, Budget::walk(2, 10))?,
                "neighbourhood must not depend on row order"
            );
            assert_eq!(
                path(&conn, &entry, &open, Budget::walk(4, 10))?,
                path(&conn, &entry, &open, Budget::walk(4, 10))?,
                "path must not depend on row order"
            );
        }
        Ok(())
    }

    #[test]
    fn query_every_question_answers_and_says_which_it_answered() -> Result<(), Box<dyn Error>> {
        let dir = fixture()?;
        let conn = opened(&dir)?;
        let budget = Budget::walk(3, 10);

        // One call per question, and the count beside each is the rows that
        // call returned - read off the answer, never written by hand. A literal
        // here would be a constant compared to itself: the test would pass
        // while the query it claims to exercise answered nothing.
        let answers: Vec<(Query, usize)> = vec![
            counted(&definition(&conn, &symbol(OPEN)?)?),
            counted(&referrers(&conn, &symbol(OPEN)?, budget)?),
            counted(&callers(&conn, &symbol(OPEN)?, budget)?),
            counted(&callees(&conn, &symbol(MAIN)?, budget)?),
            counted(&contained(&conn, &symbol(STORE)?, budget)?),
            counted(&imports(&conn, &symbol(MAIN)?, budget)?),
            counted(&implementers(&conn, &symbol(TRACE)?, budget)?),
            counted(&impact(&conn, &symbol(OPEN)?, budget)?),
            counted(&path(&conn, &symbol(ENTRY)?, &symbol(OPEN)?, budget)?),
            counted(&neighbourhood(&conn, &symbol(HELPER)?, budget)?),
        ];

        let asked: Vec<Query> = answers.iter().map(|(query, _)| *query).collect();
        assert_eq!(asked, Query::ALL, "every question is asked exactly once");
        for (query, rows) in &answers {
            assert_eq!(
                query.tag(),
                match query {
                    Query::Definition => "definition",
                    Query::Referrers => "referrers",
                    Query::Callers => "callers",
                    Query::Callees => "callees",
                    Query::Imports => "imports",
                    Query::Implementers => "implementers",
                    Query::Containment => "containment",
                    Query::Impact => "impact",
                    Query::Path => "path",
                    Query::Neighbourhood => "neighbourhood",
                }
            );
            assert!(*rows > 0, "{query} answered nothing on the fixture");
        }
        Ok(())
    }

    #[test]
    fn query_evidence_round_trips_through_its_encoding() -> Result<(), Box<dyn Error>> {
        // The encoding the walks use, written here once so a drift in either
        // direction fails: the confidence is the high part and the provenance
        // rank is the low part, which is what makes `MIN` compare confidence
        // first.
        for (confidence_rank, confidence) in Confidence::ALL.iter().rev().enumerate() {
            for (index, provenance) in Provenance::ALL.iter().enumerate() {
                let key = i64::try_from(confidence_rank)? * 16 + i64::try_from(index)? + 1;
                assert_eq!(
                    evidence_of(key)?,
                    (*confidence, *provenance),
                    "key {key} did not round trip"
                );
            }
        }
        assert_eq!(
            Confidence::ALL.len(),
            4,
            "the encoding gives confidence four ranks"
        );
        // A rank zero provenance is the origin's alone, and reading it back is
        // refused rather than guessed at.
        assert!(evidence_of(3 * 16).is_err());
        assert!(evidence_of(4 * 16 + 1).is_err());
        Ok(())
    }

    /// Assert a statement's plan names an index, so the access path is a
    /// contract and not a comment.
    fn uses_index(
        conn: &Connection,
        sql: &str,
        parameters: &[&dyn ToSql],
        index: &str,
        what: &str,
    ) -> Result<(), Box<dyn Error>> {
        let steps = plan(conn, sql, parameters)?;
        assert!(
            steps
                .iter()
                .any(|step| step.contains(&format!("INDEX {index}"))),
            "{what} does not use {index}: {}",
            steps.join(" | ")
        );
        Ok(())
    }

    /// The page and count statements, each on the index its query needs.
    fn assert_edge_statements(conn: &Connection, id: i64, cap: i64) -> Result<(), Box<dyn Error>> {
        let kind = EdgeKind::Calls.tag();
        // Every statement the query layer runs on a symbol's edges, not a
        // selection of them: the reads the cap pushed into SQL, the counts that
        // replace the rows it stopped reading, and the two statements a walk
        // runs on every call.
        for (sql, parameters, index, what) in [
            (
                REVERSE_PAGE,
                vec![&id as &dyn ToSql, &kind as &dyn ToSql, &cap],
                "edges_dst_kind",
                "callers",
            ),
            (
                REVERSE_COUNT,
                vec![&id as &dyn ToSql, &kind as &dyn ToSql],
                "edges_dst_kind",
                "the callers count",
            ),
            (
                REVERSE_ALL,
                vec![&id as &dyn ToSql, &cap],
                "edges_dst_kind",
                "referrers",
            ),
            (
                REVERSE_ALL_COUNT,
                vec![&id as &dyn ToSql],
                "edges_dst_kind",
                "the referrers count",
            ),
            (
                PREDECESSORS,
                vec![&id as &dyn ToSql],
                "edges_dst_kind",
                "the route's predecessors",
            ),
            (
                FORWARD_PAGE,
                vec![&id as &dyn ToSql, &kind as &dyn ToSql, &cap],
                "edges_src_kind",
                "callees",
            ),
            (
                FORWARD_COUNT,
                vec![&id as &dyn ToSql, &kind as &dyn ToSql],
                "edges_src_kind",
                "the callees count",
            ),
            (
                CONTAINED,
                vec![&id as &dyn ToSql, &cap],
                "symbols_container",
                "containment",
            ),
            (
                CONTAINED_COUNT,
                vec![&id as &dyn ToSql],
                "symbols_container",
                "the containment count",
            ),
        ] {
            uses_index(conn, sql, &parameters, index, what)?;
        }
        Ok(())
    }

    /// The walk statements, each an index seek rather than a scan.
    fn assert_walk_plans(
        conn: &Connection,
        id: i64,
        depth: i64,
        cap: i64,
    ) -> Result<(), Box<dyn Error>> {
        let impact_plan = plan(conn, IMPACT_WALK, &[&id, &depth, &cap])?;
        assert!(
            impact_plan
                .iter()
                .any(|step| step.contains("USING INDEX edges_dst_kind")),
            "the impact walk does not use edges_dst_kind: {}",
            impact_plan.join(" | ")
        );
        assert!(
            !impact_plan.iter().any(|step| step.starts_with("SCAN e")),
            "the impact walk scans edges: {}",
            impact_plan.join(" | ")
        );

        let frontier_plan = plan(conn, IMPACT_FRONTIER, &[&id, &depth])?;
        assert!(
            frontier_plan
                .iter()
                .any(|step| step.contains("USING INDEX edges_dst_kind")),
            "the impact frontier scans edges: {}",
            frontier_plan.join(" | ")
        );

        // The route search walks forward. The planner picks `edges_identity`
        // here rather than `edges_src_kind`, and that is a better plan, not a
        // worse one: the statement needs only `dst`, which the unique identity
        // index covers, so the walk never touches the `edges` table. What the
        // assertion has to rule out is a scan, and the one-hop forward traversal
        // - which needs the columns the identity index does not hold - is where
        // `edges_src_kind` itself is named.
        let path_plan = plan(conn, PATH_LAYERS, &[&id, &depth])?;
        let rendered = path_plan.join(" | ");
        assert!(
            path_plan.iter().any(|step| step.contains("(src=?)")),
            "the route search does not seek on src: {rendered}"
        );
        assert!(
            !path_plan.iter().any(|step| step.starts_with("SCAN e")),
            "the route search scans edges: {rendered}"
        );

        // The frontier of a route is the other statement `path` runs on every
        // call that finds nothing, and it walks the same way.
        let path_frontier = plan(conn, PATH_FRONTIER, &[&id, &depth])?;
        let rendered = path_frontier.join(" | ");
        assert!(
            path_frontier.iter().any(|step| step.contains("(src=?)")),
            "the route frontier does not seek on src: {rendered}"
        );
        assert!(
            !path_frontier.iter().any(|step| step.starts_with("SCAN e")),
            "the route frontier scans edges: {rendered}"
        );

        // Both arms of the neighbourhood, and the forward one may seek the
        // covering identity index instead of `edges_src_kind` - either is an
        // index seek on `src`, and neither is a scan.
        let neighbourhood_plan = plan(conn, NEIGHBOURHOOD_WALK, &[&id, &depth, &cap])?;
        let rendered = neighbourhood_plan.join(" | ");
        assert!(
            neighbourhood_plan
                .iter()
                .any(|step| step.contains("USING INDEX edges_dst_kind")),
            "the reverse arm does not use edges_dst_kind: {rendered}"
        );
        assert!(
            neighbourhood_plan
                .iter()
                .any(|step| step.contains("(src=?)")),
            "the forward arm does not seek on src: {rendered}"
        );
        assert!(
            !neighbourhood_plan
                .iter()
                .any(|step| step.starts_with("SCAN e")),
            "the neighbourhood walk scans edges: {rendered}"
        );

        // And the frontier, which is the statement the walk runs when the depth
        // bound cut it short - the one a caller sees as `truncated`.
        let neighbourhood_frontier = plan(conn, NEIGHBOURHOOD_FRONTIER, &[&id, &depth])?;
        let rendered = neighbourhood_frontier.join(" | ");
        assert!(
            neighbourhood_frontier
                .iter()
                .any(|step| step.contains("USING INDEX edges_dst_kind")),
            "the neighbourhood frontier does not use edges_dst_kind: {rendered}"
        );
        assert!(
            !neighbourhood_frontier
                .iter()
                .any(|step| step.starts_with("SCAN e")),
            "the neighbourhood frontier scans edges: {rendered}"
        );
        Ok(())
    }

    /// The control: with the index dropped the walk cannot seek `dst` at all.
    fn assert_dropped_index_control(
        conn: &Connection,
        id: i64,
        depth: i64,
        cap: i64,
    ) -> Result<(), Box<dyn Error>> {
        // The control: without the index the walk cannot seek `dst` at all, so
        // the assertions above are reading the plan and not a comment. SQLite
        // will invent an index of its own rather than scan here, which is the
        // one honest difference from the small-statement control in
        // `tests/reverse_index.rs`; the hundred-thousand-node test below is the
        // one that shows what the invented index costs.
        conn.execute("DROP INDEX edges_dst_kind", [])?;
        let unindexed = plan(conn, IMPACT_WALK, &[&id, &depth, &cap])?;
        assert!(
            !unindexed
                .iter()
                .any(|step| step.contains("USING INDEX edges_dst_kind")),
            "the control still names the dropped index: {}",
            unindexed.join(" | ")
        );
        assert!(
            unindexed
                .iter()
                .any(|step| step.starts_with("SCAN e") || step.contains("AUTOMATIC")),
            "the control neither scanned `edges` nor built an index of its own: {}",
            unindexed.join(" | ")
        );
        Ok(())
    }

    #[test]
    fn query_plans_use_the_reverse_index() -> Result<(), Box<dyn Error>> {
        let dir = fixture()?;
        let conn = opened(&dir)?;
        let id = symbol_id(&conn, &symbol(OPEN)?)?;
        let depth = i64::from(Budget::MAX_DEPTH);
        let cap = 10i64;
        assert_edge_statements(&conn, id, cap)?;
        assert_walk_plans(&conn, id, depth, cap)?;
        assert_dropped_index_control(&conn, id, depth, cap)?;
        Ok(())
    }

    /// A layered call graph: `fan_out + 1` nodes per layer, every node of one
    /// layer calling every node of the next.
    ///
    /// The shape is an ordinary one - a row of entry points, each calling a set
    /// of services, each calling a set of stores - and it is the shape that
    /// makes a route search which enumerates simple routes pay for every one of
    /// them: the number of routes grows with the fan-out to the power of the
    /// depth. Returns the ids of the first node of the first layer and the last
    /// node of the last layer, so the route between them is the longest one the
    /// shape holds.
    fn layered(dir: &TempDir, fan_out: i64) -> Result<(i64, i64), Box<dyn Error>> {
        const LAYERS: i64 = 8;
        let width = fan_out + 1;
        let nodes = width * LAYERS;
        drop(Graph::open_in(dir.path())?);
        let mut conn = Connection::open(path_in(dir.path()))?;
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT INTO projects (id, name, root) VALUES ('core', 'Core', 'core')",
            [],
        )?;
        tx.execute(
            "INSERT INTO files (project_id, path, language, hash, size)
             VALUES ('core', 'src/fan.rs', 'rust', 'hash', 0)",
            [],
        )?;
        tx.execute(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < ?1)
             INSERT INTO symbols
                 (id, project_id, key, scip_id, human_key, kind, signature, file_id,
                  start_line, start_col, end_line, end_col, container, visibility)
             SELECT i, 'core', 'src/fan.rs#f' || i, NULL, 'f' || i, 'function', NULL, 1,
                    i, 0, i, 1, NULL, 'unknown'
             FROM n",
            [nodes],
        )?;
        tx.execute(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < ?1)
             INSERT INTO edges (src, dst, kind, confidence, provenance, file_id, line)
             SELECT a.i, b.i, 'calls', 'heuristic', 'tree-sitter', 1, a.i
             FROM n a JOIN n b ON (b.i - 1) / ?2 = (a.i - 1) / ?2 + 1",
            params![nodes, width],
        )?;
        tx.commit()?;
        Ok((1, nodes))
    }

    /// Seed a hundred-thousand-symbol chain straight into the tables.
    ///
    /// Straight into the tables, because the incremental writer costs a
    /// statement per row plus a lookup per edge and this fixture is about the
    /// read path. The rows are the rows that writer produces: one file, one
    /// symbol per line, one call per pair. The ids are written explicitly so
    /// the edge rows below cannot depend on the order an autoincrementing
    /// column happened to hand them out.
    fn hundred_k(dir: &TempDir) -> Result<std::path::PathBuf, Box<dyn Error>> {
        const NODES: i64 = 100_000;
        let database = path_in(dir.path());
        drop(Graph::open_in(dir.path())?);
        let mut conn = Connection::open(&database)?;
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT INTO projects (id, name, root) VALUES ('core', 'Core', 'core')",
            [],
        )?;
        tx.execute(
            "INSERT INTO files (project_id, path, language, hash, size)
             VALUES ('core', 'src/big.rs', 'rust', 'hash', 0)",
            [],
        )?;
        tx.execute(
            "WITH RECURSIVE line(n) AS (
                 SELECT 1 UNION ALL SELECT n + 1 FROM line WHERE n < ?1
             )
             INSERT INTO symbols
                 (id, project_id, key, scip_id, human_key, kind, signature, file_id,
                  start_line, start_col, end_line, end_col, container, visibility)
             SELECT n, 'core', 'src/big.rs#s' || n, NULL, 's' || n, 'function', NULL, 1,
                    n, 0, n, 1, NULL, 'unknown'
             FROM line",
            [NODES],
        )?;
        // `s{n + 1}` calls `s{n}`: a chain, so the head is reached by
        // exactly three callers and a scan of `edges` costs a row per node.
        tx.execute(
            "WITH RECURSIVE line(n) AS (
                 SELECT 1 UNION ALL SELECT n + 1 FROM line WHERE n < ?1
             )
             INSERT INTO edges (src, dst, kind, confidence, provenance, file_id, line)
             SELECT n + 1, n, 'calls', 'heuristic', 'tree-sitter', 1, n
             FROM line WHERE n < ?1",
            [NODES],
        )?;
        tx.commit()?;
        Ok(database)
    }

    /// The chain's reads are seeks, and the reverse index is why.
    fn assert_hundred_k_plans(
        dir: &TempDir,
        database: &std::path::Path,
    ) -> Result<(), Box<dyn Error>> {
        const NODES: i64 = 100_000;
        let conn = reader(dir.path())?;
        let leaf = symbol_id(
            &conn,
            &SymbolRef::new(&ProjectKey::parse(CORE)?, "src/big.rs#s1")?,
        )?;
        let depth = 3i64;
        let limit = 10i64;

        let impact_steps = steps(&conn, IMPACT_WALK, &[&leaf, &depth, &limit])?;
        assert!(
            impact_steps < 2_000,
            "impact over a hundred thousand nodes took {impact_steps} steps; \
             a scan of the chain is at least {NODES}"
        );

        let caller_steps = steps(
            &conn,
            REVERSE_PAGE,
            &[&leaf, &EdgeKind::Calls.tag(), &limit],
        )?;
        assert!(
            caller_steps < 200,
            "callers over a hundred thousand nodes took {caller_steps} steps"
        );

        // The rows are right, not merely cheap: the leaf is reached by three
        // callers, and the answer stops at the cap with the real total.
        let answer = impact(
            &conn,
            &SymbolRef::new(&ProjectKey::parse(CORE)?, "src/big.rs#s1")?,
            Budget::walk(3, 2),
        )?;
        assert_eq!(answer.envelope.returned, 2);
        assert_eq!(answer.envelope.total, 3);
        assert!(answer.envelope.truncated);

        // The control: the same statement, on the same rows, without the
        // reverse index - which is what the budget above is measuring. It scans
        // instead of seeking, and the step count says so.
        let control = Connection::open(database)?;
        control.execute("DROP INDEX edges_dst_kind", [])?;
        let unindexed = steps(&control, IMPACT_WALK, &[&leaf, &depth, &limit])?;
        assert!(
            unindexed > 50_000,
            "without edges_dst_kind the walk should scan {NODES} edges, not \
             take {unindexed} steps"
        );
        Ok(())
    }

    /// The fan-out case: a layered graph stays inside the route budget.
    fn assert_fan_out_budget() -> Result<(), Box<dyn Error>> {
        // The chain above is cheap for any route search; a layered graph is
        // not, and the cost is not in the rows the answer has but in the routes
        // a search enumerates to find them. A fan-out of eight is an ordinary
        // call graph, so the budget has to hold at eight and not only at one.
        for fan_out in [5i64, 8] {
            let fan = TempDir::new(&format!("query-fan-{fan_out}"))?;
            let (from, to) = layered(&fan, fan_out)?;
            let conn = reader(fan.path())?;
            let ceiling = i64::from(Budget::MAX_DEPTH);

            let search_steps = steps(&conn, PATH_LAYERS, &[&from, &ceiling])?;
            assert!(
                search_steps < 20_000,
                "the route search over a fan-out of {fan_out} took \
                 {search_steps} steps; enumerating the routes instead is \
                 exponential in the fan-out"
            );

            // The rows are right, not merely cheap: seven layers between the
            // two ends, so eight steps, each one a call.
            let answer = path(
                &conn,
                &symbol_ref(&conn, from)?,
                &symbol_ref(&conn, to)?,
                Budget::walk(Budget::MAX_DEPTH, 1),
            )?;
            assert_eq!(
                answer.rows.len(),
                8,
                "a route across eight layers is eight steps: {:?}",
                answer.rows
            );
            assert!(
                answer
                    .rows
                    .iter()
                    .skip(1)
                    .all(|step| step.via == Some(EdgeKind::Calls)),
                "every hop is a call: {:?}",
                answer.rows
            );
            assert!(!answer.envelope.truncated, "the route is the whole answer");
            assert_eq!(
                answer.envelope.total, 8,
                "the answer is the whole route, so nothing was cut"
            );
        }
        Ok(())
    }

    #[test]
    fn query_hundred_k_nodes_under_budget() -> Result<(), Box<dyn Error>> {
        // A hundred thousand symbols in a chain, so a scan of the graph costs a
        // hundred thousand steps and an index walk costs a handful. The budget
        // is counted in virtual-machine steps rather than milliseconds: the
        // count is the same on every machine and under every load, and a timing
        // test passes on a fast host whether or not the index is used.
        let dir = TempDir::new("query-hundred-k")?;
        let database = hundred_k(&dir)?;
        assert_hundred_k_plans(&dir, &database)?;
        assert_fan_out_budget()?;
        Ok(())
    }
}
