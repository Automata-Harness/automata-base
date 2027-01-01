//! `ai.knowledge`: the query layer, as native capabilities.
//!
//! This module is the REPL half of one surface. [`crate::replen_knowledge::mcp`] is the other: an
//! MCP client reads `tools/list` from [`schemas`] here and calls through
//! [`declare`]'s handlers, so the two surfaces cannot answer differently -
//! there is one handler per capability and one declaration behind it. The
//! parity test in `crate::replen_knowledge::mcp` drives both paths over the same fixture and
//! compares the payloads, which is what makes that a fact rather than a claim
//! about how the code was written.
//!
//! # What the namespace answers
//!
//! Thirteen capabilities, in four groups:
//!
//! - the fused retrieval of [`crate::replen_knowledge::fusion`]: `context_for_task` and
//!   `context_for_symbol`, each item carrying its freshness and the coverage
//!   claims that freshness was read from;
//! - one graph question each, read through [`crate::replen_graph::queries`]:
//!   `symbol_search`, `symbol_get`, `refs`, `callers`, `callees`, `impact`;
//! - the two answers that are not about a symbol: `notes_for_symbol` (the
//!   vault's symbol map, V4.3) and `index_status` (what the derived graph holds
//!   and whether this build can read it);
//! - the test selection of [`crate::replen_graph::tests`]: `tests_of` (which tests can
//!   see one symbol, and what the graph cannot see), `tests_for_diff` (the
//!   change-scoped entry point) and `symbols_of` (the inverse, for triage).
//!
//! # The test selection states its own limit
//!
//! Every selection answer carries the sentence [`crate::replen_graph::tests::CLAIM`]
//! repeats - a subset for iteration; the merge gate runs the full suite - and
//! the blind spots the static graph cannot close. `unattributed` tests always
//! run, a dispatch table is `unknown` rather than absent, and a graph whose
//! index recorded a different commit is refused instead of answered. A model
//! that read a selection as a replacement for the gate would be reading a
//! sentence the answer does not say.
//!
//! # Why every capability is `Nondeterministic`
//!
//! [`Determinism`] asks whether a second call with the same arguments returns
//! the same value. Every capability here reads the graph and the vault, which
//! are world state: an index pass, a note edit or a checkout between two calls
//! changes the answer. `CapabilityRegistry` memoizes a declared-deterministic
//! capability by its arguments forever, so declaring `symbol_search`
//! deterministic would hand a model the pre-edit answer for the rest of the
//! kernel - the exact failure [`crate::replen_bridge::schema`] states the rule against.
//! What *is* deterministic is the order of an answer over a fixed graph, and
//! `knowledge_answers_a_question_the_same_way_twice` asserts that instead.
//!
//! # The token budget
//!
//! Every list-shaped capability takes `budget_tokens` and returns an envelope.
//! The budget is the whole answer's, never a page's, and it is counted at four
//! bytes per token, rounded up and never zero - the estimate the fusion in
//! [`crate::replen_knowledge::context`] states. A zero budget is legal and buys an empty answer:
//! "answer nothing" is a thing a caller may ask for, so nothing is raised
//! behind its back.
//!
//! The envelope names what was cut and, when the budget is too small for even
//! the best item, the `minimum` that would buy one. A budget of zero is legal
//! and buys an empty answer: `truncated` is true when the source held rows,
//! but `budget_too_small` is false and `minimum` is null, because the caller
//! asked for nothing and no raise was wanted.
//!
//! # Provenance and freshness
//!
//! Every item carries `confidence` and `provenance`: which tier produced the
//! row (a SCIP index, tree-sitter, a resolver, the vault) and how much it can
//! be trusted. The two fused capabilities add `freshness` (`fresh`,
//! `uncovered` or `stale:*`) and the `coverage` claims it was read from, both
//! derived by [`crate::replen_knowledge::fusion`] from the compiled `coverage_claims` and
//! `coverage_state` rows and never from a note's frontmatter. A stale item's
//! `score` is its raw `relevance` halved, so freshness changes the order and
//! not only a label; `index_status` remains the answer about the graph itself:
//! its schema version and its row counts, which is the whole of what a rebuild
//! would change.
//!
//! # `reindex` is not here, and that is a decision
//!
//! The derived graph is written by the `replen graph rebuild` pass, and nothing in this
//! crate writes it: every capability here is a read. A `reindex` declared here
//! would be one of two things, both wrong - a second indexing pipeline beside
//! `replen graph rebuild`, or `Graph::rebuild`, which empties every table including the
//! symbols this crate has no way to put back. The pipeline is `replen graph rebuild`'s
//! (K3.3), its `Extractor` seam has no implementation in the tree yet, and
//! `index_status` is what a caller reads to decide whether a rebuild is due.
//!
//! # Permissions
//!
//! Every capability asks for [`Action::KnowledgeRead`] on the name `knowledge`
//! before it reads anything. The two that read the vault also ask for
//! [`Action::VaultRead`] on `vault`, before they open it: `notes_for_symbol`
//! builds the vault's symbol map, and `context_for_task` builds the note index
//! its section leg matches headings in. The answer is the policy's: `read` is
//! `allow` by class default, and a workspace that denies it gets
//! `permission.denied` naming the action and the rule, on both surfaces. The
//! name is the resource rather than a path because a knowledge answer spans
//! projects: a symbol in `core` and a note about it are one question.
//!
//! A capability that reads the vault is a capability that asks, whether or not
//! this workspace happens to have a matching section: the refusal is the
//! policy's answer about the capability, not a measurement of what the fixture
//! contains. `context_for_symbol` does not ask, because its anchored fusion has
//! no section leg and reads the graph and the sources the graph names only.
//!
//! # Opening the graph
//!
//! The two fused capabilities and `symbol_search` open the graph through
//! [`Graph`] because the full-text searches live on that type and nowhere else.
//! Every other read goes through [`queries::reader`], which refuses a schema
//! this build cannot answer from instead of migrating it. A workspace with no
//! index is refused by name, before anything is opened, so a query cannot
//! create the file it was supposed to read.

use std::path::{Path, PathBuf};

use crate::replen_bridge::{
    Bridge, CapabilitySchema, DeclareError, ErrorCode, ErrorEnvelope, NativeHandler, SchemaError,
    ValueKind,
};
use crate::replen_graph::queries::{self, Budget as GraphBudget};
use crate::replen_graph::tests::{TestQuery, TestReach, TestRef, TestSelection};
use crate::replen_graph::{
    Confidence, Graph, GraphError, ProjectKey, Provenance, Range, SymbolRef,
};
use crate::replen_kernel::capability::{CallContext, Determinism};
use crate::replen_permissions::{
    Action, Broker, Decision, PermissionError, Policy, Request, Resource,
};
use crate::replen_vault::{
    CodeSymbol, NoteIndex, SymbolClaim, SymbolMap, SymbolNote, SymbolNotes, Vault,
};
use serde_json::{Value, json};

use crate::replen_knowledge::context::Budget;
use crate::replen_knowledge::fusion::{self, FusedItem, FusionError};

/// The namespace half of every capability name, and the name a permission is
/// asked about.
pub const NAMESPACE: &str = "knowledge";

/// The budget an answer gets when a call names none.
///
/// Sixteen hundred tokens is six thousand four hundred bytes at the estimate
/// below, which is just under two fifths of
/// [`crate::replen_kernel::protocol::RESULT_INLINE_CAP_CHARS`]: the answer fits the frame
/// with room for the envelope and the correlation fields around it.
pub const DEFAULT_BUDGET_TOKENS: usize = 1_600;

/// How many search hits a list is built from before the budget applies.
///
/// The full-text searches are ordered, so the first sixty-four rows are the
/// ones an answer would have shown first; a budget large enough to want more is
/// past the frame cap anyway. A pool that fills sets the envelope's `capped`.
pub const SEARCH_POOL: usize = 64;

/// How many rows a graph traversal may return before its own cap applies.
///
/// `crate::replen_graph::queries::Budget::MAX_LIMIT` is a thousand and this is a quarter
/// of it: an answer larger than this is one a caller should ask for in steps,
/// and the envelope says which step it got.
pub const MAX_ROWS: usize = 256;

/// The depth an `impact` walk gets when a call names none.
///
/// Two hops: the symbols that call the subject, and the symbols that call
/// those. One hop is `refs` with a narrower edge kind, and the walk is what
/// makes `impact` a different question.
pub const DEFAULT_IMPACT_DEPTH: u32 = 2;

/// The determinism every capability in this namespace declares.
///
/// `Nondeterministic`, because every capability reads the graph and the vault,
/// which are world state: an index pass, a note edit or a checkout between two
/// calls changes the answer. A declared-deterministic capability is memoized by
/// its arguments for the rest of the kernel, which would hand a model a
/// pre-edit answer. The order over a fixed graph is stable, and
/// `knowledge_answers_a_question_the_same_way_twice` asserts that instead of a
/// determinism claim the registry would enforce.
const DETERMINISM: Determinism = Determinism::Nondeterministic;

// ------------------------------------------------------------- the source

/// The workspace a knowledge capability reads, and the policy that gates it.
///
/// The broker is a pure function and reads no clock, so the instant a decision
/// is made at is a field here rather than a call inside a capability. It is
/// `crate::replen_tools::fs::Workspace`'s rule, restated because this crate may not
/// depend on `replen-tools`: that crate links every tree-sitter grammar and the
/// search backends, and a query layer that pulled them in would be paying for
/// a parser it never calls. The duplication is the decision mapping alone, and
/// it belongs in `replen-permissions` as `Explanation::refusal()` once that crate
/// is in an item's scope.
#[derive(Debug, Clone)]
pub struct Knowledge {
    broker: Broker,
    root: PathBuf,
}

impl Knowledge {
    /// A knowledge source rooted at `root`, with no policy.
    ///
    /// The root is resolved once, by the broker, and every later read uses that
    /// value. A relative root, a missing root and a root that is not a
    /// directory are refused here rather than at the first call.
    ///
    /// # Errors
    ///
    /// The envelope a refused root crosses as: `path.not_found` for a missing
    /// or unreadable root.
    pub fn open(root: impl Into<PathBuf>) -> Result<Self, ErrorEnvelope> {
        let broker = Broker::new(root).map_err(|error| from_permission(&error))?;
        let root = broker.root().to_path_buf();
        Ok(Self { broker, root })
    }

    /// Put a scope's policy in force.
    #[must_use]
    pub fn with_policy(mut self, policy: Policy) -> Self {
        self.broker = self.broker.clone().with_policy(policy);
        self
    }

    /// The canonical workspace root.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The graph file this workspace keeps.
    #[must_use]
    pub fn graph_path(&self) -> PathBuf {
        crate::replen_graph::path_in(&self.root)
    }

    /// Ask the policy for one action, and turn its answer into a refusal.
    ///
    /// `ask` with nobody to answer it is a denial, and the refusal says which
    /// of the two it was: a `once` grant that was not released is a different
    /// fix from a rule that denies.
    fn authorize(&self, action: Action, name: &str) -> Result<(), ErrorEnvelope> {
        let request = Request::new(action, Resource::Name(name.to_owned()))
            .map_err(|error| from_permission(&error))?;
        let explanation = self.broker.decide(&request);
        match explanation.decision() {
            Decision::Allow => Ok(()),
            Decision::Deny => {
                let scope = explanation.winner().map_or("class default", |candidate| {
                    candidate.rule().scope().as_str()
                });
                let why = explanation
                    .refusal()
                    .map_or_else(|| format!("denied by {scope}"), str::to_owned);
                Err(refused(action, name, &why))
            }
        }
    }

    /// Ask for the read every capability makes.
    fn admit(&self) -> Result<(), ErrorEnvelope> {
        self.authorize(Action::KnowledgeRead, NAMESPACE)
    }

    /// Build the derived graph when absent and incrementally refresh it when
    /// the workspace tree is dirty.
    ///
    /// The graph is derived data, so no knowledge call requires a manual
    /// rebuild: a missing file is built on first use and an existing graph is
    /// caught up from the persisted index state before the caller reads it.
    fn ensure_graph(&self) -> Result<(), ErrorEnvelope> {
        let path = self.graph_path();
        if let Err(message) = crate::replen_knowledge::build::ensure_fresh_graph(&self.root) {
            if !path.exists() {
                return Err(failed(
                    format!(
                        "replen.knowledge could not build the derived graph at {}: {message}; \
                         after fixing the workspace, `replen graph rebuild` rebuilds it",
                        path.display()
                    ),
                    json!({"error": "no_index", "graph": path, "build": message}),
                ));
            }
            return Err(failed(
                format!(
                    "replen.knowledge could not refresh the derived graph at {}: {message}; \
                     after fixing the workspace, `replen graph rebuild` rebuilds it",
                    path.display()
                ),
                json!({"error": "stale_index", "graph": path, "refresh": message}),
            ));
        }
        if path.exists() {
            Ok(())
        } else {
            Err(no_index(&path))
        }
    }

    /// The graph, opened for the full-text searches that live only on it.
    ///
    /// A workspace with no index builds it once on the first call; a build that
    /// still leaves no index is refused by name.
    fn graph(&self) -> Result<Graph, ErrorEnvelope> {
        self.ensure_graph()?;
        let path = self.graph_path();
        if !path.exists() {
            return Err(no_index(&path));
        }
        Graph::open_in(&self.root).map_err(|error| from_graph("graph", &error))
    }

    /// A reader on the graph, refusing a schema this build cannot answer from.
    fn reader(&self) -> Result<queries::Reader, ErrorEnvelope> {
        self.ensure_graph()?;
        let path = self.graph_path();
        if !path.exists() {
            return Err(no_index(&path));
        }
        queries::reader(&self.root).map_err(|error| from_graph("graph", &error))
    }

    // ---------------------------------------------------------- the answers

    /// The fused answer to a question, in rank order, within `budget`.
    ///
    /// Every item carries its coverage freshness and the claims behind it; a
    /// stale item is discounted in the rank, so the order is the freshness-
    /// aware one [`crate::replen_knowledge::fusion`] defines. The fusion's section leg reads the
    /// vault, so this asks for [`Action::VaultRead`] before it runs.
    ///
    /// # Errors
    ///
    /// `permission.denied` when the policy refuses the knowledge read or the
    /// vault read, `tool.failed` when the workspace has no graph or the graph
    /// refuses a statement.
    pub fn context_for_task(
        &self,
        query: &str,
        budget: Option<usize>,
    ) -> Result<Value, ErrorEnvelope> {
        self.admit()?;
        self.authorize(Action::VaultRead, "vault")?;
        let tokens = budget.unwrap_or(DEFAULT_BUDGET_TOKENS);
        let graph = self.graph()?;
        let answer = fusion::explain(
            &graph,
            &self.root,
            query,
            &fusion::Scope::new(),
            Budget::new(tokens),
        )
        .map_err(|error| from_fusion("context_for_task", &error))?;
        let minimum = if cut_everything(&answer, tokens) {
            let all = fusion::explain(
                &graph,
                &self.root,
                query,
                &fusion::Scope::new(),
                Budget::new(usize::MAX),
            )
            .map_err(|error| from_fusion("context_for_task", &error))?;
            all.items.first().map(|item| item.tokens)
        } else {
            None
        };
        Ok(fused_answer(&answer, minimum))
    }

    /// The fused answer anchored on one definition.
    ///
    /// As [`Self::context_for_task`], with the same per-item freshness: a stale
    /// claim on the anchor halves its score and says which claim made it stale.
    /// Unlike the text query, the anchored answer has no section leg and never
    /// opens the vault, so it asks only for the knowledge read.
    ///
    /// # Errors
    ///
    /// `permission.denied` when the policy refuses the knowledge read,
    /// `tool.failed` when the workspace has no graph or the graph refuses a
    /// statement.
    pub fn context_for_symbol(
        &self,
        symbol: &SymbolRef,
        budget: Option<usize>,
    ) -> Result<Value, ErrorEnvelope> {
        self.admit()?;
        self.require_graph()?;
        let tokens = budget.unwrap_or(DEFAULT_BUDGET_TOKENS);
        let answer = fusion::explain_symbol(
            &self.root,
            symbol,
            &fusion::Scope::new(),
            Budget::new(tokens),
        )
        .map_err(|error| from_fusion("context_for_symbol", &error))?;
        let minimum = if cut_everything(&answer, tokens) {
            let all = fusion::explain_symbol(
                &self.root,
                symbol,
                &fusion::Scope::new(),
                Budget::new(usize::MAX),
            )
            .map_err(|error| from_fusion("context_for_symbol", &error))?;
            all.items.first().map(|item| item.tokens)
        } else {
            None
        };
        Ok(fused_answer(&answer, minimum))
    }

    /// Symbols whose human key or signature matches `query`, best first.
    ///
    /// # Errors
    ///
    /// As [`Self::context_for_task`].
    pub fn symbol_search(
        &self,
        query: &str,
        budget: Option<usize>,
    ) -> Result<Value, ErrorEnvelope> {
        self.admit()?;
        let tokens = budget.unwrap_or(DEFAULT_BUDGET_TOKENS);
        let graph = self.graph()?;
        let found = graph
            .search_symbols(query, SEARCH_POOL)
            .map_err(|error| from_graph("symbol_search", &error))?;
        let reader = queries::reader(&self.root).map_err(|error| from_graph("graph", &error))?;
        let mut items = Vec::new();
        for record in &found {
            let evidence = queries::definition(&reader, &record.symbol)
                .map_err(|error| from_graph("symbol_search", &error))?;
            let Some(row) = evidence.rows.first() else {
                return Err(unknown_symbol("symbol_search", &record.symbol));
            };
            items.push(symbol_item(record, row.confidence, row.provenance));
        }
        let capped = found.len() == SEARCH_POOL;
        let bound = if capped {
            RowBound::Capped
        } else {
            RowBound::Uncapped
        };
        Ok(rows_answer(
            &items,
            found.len(),
            tokens,
            bound,
            &source(&self.root),
        ))
    }

    /// One symbol in full: where it is defined and the tier that says so.
    ///
    /// # Errors
    ///
    /// `tool.failed` naming the symbol when the graph does not hold it, and as
    /// [`Self::context_for_task`] otherwise.
    pub fn symbol_get(&self, symbol: &SymbolRef) -> Result<Value, ErrorEnvelope> {
        self.admit()?;
        let reader = self.reader()?;
        let answer = queries::definition(&reader, symbol)
            .map_err(|error| from_graph("symbol_get", &error))?;
        let Some(row) = answer.rows.first() else {
            return Err(unknown_symbol("symbol_get", symbol));
        };
        Ok(json!({
            "symbol": symbol_item(&row.record, row.confidence, row.provenance),
            "source": source(&self.root),
        }))
    }

    /// Who references the symbol, of every edge kind.
    ///
    /// # Errors
    ///
    /// As [`Self::symbol_get`].
    pub fn refs(&self, symbol: &SymbolRef, budget: Option<usize>) -> Result<Value, ErrorEnvelope> {
        self.admit()?;
        let reader = self.reader()?;
        let answer = queries::referrers(&reader, symbol, GraphBudget::hops(MAX_ROWS))
            .map_err(|error| from_graph("refs", &error))?;
        Ok(edge_answer(&answer, budget, &self.root))
    }

    /// Who calls the symbol.
    ///
    /// # Errors
    ///
    /// As [`Self::symbol_get`].
    pub fn callers(
        &self,
        symbol: &SymbolRef,
        budget: Option<usize>,
    ) -> Result<Value, ErrorEnvelope> {
        self.admit()?;
        let reader = self.reader()?;
        let answer = queries::callers(&reader, symbol, GraphBudget::hops(MAX_ROWS))
            .map_err(|error| from_graph("callers", &error))?;
        Ok(edge_answer(&answer, budget, &self.root))
    }

    /// What the symbol calls.
    ///
    /// # Errors
    ///
    /// As [`Self::symbol_get`].
    pub fn callees(
        &self,
        symbol: &SymbolRef,
        budget: Option<usize>,
    ) -> Result<Value, ErrorEnvelope> {
        self.admit()?;
        let reader = self.reader()?;
        let answer = queries::callees(&reader, symbol, GraphBudget::hops(MAX_ROWS))
            .map_err(|error| from_graph("callees", &error))?;
        Ok(edge_answer(&answer, budget, &self.root))
    }

    /// Everything that transitively reaches the symbol, nearest first.
    ///
    /// # Errors
    ///
    /// As [`Self::symbol_get`].
    pub fn impact(
        &self,
        symbol: &SymbolRef,
        depth: Option<u32>,
        budget: Option<usize>,
    ) -> Result<Value, ErrorEnvelope> {
        self.admit()?;
        let reader = self.reader()?;
        let depth = depth.unwrap_or(DEFAULT_IMPACT_DEPTH);
        let answer = queries::impact(&reader, symbol, GraphBudget::walk(depth, MAX_ROWS))
            .map_err(|error| from_graph("impact", &error))?;
        let tokens = budget.unwrap_or(DEFAULT_BUDGET_TOKENS);
        let mut items = Vec::new();
        for row in &answer.rows {
            items.push(json!({
                "id": row.symbol.to_string(),
                "project": row.symbol.project().as_str(),
                "key": row.symbol.key(),
                "human_key": row.human_key,
                "site": {"file": row.site.file, "line": row.site.line},
                "depth": row.depth,
                "confidence": row.confidence.tag(),
                "provenance": row.provenance.tag(),
            }));
        }
        let bound = if answer.envelope.truncated || answer.envelope.clamped {
            RowBound::Capped
        } else {
            RowBound::Uncapped
        };
        Ok(rows_answer(
            &items,
            answer.envelope.total,
            tokens,
            bound,
            &source(&self.root),
        ))
    }

    /// The notes that describe one symbol, from the vault's symbol map.
    ///
    /// The map is [`crate::replen_vault::SymbolMap`]'s and this method only feeds it: the
    /// catalog is every symbol the graph holds, the notes are the vault's own
    /// index, and the anchors are empty because this crate keeps no previous
    /// build. A claim that no longer resolves is therefore `no-such-symbol`
    /// rather than `orphaned`, and the docstring says so.
    ///
    /// The vocabulary is [`crate::replen_knowledge::fusion`]'s, the one the text query's section
    /// leg indexes with, so the two vault readers cannot disagree about which
    /// projects a note may claim; a registered project with no symbols is a
    /// project both of them know.
    ///
    /// # Errors
    ///
    /// `tool.failed` when the workspace has no vault, and as
    /// [`Self::context_for_task`] otherwise.
    pub fn notes_for_symbol(
        &self,
        symbol: &SymbolRef,
        budget: Option<usize>,
    ) -> Result<Value, ErrorEnvelope> {
        self.admit()?;
        self.authorize(Action::VaultRead, "vault")?;
        let reader = self.reader()?;
        let catalog = catalog(&reader)?;
        let vault = Vault::discover(&self.root).map_err(|error| {
            failed(
                format!(
                    "this workspace has no readable vault: a symbol's notes are read from it; \
                     {error}"
                ),
                json!({"error": "no_vault", "reason": error.to_string()}),
            )
        })?;
        let vocabulary =
            fusion::vocabulary(&reader).map_err(|error| from_graph("notes_for_symbol", &error))?;
        let index = NoteIndex::build_in(&vault, &vocabulary)
            .map_err(|error| from_vault("notes_for_symbol", &error))?;
        let notes: Vec<SymbolNote> = index
            .notes()
            .iter()
            .map(|note| {
                note.claims()
                    .iter()
                    .fold(SymbolNote::new(note.path().clone()), |mapped, claim| {
                        mapped.with_claim(SymbolClaim::new(claim.target(), claim.line()))
                    })
            })
            .collect();

        // The definition the caller named is not necessarily in the catalog: a
        // key the graph does not hold is `unknown-symbol` from the map, and the
        // answer says which, rather than an empty list that could also mean
        // "no note claims it".
        let map = SymbolMap::build(&notes, &catalog, &[]);
        let tokens = budget.unwrap_or(DEFAULT_BUDGET_TOKENS);
        let mut items = Vec::new();
        let mut total = 0;
        let mut reason = Value::Null;
        match map.notes_for_symbol(symbol) {
            SymbolNotes::Mapped(links) => {
                total = links.len();
                for link in links {
                    items.push(json!({
                        "note": link.note().as_str(),
                        "line": link.line(),
                        "target": link.target(),
                        "symbol": link.symbol().to_string(),
                        "human_key": link.human_key(),
                        "method": link.method().as_str(),
                        "confidence": link.confidence().tag(),
                        "identity_changed": link.identity_changed().is_some(),
                    }));
                }
            }
            SymbolNotes::Unmapped(why) => reason = json!(why.as_str()),
        }
        let mut answer = rows_answer(
            &items,
            total,
            tokens,
            RowBound::Uncapped,
            &source(&self.root),
        );
        // `reason` is the map's word for an empty answer, and it is the whole
        // difference between "nothing claims this" and "this is not a symbol
        // the catalog holds".
        if let Some(object) = answer.as_object_mut() {
            object.insert("reason".to_owned(), reason);
        }
        Ok(answer)
    }

    /// What the derived graph holds, and whether this build can read it.
    ///
    /// # Errors
    ///
    /// `permission.denied` when the policy refuses the read. A workspace with
    /// no graph is an answer, not a refusal: `present` is false and `counts` is
    /// null.
    pub fn index_status(&self) -> Result<Value, ErrorEnvelope> {
        self.admit()?;
        let mut problem = Value::Null;
        let build_error = if self.graph_path().exists() {
            None
        } else {
            self.ensure_graph().err().map(|error| error.message)
        };
        let path = self.graph_path();
        let present = path.exists();
        let mut graph = json!({
            "path": path,
            "present": present,
            "schema_version": Value::Null,
            "supported": crate::replen_graph::supported_version(),
            "journal_mode": Value::Null,
        });
        let mut counts = Value::Null;
        if !present && build_error.is_some() {
            problem = json!(build_error);
        }
        if present {
            match Graph::open_in(&self.root) {
                Ok(opened) => {
                    graph["journal_mode"] = json!(opened.journal_mode());
                    if let Ok(version) = opened.schema_version() {
                        graph["schema_version"] = json!(version);
                    }
                    match queries::reader(&self.root) {
                        Ok(reader) => counts = graph_counts(&reader)?,
                        Err(error) => problem = json!(error.to_string()),
                    }
                }
                Err(error) => problem = json!(error.to_string()),
            }
        }
        Ok(json!({
            "workspace": self.root,
            "graph": graph,
            "counts": counts,
            "problem": problem,
            "derived": true,
            "rebuild": "replen graph rebuild",
            "source": source(&self.root),
        }))
    }

    // ------------------------------------------------------ the test selection

    /// Which tests the static graph can attribute to one symbol.
    ///
    /// The answer has four classes and never fewer: `direct` and `transitive`
    /// (each with the edge kind that starts the path and the hop count),
    /// `unattributed` (tests no symbol owns; these always run) and `unknown`
    /// (the blind spots, named). Depth defaults to two, the row cap is
    /// [`crate::replen_graph::tests::MAX_TESTS`], and `no_limit` is explicit and warns
    /// when the set is most of the suite.
    ///
    /// # Errors
    ///
    /// `tool.failed` when the workspace has no graph, when the symbol is not in
    /// it, when the index recorded a different commit than `head`, and as
    /// [`Self::symbol_get`] otherwise.
    pub fn tests_of(
        &self,
        symbol: &SymbolRef,
        depth: Option<u32>,
        limit: TestLimit,
        head: Option<&str>,
        budget: Option<usize>,
    ) -> Result<Value, ErrorEnvelope> {
        self.admit()?;
        self.require_graph()?;
        let mut query = TestQuery::new(vec![symbol.clone()]);
        if let Some(depth) = depth {
            query = query.at_depth(depth);
        }
        if matches!(limit, TestLimit::Unlimited) {
            query = query.unlimited();
        }
        if let Some(head) = head {
            query = query.at_head(head);
        }
        let selection = crate::replen_graph::tests::tests_of(&self.root, &query)
            .map_err(|error| from_graph("tests_of", &error))?;
        Ok(selection_answer(&selection, budget, &self.root))
    }

    /// Which tests can see a set of changed paths: the change-scoped call.
    ///
    /// A path is a workspace-relative path or a unique project-relative one;
    /// the graph maps it to the symbols of that file, unions their selections,
    /// always adds the unattributed tests, and caps the attributed rows with a
    /// named cut. A path the graph does not index is a named blind spot, never
    /// a silent skip: a data file is exactly how a change reaches a test
    /// without an edge. A revision is resolved to paths by `replen tests since`,
    /// because the graph crate does not run git.
    ///
    /// # Errors
    ///
    /// As [`Self::tests_of`].
    pub fn tests_for_diff(
        &self,
        paths: &[String],
        head: Option<&str>,
        budget: Option<usize>,
    ) -> Result<Value, ErrorEnvelope> {
        self.admit()?;
        self.require_graph()?;
        let selection = crate::replen_graph::tests::tests_for_paths(&self.root, paths, head)
            .map_err(|error| from_graph("tests_for_diff", &error))?;
        Ok(selection_answer(&selection, budget, &self.root))
    }

    /// Which symbols one test reaches: the inverse, for triage.
    ///
    /// `head` is the commit the caller's tree is at, exactly as
    /// [`Self::tests_of`] takes it: a recorded index commit that differs is
    /// refused rather than answered, because a reach read from another tree
    /// describes a tree the caller is not on.
    ///
    /// # Errors
    ///
    /// `tool.failed` when the symbol is not a test or not in the graph, when
    /// the index recorded a different commit than `head`, and as
    /// [`Self::tests_of`] otherwise.
    pub fn symbols_of(
        &self,
        test: &SymbolRef,
        depth: Option<u32>,
        head: Option<&str>,
        budget: Option<usize>,
    ) -> Result<Value, ErrorEnvelope> {
        self.admit()?;
        self.require_graph()?;
        let depth = depth.unwrap_or(crate::replen_graph::tests::DEFAULT_DEPTH);
        let reach = crate::replen_graph::tests::symbols_of(&self.root, test, depth, head)
            .map_err(|error| from_graph("symbols_of", &error))?;
        Ok(reach_answer(&reach, budget, &self.root))
    }

    /// Ensure a workspace with no index builds one on its first call.
    fn require_graph(&self) -> Result<(), ErrorEnvelope> {
        self.ensure_graph()?;
        let path = self.graph_path();
        if path.exists() {
            Ok(())
        } else {
            Err(no_index(&path))
        }
    }
}

// ------------------------------------------------------------ the envelopes

/// The source every answer names: what was read, and where it is.
fn source(root: &Path) -> Value {
    json!({
        "graph": crate::replen_graph::path_in(root),
        "derived": true,
    })
}

/// Whether the budget cut every item a non-empty list held.
const fn cut_everything(answer: &fusion::Answer, budget: usize) -> bool {
    budget > 0 && answer.items.is_empty() && answer.envelope.total > 0
}

/// One fused answer, with the budget envelope and the source.
fn fused_answer(answer: &fusion::Answer, minimum: Option<usize>) -> Value {
    let envelope = answer.envelope;
    let too_small = envelope.budget > 0 && envelope.returned == 0 && envelope.total > 0;
    json!({
        "items": answer.items.iter().map(fused_item).collect::<Vec<Value>>(),
        "envelope": {
            "budget": envelope.budget,
            "used": envelope.used,
            "total": envelope.total,
            "returned": envelope.returned,
            "truncated": envelope.truncated,
            "capped": envelope.capped,
            "minimum": if too_small { minimum.map_or(Value::Null, |cost| json!(cost)) } else { Value::Null },
            "budget_too_small": too_small,
        },
    })
}

/// One fused item, with its explanation and the evidence behind it.
///
/// `freshness` and `coverage` are the coverage layer's, read from the compiled
/// rows by [`crate::replen_knowledge::fusion`]; `relevance` is the raw reciprocal rank fusion sum
/// and `score` is that sum after the freshness discount, which is why a stale
/// item can be less than its relevance and why the order is not relevance's.
fn fused_item(item: &FusedItem) -> Value {
    json!({
        "kind": item.kind.tag(),
        "id": item.id,
        "project": item.project.as_ref().map(ProjectKey::as_str),
        "path": item.path,
        "title": item.title,
        "range": item.range.map(range_json),
        "confidence": item.confidence.tag(),
        "provenance": item.provenance.tag(),
        "excerpt": item.excerpt,
        "freshness": item.freshness.tag(),
        "coverage": item.coverage.iter().map(|claim| json!({
            "claim": claim.claim,
            "status": claim.status.tag(),
        })).collect::<Vec<Value>>(),
        "relevance": item.relevance,
        "score": item.score,
        "tokens": item.tokens,
        "why": item.why.iter().map(|inclusion| json!({
            "signal": inclusion.leg.tag(),
            "rank": inclusion.rank,
            "anchor": inclusion.anchor,
        })).collect::<Vec<Value>>(),
    })
}

/// A graph row, as a list answer: the budget cut, then the envelope.
#[derive(Clone, Copy)]
enum RowBound {
    Capped,
    Uncapped,
}

/// A tool that exposes graph test selection with an explicit limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TestLimit {
    /// Apply the graph row cap.
    Limited,
    /// Skip the row cap.
    Unlimited,
}

fn rows_answer(
    items: &[Value],
    total: usize,
    budget: usize,
    bound: RowBound,
    source: &Value,
) -> Value {
    let capped = matches!(bound, RowBound::Capped);
    let mut kept = Vec::new();
    let mut used = 0;
    let mut minimum = None;
    for item in items {
        let cost = cost(item);
        if used + cost > budget {
            // The list is ordered, so the first item the budget refuses is the
            // cheapest thing that would have bought this answer one row.
            minimum = Some(cost);
            break;
        }
        used += cost;
        kept.push(item.clone());
    }
    let truncated = kept.len() < items.len();
    let too_small = budget > 0 && kept.is_empty() && total > 0;
    json!({
        "items": kept,
        "envelope": {
            "budget": budget,
            "used": used,
            "total": total,
            "returned": kept.len(),
            "truncated": truncated,
            "capped": capped,
            "minimum": if too_small { minimum.map_or(Value::Null, |cost| json!(cost)) } else { Value::Null },
            "budget_too_small": too_small,
        },
        "source": source,
    })
}

/// One test, with the identity and the runner the graph derived.
fn test_item(test: &TestRef) -> Value {
    json!({
        "id": test.id(),
        "project": test.symbol.project().as_str(),
        "key": test.symbol.key(),
        "file": test.file,
        "name": test.name,
        "runner": test.runner.tag(),
    })
}

/// A test selection as one budgeted list: the four classes, then the envelope.
///
/// The classes are the `class` member of every row, so a caller that only wants
/// the tests to run filters `direct`, `transitive` and `unattributed` and
/// leaves the named blind spots behind. The gate sentence and the freshness
/// fields sit beside the envelope, not inside it: they are facts about the
/// answer, not members of its budget.
fn selection_answer(selection: &TestSelection, budget: Option<usize>, root: &Path) -> Value {
    let mut items = Vec::new();
    for row in &selection.direct {
        items.push(json!({
            "class": "direct",
            "test": test_item(&row.test),
            "via": row.via.tag(),
            "hops": row.hops,
            "confidence": row.confidence.tag(),
        }));
    }
    for row in &selection.transitive {
        items.push(json!({
            "class": "transitive",
            "test": test_item(&row.test),
            "via": row.via.tag(),
            "hops": row.hops,
            "confidence": row.confidence.tag(),
        }));
    }
    for test in &selection.unattributed {
        items.push(json!({
            "class": "unattributed",
            "test": test_item(test),
            "always_runs": true,
        }));
    }
    for spot in &selection.unknown {
        items.push(json!({
            "class": "unknown",
            "kind": spot.kind.tag(),
            "subject": spot.subject,
            "detail": spot.detail,
        }));
    }
    let total = items.len();
    let bound = if selection.cut.is_some() {
        RowBound::Capped
    } else {
        RowBound::Uncapped
    };
    let mut answer = rows_answer(
        &items,
        total,
        budget.unwrap_or(DEFAULT_BUDGET_TOKENS),
        bound,
        &source(root),
    );
    answer["claim"] = json!(selection.claim);
    answer["depth"] = json!(selection.depth);
    answer["suite"] = json!(selection.suite);
    answer["bounded"] = json!(!selection.no_limit);
    answer["graph_commit"] = json!(selection.graph_commit);
    answer["indexed_at_ms"] = json!(selection.indexed_at_ms);
    answer["age_ms"] = json!(selection.age_ms);
    answer["cut"] = selection.cut.as_ref().map_or(Value::Null, |cut| {
        json!({
            "reason": cut.reason.tag(),
            "kept": cut.kept,
            "dropped": cut.dropped,
        })
    });
    answer["warn"] = selection.warn.as_ref().map_or(Value::Null, |warn| {
        json!({
            "selected": warn.selected,
            "suite": warn.suite,
            "message": warn.message,
        })
    });
    answer
}

/// One test's reach as one budgeted list: the symbols, then the blind spots.
fn reach_answer(reach: &TestReach, budget: Option<usize>, root: &Path) -> Value {
    let mut items = Vec::new();
    for row in &reach.reached {
        items.push(json!({
            "class": "reached",
            "symbol": row.symbol.to_string(),
            "file": row.file,
            "name": row.name,
            "kind": row.kind.tag(),
            "via": row.via.tag(),
            "hops": row.hops,
            "confidence": row.confidence.tag(),
        }));
    }
    for spot in &reach.unknown {
        items.push(json!({
            "class": "unknown",
            "kind": spot.kind.tag(),
            "subject": spot.subject,
            "detail": spot.detail,
        }));
    }
    let total = items.len();
    let mut answer = rows_answer(
        &items,
        total,
        budget.unwrap_or(DEFAULT_BUDGET_TOKENS),
        RowBound::Uncapped,
        &source(root),
    );
    answer["claim"] = json!(reach.claim);
    answer["test"] = test_item(&reach.test);
    answer["unattributed"] = json!(reach.unattributed);
    answer["depth"] = json!(reach.depth);
    answer["graph_commit"] = json!(reach.graph_commit);
    answer["indexed_at_ms"] = json!(reach.indexed_at_ms);
    answer["age_ms"] = json!(reach.age_ms);
    answer
}

/// One graph traversal's answer: its rows, then the same envelope a list has.
fn edge_answer(
    answer: &queries::Answer<crate::replen_graph::EdgeRecord>,
    budget: Option<usize>,
    root: &Path,
) -> Value {
    let tokens = budget.unwrap_or(DEFAULT_BUDGET_TOKENS);
    let items: Vec<Value> = answer.rows.iter().map(edge_item).collect();
    let bound = if answer.envelope.truncated || answer.envelope.clamped {
        RowBound::Capped
    } else {
        RowBound::Uncapped
    };
    rows_answer(&items, answer.envelope.total, tokens, bound, &source(root))
}

/// One edge, with both ends named by identity and the evidence behind it.
fn edge_item(edge: &crate::replen_graph::EdgeRecord) -> Value {
    json!({
        "kind": edge.kind.tag(),
        "from": edge.src.to_string(),
        "to": edge.dst.to_string(),
        "site": edge.site.as_ref().map(|site| json!({"file": site.file, "line": site.line})),
        "confidence": edge.confidence.tag(),
        "provenance": edge.provenance.tag(),
    })
}

/// One symbol, with its site and the evidence behind its definition.
fn symbol_item(
    record: &crate::replen_graph::SymbolRecord,
    confidence: Confidence,
    provenance: Provenance,
) -> Value {
    json!({
        "id": record.symbol.to_string(),
        "project": record.symbol.project().as_str(),
        "key": record.symbol.key(),
        "human_key": record.human_key,
        "kind": record.kind.tag(),
        "signature": record.signature,
        "site": {"file": record.site.file, "line": record.site.line},
        "confidence": confidence.tag(),
        "provenance": provenance.tag(),
    })
}

/// One range, the four numbers the graph stores.
fn range_json(range: Range) -> Value {
    json!({
        "start_line": range.start_line,
        "start_col": range.start_col,
        "end_line": range.end_line,
        "end_col": range.end_col,
    })
}

/// What one item costs against a budget: four bytes per token, never zero.
///
/// The rule [`crate::replen_knowledge::context`] states for its items, applied here to the rows
/// the fusion never sees. Two capabilities that answer the same item measure it
/// the same way, because it is one number and not two.
fn cost(item: &Value) -> usize {
    item.to_string().len().div_ceil(4).max(1)
}

/// The whole symbol catalog, in identity order.
///
/// [`crate::replen_graph`] has no public query that lists a project's symbols - its
/// traversals all start from one identity - and [`SymbolMap::build`] needs the
/// catalog, so the rows are read here. The statement is a join on the two
/// columns the schema indexes (`symbols(project_id, key)`, `files(project_id,
/// path)`), and the order is the identity order the map's own answers use.
fn catalog(reader: &queries::Reader) -> Result<Vec<CodeSymbol>, ErrorEnvelope> {
    let mut statement = reader
        .prepare(CATALOG)
        .map_err(|error| sql(&GraphError::Sqlite(error)))?;
    let mut rows = statement
        .query([])
        .map_err(|error| sql(&GraphError::Sqlite(error)))?;
    let mut symbols = Vec::new();
    while let Some(row) = rows
        .next()
        .map_err(|error| sql(&GraphError::Sqlite(error)))?
    {
        let project_id: String = row
            .get(0)
            .map_err(|error| sql(&GraphError::Sqlite(error)))?;
        let key: String = row
            .get(1)
            .map_err(|error| sql(&GraphError::Sqlite(error)))?;
        let scip_id: Option<String> = row
            .get(2)
            .map_err(|error| sql(&GraphError::Sqlite(error)))?;
        let human_key: String = row
            .get(3)
            .map_err(|error| sql(&GraphError::Sqlite(error)))?;
        let signature: Option<String> = row
            .get(4)
            .map_err(|error| sql(&GraphError::Sqlite(error)))?;
        let file: String = row
            .get(5)
            .map_err(|error| sql(&GraphError::Sqlite(error)))?;
        let start_line: i64 = row
            .get(6)
            .map_err(|error| sql(&GraphError::Sqlite(error)))?;
        let start_col: i64 = row
            .get(7)
            .map_err(|error| sql(&GraphError::Sqlite(error)))?;
        let end_line: i64 = row
            .get(8)
            .map_err(|error| sql(&GraphError::Sqlite(error)))?;
        let end_col: i64 = row
            .get(9)
            .map_err(|error| sql(&GraphError::Sqlite(error)))?;
        let range = Range::new(
            column(start_line, "start_line")?,
            column(start_col, "start_col")?,
            column(end_line, "end_line")?,
            column(end_col, "end_col")?,
        )
        .map_err(|error| sql(&error))?;
        let project = ProjectKey::parse(&project_id).map_err(|error| sql(&error))?;
        let identity = SymbolRef::new(&project, key).map_err(|error| sql(&error))?;
        let mut symbol =
            CodeSymbol::new(identity, human_key, file, range).map_err(|error| sql(&error))?;
        if let Some(scip_id) = scip_id {
            symbol = symbol.precise(scip_id).map_err(|error| sql(&error))?;
        }
        if let Some(signature) = signature {
            symbol = symbol.signed(signature).map_err(|error| sql(&error))?;
        }
        symbols.push(symbol);
    }
    Ok(symbols)
}

/// One statement's number, refused when it is not a column a `u32` fits.
fn column(value: i64, field: &'static str) -> Result<u32, ErrorEnvelope> {
    u32::try_from(value).map_err(|_| sql(&GraphError::Number { field }))
}

/// What the graph holds, as row counts.
fn graph_counts(reader: &queries::Reader) -> Result<Value, ErrorEnvelope> {
    let row: [i64; 8] = reader
        .query_row(COUNTS, [], |row| {
            Ok([
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
                row.get(6)?,
                row.get(7)?,
            ])
        })
        .map_err(|error| sql(&GraphError::Sqlite(error)))?;
    Ok(json!({
        "projects": row[0],
        "files": row[1],
        "symbols": row[2],
        "notes": row[3],
        "labels": row[4],
        "edges": row[5],
        "occurrences": row[6],
        "coverage_claims": row[7],
    }))
}

// --------------------------------------------------------------- the reads

/// Every symbol with the file it is defined in, in identity order.
const CATALOG: &str = "
SELECT s.project_id, s.key, s.scip_id, s.human_key, s.signature, f.path,
       s.start_line, s.start_col, s.end_line, s.end_col
FROM symbols s JOIN files f ON f.id = s.file_id
ORDER BY s.project_id, s.key";

/// The row counts `index_status` reports.
///
/// One statement rather than eight, so the numbers are one reading of one
/// database: eight statements could straddle an index pass and report a graph
/// that never existed.
const COUNTS: &str = "
SELECT (SELECT COUNT(*) FROM projects),
       (SELECT COUNT(*) FROM files),
       (SELECT COUNT(*) FROM symbols),
       (SELECT COUNT(*) FROM notes),
       (SELECT COUNT(*) FROM labels),
       (SELECT COUNT(*) FROM edges),
       (SELECT COUNT(*) FROM occurrences),
       (SELECT COUNT(*) FROM coverage_claims)";

// --------------------------------------------------------------- the refusals

/// A refusal a capability handler built itself.
fn failed(message: impl Into<String>, details: Value) -> ErrorEnvelope {
    ErrorEnvelope::new(ErrorCode::ToolFailed, message, details, "")
}

/// A graph refusal, as `tool.failed` with the graph's own sentence.
///
/// `docs/errors.md` says `tool.failed` returns the tool's own error unwrapped,
/// so the graph's message is the message and its kind is the detail a caller
/// branches on. The one case worth its own sentence is a symbol the graph does
/// not hold: it is the commonest refusal here and the fix is a different call,
/// not a retry.
fn from_graph(capability: &str, error: &GraphError) -> ErrorEnvelope {
    match error {
        GraphError::UnknownSymbol { project, key } => {
            unknown_symbol_parts(capability, project, key)
        }
        GraphError::SchemaTooNew { found, supported } => failed(
            format!(
                "the graph at this workspace is schema {found} and this build reads \
                 {supported}; the graph is derived, so `replen graph rebuild` rebuilds it"
            ),
            json!({
                "capability": capability,
                "error": "schema_too_new",
                "found": found,
                "supported": supported,
            }),
        ),
        other => failed(
            format!("`{capability}` could not be answered: {other}"),
            json!({"capability": capability, "error": other.to_string()}),
        ),
    }
}

/// A statement the graph's own reader refused, as the graph's refusal.
fn sql(error: &GraphError) -> ErrorEnvelope {
    from_graph("graph", error)
}

/// A symbol this workspace's graph does not hold.
fn unknown_symbol(capability: &str, symbol: &SymbolRef) -> ErrorEnvelope {
    unknown_symbol_parts(capability, symbol.project().as_str(), symbol.key())
}

/// A symbol this workspace's graph does not hold, by the two halves of its
/// identity.
fn unknown_symbol_parts(capability: &str, project: &str, key: &str) -> ErrorEnvelope {
    failed(
        format!(
            "the graph holds no symbol `{project}:{key}`; a symbol is named by its project and \
             its project-local key, and `knowledge.symbol_search` finds one"
        ),
        json!({
            "capability": capability,
            "error": "unknown_symbol",
            "project": project,
            "key": key,
        }),
    )
}

/// A fusion refusal, as the graph's or the vault's own sentence.
fn from_fusion(capability: &str, error: &FusionError) -> ErrorEnvelope {
    match error {
        FusionError::Graph(error) => from_graph(capability, error),
        FusionError::Vault(error) => from_vault(capability, error),
    }
}

/// A vault refusal, as the vault's own sentence.
///
/// A path the vault refuses is `path.invalid`, the code [`crate::replen_vault::VaultError`]
/// already gives it, not `tool.failed`: the caller can act on the name (remove
/// the extra link, or read a single-named copy) and a retry teaches nothing. The
/// hardlink case describes the file and travels with it, so the witness for
/// `context_for_task` sees the same typed reason the tool read gives. Every
/// other vault error keeps `tool.failed`, which `docs/errors.md` defines as the
/// tool's own error unwrapped.
fn from_vault(capability: &str, error: &crate::replen_vault::VaultError) -> ErrorEnvelope {
    if let crate::replen_vault::VaultError::NotePath { path, reason } = error {
        return ErrorEnvelope::new(
            ErrorCode::PathInvalid,
            format!("`{capability}` could not read the vault: {error}"),
            json!({
                "capability": capability,
                "error": "vault",
                "path": path,
                "defect": reason.to_string(),
            }),
            "",
        );
    }
    failed(
        format!("`{capability}` could not read the vault: {error}"),
        json!({"capability": capability, "error": "vault", "reason": error.to_string()}),
    )
}

/// A workspace with no index, refused before anything is opened.
fn no_index(path: &Path) -> ErrorEnvelope {
    failed(
        format!(
            "this workspace has no index at {}; it is derived and `replen graph rebuild` builds it",
            path.display()
        ),
        json!({"error": "no_index", "graph": path}),
    )
}

/// A refusal the permission crate produced.
fn from_permission(error: &PermissionError) -> ErrorEnvelope {
    let spelling = error.code();
    let code = ErrorCode::parse(spelling).unwrap_or(ErrorCode::InternalUnexpected);
    ErrorEnvelope::new(code, error.to_string(), json!({"code": spelling}), "")
}

/// A policy refusal: the action, the resource and the reason the rule gave.
fn refused(action: Action, name: &str, why: &str) -> ErrorEnvelope {
    ErrorEnvelope::new(
        ErrorCode::PermissionDenied,
        format!("{} on `{name}` is denied: {why}", action.as_str()),
        json!({"action": action.as_str(), "resource": name, "reason": why}),
        "",
    )
}

// ---------------------------------------------------------------- the surface

/// The hand-written prompt for the `knowledge` namespace.
const MODULE_PROMPT: &str = r#"### ai.knowledge
Namespace: ai.knowledge
Available tools: context_for_task, context_for_symbol, symbol_search, symbol_get, refs, callers, callees, impact, notes_for_symbol, index_status, tests_of, tests_for_diff, symbols_of

Purpose:
  Read-only queries over the derived code/knowledge graph, vault notes and test selection.

When to use / when not to use:
  Use context_for_task for open questions, context_for_symbol for a symbol's context and code, symbol_search to find project/key, symbol_get for a definition, refs/callers/callees/impact for edges/reach, notes_for_symbol for notes claiming a symbol, tests_of/tests_for_diff/symbols_of for test selection, index_status for graph health. Not for files, edits or reindexing.

How to use:
  Use project and key from symbol_search (e.g. src/store.rs#Store::open), not human_key. List calls take budget_tokens (1600 default; 0 empty), returning items plus envelope. symbol_get: {symbol, source}; index_status: graph presence, counts, problem. tests_for_diff takes paths; tests_of/symbols_of depth defaults 2, max 8; tests_of adds no_limit. Example: ai.knowledge.context_for_task(query="where is the store").

Good practices:
- Start broad with context_for_task, then narrow; check confidence, freshness, coverage and truncated/capped.
- Read unattributed/unknown rows; run the full suite at the merge gate.

Bad practices:
- A test selection is not the full suite; empty proves nothing.
- Do not write/reindex, pass human_key as key, or expect notes from context_for_symbol.

Limits and refusals:
  Every call needs knowledge.read; context_for_task and notes_for_symbol also vault.read; denial is permission.denied. Missing graph/unreadable schema: tool.failed (schema_too_new); index_status reports present: false, counts: null. Unknown symbols: tool.failed/unknown_symbol (symbol_get, edges, tests_of); notes_for_symbol reason unknown-symbol; context_for_symbol empty. symbols_of requires a test; mismatched head refused. Bad/negative arguments: tool.invalid_argument. Limits: symbol_search 64 hits; edge and impact tools cap at 256 rows; impact depth defaults 2, max 8; no vault: notes_for_symbol tool.failed/no_vault.
"#;

/// Every capability in the namespace, in declaration order.
///
/// The order is the order a reader learns them: the two fused questions, the
/// one graph question each, then the two answers that are not about a symbol.
///
/// # Errors
///
/// [`SchemaError`] when a name or a parameter is not the shape
/// [`CapabilitySchema`] accepts. The schemas are constants in this module, so a
/// failure here is a bug in them, and returning it means the bug is reported
/// rather than swallowed.
pub fn schemas() -> Result<Vec<CapabilitySchema>, SchemaError> {
    Ok(vec![
        context_for_task_schema()?,
        context_for_symbol_schema()?,
        symbol_search_schema()?,
        symbol_get_schema()?,
        refs_schema()?,
        callers_schema()?,
        callees_schema()?,
        impact_schema()?,
        notes_for_symbol_schema()?,
        index_status_schema()?,
        tests_of_schema()?,
        tests_for_diff_schema()?,
        symbols_of_schema()?,
    ])
}

/// The sentence every list capability repeats about its budget, written once.
const BUDGET_DOC: &str = "Every list is cut by `budget_tokens`, which is the whole answer's and is counted at four \
     bytes per token. The envelope says `budget`, `used`, `total`, `returned`, whether the \
     budget `truncated` the list, whether the source `capped` it first, and `minimum` - the \
     cost of one more row - when the budget was too small for even the best one. A budget of \
     zero is legal and buys an empty answer: `truncated` is true when the source held rows, \
     while `minimum` stays null and `budget_too_small` false because no raise was wanted.";

/// `knowledge.context_for_task`: the fused answer to a question.
fn context_for_task_schema() -> Result<CapabilitySchema, SchemaError> {
    Ok(CapabilitySchema::new(
        "knowledge.context_for_task",
        DETERMINISM,
        "The fused answer to a question: notes, decisions, symbols, neighbours and code excerpts, ranked together.",
    )?
    .described(&format!(
        "Ask this when you do not know what you are looking for. The answer fuses the note \
         full-text search, the decision records, label matching, the symbol full-text search, \
         a bounded walk from the best symbol hits, and the source lines around the definitions \
         those hits name - ranked by reciprocal rank fusion, so a result two signals agree on \
         beats one signal's first hit.\n\
         \n\
         Each item carries `kind` (`note`, `decision`, `symbol` or `code`), its canonical `id`, \
         the `path` and `range` it names, `confidence` and `provenance` (which tier produced the \
         row), its `freshness` (`fresh`, `uncovered` or `stale:*`) and the `coverage` claims \
         that freshness was read from, its `relevance` (the raw fusion sum), its `score` (that \
         sum after the freshness discount), the `tokens` it cost, and `why`: one entry per \
         signal that included it, with the rank that signal gave it and, for a walk, the anchor \
         it came from. An item with no inclusion cannot occur.\n\
         \n\
         The answer is filtered to what may answer at all: a private symbol does not appear in a \
         public answer. Freshness is not a label beside the rank: a stale item's `score` is half \
         its `relevance`, so a fresh item of equal relevance outranks it. `knowledge.index_status` \
         remains the answer about the graph itself.\n\
         \n\
         {BUDGET_DOC}"))
    .parameter(
        "query",
        ValueKind::String,
        "The question, in the words you would search for.",
    )?
    .optional_parameter(
        "budget_tokens",
        ValueKind::Integer,
        "How many tokens the whole answer may cost; 1600 when left out.",
    )?
    .returns("dict", "`items` in rank order and an `envelope`."))
}

/// `knowledge.context_for_symbol`: the fused answer anchored on a definition.
fn context_for_symbol_schema() -> Result<CapabilitySchema, SchemaError> {
    Ok(CapabilitySchema::new(
        "knowledge.context_for_symbol",
        DETERMINISM,
        "The same fusion anchored on one definition: the symbol first, then its neighbours and the code around them.",
    )?
    .described(&format!(
        "Ask this once you have a symbol, usually from `knowledge.symbol_search`. The anchor is \
         rank one of its own list, the neighbourhood comes from the same bounded walk \
         `context_for_task` uses, and the excerpts are the anchor's and its neighbours'.\n\
         \n\
         One signal is deliberately absent: the notes that describe the symbol. That relation \
         is `knowledge.notes_for_symbol`, and a text search standing in for it would put an \
         unverified note in an answer that claims to be about one definition.\n\
         \n\
         A symbol the graph does not hold, or one the filters exclude, is an empty answer rather \
         than a refusal: the question was answered, and the answer is that nothing about it may \
         be shown. `knowledge.symbol_get` is the call that refuses an unknown symbol.\n\
         \n\
         Each item carries the same fields `context_for_task` documents, including its \
         `freshness` and `coverage`: a stale claim on the anchor halves the anchor's `score` \
         against its `relevance` and names the claim that made it stale.\n\
         \n\
         {BUDGET_DOC}"))
    .parameter(
        "project",
        ValueKind::String,
        "The project slug the symbol belongs to, as `symbol_search` reports it.",
    )?
    .parameter(
        "key",
        ValueKind::String,
        "The project-local key, such as `src/store.rs#Store::open`.",
    )?
    .optional_parameter(
        "budget_tokens",
        ValueKind::Integer,
        "How many tokens the whole answer may cost; 1600 when left out.",
    )?
    .returns("dict", "`items` in rank order and an `envelope`."))
}

/// `knowledge.symbol_search`: symbols whose name matches.
fn symbol_search_schema() -> Result<CapabilitySchema, SchemaError> {
    Ok(CapabilitySchema::new(
        "knowledge.symbol_search",
        DETERMINISM,
        "Symbols whose human key or signature matches the words, best first.",
    )?
    .described(&format!(
        "Every token is a prefix match, lowercased: `open` finds `Store::open`, and `sto open` \
         finds it too. Nothing else survives the tokenizer, so a query cannot be a syntax error \
         and a query with no word in it matches nothing rather than everything.\n\
         \n\
         Each item carries its `id` (`project:path#key`), `project`, `key`, `human_key`, `kind`, \
         `signature`, the `site` it is defined at, and `confidence` with `provenance` - read \
         from the definition's own row, so a search hit and `symbol_get` agree about the tier \
         behind a symbol.\n\
         \n\
         The candidate pool is 64 rows; when it fills, the envelope says `capped` and the answer \
         may be missing a match. Narrow the words rather than raising the budget.\n\
         \n\
         {BUDGET_DOC}"
    ))
    .parameter(
        "query",
        ValueKind::String,
        "The words to match against human keys and signatures.",
    )?
    .optional_parameter(
        "budget_tokens",
        ValueKind::Integer,
        "How many tokens the whole answer may cost; 1600 when left out.",
    )?
    .returns("dict", "`items` in rank order and an `envelope`."))
}

/// `knowledge.symbol_get`: one symbol, in full.
fn symbol_get_schema() -> Result<CapabilitySchema, SchemaError> {
    Ok(CapabilitySchema::new(
        "knowledge.symbol_get",
        DETERMINISM,
        "One symbol: where it is defined, what it is called, and which tier says so.",
    )?
    .described(
        "The identity to call this with is the `project` and `key` a search reported, not the \
         `human_key`: a human key is what a person reads and a key is what the graph stores.\n\
         \n\
         The answer is `{symbol, source}`: the symbol's `id`, `project`, `key`, `human_key`, \
         `kind`, `signature`, its `site` (`file`, `line`), and `confidence` with `provenance`. \
         A symbol the graph does not hold is refused with `tool.failed` and `error: \
         unknown_symbol`, naming both halves of the identity - an empty answer would be \
         indistinguishable from a call that named nothing.\n\
         \n\
         This is not a list, so it takes no budget.",
    )
    .parameter(
        "project",
        ValueKind::String,
        "The project slug the symbol belongs to.",
    )?
    .parameter(
        "key",
        ValueKind::String,
        "The project-local key, such as `src/store.rs#Store::open`.",
    )?
    .returns("dict", "`symbol` and `source`."))
}

/// `knowledge.refs`: every edge that points at the symbol.
fn refs_schema() -> Result<CapabilitySchema, SchemaError> {
    Ok(CapabilitySchema::new(
        "knowledge.refs",
        DETERMINISM,
        "Who references the symbol, of every edge kind.",
    )?
    .described(&format!(
        "The widest of the three edge questions: calls, imports, implements, extends, overrides \
         and plain references, in one list. Use it to find what would break, and `callers` or \
         `callees` when only calls matter.\n\
         \n\
         Each item carries the edge `kind`, both ends by identity (`from`, `to`), the `site` it \
         was observed at when the producer knew, and `confidence` with `provenance` - the \
         weakest edge on the row is the row's own.\n\
         \n\
         One hop by construction: this is the set of edges that point at the symbol, and a walk \
         is `impact`'s question. At most 256 rows are read, and `capped` says when that bound \
         was reached.\n\
         \n\
         {BUDGET_DOC}"
    ))
    .parameter(
        "project",
        ValueKind::String,
        "The project slug the symbol belongs to.",
    )?
    .parameter(
        "key",
        ValueKind::String,
        "The project-local key of the symbol.",
    )?
    .optional_parameter(
        "budget_tokens",
        ValueKind::Integer,
        "How many tokens the whole answer may cost; 1600 when left out.",
    )?
    .returns("dict", "`items` of edges and an `envelope`."))
}

/// `knowledge.callers`: the edges that call the symbol.
fn callers_schema() -> Result<CapabilitySchema, SchemaError> {
    Ok(
        CapabilitySchema::new("knowledge.callers", DETERMINISM, "Who calls the symbol.")?
            .described(&format!(
                "The call edge alone, pointing at the symbol: a change to it is a change to every \
         caller's behaviour. `refs` is the same rows with the other edge kinds included, and \
         `callees` is the other direction.\n\
         \n\
         Each item is one edge: its `kind` (always `calls`), the `from` and `to` identities, the \
         `site` it was observed at when the producer knew, and `confidence` with `provenance`. \
         The answer says `capped` when the 256-row bound was reached, because a truncated \
         caller list is exactly the list a reader must not trust silently.\n\
         \n\
         {BUDGET_DOC}"
            ))
            .parameter(
                "project",
                ValueKind::String,
                "The project slug the symbol belongs to.",
            )?
            .parameter(
                "key",
                ValueKind::String,
                "The project-local key of the symbol.",
            )?
            .optional_parameter(
                "budget_tokens",
                ValueKind::Integer,
                "How many tokens the whole answer may cost; 1600 when left out.",
            )?
            .returns("dict", "`items` of `calls` edges and an `envelope`."),
    )
}

/// `knowledge.callees`: the edges the symbol calls.
fn callees_schema() -> Result<CapabilitySchema, SchemaError> {
    Ok(CapabilitySchema::new(
        "knowledge.callees",
        DETERMINISM,
        "What the symbol calls.",
    )?
    .described(&format!(
        "The call edge leaving the symbol. Read it to see what a function depends on before \
         changing it: a callee that moved is a broken call, and a callee that is deprecated is \
         the next edit.\n\
         \n\
         Each item is one edge: its `kind` (always `calls`), the `from` and `to` identities, the \
         `site`, and `confidence` with `provenance`. `capped` says when the row bound was \
         reached.\n\
         \n\
         {BUDGET_DOC}"))
    .parameter("project", ValueKind::String, "The project slug the symbol belongs to.")?
    .parameter("key", ValueKind::String, "The project-local key of the symbol.")?
    .optional_parameter(
        "budget_tokens",
        ValueKind::Integer,
        "How many tokens the whole answer may cost; 1600 when left out.",
    )?
    .returns("dict", "`items` of `calls` edges and an `envelope`."))
}

/// `knowledge.impact`: everything that transitively reaches the symbol.
fn impact_schema() -> Result<CapabilitySchema, SchemaError> {
    Ok(CapabilitySchema::new(
        "knowledge.impact",
        DETERMINISM,
        "Everything that transitively reaches the symbol, nearest first, with its distance.",
    )?
    .described(&format!(
        "The walk `refs` does not do: every symbol a change here can reach, in either direction, \
         out to `depth` edges. Ask it before an edit to a signature or a contract.\n\
         \n\
         Each item carries the affected symbol's identity, `human_key` and `site`, its `depth` \
         from the subject (always at least one), and `confidence` with `provenance`, which are \
         the weakest edge on the shortest route that reached it - a floor, never an average. \
         The order is by depth and then by identity, so two runs over one graph agree.\n\
         \n\
         `depth` is clamped to what the graph will walk (eight) and 256 rows are read; `capped` \
         reports either bound. Ask again from the deepest item to go further.\n\
         \n\
         {BUDGET_DOC}"
    ))
    .parameter(
        "project",
        ValueKind::String,
        "The project slug the symbol belongs to.",
    )?
    .parameter(
        "key",
        ValueKind::String,
        "The project-local key of the symbol.",
    )?
    .optional_parameter(
        "depth",
        ValueKind::Integer,
        "How many edges to walk; 2 when left out, and the graph clamps to 8.",
    )?
    .optional_parameter(
        "budget_tokens",
        ValueKind::Integer,
        "How many tokens the whole answer may cost; 1600 when left out.",
    )?
    .returns("dict", "`items` in depth order and an `envelope`."))
}

/// `knowledge.notes_for_symbol`: the notes that describe one symbol.
fn notes_for_symbol_schema() -> Result<CapabilitySchema, SchemaError> {
    Ok(CapabilitySchema::new(
        "knowledge.notes_for_symbol",
        DETERMINISM,
        "The vault notes that describe one symbol, with how each claim resolved.",
    )?
    .described(&format!(
        "The code-to-note direction of the symbol map: which notes claim this symbol, on which \
         line of the note, and how the claim resolved. It reads the vault and the graph, so it \
         asks the policy for `knowledge.read` and `vault.read`.\n\
         \n\
         Each item carries the note's vault-relative `note` path, the `line` the claim is written \
         on, the `target` text the note wrote, the resolved `symbol` and `human_key`, the \
         resolution `method` (`identity`, `project`, `name` or `file`), `confidence`, and \
         `identity_changed` when the anchor-free resolution names a different identity than the \
         note's shape implies.\n\
         \n\
         `reason` says why the list is empty: `no-claim` when the symbol is in the catalog and no \
         note describes it, `unknown-symbol` when the graph does not hold the symbol at all. \
         Nothing keeps a previous build's anchors here, so a claim whose symbol was renamed is \
         `no-claim` rather than `orphaned` - the map is rebuilt from the notes and the graph as \
         they are.\n\
         \n\
         The map is built on every call: the catalog is the graph's symbols and the notes are \
         the vault's index. That is a query, not an index, and a workspace with no vault is \
         refused with `tool.failed` rather than answered with nothing.\n\
         \n\
         {BUDGET_DOC}"
    ))
    .parameter(
        "project",
        ValueKind::String,
        "The project slug the symbol belongs to.",
    )?
    .parameter(
        "key",
        ValueKind::String,
        "The project-local key of the symbol.",
    )?
    .optional_parameter(
        "budget_tokens",
        ValueKind::Integer,
        "How many tokens the whole answer may cost; 1600 when left out.",
    )?
    .returns("dict", "`items`, `reason`, an `envelope` and `source`."))
}

/// `knowledge.tests_of`: which tests can see one symbol, and what is unseen.
fn tests_of_schema() -> Result<CapabilitySchema, SchemaError> {
    Ok(CapabilitySchema::new(
        "knowledge.tests_of",
        DETERMINISM,
        "The tests the static graph attributes to one symbol, and the blind spots it cannot close.",
    )?
    .described(&format!(
        "Ask this after changing one definition, to shorten the inner loop. It never replaces \
         the gate: every answer carries the sentence that a subset is for iteration and the \
         merge gate runs the full suite.\n\
         \n\
         Every row has a `class`. `direct` and `transitive` name a test, the edge `via` that \
         starts its path, its `hops` and the `confidence` of that path; `unattributed` names \
         the tests no symbol owns - an integration test that spawns a binary, a fixture-driven \
         suite - and those always run; `unknown` names a blind spot, either one of the seven a \
         static graph can never close (a dispatch table, a fixture, a data file, an environment \
         variable, a CLI entry point, a generating macro, test order) or one this selection hit, \
         with its `subject`. A dynamic call is `unknown`, never absent.\n\
         \n\
         `depth` is the only depth knob and defaults to two; `no_limit` is explicit, raises the \
         row cap, and warns when the set is at least half the suite. The answer carries \
         `graph_commit`, `indexed_at_ms`, `age_ms`, the `suite` size, the named `cut` and the \
         `warn`. When `head` is given and the index recorded a different commit, the call is \
         refused rather than answered from another tree's graph.\n\
         \n\
         {BUDGET_DOC}"
    ))
    .parameter(
        "project",
        ValueKind::String,
        "The project slug the symbol belongs to.",
    )?
    .parameter(
        "key",
        ValueKind::String,
        "The project-local key of the changed symbol.",
    )?
    .optional_parameter(
        "depth",
        ValueKind::Integer,
        "How many hops from the symbol a test may be; two when left out, eight at most.",
    )?
    .optional_parameter(
        "no_limit",
        ValueKind::Boolean,
        "Raise the row cap explicitly; the answer warns when the set is most of the suite.",
    )?
    .optional_parameter(
        "head",
        ValueKind::String,
        "The commit the tree is at; a recorded index commit that differs is refused.",
    )?
    .optional_parameter(
        "budget_tokens",
        ValueKind::Integer,
        "How many tokens the whole answer may cost; 1600 when left out.",
    )?
    .returns(
        "dict",
        "`items` in class order and an `envelope`, with the claim and the freshness.",
    ))
}

/// `knowledge.tests_for_diff`: the change-scoped selection.
fn tests_for_diff_schema() -> Result<CapabilitySchema, SchemaError> {
    Ok(CapabilitySchema::new(
        "knowledge.tests_for_diff",
        DETERMINISM,
        "The tests that can see a set of changed paths: map, union, always add the unattributed.",
    )?
    .described(&format!(
        "The call an agent makes after it has a diff. Each path is a workspace-relative path or a \
         unique project-relative one; the graph maps it to the file's symbols, unions their \
         selections, always adds the unattributed tests and caps the attributed rows with a \
         named cut (`diff_cap`). A path the graph does not index is a named blind spot, never a \
         silent skip: a data or configuration file is exactly how a change reaches a test \
         without an edge.\n\
         \n\
         The revision form is `replen tests since <rev>`: the graph crate reads the graph and does \
         not run git, so the command line resolves the revision to paths first. The answer is \
         the same shape as `knowledge.tests_of`, and the same gate sentence applies.\n\
         \n\
         {BUDGET_DOC}"
    ))
    .parameter(
        "paths",
        ValueKind::Array,
        "The changed paths, workspace-relative or unique project-relative.",
    )?
    .optional_parameter(
        "head",
        ValueKind::String,
        "The commit the tree is at; a recorded index commit that differs is refused.",
    )?
    .optional_parameter(
        "budget_tokens",
        ValueKind::Integer,
        "How many tokens the whole answer may cost; 1600 when left out.",
    )?
    .returns(
        "dict",
        "`items` in class order and an `envelope`, with the claim and the freshness.",
    ))
}

/// `knowledge.symbols_of`: the inverse, for triage.
fn symbols_of_schema() -> Result<CapabilitySchema, SchemaError> {
    Ok(CapabilitySchema::new(
        "knowledge.symbols_of",
        DETERMINISM,
        "The symbols one test reaches: the same edges read forwards, for explaining a failure.",
    )?
    .described(&format!(
        "Use this when a test failed and the question is what it exercises. It is the inverse of \
         `knowledge.tests_of`, so a test selected there can be explained here, and the two cannot \
         disagree about which edge is a use.\n\
         \n\
         Each `reached` row names the symbol, its `file`, `name` and `kind`, the edge `via` that \
         leaves the test, its `hops` and the path's `confidence`. `unattributed` says the graph \
         attributes nothing to this test, which is why it always runs. `unknown` names the blind \
         spots, and the gate sentence is the same one every selection carries.\n\
         \n\
         Only a symbol of kind `test` is accepted; any other symbol is refused, because a \
         function's reach is a different question. When `head` is given and the index recorded \
         a different commit, the call is refused rather than answered from another tree's \
         graph, exactly as `knowledge.tests_of` refuses it.\n\
         \n\
         {BUDGET_DOC}"
    ))
    .parameter(
        "project",
        ValueKind::String,
        "The project slug the test belongs to.",
    )?
    .parameter(
        "key",
        ValueKind::String,
        "The project-local key of the test symbol.",
    )?
    .optional_parameter(
        "depth",
        ValueKind::Integer,
        "How many hops from the test to read; two when left out, eight at most.",
    )?
    .optional_parameter(
        "head",
        ValueKind::String,
        "The commit the tree is at; a recorded index commit that differs is refused.",
    )?
    .optional_parameter(
        "budget_tokens",
        ValueKind::Integer,
        "How many tokens the whole answer may cost; 1600 when left out.",
    )?
    .returns(
        "dict",
        "`items` in reach order and an `envelope`, with the claim and the freshness.",
    ))
}

/// `knowledge.index_status`: what the derived graph holds.
fn index_status_schema() -> Result<CapabilitySchema, SchemaError> {
    Ok(CapabilitySchema::new(
        "knowledge.index_status",
        DETERMINISM,
        "What the derived knowledge index holds, and whether this build can read it.",
    )?
    .described(
        "Read this before concluding that the graph is wrong, and after a query that should have \
         found something and did not. The graph is derived and disposable: the source tree and \
         the vault are the truth, and a disagreement is a stale index, which is a rebuild and not \
         an edit.\n\
         \n\
         The answer is `{workspace, graph, counts, problem, derived, rebuild, source}`. `graph` \
         names the database, whether it is `present`, its `schema_version` and the version this \
         build `supported`, and its `journal_mode`. `counts` holds one row count per table this \
         layer reads - projects, files, symbols, notes, labels, edges, occurrences and coverage \
         claims - read in one statement so the numbers are one reading of one database. `problem` \
         carries the graph's own sentence when it could not be opened or read, and `counts` is \
         then null rather than zeros: a graph that cannot be read is not an empty one.\n\
         \n\
         A workspace with no graph is an answer and not a refusal: `present` is false and `counts` \
         is null. `rebuild` names the command that writes the index (`replen graph rebuild`); this crate \
         reads it and never writes it, so it declares no `reindex`.",
    )
    .returns(
        "dict",
        "`graph`, `counts`, `problem`, `derived`, `rebuild` and `source`.",
    ))
}

/// Declare every `knowledge` capability on `bridge`, answered by `knowledge`.
///
/// The wiring seam every capability owner uses: a capability arrives by being
/// declared with a handler, and the determinism declaration above is then the
/// registry's to enforce. One handler per capability, each a thin adapter from
/// the argument object to a typed method, so the checks stay in one place.
///
/// # Errors
///
/// [`DeclareError`] when a schema is refused by the registry - a name declared
/// twice, or one that is not `namespace.member`. A schema here with no handler
/// is reported as the same [`SchemaError`], because a capability nothing answers
/// is a capability a model would call and lose to.
pub fn declare(bridge: &mut Bridge, knowledge: &Knowledge) -> Result<(), DeclareError> {
    for schema in schemas()? {
        let name = schema.name.clone();
        let handler = handler(&name, knowledge.clone()).ok_or_else(|| {
            DeclareError::Schema(SchemaError::Parameter {
                name: name.clone(),
                reason: "has a schema and no handler".to_owned(),
            })
        })?;
        bridge.declare(schema, handler)?;
    }
    bridge.declare_namespace_prompt("knowledge", MODULE_PROMPT)?;
    Ok(())
}

/// The handler that answers one capability name.
fn handler(name: &str, knowledge: Knowledge) -> Option<NativeHandler> {
    Some(match name {
        "knowledge.context_for_task" => {
            Box::new(move |arguments: &Value, context: &CallContext| {
                unexpired(context)?;
                let query = text(arguments, "query")?;
                knowledge.context_for_task(query, budget(arguments)?)
            })
        }
        "knowledge.context_for_symbol" => {
            Box::new(move |arguments: &Value, context: &CallContext| {
                unexpired(context)?;
                let symbol = named_symbol(arguments)?;
                knowledge.context_for_symbol(&symbol, budget(arguments)?)
            })
        }
        "knowledge.symbol_search" => Box::new(move |arguments: &Value, context: &CallContext| {
            unexpired(context)?;
            let query = text(arguments, "query")?;
            knowledge.symbol_search(query, budget(arguments)?)
        }),
        "knowledge.symbol_get" => Box::new(move |arguments: &Value, context: &CallContext| {
            unexpired(context)?;
            let symbol = named_symbol(arguments)?;
            knowledge.symbol_get(&symbol)
        }),
        "knowledge.refs" => Box::new(move |arguments: &Value, context: &CallContext| {
            unexpired(context)?;
            let symbol = named_symbol(arguments)?;
            knowledge.refs(&symbol, budget(arguments)?)
        }),
        "knowledge.callers" => Box::new(move |arguments: &Value, context: &CallContext| {
            unexpired(context)?;
            let symbol = named_symbol(arguments)?;
            knowledge.callers(&symbol, budget(arguments)?)
        }),
        "knowledge.callees" => Box::new(move |arguments: &Value, context: &CallContext| {
            unexpired(context)?;
            let symbol = named_symbol(arguments)?;
            knowledge.callees(&symbol, budget(arguments)?)
        }),
        "knowledge.impact" => Box::new(move |arguments: &Value, context: &CallContext| {
            unexpired(context)?;
            let symbol = named_symbol(arguments)?;
            let depth = integer(arguments, "depth")?
                .map(u32::try_from)
                .transpose()
                .map_err(|_| argument("depth", "it must not be negative"))?;
            knowledge.impact(&symbol, depth, budget(arguments)?)
        }),
        "knowledge.notes_for_symbol" => {
            Box::new(move |arguments: &Value, context: &CallContext| {
                unexpired(context)?;
                let symbol = named_symbol(arguments)?;
                knowledge.notes_for_symbol(&symbol, budget(arguments)?)
            })
        }
        "knowledge.index_status" => Box::new(move |_arguments: &Value, context: &CallContext| {
            unexpired(context)?;
            knowledge.index_status()
        }),
        "knowledge.tests_of" => Box::new(move |arguments: &Value, context: &CallContext| {
            unexpired(context)?;
            let symbol = named_symbol(arguments)?;
            let limit = if flag(arguments, "no_limit")? {
                TestLimit::Unlimited
            } else {
                TestLimit::Limited
            };
            knowledge.tests_of(
                &symbol,
                optional_depth(arguments)?,
                limit,
                optional_text(arguments, "head")?,
                budget(arguments)?,
            )
        }),
        "knowledge.tests_for_diff" => Box::new(move |arguments: &Value, context: &CallContext| {
            unexpired(context)?;
            let paths = strings(arguments, "paths")?;
            knowledge.tests_for_diff(
                &paths,
                optional_text(arguments, "head")?,
                budget(arguments)?,
            )
        }),
        "knowledge.symbols_of" => Box::new(move |arguments: &Value, context: &CallContext| {
            unexpired(context)?;
            let test = named_symbol(arguments)?;
            knowledge.symbols_of(
                &test,
                optional_depth(arguments)?,
                optional_text(arguments, "head")?,
                budget(arguments)?,
            )
        }),
        _ => return None,
    })
}

// ------------------------------------------------------------ the arguments

/// The cell's deadline, checked before the handler starts work.
fn unexpired(context: &CallContext) -> Result<(), ErrorEnvelope> {
    if context.expired() {
        return Err(ErrorEnvelope::new(
            ErrorCode::KernelTimeout,
            "the call did not finish within the cell's deadline".to_owned(),
            json!({"capability": NAMESPACE}),
            "",
        ));
    }
    Ok(())
}

/// A refused argument, naming the parameter and what was expected.
fn argument(parameter: &str, reason: &str) -> ErrorEnvelope {
    ErrorEnvelope::new(
        ErrorCode::ToolInvalidArgument,
        format!("`{parameter}` is refused: {reason}"),
        json!({"parameter": parameter, "reason": reason}),
        "",
    )
}

/// A required string argument.
fn text<'a>(arguments: &'a Value, name: &str) -> Result<&'a str, ErrorEnvelope> {
    arguments
        .get(name)
        .and_then(Value::as_str)
        .ok_or_else(|| argument(name, "it is required and must be a string"))
}

/// A boolean argument, when it is there; absent means false.
fn flag(arguments: &Value, name: &str) -> Result<bool, ErrorEnvelope> {
    match arguments.get(name) {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(value)) => Ok(*value),
        Some(_) => Err(argument(name, "it is optional and must be a boolean")),
    }
}

/// An optional string argument.
fn optional_text<'a>(arguments: &'a Value, name: &str) -> Result<Option<&'a str>, ErrorEnvelope> {
    match arguments.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value)),
        Some(_) => Err(argument(name, "it is optional and must be a string")),
    }
}

/// A required array of strings.
fn strings(arguments: &Value, name: &str) -> Result<Vec<String>, ErrorEnvelope> {
    let Some(value) = arguments.get(name) else {
        return Err(argument(
            name,
            "it is required and must be an array of strings",
        ));
    };
    let Some(items) = value.as_array() else {
        return Err(argument(
            name,
            "it is required and must be an array of strings",
        ));
    };
    let mut found = Vec::with_capacity(items.len());
    for item in items {
        let Some(text) = item.as_str() else {
            return Err(argument(name, "every entry must be a string"));
        };
        found.push(text.to_owned());
    }
    Ok(found)
}

/// The optional depth every walk takes, refused when it does not fit `u32`.
fn optional_depth(arguments: &Value) -> Result<Option<u32>, ErrorEnvelope> {
    integer(arguments, "depth")?
        .map(u32::try_from)
        .transpose()
        .map_err(|_| argument("depth", "it must not be negative"))
}

/// An integer argument, when it is there.
fn integer(arguments: &Value, name: &str) -> Result<Option<i64>, ErrorEnvelope> {
    match arguments.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_i64()
            .map(Some)
            .ok_or_else(|| argument(name, "it must be an integer")),
    }
}

/// The token budget a call asked for, refused when it is negative.
fn budget(arguments: &Value) -> Result<Option<usize>, ErrorEnvelope> {
    integer(arguments, "budget_tokens")?
        .map(usize::try_from)
        .transpose()
        .map_err(|_| argument("budget_tokens", "it must not be negative"))
}

/// The symbol a call named, by the two halves of its identity.
fn named_symbol(arguments: &Value) -> Result<SymbolRef, ErrorEnvelope> {
    let project = ProjectKey::parse(text(arguments, "project")?)
        .map_err(|error| argument("project", &format!("it is not a project slug: {error}")))?;
    let key = text(arguments, "key")?;
    SymbolRef::new(&project, key).map_err(|error| argument("key", &error.to_string()))
}

#[cfg(test)]
pub(crate) mod fixture {
    //! The one workspace the namespace's tests run against.
    //!
    //! One project, one file, two symbols, one call edge and one note that
    //! claims a symbol. Every answer the capabilities give is a function of
    //! these rows, so a test that changes them is a test that changed the
    //! question. The source file is written beside the graph because the
    //! excerpt leg reads the workspace and a graph with no source under its
    //! roots would answer with a thinner answer than a caller gets.

    use crate::replen_graph::{
        Edge, EdgeKind, EdgeSource, FileSpec, Graph, ProjectKey, ProjectSpec, Provenance, Range,
        Snapshot, SymbolDraft, SymbolKind, SymbolRef,
    };
    use crate::replen_testkit::TempDir;

    use super::Knowledge;

    /// The fixture: its directory, a [`Knowledge`] over it, and the anchor
    /// symbol every symbol-shaped case names.
    pub fn workspace() -> Result<(TempDir, Knowledge, SymbolRef), Box<dyn std::error::Error>> {
        let dir = TempDir::new("knowledge-tools")?;
        let project = ProjectKey::parse("core")?;
        let mut batch = Snapshot::new();
        batch.project(ProjectSpec::new(project.clone(), "Core", "core")?);
        batch.file(FileSpec::new(&project, "src/store.rs", "rust", "hash")?);
        let open = batch.symbol(SymbolDraft::new(
            &project,
            "src/store.rs#Store::open",
            "Store::open",
            SymbolKind::Method,
            "src/store.rs",
            Range::new(10, 0, 14, 1)?,
        )?)?;
        let load = batch.symbol(SymbolDraft::new(
            &project,
            "src/store.rs#Store::load",
            "Store::load",
            SymbolKind::Method,
            "src/store.rs",
            Range::new(20, 0, 24, 1)?,
        )?)?;
        batch.edge(Edge::new(
            load,
            open.clone(),
            EdgeKind::Calls,
            EdgeSource::resolved(Provenance::Resolver),
        ));
        // A test the selection capabilities can find: the parity cases call
        // `tests_of` for `Store::open` and `symbols_of` for this test.
        batch.file(FileSpec::new(
            &project,
            "tests/store.rs",
            "rust",
            "hash-test",
        )?);
        let store_reads = batch.symbol(SymbolDraft::new(
            &project,
            "tests/store.rs#store_reads",
            "store_reads",
            SymbolKind::Test,
            "tests/store.rs",
            Range::new(1, 0, 3, 1)?,
        )?)?;
        batch.edge(Edge::new(
            store_reads,
            open.clone(),
            EdgeKind::Calls,
            EdgeSource::resolved(Provenance::Resolver),
        ));
        std::fs::create_dir_all(dir.join("core").join("src"))?;
        std::fs::create_dir_all(dir.join("core").join("tests"))?;
        std::fs::write(
            dir.join("core").join("tests").join("store.rs"),
            "#[test]\nfn store_reads() { Store::open(); }\n",
        )?;
        std::fs::write(
            dir.join("core").join("src").join("store.rs"),
            "pub struct Store;\n\nimpl Store {\n    pub fn open() {}\n    pub fn load() {}\n}\n",
        )?;
        std::fs::create_dir_all(
            dir.join(crate::replen_core::WORKSPACE_MARKER)
                .join("vault")
                .join("internal"),
        )?;
        std::fs::write(
            dir.join(crate::replen_core::WORKSPACE_MARKER)
                .join("vault")
                .join("internal")
                .join("store.md"),
            "---\ntitle: The store\nclaims:\n  - \"core::Store::open\"\n---\n\nThe store opens.\n",
        )?;
        let mut graph = Graph::open_in(dir.path())?;
        graph.write(&batch)?;
        let knowledge = Knowledge::open(dir.path())?;
        Ok((dir, knowledge, open))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replen_graph::{
        ClaimKind, ClaimSpec, ClaimState, CoverageStatus, LabelOrigin, LabelSpec, NodeLabelSpec,
        NodeRef, NoteSpec, ProjectSpec, Snapshot, SymbolDraft,
    };
    use crate::replen_kernel::capability::CallCancels;
    use crate::replen_kernel::deadline::Deadline;
    use crate::replen_kernel::protocol::{CallId, CellId};
    use crate::replen_permissions::{Decision, Pattern, Policy, Rule, Scope};
    use std::os::unix::fs::MetadataExt;
    use std::time::Duration;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// The bridge a cell's frame reaches, with this namespace declared on it.
    fn bridge(knowledge: &Knowledge) -> Result<Bridge, Box<dyn std::error::Error>> {
        let mut bridge = Bridge::new()?;
        declare(&mut bridge, knowledge)?;
        Ok(bridge)
    }

    /// A call event, the frame a cell writes.
    fn event(
        name: &str,
        arguments: Value,
    ) -> Result<crate::replen_kernel::protocol::CallEvent, Box<dyn std::error::Error>> {
        Ok(crate::replen_kernel::protocol::CallEvent {
            id: CellId::new("cell-knowledge")?,
            call: CallId::new("call-knowledge")?,
            capability: name.to_owned(),
            arguments,
            background: false,
        })
    }

    fn context() -> Result<CallContext, Box<dyn std::error::Error>> {
        Ok(CallContext::new(
            CellId::new("cell-knowledge")?,
            Deadline::after(Duration::from_secs(30)),
            std::sync::Arc::new(CallCancels::new()),
        ))
    }

    #[test]
    fn knowledge_every_declared_capability_has_a_handler() -> TestResult {
        let (_dir, knowledge, _) = fixture::workspace()?;
        let declared = schemas()?;
        assert!(
            declared
                .iter()
                .all(|schema| schema.namespace() == NAMESPACE),
            "every schema is in the `{NAMESPACE}` namespace"
        );
        for schema in &declared {
            assert!(
                handler(&schema.name, knowledge.clone()).is_some(),
                "`{}` has a schema and no handler",
                schema.name
            );
            assert!(
                schema.docstring.len() > schema.summary.len(),
                "`{}` has a long help, not a summary repeated",
                schema.name
            );
            assert!(!schema.returns_doc.is_empty(), "{}", schema.name);
        }
        // The bridge's table is the count that matters, and it is read from
        // the table rather than written down: three built-ins plus this
        // namespace, whatever this namespace declares.
        let mut bridge = Bridge::new()?;
        declare(&mut bridge, &knowledge)?;
        assert_eq!(
            bridge.schemas().count(),
            Bridge::new()?.schemas().count() + declared.len()
        );
        Ok(())
    }

    #[test]
    fn knowledge_a_second_call_sees_the_symbol_an_index_write_added() -> TestResult {
        let (dir, knowledge, _) = fixture::workspace()?;
        let mut bridge = bridge(&knowledge)?;
        let context = context()?;
        let mut call = event("knowledge.symbol_search", json!({"query": "zephyr"}))?;

        let before = bridge.call(&call, &context)?;
        assert_eq!(
            before["envelope"]["total"],
            json!(0),
            "the fixture holds no `zephyr`"
        );

        // Another writer - the indexer, in the real tree - adds a symbol.
        let project = ProjectKey::parse("core")?;
        let mut batch = Snapshot::new();
        batch.symbol(SymbolDraft::new(
            &project,
            "src/store.rs#Zephyr::runner",
            "Zephyr::runner",
            crate::replen_graph::SymbolKind::Function,
            "src/store.rs",
            Range::new(30, 0, 34, 1)?,
        )?)?;
        Graph::open_in(dir.path())?.write(&batch)?;

        call.call = CallId::new("call-knowledge-2")?;
        let after = bridge.call(&call, &context)?;
        assert_eq!(
            after["items"][0]["human_key"],
            json!("Zephyr::runner"),
            "a memoized answer would have hidden the row the index wrote"
        );
        Ok(())
    }

    #[test]
    fn knowledge_a_budget_too_small_reports_the_usable_minimum() -> TestResult {
        let (_dir, knowledge, open) = fixture::workspace()?;
        let answer = knowledge.refs(&open, Some(1))?;
        assert_eq!(answer["items"], json!([]), "one token buys no edge");
        assert_eq!(answer["envelope"]["budget"], json!(1));
        assert_eq!(
            answer["envelope"]["total"],
            json!(2),
            "both edges are there"
        );
        assert_eq!(answer["envelope"]["returned"], json!(0));
        assert_eq!(answer["envelope"]["budget_too_small"], json!(true));
        let minimum = answer["envelope"]["minimum"]
            .as_u64()
            .ok_or("a cut answer names the minimum that would buy one row")?;
        assert!(
            minimum > 1,
            "the minimum is the cheapest item's cost, not the budget: {minimum}"
        );

        // The minimum is usable: a budget of exactly it returns the row.
        let exact = knowledge.refs(&open, Some(usize::try_from(minimum).unwrap_or(usize::MAX)))?;
        assert_eq!(exact["envelope"]["returned"], json!(1));
        assert_eq!(exact["envelope"]["budget_too_small"], json!(false));
        Ok(())
    }

    /// The fused answers report the same minimum, through the fusion's own
    /// envelope rather than the row layer's.
    ///
    /// This is the branch that re-runs the fusion: a fused answer cut to
    /// nothing does not carry the items it cut, so the cheapest one has to be
    /// measured with a budget that admits everything. A budget of zero is the
    /// other half of the same rule and is asserted here too, because the
    /// fusion already had a zero-budget rule before this namespace existed.
    #[test]
    fn knowledge_a_fused_answer_cut_to_nothing_names_its_minimum() -> TestResult {
        let (_dir, knowledge, open) = fixture::workspace()?;
        let answer = knowledge.context_for_task("open store", Some(1))?;
        assert_eq!(answer["items"], json!([]));
        assert_eq!(answer["envelope"]["returned"], json!(0));
        assert_eq!(answer["envelope"]["budget_too_small"], json!(true));
        let minimum = answer["envelope"]["minimum"]
            .as_u64()
            .ok_or("a cut fused answer names the minimum that would buy one item")?;
        assert!(
            minimum > 1,
            "the minimum is the best item's cost: {minimum}"
        );
        let exact = knowledge.context_for_task(
            "open store",
            Some(usize::try_from(minimum).unwrap_or(usize::MAX)),
        )?;
        assert!(
            !exact["items"].as_array().ok_or("items")?.is_empty(),
            "a budget of exactly the minimum buys one item"
        );

        let anchored = knowledge.context_for_symbol(&open, Some(1))?;
        assert_eq!(anchored["envelope"]["budget_too_small"], json!(true));
        assert!(anchored["envelope"]["minimum"].as_u64().is_some());
        Ok(())
    }

    #[test]
    fn knowledge_a_budget_of_zero_reports_no_minimum() -> TestResult {
        let (_dir, knowledge, open) = fixture::workspace()?;
        for answer in [
            knowledge.refs(&open, Some(0))?,
            knowledge.symbol_search("open", Some(0))?,
            knowledge.context_for_task("open store", Some(0))?,
            knowledge.context_for_symbol(&open, Some(0))?,
        ] {
            assert_eq!(answer["items"], json!([]));
            assert_eq!(answer["envelope"]["budget"], json!(0));
            assert_eq!(
                answer["envelope"]["budget_too_small"],
                json!(false),
                "no raise was wanted: the caller asked for nothing"
            );
            assert_eq!(
                answer["envelope"]["minimum"],
                Value::Null,
                "a zero budget names no minimum, because no raise was wanted"
            );
            assert_eq!(
                answer["envelope"]["truncated"],
                json!(true),
                "a zero budget still cut the rows the source held"
            );
        }
        Ok(())
    }

    #[test]
    fn knowledge_answers_a_question_the_same_way_twice() -> TestResult {
        let (_dir, knowledge, _) = fixture::workspace()?;
        let first = knowledge.context_for_task("open store", None)?;
        let second = knowledge.context_for_task("open store", None)?;
        assert_eq!(first, second, "the same question, the same answer");
        assert!(
            !first["items"].as_array().ok_or("items")?.is_empty(),
            "the fixture answers `open store` with something"
        );
        Ok(())
    }

    /// A stale claim is part of the answer, not a label beside it.
    ///
    /// The stale note is made *more* relevant than the fresh one - two
    /// registry labels carry the query's word, against the fresh note's one
    /// text hit - so its raw relevance alone would rank it first. The compiled
    /// coverage status must still name its reason, report the claim behind it,
    /// halve its score, and leave it behind the fresh note. Without the
    /// discount the stale note wins, so the order assertion proves that
    /// coverage participates in the rank and not only in the label. The
    /// anchored query reads a symbol claim by identity and reports it the same
    /// way.
    #[test]
    fn knowledge_a_stale_claim_is_labelled_and_ranked_down() -> TestResult {
        let (dir, knowledge, open) = fixture::workspace()?;
        check_stale_note(dir.path(), &knowledge)?;
        check_stale_anchor(dir.path(), &knowledge, &open)
    }

    /// A note whose compiled claim is stale is labelled, discounted and ranked
    /// behind a fresher but less relevant note.
    fn check_stale_note(root: &Path, knowledge: &Knowledge) -> TestResult {
        let mut batch = Snapshot::new();
        batch.note(NoteSpec::new("public/alpha.md", "Alpha", "zephyr", "hash")?);
        batch.note(NoteSpec::new("public/beta.md", "Beta", "quiet", "hash")?);
        batch.label(LabelSpec::new("category/zephyr", None)?);
        batch.label(LabelSpec::new("tag/zephyr", None)?);
        for label in ["category/zephyr", "tag/zephyr"] {
            batch.node_label(NodeLabelSpec::new(
                NodeRef::Note {
                    path: "public/beta.md".to_owned(),
                },
                label,
                LabelOrigin::Human,
            ));
        }
        batch.claim(ClaimSpec::new(
            "public/alpha.md",
            ClaimKind::Path,
            "src/alpha.rs",
            "path:src/alpha.rs",
        )?);
        batch.coverage(ClaimState::new(
            "public/alpha.md",
            "path:src/alpha.rs",
            CoverageStatus::Fresh,
        )?);
        batch.claim(ClaimSpec::new(
            "public/beta.md",
            ClaimKind::Path,
            "src/beta.rs",
            "path:src/beta.rs",
        )?);
        batch.coverage(ClaimState::new(
            "public/beta.md",
            "path:src/beta.rs",
            CoverageStatus::Stale,
        )?);
        Graph::open_in(root)?.write(&batch)?;

        let answer = knowledge.context_for_task("zephyr", None)?;
        let items = answer["items"].as_array().ok_or("items")?;
        let alpha = items
            .iter()
            .position(|item| item["id"] == json!("note:public/alpha.md"))
            .ok_or("the fresh note is not in the answer")?;
        let beta = items
            .iter()
            .position(|item| item["id"] == json!("note:public/beta.md"))
            .ok_or("the stale note is not in the answer")?;
        let stale = &items[beta];
        println!("stale note item: {stale}");
        assert_eq!(
            stale["freshness"],
            json!("stale:code-moved"),
            "the stale note is not labelled with its freshness: {stale}"
        );
        assert_eq!(
            stale["coverage"],
            json!([{"claim": "path:src/beta.rs", "status": "stale"}]),
            "the claim behind the freshness is not reported: {stale}"
        );
        assert_eq!(
            items[alpha]["freshness"],
            json!("fresh"),
            "the fresh note is not labelled: {}",
            items[alpha]
        );
        let fresh_relevance = items[alpha]["relevance"].as_f64().ok_or("relevance")?;
        let stale_relevance = stale["relevance"].as_f64().ok_or("relevance")?;
        assert!(
            stale_relevance > fresh_relevance,
            "the stale note does not carry more agreement than the fresh one: {stale}"
        );
        assert_eq!(
            stale["score"].as_f64().ok_or("score")?,
            stale_relevance * fusion::STALE_WEIGHT,
            "the stale score is not the relevance halved: {stale}"
        );
        assert!(
            alpha < beta,
            "a fresh note lost to a more relevant stale one, so the discount did not rank it down: \
             {stale}"
        );
        Ok(())
    }

    /// An anchored symbol claim is read by identity, and its score is its
    /// relevance halved.
    fn check_stale_anchor(root: &Path, knowledge: &Knowledge, open: &SymbolRef) -> TestResult {
        let mut batch = Snapshot::new();
        batch.note(NoteSpec::new(
            "internal/store.md",
            "The store",
            "The store opens.",
            "hash",
        )?);
        batch.claim(
            ClaimSpec::new(
                "internal/store.md",
                ClaimKind::Symbol,
                open.to_string(),
                "symbol:Store::open",
            )?
            .about(open.clone()),
        );
        batch.coverage(ClaimState::new(
            "internal/store.md",
            "symbol:Store::open",
            CoverageStatus::Stale,
        )?);
        Graph::open_in(root)?.write(&batch)?;

        let anchored = knowledge.context_for_symbol(open, None)?;
        let anchor = anchored["items"]
            .as_array()
            .ok_or("items")?
            .iter()
            .find(|item| item["id"] == json!(open.to_string()))
            .ok_or("the anchor is not in the answer")?;
        println!("stale anchor item: {anchor}");
        assert_eq!(
            anchor["freshness"],
            json!("stale:code-moved"),
            "the stale anchor is not labelled: {anchor}"
        );
        assert_eq!(
            anchor["coverage"],
            json!([{"claim": "symbol:Store::open", "status": "stale"}]),
            "the symbol claim is not reported: {anchor}"
        );
        assert_eq!(
            anchor["score"].as_f64().ok_or("score")?,
            anchor["relevance"].as_f64().ok_or("relevance")? * fusion::STALE_WEIGHT,
            "the stale anchor's score is not its relevance halved: {anchor}"
        );
        Ok(())
    }

    #[test]
    fn knowledge_a_denied_policy_refuses_the_read() -> TestResult {
        let (_dir, knowledge, open) = fixture::workspace()?;
        let policy = Policy::build(
            Scope::Workspace,
            vec![Rule::new(
                Action::KnowledgeRead,
                Pattern::any(),
                Decision::Deny,
                Scope::Workspace,
            )],
        )?;
        let knowledge = knowledge.with_policy(policy);
        let mut bridge = bridge(&knowledge)?;
        let context = context()?;
        for (name, arguments) in [
            ("knowledge.symbol_search", json!({"query": "open"})),
            (
                "knowledge.symbol_get",
                json!({"project": "core", "key": open.key()}),
            ),
            (
                "knowledge.refs",
                json!({"project": "core", "key": open.key()}),
            ),
            ("knowledge.index_status", json!({})),
        ] {
            let envelope = bridge
                .call(&event(name, arguments)?, &context)
                .err()
                .ok_or_else(|| format!("`{name}` answered under a denied policy"))?;
            assert_eq!(
                envelope.code,
                ErrorCode::PermissionDenied,
                "`{name}` was refused with the wrong code"
            );
            assert_eq!(
                envelope.details["action"],
                json!("knowledge.read"),
                "`{name}` names the action the policy decided"
            );
        }
        Ok(())
    }

    /// The vault read is its own permission, and every vault reader asks it.
    ///
    /// A policy that allows the knowledge read and denies `vault.read` must
    /// refuse both capabilities that open the vault - `notes_for_symbol` and
    /// `context_for_task`, whose section leg builds the note index - by the
    /// same action and resource name, while a graph answer that never touches
    /// the vault still answers. The fused answer's fixture carries a vault
    /// section the query reaches, so this reddens if the section leg reads the
    /// vault without asking; without this case the vault action is only ever
    /// refused behind a broader `knowledge.read` denial, which cannot tell the
    /// two apart.
    #[test]
    fn knowledge_a_denied_vault_read_refuses_only_the_vault_answer() -> TestResult {
        let (dir, knowledge, open) = fixture::workspace()?;
        // The fixture's note gains the heading a section query matches, so
        // `context_for_task("open")` would return a vault item if it ran.
        std::fs::write(
            dir.path()
                .join(crate::replen_core::WORKSPACE_MARKER)
                .join("vault")
                .join("internal")
                .join("store.md"),
            "---\ntitle: The store\nclaims:\n  - \"core::Store::open\"\n---\n\n\
             # The store\n\n## Store open\n\nThe store opens.\n",
        )?;
        let policy = Policy::build(
            Scope::Workspace,
            vec![Rule::new(
                Action::VaultRead,
                Pattern::any(),
                Decision::Deny,
                Scope::Workspace,
            )],
        )?;
        let knowledge = knowledge.with_policy(policy);
        let mut bridge = bridge(&knowledge)?;
        let context = context()?;

        // The graph answers are not behind the vault rule: the searches,
        // and the anchored fusion, read the graph and the sources it names.
        for (name, arguments) in [
            ("knowledge.symbol_search", json!({"query": "open"})),
            (
                "knowledge.context_for_symbol",
                json!({"project": "core", "key": open.key()}),
            ),
        ] {
            bridge
                .call(&event(name, arguments)?, &context)
                .map_err(|error| {
                    format!("`{name}` does not read the vault and was refused: {error}")
                })?;
        }

        // Both vault readers ask `vault.read`, and the policy answers them the
        // same way.
        for (name, arguments) in [
            (
                "knowledge.notes_for_symbol",
                json!({"project": "core", "key": open.key()}),
            ),
            ("knowledge.context_for_task", json!({"query": "open"})),
        ] {
            let envelope = bridge
                .call(&event(name, arguments)?, &context)
                .err()
                .ok_or_else(|| format!("`{name}` read the vault under a denied policy"))?;
            assert_eq!(
                envelope.code,
                ErrorCode::PermissionDenied,
                "`{name}` was refused with the wrong code"
            );
            assert_eq!(
                envelope.details["action"],
                json!("vault.read"),
                "`{name}` names the action the policy decided"
            );
            assert_eq!(
                envelope.details["resource"],
                json!("vault"),
                "`{name}` names the resource the policy decided"
            );
        }
        Ok(())
    }

    #[test]
    fn knowledge_a_hardlinked_note_is_refused_and_returns_no_bytes() -> TestResult {
        let (dir, knowledge, open) = fixture::workspace()?;
        let vault = dir
            .path()
            .join(crate::replen_core::WORKSPACE_MARKER)
            .join("vault");
        std::fs::create_dir_all(vault.join("public"))?;
        std::fs::hard_link(
            vault.join("internal").join("store.md"),
            vault.join("public").join("hard.md"),
        )?;

        // The premise: one inode, two names, and an ordinary open of the public
        // name reaches the internal note's bytes. The knowledge readers used to
        // index it because they authorize `vault.read` on the name `vault` and
        // then read every note without the inode check.
        let named = std::fs::metadata(vault.join("internal").join("store.md"))?;
        let aliased = std::fs::metadata(vault.join("public").join("hard.md"))?;
        println!(
            "internal/store.md: inode {}, nlink {}; public/hard.md: inode {}, nlink {}",
            named.ino(),
            named.nlink(),
            aliased.ino(),
            aliased.nlink()
        );
        assert_eq!(named.ino(), aliased.ino(), "the fixture is not one inode");
        assert_eq!(named.nlink(), 2, "the fixture has one name");
        assert!(
            std::fs::read_to_string(vault.join("public").join("hard.md"))?
                .contains("The store opens."),
            "the alias does not reach the note's bytes"
        );

        // Both vault readers: the fused section leg and the symbol map.
        for (name, refused) in [
            (
                "context_for_task",
                knowledge.context_for_task("open store", None).err(),
            ),
            (
                "notes_for_symbol",
                knowledge.notes_for_symbol(&open, None).err(),
            ),
        ] {
            let envelope = refused.ok_or_else(|| format!("`{name}` read the hardlinked note"))?;
            println!("`{name}`: {} {}", envelope.code, envelope.message);
            assert_eq!(
                envelope.code,
                ErrorCode::PathInvalid,
                "`{name}` did not use the vault's typed path refusal"
            );
            assert_eq!(
                envelope.details["error"],
                json!("vault"),
                "`{name}` does not name the layer that refused"
            );
            assert_eq!(
                envelope.details["path"],
                json!("internal/store.md"),
                "`{name}` does not name the note the sorted index reached first"
            );
            assert!(
                envelope.details["defect"]
                    .as_str()
                    .is_some_and(|defect| defect.contains("2 names")),
                "`{name}` does not quote the link count: {}",
                envelope.details["defect"]
            );
            let rendered = format!("{} {}", envelope.message, envelope.details);
            assert!(
                !rendered.contains("The store opens.") && !rendered.contains("opens."),
                "`{name}` returned a byte of the refused note: {rendered}"
            );
        }
        Ok(())
    }

    #[test]
    fn knowledge_an_unknown_symbol_is_a_tool_failed_naming_both_halves() -> TestResult {
        let (_dir, knowledge, _) = fixture::workspace()?;
        let project = ProjectKey::parse("core")?;
        let missing = SymbolRef::new(&project, "src/store.rs#Nothing")?;
        let envelope = knowledge
            .symbol_get(&missing)
            .err()
            .ok_or("an unknown symbol was answered")?;
        assert_eq!(envelope.code, ErrorCode::ToolFailed);
        assert_eq!(envelope.details["error"], json!("unknown_symbol"));
        assert_eq!(envelope.details["project"], json!("core"));
        assert_eq!(envelope.details["key"], json!("src/store.rs#Nothing"));
        assert!(
            envelope.message.contains("src/store.rs#Nothing"),
            "the refusal names the symbol: {}",
            envelope.message
        );
        Ok(())
    }

    #[test]
    fn knowledge_symbols_of_refuses_a_graph_from_another_commit() -> TestResult {
        let (dir, knowledge, _) = fixture::workspace()?;
        // Stamp the fixture graph, then ask it about another tree: the inverse
        // is refused through the same `freshness` rule as the forward walk, so
        // a reach is never read from a graph behind the caller's commit.
        let indexed = "1111111111111111111111111111111111111111";
        let mut graph = Graph::open_in(dir.path())?;
        graph.record_commit(indexed, 1_700_000_000_000)?;
        drop(graph);
        let project = ProjectKey::parse("core")?;
        let test = SymbolRef::new(&project, "tests/store.rs#store_reads")?;
        let envelope = knowledge
            .symbols_of(
                &test,
                None,
                Some("2222222222222222222222222222222222222222"),
                None,
            )
            .err()
            .ok_or("a stale graph was answered")?;
        assert_eq!(envelope.code, ErrorCode::ToolFailed);
        assert!(
            envelope.message.contains("rebuild the index"),
            "the refusal names the rebuild: {}",
            envelope.message
        );
        // A graph at the caller's commit still answers.
        let reach = knowledge.symbols_of(&test, None, Some(indexed), None)?;
        assert!(
            reach["items"]
                .as_array()
                .is_some_and(|rows| !rows.is_empty()),
            "a fresh graph answers with the test's reach: {reach}"
        );
        Ok(())
    }

    #[test]
    fn knowledge_a_workspace_with_no_index_is_refused_by_name() -> TestResult {
        let dir = crate::replen_testkit::TempDir::new("knowledge-no-index")?;
        std::fs::create_dir_all(dir.join(crate::replen_core::WORKSPACE_MARKER))?;
        let knowledge = Knowledge::open(dir.path())?;
        // The refusal must not create the index it was asked to read.
        assert!(!knowledge.graph_path().exists());
        let project = ProjectKey::parse("demo")?;
        let symbol = SymbolRef::new(&project, "src/lib.rs#open")?;
        let attempts: Vec<(&str, Result<Value, ErrorEnvelope>)> = vec![
            ("context_for_task", knowledge.context_for_task("open", None)),
            (
                "context_for_symbol",
                knowledge.context_for_symbol(&symbol, None),
            ),
            ("symbol_search", knowledge.symbol_search("open", None)),
            ("symbol_get", knowledge.symbol_get(&symbol)),
            ("refs", knowledge.refs(&symbol, None)),
            ("callers", knowledge.callers(&symbol, None)),
            ("callees", knowledge.callees(&symbol, None)),
            ("impact", knowledge.impact(&symbol, None, None)),
            (
                "notes_for_symbol",
                knowledge.notes_for_symbol(&symbol, None),
            ),
            (
                "tests_of",
                knowledge.tests_of(&symbol, None, TestLimit::Limited, None, None),
            ),
            ("tests_for_diff", knowledge.tests_for_diff(&[], None, None)),
            (
                "symbols_of",
                knowledge.symbols_of(&symbol, None, None, None),
            ),
        ];
        for (name, attempt) in attempts {
            let envelope = attempt
                .err()
                .ok_or_else(|| format!("{name} was answered without an index"))?;
            assert_eq!(envelope.code, ErrorCode::ToolFailed, "{name}: {envelope:?}");
            assert_eq!(envelope.details["error"], json!("no_index"), "{name}");
            assert!(
                !envelope.message.to_ascii_lowercase().contains("sqlite"),
                "{name} leaked a sqlite error: {}",
                envelope.message
            );
            assert!(
                envelope.message.contains("replen graph rebuild"),
                "{name} did not name the rebuild command: {}",
                envelope.message
            );
        }
        assert!(
            !knowledge.graph_path().exists(),
            "a query created the index it was supposed to read"
        );
        Ok(())
    }

    #[test]
    fn knowledge_index_status_reports_a_missing_graph_as_an_answer() -> TestResult {
        let dir = crate::replen_testkit::TempDir::new("knowledge-status")?;
        std::fs::create_dir_all(dir.join(crate::replen_core::WORKSPACE_MARKER))?;
        let knowledge = Knowledge::open(dir.path())?;
        let answer = knowledge.index_status()?;
        assert_eq!(answer["graph"]["present"], json!(false));
        assert_eq!(answer["counts"], Value::Null);
        assert_eq!(answer["rebuild"], json!("replen graph rebuild"));
        assert!(
            !knowledge.graph_path().exists(),
            "status created the index it reported on"
        );
        Ok(())
    }

    #[test]
    fn knowledge_builds_an_absent_graph_on_the_first_call() -> TestResult {
        let dir = crate::replen_testkit::TempDir::new("knowledge-autobuild")?;
        let root = dir.path();
        std::fs::create_dir_all(root.join(crate::replen_core::WORKSPACE_MARKER))?;
        std::fs::create_dir_all(root.join("src"))?;
        std::fs::write(
            root.join(crate::replen_core::WORKSPACE_MARKER)
                .join("projects.toml"),
            "version = \"1.0\"\n\n[[project]]\nid = \"core\"\nname = \"core\"\nroot = \".\"\nlanguages = [\"rust\"]\n",
        )?;
        std::fs::write(root.join("src").join("lib.rs"), "pub fn open() {}\n")?;
        let knowledge = Knowledge::open(root)?;
        assert!(!knowledge.graph_path().exists());
        let answer = knowledge.symbol_search("open", None)?;
        assert!(
            knowledge.graph_path().exists(),
            "the first knowledge call built no graph"
        );
        let items = answer["items"].as_array().ok_or("items")?;
        assert!(
            !items.is_empty(),
            "the built graph returned no symbol: {answer}"
        );
        Ok(())
    }

    #[test]
    fn knowledge_refreshes_an_existing_graph_incrementally_on_every_call() -> TestResult {
        let dir = crate::replen_testkit::TempDir::new("knowledge-incremental")?;
        let root = dir.path();
        std::fs::create_dir_all(root.join(crate::replen_core::WORKSPACE_MARKER))?;
        std::fs::create_dir_all(root.join("src"))?;
        std::fs::write(
            root.join(crate::replen_core::WORKSPACE_MARKER)
                .join("projects.toml"),
            "version = \"1.0\"\n\n[[project]]\nid = \"core\"\nname = \"core\"\nroot = \".\"\nlanguages = [\"rust\"]\n",
        )?;
        let source = root.join("src").join("lib.rs");
        std::fs::write(&source, "pub fn alpha() {}\n")?;
        let knowledge = Knowledge::open(root)?;
        let first = knowledge.symbol_search("alpha", None)?;
        assert!(
            first["items"]
                .as_array()
                .is_some_and(|items| !items.is_empty()),
            "the first call built no alpha: {first}"
        );
        assert!(
            knowledge.graph_path().exists(),
            "the first call built no graph"
        );
        // Edit without calling refresh: the next knowledge call must catch up.
        std::fs::write(&source, "pub fn beta() { let value = 1; }\n")?;
        let second = knowledge.symbol_search("beta", None)?;
        assert!(
            second["items"]
                .as_array()
                .is_some_and(|items| !items.is_empty()),
            "the next knowledge call did not incrementally refresh beta: {second}"
        );
        let stale = knowledge.symbol_search("alpha", None)?;
        assert!(
            stale["items"].as_array().is_some_and(Vec::is_empty),
            "the removed alpha survived the incremental refresh: {stale}"
        );
        assert!(
            root.join(crate::replen_core::WORKSPACE_MARKER)
                .join("index")
                .join("state.json")
                .is_file(),
            "the incremental state was not persisted"
        );
        // A deleted file is pruned by the same automatic path.
        std::fs::remove_file(&source)?;
        let removed = knowledge.symbol_search("beta", None)?;
        assert!(
            removed["items"].as_array().is_some_and(Vec::is_empty),
            "the deleted file's symbol survived the incremental refresh: {removed}"
        );
        Ok(())
    }

    #[test]
    fn knowledge_index_status_counts_what_the_fixture_wrote() -> TestResult {
        let (_dir, knowledge, _) = fixture::workspace()?;
        let answer = knowledge.index_status()?;
        assert_eq!(answer["graph"]["present"], json!(true));
        assert_eq!(answer["counts"]["projects"], json!(1));
        let symbols = answer["counts"]["symbols"].as_i64().ok_or("symbols")?;
        assert!(symbols >= 3, "the fixture wrote three symbols: {symbols}");
        assert_eq!(answer["counts"]["edges"], json!(2));
        assert_eq!(
            answer["counts"]["notes"],
            json!(0),
            "no note is in the graph"
        );
        Ok(())
    }

    #[test]
    fn knowledge_notes_for_symbol_finds_the_note_that_claims_it() -> TestResult {
        let (_dir, knowledge, open) = fixture::workspace()?;
        let answer = knowledge.notes_for_symbol(&open, None)?;
        assert_eq!(answer["reason"], Value::Null, "the symbol is mapped");
        let items = answer["items"].as_array().ok_or("items")?;
        assert_eq!(items.len(), 1, "one note claims `core::open`");
        assert_eq!(items[0]["note"], json!("internal/store.md"));
        assert_eq!(items[0]["target"], json!("core::Store::open"));
        assert_eq!(items[0]["method"], json!("qualified"));
        assert_eq!(items[0]["confidence"], json!("resolved"));
        assert_eq!(items[0]["identity_changed"], json!(false));

        // The other direction of the map's totality: a symbol in the catalog
        // no note claims says so, which is a different answer from a symbol the
        // catalog does not hold.
        let project = ProjectKey::parse("core")?;
        let unclaimed = SymbolRef::new(&project, "src/store.rs#Store::load")?;
        let answer = knowledge.notes_for_symbol(&unclaimed, None)?;
        assert_eq!(answer["reason"], json!("no-claim"));
        assert_eq!(answer["items"], json!([]));

        let missing = SymbolRef::new(&project, "src/store.rs#Nothing")?;
        let answer = knowledge.notes_for_symbol(&missing, None)?;
        assert_eq!(answer["reason"], json!("unknown-symbol"));
        Ok(())
    }

    /// The two vault readers share one vocabulary.
    ///
    /// A project the graph registers with no symbols is a project this
    /// workspace hosts: the `projects` row says so, and a note that claims it
    /// is not a third-party claim. Both readers must index the note - a
    /// vocabulary built from the symbol catalog would refuse it, so one of the
    /// two would answer with an error the other did not.
    #[test]
    fn knowledge_both_vault_readers_share_one_vocabulary() -> TestResult {
        let (dir, knowledge, open) = fixture::workspace()?;
        let ghost = ProjectKey::parse("ghost")?;
        let mut batch = Snapshot::new();
        batch.project(ProjectSpec::new(ghost, "Ghost", "ghost")?);
        Graph::open_in(dir.path())?.write(&batch)?;
        std::fs::write(
            dir.path()
                .join(crate::replen_core::WORKSPACE_MARKER)
                .join("vault")
                .join("internal")
                .join("ghost.md"),
            "---\ntitle: Ghost\nclaims:\n  - \"ghost::Thing::run\"\n---\n\n\
             # Ghost\n\n## Zephyr ghost\n\nThe ghost runs.\n",
        )?;

        // The symbol map indexes the note instead of refusing the claim.
        let answer = knowledge.notes_for_symbol(&open, None)?;
        assert_eq!(answer["reason"], Value::Null, "the symbol map answered");
        let items = answer["items"].as_array().ok_or("items")?;
        assert_eq!(items.len(), 1, "the fixture's note still claims `core`");
        assert_eq!(items[0]["note"], json!("internal/store.md"));

        // The section leg indexes the same note against the same vocabulary.
        let fused = knowledge.context_for_task("zephyr", None)?;
        let ids: Vec<&Value> = fused["items"]
            .as_array()
            .ok_or("items")?
            .iter()
            .map(|item| &item["id"])
            .collect();
        assert!(
            ids.contains(&&json!("note:internal/ghost.md#zephyr-ghost")),
            "the section leg refused a note over a symbol-less project: {ids:?}"
        );
        Ok(())
    }

    #[test]
    fn knowledge_a_workspace_with_no_vault_is_refused_by_name() -> TestResult {
        let (dir, knowledge, open) = fixture::workspace()?;
        std::fs::remove_dir_all(
            dir.path()
                .join(crate::replen_core::WORKSPACE_MARKER)
                .join("vault"),
        )?;
        let envelope = knowledge
            .notes_for_symbol(&open, None)
            .err()
            .ok_or("a workspace with no vault was answered")?;
        assert_eq!(envelope.code, ErrorCode::ToolFailed);
        assert_eq!(envelope.details["error"], json!("no_vault"));
        Ok(())
    }

    #[test]
    fn knowledge_a_negative_budget_is_an_argument_refusal() -> TestResult {
        let (_dir, knowledge, open) = fixture::workspace()?;
        let mut bridge = bridge(&knowledge)?;
        let envelope = bridge
            .call(
                &event(
                    "knowledge.refs",
                    json!({"project": "core", "key": open.key(), "budget_tokens": -1}),
                )?,
                &context()?,
            )
            .err()
            .ok_or("a negative budget was accepted")?;
        assert_eq!(envelope.code, ErrorCode::ToolInvalidArgument);
        assert_eq!(envelope.details["parameter"], json!("budget_tokens"));
        Ok(())
    }
}
