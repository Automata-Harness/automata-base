//! `ai.research`: paper and citation lookup, declared once.
//!
//! Four capabilities. `search` and `citations` ask the live keyless sources and
//! store nothing; `get` reads one work and writes to the local store only when
//! the caller passes `keep: true`; `library` reads that store and never touches
//! the network. Nothing here imports a whole corpus.
//!
//! # Why every capability is `Nondeterministic`
//!
//! A capability that reads mutable world state must not declare itself
//! deterministic: the registry proves a deterministic capability by running it
//! twice and memoizes the answer forever. Every call here reads a network, a
//! clock or a file that a `keep` can change between two calls, so every one is
//! `Nondeterministic` and pays for one handler call per call.
//!
//! # The budget
//!
//! Every list-shaped capability takes `budget_tokens` and returns an envelope.
//! The estimate is four bytes per token, named in the payload as `budget_basis`
//! rather than presented as a tokenizer measurement: this crate ships no
//! tokenizer, and a budget that lies about its basis is worse than an honest
//! approximation. `truncated` says whether the ranked list was cut, and
//! `returned`/`total` say by how much.
//!
//! # The store path
//!
//! [`Research::open`] resolves the store to `<root>/<marker>/research/kept.jsonl` and
//! the HTTP body artifacts to `<root>/<marker>/research/http`. State rather than the
//! derived index: a kept work is a decision, and a cache cleaner that emptied it
//! would lose something the caller asked to keep. The file is created by the
//! first `keep`, never by construction, so a host that only searches leaves no
//! trace.
//!
//! # The MCP adapter
//!
//! [`crate::replen_research::mcp`] renders the same schema table for an external client. It is a
//! projection, not a second surface: there is no handler there and no error code
//! chosen there.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use crate::replen_bridge::{
    Bridge, CapabilitySchema, DeclareError, ErrorEnvelope, NativeHandler, SchemaError, ValueKind,
};
use crate::replen_kernel::capability::{CallContext, Deferral, Determinism};
use crate::replen_net::{AllowRule, Method, NetworkMode, Policy};
use serde_json::{Map, Value, json};

use crate::replen_research::error::ResearchError;
use crate::replen_research::http::NetFetcher;
use crate::replen_research::sources::{
    ARXIV_HOST, CROSSREF_HOST, Direction, MAX_LIMIT, OPENALEX_HOST, Scope, Sources,
};
use crate::replen_research::store::{Store, StoreEntry, StoreReport, store_dir};
use crate::replen_research::work::{Identifier, Work};

/// The namespace half of every capability name.
pub const NAMESPACE: &str = "research";

/// The default `budget_tokens` when a caller does not pass one.
pub const DEFAULT_BUDGET_TOKENS: u64 = 4_000;

/// The default number of items a list capability returns.
pub const DEFAULT_LIMIT: usize = 10;

/// How many characters of an abstract a result item carries.
pub const ITEM_ABSTRACT_CHARS: usize = 1_200;

/// How many characters of an abstract `get` carries.
pub const GET_ABSTRACT_CHARS: usize = 6_000;

/// The deadline one source request is given.
const REQUEST_DEADLINE: Duration = Duration::from_secs(20);

/// The determinism every capability here declares.
const DETERMINISM: Determinism = Determinism::Nondeterministic;

/// The research surface: the sources, and the deliberate store.
#[derive(Clone)]
pub struct Research {
    sources: Sources,
    store: Store,
}

impl Research {
    /// A surface rooted at `root`, with the given network mode.
    ///
    /// The client is built on the first request, so this creates no directory
    /// and opens no socket.
    ///
    /// # Errors
    ///
    /// [`ResearchError::Internal`] when one of the three host rules cannot be
    /// built. The hosts are constants, so a failure is a bug in them.
    pub fn open(root: impl Into<PathBuf>, mode: NetworkMode) -> Result<Self, ResearchError> {
        let root = root.into();
        let policy = Policy::deny_all()
            .allow(host_rule(CROSSREF_HOST)?)
            .allow(host_rule(OPENALEX_HOST)?)
            .allow(host_rule(ARXIV_HOST)?)
            .allow_method(Method::Get)
            .with_deadline(REQUEST_DEADLINE);
        let fetcher = NetFetcher::new(
            policy,
            mode,
            root.clone(),
            root.join(store_dir()).join("http"),
        );
        let store = Store::in_workspace(root);
        Ok(Self {
            sources: Sources::new(Arc::new(fetcher)),
            store,
        })
    }

    /// A surface that declares the namespace and answers nothing.
    ///
    /// The stub generator and its drift test read the schema table and never
    /// call a handler. This constructor makes that explicit: the network mode is
    /// `off`, so a call would be a typed refusal rather than a real request, and
    /// construction writes nothing.
    ///
    /// # Errors
    ///
    /// The same failure [`Research::open`] reports.
    pub fn declared(root: impl Into<PathBuf>) -> Result<Self, ResearchError> {
        Self::open(root, NetworkMode::Off)
    }

    /// Replaces the sources, for a caller with its own transport or window.
    #[must_use]
    pub fn with_sources(mut self, sources: Sources) -> Self {
        self.sources = sources;
        self
    }

    /// Replaces the store, for a caller with its own path or cap.
    #[must_use]
    pub fn with_store(mut self, store: Store) -> Self {
        self.store = store;
        self
    }

    /// The `research.search` payload.
    ///
    /// # Errors
    ///
    /// [`ResearchError::InvalidArgument`] for an empty query or an unknown
    /// scope, and [`ResearchError::Unavailable`] when every selected source
    /// failed.
    pub fn search(
        &self,
        query: &str,
        scope: Option<&str>,
        limit: usize,
        budget: u64,
    ) -> Result<Value, ResearchError> {
        let scope = match scope {
            None => Scope::All,
            Some(text) => Scope::parse(text).ok_or_else(|| ResearchError::InvalidArgument {
                field: "scope",
                detail: format!("`{text}` is not one of all, crossref, openalex, arxiv"),
            })?,
        };
        let limit = limit.clamp(1, MAX_LIMIT);
        let outcome = self.sources.search(query, scope, limit)?;

        let mut envelope = envelope("search", budget);
        envelope.insert("query".to_owned(), Value::String(query.to_owned()));
        envelope.insert("scope".to_owned(), Value::String(scope.as_str().to_owned()));
        envelope.insert(
            "sources_answered".to_owned(),
            Value::Array(
                outcome
                    .answered
                    .iter()
                    .map(|name| Value::String((*name).to_owned()))
                    .collect(),
            ),
        );
        envelope.insert(
            "degraded".to_owned(),
            Value::Array(
                outcome
                    .degraded
                    .iter()
                    .map(|degraded| {
                        json!({
                            "source": degraded.source,
                            "reason": degraded.error.code(),
                            "detail": degraded.error.to_string(),
                        })
                    })
                    .collect(),
            ),
        );
        let total = outcome.works.len();
        let mut pack = Pack::new(budget, total);
        for work in &outcome.works {
            pack.push(work_item(work, ITEM_ABSTRACT_CHARS));
        }
        pack.finish(&mut envelope);
        Ok(Value::Object(envelope))
    }

    /// The `research.get` payload.
    ///
    /// # Errors
    ///
    /// [`ResearchError::InvalidArgument`] for an identifier the parser refuses,
    /// [`ResearchError::NotFound`] when the source has no record, and
    /// [`ResearchError::Unavailable`] when the source cannot be reached.
    pub fn get(&self, id: &str, mode: KeepPolicy, budget: u64) -> Result<Value, ResearchError> {
        let keep = matches!(mode, KeepPolicy::Keep);
        let identifier = Identifier::parse(id)?;
        let work = self.sources.get(&identifier)?;
        let store_report = if keep {
            self.store.keep(&work)?
        } else {
            if let Err(error) = self.store.touch(std::slice::from_ref(&work.id)) {
                // A store that cannot be touched must not fail a successful
                // read: the paper was read, and the memo's timestamp is a
                // convenience.
                eprintln!("replen-research: could not refresh the store timestamp: {error}");
            }
            self.store.report(self.store.entries()?.len())?
        };

        let mut envelope = envelope("get", budget);
        envelope.insert("id".to_owned(), Value::String(work.id.clone()));
        envelope.insert("kept".to_owned(), Value::Bool(keep));
        envelope.insert("citation".to_owned(), Value::String(work.citation()));
        store_fields(&store_report, &mut envelope);
        let mut pack = Pack::new(budget, 1);
        pack.push(work_item(&work, GET_ABSTRACT_CHARS));
        pack.finish(&mut envelope);
        Ok(Value::Object(envelope))
    }

    /// The `research.citations` payload.
    ///
    /// # Errors
    ///
    /// [`ResearchError::InvalidArgument`] for a refused identifier or
    /// direction, [`ResearchError::NotFound`] when the anchor has no `OpenAlex`
    /// record, and [`ResearchError::Unavailable`] when `OpenAlex` cannot be
    /// reached.
    pub fn citations(
        &self,
        id: &str,
        direction: Option<&str>,
        limit: usize,
        budget: u64,
    ) -> Result<Value, ResearchError> {
        let identifier = Identifier::parse(id)?;
        let direction = match direction {
            None => Direction::CitedBy,
            Some(text) => Direction::parse(text).ok_or_else(|| ResearchError::InvalidArgument {
                field: "direction",
                detail: format!("`{text}` is not one of cited_by, references"),
            })?,
        };
        let limit = limit.clamp(1, MAX_LIMIT);
        let outcome = self.sources.citations(&identifier, direction, limit)?;

        let mut envelope = envelope("citations", budget);
        envelope.insert(
            "anchor".to_owned(),
            Value::String(format!("openalex:{}", outcome.anchor)),
        );
        envelope.insert(
            "direction".to_owned(),
            Value::String(direction.as_str().to_owned()),
        );
        envelope.insert("anchor_cited_by".to_owned(), json!(outcome.total));
        let total = outcome.works.len();
        let mut pack = Pack::new(budget, total);
        for work in &outcome.works {
            pack.push(work_item(work, ITEM_ABSTRACT_CHARS));
        }
        pack.finish(&mut envelope);
        Ok(Value::Object(envelope))
    }

    /// The `research.library` payload.
    ///
    /// # Errors
    ///
    /// [`ResearchError::Internal`] when the store cannot be read.
    pub fn library(
        &self,
        query: Option<&str>,
        limit: usize,
        budget: u64,
    ) -> Result<Value, ResearchError> {
        let limit = limit.clamp(1, MAX_LIMIT);
        let (entries, report) = self.store.search(query, limit)?;

        let mut envelope = envelope("library", budget);
        envelope.insert(
            "query".to_owned(),
            match query {
                Some(query) if !query.trim().is_empty() => Value::String(query.to_owned()),
                _ => Value::Null,
            },
        );
        store_fields(&report, &mut envelope);
        let total = entries.len();
        let mut pack = Pack::new(budget, total);
        for entry in &entries {
            pack.push(entry_item(entry, ITEM_ABSTRACT_CHARS));
        }
        pack.finish(&mut envelope);
        Ok(Value::Object(envelope))
    }
}

/// The allowlist rule for one source host.
fn host_rule(host: &str) -> Result<AllowRule, ResearchError> {
    AllowRule::host(host).map_err(|error| ResearchError::Internal {
        detail: format!("the `{host}` allow rule is invalid: {error}"),
    })
}

/// The hand-written prompt for the `ai.research` namespace.
const MODULE_PROMPT: &str = r#"### ai.research
Namespace: ai.research
Available tools: research.search, research.get, research.citations, research.library

Purpose:
  Find papers, read one, walk citations, query kept works.

When to use / when not to use:
  Use search to discover, get for an id, citations for citing/cited works,
  library only for kept works. Get/citations are not for discovery; library is
  offline, not a live corpus.

How to use:
  All take budget_tokens? (default 4000); lists take limit? (1..=50, default 10).
  search(query, scope?): query required; scope all|crossref|openalex|arxiv.
  get(id, keep?): id DOI/DOI URL/arXiv/OpenAlex; keep=true stores it.
  citations(id, direction?): cited_by (default)|references; OpenAlex only.
  library(query?): no query lists recent keeps.
  Example: ai.research.search("sparse compression", scope="arxiv", limit=5)

Good practices:
- Cite returned id and accessed_at, not memory.
- Search first, then get the chosen id; keep only what you reuse.
- Check degraded before trusting a short list.

Bad practices:
- Don't pass a title to get's id; search first.
- Don't use library for discovery; it is offline.
- Don't keep every hit; the store is capped and evicts LRU.

Limits and refusals:
  budget_basis is ~chars/4. Envelope: ok, budget_tokens, budget_basis, returned,
  total, truncated, items; keeps at least one. Items: id, authors, source,
  accessed_at, abstract (1200 chars; 6000 in get). Tool fields: search
  query/scope/sources_answered/degraded; get id/kept/citation/store; citations
  anchor/direction/anchor_cited_by; library query/store. Partial failure
  degrades; all selected failing refuses. keep: 64 MiB default cap, LRU
  eviction; oversized record refused. citations needs an OpenAlex anchor. Empty
  library means nothing matching kept, not nonexistent. details.research_code:
  research-invalid-argument (empty query, unknown scope/direction, malformed
  id), research-not-found, research-unavailable, research-internal.
  Missing/wrong-typed arguments refuse tool.invalid_argument."#;

/// The capability table.
///
/// # Errors
///
/// [`SchemaError`] when one of the constant declarations is not a valid
/// capability: a name that is not `namespace.member`, or a parameter that is not
/// a Python identifier or is declared twice. The declarations are constants, so
/// a failure is a bug in them.
pub fn schemas() -> Result<Vec<CapabilitySchema>, SchemaError> {
    Ok(vec![
        search_schema()?,
        get_schema()?,
        citations_schema()?,
        library_schema()?,
    ])
}

/// The `research.search` schema.
fn search_schema() -> Result<CapabilitySchema, SchemaError> {
    Ok(CapabilitySchema::new(
        "research.search",
        DETERMINISM,
        "Search papers and preprints across Crossref, OpenAlex and arXiv at once.",
    )?
    .deferring(Deferral::Optional)
    .described(
        "All three sources are keyless and public, so this costs nothing and needs no \
         account. Results are merged by round-robin rank and de-duplicated on DOI (arXiv \
         id, then title and year, when there is no DOI), so the same paper from two \
         sources appears once. A source that fails is named in `degraded` with a typed \
         reason and the others still answer; only when every selected source fails is the \
         call a refusal, because an empty list from a dead source must not read as \
         \"nothing was published on this\".\n\n\
         Every item carries the identifier, the authors, the venue, the year, the citation \
         count when the source reports one, and an `accessed_at` timestamp - cite that \
         timestamp with the identifier, never a remembered detail. Nothing is stored.\n\n\
         Not for one known paper: `research.get` takes an identifier and returns the \
         source's current record.",
    )
    .parameter("query", ValueKind::String, "What to look for, in words.")?
    .optional_parameter(
        "scope",
        ValueKind::String,
        "Which sources to ask: `all` (the default), `crossref`, `openalex` or `arxiv`.",
    )?
    .optional_parameter(
        "limit",
        ValueKind::Integer,
        "How many works to return, 1..=50 (default 10).",
    )?
    .optional_parameter(
        "budget_tokens",
        ValueKind::Integer,
        "The context budget for the result, in tokens (default 4000).",
    )?
    .returns(
        "dict",
        "`query`, `scope`, `sources_answered`, `degraded`, and the bounded `items`.",
    ))
}

/// The `research.get` schema.
fn get_schema() -> Result<CapabilitySchema, SchemaError> {
    Ok(CapabilitySchema::new(
        "research.get",
        DETERMINISM,
        "Read one work by identifier, optionally keeping it in the local store.",
    )?
    .deferring(Deferral::Optional)
    .described(
        "`id` accepts a bare or prefixed DOI, an arXiv id with or without its version, an \
         OpenAlex id, or an `https://doi.org/` URL. The answer is the source's current \
         record, with the abstract bounded to `budget_tokens`, and a one-line `citation`.\n\n\
         `keep: true` writes the work to the local store, which is the only way anything is \
         ever stored and the only reason `library` has content. Keeping is a decision to \
         remember a paper; it is a couple of kilobytes, and the store evicts the \
         least-recently-used record when it reaches its cap.\n\n\
         Not for discovery: `research.search` takes words and returns a ranked list, \
         while this answers only for an identifier you already have.",
    )
    .parameter(
        "id",
        ValueKind::String,
        "`10.1145/...`, `doi:...`, `2405.13364`, `arxiv:...`, `W2038763636` or a DOI URL.",
    )?
    .optional_parameter(
        "keep",
        ValueKind::Boolean,
        "Keep this work in the local store, so `library` can find it offline.",
    )?
    .optional_parameter(
        "budget_tokens",
        ValueKind::Integer,
        "The context budget for the result, in tokens (default 4000).",
    )?
    .returns(
        "dict",
        "`id`, `kept`, `citation`, the `store` report and the bounded `items`.",
    ))
}

/// The `research.citations` schema.
fn citations_schema() -> Result<CapabilitySchema, SchemaError> {
    Ok(CapabilitySchema::new(
        "research.citations",
        DETERMINISM,
        "Walk the citation graph around one work.",
    )?
    .deferring(Deferral::Optional)
    .described(
        "`direction: \"cited_by\"` (the default) lists works that cite the anchor, ranked by \
         citation count; `direction: \"references\"` lists what the anchor itself cites, in \
         the anchor's own reference order. The walk is resolved through OpenAlex, so the \
         anchor must have an OpenAlex record; a DOI or arXiv id is resolved to one first \
         and `anchor` reports the id that was used. A source that fails is a refusal, not \
         an empty list.\n\n\
         Not for the paper's own metadata: `research.get` returns the record this walk \
         only anchors on.",
    )
    .parameter(
        "id",
        ValueKind::String,
        "The work to walk from: a DOI, arXiv id, or OpenAlex id.",
    )?
    .optional_parameter(
        "direction",
        ValueKind::String,
        "`cited_by` (the default: who cites this) or `references` (what this cites).",
    )?
    .optional_parameter(
        "limit",
        ValueKind::Integer,
        "How many works to return, 1..=50 (default 10).",
    )?
    .optional_parameter(
        "budget_tokens",
        ValueKind::Integer,
        "The context budget for the result, in tokens (default 4000).",
    )?
    .returns(
        "dict",
        "`anchor`, `direction`, `anchor_cited_by` and the bounded `items`.",
    ))
}

/// The `research.library` schema.
fn library_schema() -> Result<CapabilitySchema, SchemaError> {
    Ok(CapabilitySchema::new(
        "research.library",
        DETERMINISM,
        "Search what this workspace deliberately kept, with no network access.",
    )?
    .described(
        "This is the opposite of a corpus search: it answers only over works a caller asked \
         to keep, so an empty result means \"you have not kept anything matching\", never \
         \"no such paper exists\". Use `search` for discovery. The report names the store \
         path, how many records it holds, its size, its cap, and how many records the last \
         write evicted.\n\n\
         Not for discovery: `research.search` asks the live sources, while this answers \
         only over what was deliberately kept.",
    )
    .optional_parameter(
        "query",
        ValueKind::String,
        "Words to match against what is kept. Omit to list the most recently used.",
    )?
    .optional_parameter(
        "limit",
        ValueKind::Integer,
        "How many works to return, 1..=50 (default 10).",
    )?
    .optional_parameter(
        "budget_tokens",
        ValueKind::Integer,
        "The context budget for the result, in tokens (default 4000).",
    )?
    .returns(
        "dict",
        "`query`, the `store` report and the bounded `items`.",
    ))
}

/// Whether a get call stores the work or only refreshes its timestamp.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KeepPolicy {
    /// Keep the work in the local library.
    Keep,
    /// Read and touch the record without keeping it.
    Refresh,
}

/// Declare every `research.*` capability on `bridge`, answered by `research`.
///
/// # Errors
///
/// [`DeclareError`] when a schema is refused by the bridge or a declared name
/// has no handler in this table.
pub fn declare(bridge: &mut Bridge, research: &Research) -> Result<(), DeclareError> {
    for schema in schemas()? {
        let name = schema.name.clone();
        let handler = handler(&name, research.clone()).ok_or_else(|| {
            DeclareError::Schema(SchemaError::Parameter {
                name: name.clone(),
                reason: "has a schema and no handler".to_owned(),
            })
        })?;
        bridge.declare(schema, handler)?;
    }
    bridge.declare_namespace_prompt("research", MODULE_PROMPT)?;
    Ok(())
}

/// The handler that answers one capability name.
fn handler(name: &str, research: Research) -> Option<NativeHandler> {
    Some(match name {
        "research.search" => Box::new(move |arguments: &Value, context: &CallContext| {
            unexpired(context)?;
            let query = text(arguments, "query")?;
            let scope = optional_text(arguments, "scope")?;
            let limit = limit(arguments)?;
            let budget = budget(arguments)?;
            research
                .search(query, scope, limit, budget)
                .map_err(|error| error.to_envelope())
        }),
        "research.get" => Box::new(move |arguments: &Value, context: &CallContext| {
            unexpired(context)?;
            let id = text(arguments, "id")?;
            let keep = optional_flag(arguments, "keep")?.unwrap_or(false);
            let mode = if keep {
                KeepPolicy::Keep
            } else {
                KeepPolicy::Refresh
            };
            let budget = budget(arguments)?;
            research
                .get(id, mode, budget)
                .map_err(|error| error.to_envelope())
        }),
        "research.citations" => Box::new(move |arguments: &Value, context: &CallContext| {
            unexpired(context)?;
            let id = text(arguments, "id")?;
            let direction = optional_text(arguments, "direction")?;
            let limit = limit(arguments)?;
            let budget = budget(arguments)?;
            research
                .citations(id, direction, limit, budget)
                .map_err(|error| error.to_envelope())
        }),
        "research.library" => Box::new(move |arguments: &Value, context: &CallContext| {
            unexpired(context)?;
            let query = optional_text(arguments, "query")?;
            let limit = limit(arguments)?;
            let budget = budget(arguments)?;
            research
                .library(query, limit, budget)
                .map_err(|error| error.to_envelope())
        }),
        _ => return None,
    })
}

/// The cell's deadline, checked before a handler starts work.
fn unexpired(context: &CallContext) -> Result<(), ErrorEnvelope> {
    if context.expired() {
        return Err(ErrorEnvelope::new(
            crate::replen_bridge::ErrorCode::KernelTimeout,
            "the call did not finish within the cell's deadline".to_owned(),
            json!({"capability": NAMESPACE}),
            "",
        ));
    }
    Ok(())
}

/// The envelope common to every successful result.
fn envelope(tool: &str, budget_tokens: u64) -> Map<String, Value> {
    let mut map = Map::new();
    map.insert("ok".to_owned(), Value::Bool(true));
    map.insert("tool".to_owned(), Value::String(tool.to_owned()));
    map.insert("budget_tokens".to_owned(), Value::from(budget_tokens));
    map.insert(
        "budget_basis".to_owned(),
        Value::String("~chars/4; this crate ships no tokenizer".to_owned()),
    );
    map
}

/// Packs items into a byte budget, reporting the truncation envelope.
struct Pack {
    budget_bytes: usize,
    used: usize,
    total: usize,
    items: Vec<Value>,
}

impl Pack {
    fn new(budget_tokens: u64, total: usize) -> Self {
        Self {
            budget_bytes: usize::try_from(budget_tokens.saturating_mul(4)).unwrap_or(usize::MAX),
            used: 0,
            total,
            items: Vec::new(),
        }
    }

    /// Adds one item when it fits; once one does not, the rest are dropped as
    /// well so the result is always a prefix of the ranked list.
    fn push(&mut self, item: Value) {
        if self.items.len() < self.total {
            let size = serde_json::to_string(&item).map_or(0, |text| text.len() + 1);
            if self.used + size <= self.budget_bytes || self.items.is_empty() {
                self.used += size;
                self.items.push(item);
            }
        }
    }

    fn finish(self, envelope: &mut Map<String, Value>) {
        envelope.insert("returned".to_owned(), Value::from(self.items.len()));
        envelope.insert("total".to_owned(), Value::from(self.total));
        envelope.insert(
            "truncated".to_owned(),
            Value::Bool(self.items.len() < self.total),
        );
        envelope.insert("items".to_owned(), Value::Array(self.items));
    }
}

/// Truncates to a character count, reporting whether it did.
fn truncate_chars(text: &str, max: usize) -> (String, bool) {
    match text.char_indices().nth(max) {
        Some((index, _)) => (format!("{}…", &text[..index]), true),
        None => (text.to_owned(), false),
    }
}

/// One work as a payload item, with the abstract bounded.
fn work_item(work: &Work, abstract_chars: usize) -> Value {
    let mut value = serde_json::to_value(work).unwrap_or_else(|_| json!({}));
    if let Some(map) = value.as_object_mut()
        && let Some(Value::String(text)) = map.remove("abstract_text")
    {
        let (shown, truncated) = truncate_chars(&text, abstract_chars);
        map.insert("abstract".to_owned(), Value::String(shown));
        if truncated {
            map.insert("abstract_truncated".to_owned(), Value::Bool(true));
        }
    }
    value
}

/// One stored entry as a payload item.
fn entry_item(entry: &StoreEntry, abstract_chars: usize) -> Value {
    let mut value = work_item(&entry.work, abstract_chars);
    if let Some(map) = value.as_object_mut() {
        map.insert("kept_at".to_owned(), Value::String(entry.kept_at.clone()));
        map.insert(
            "last_used".to_owned(),
            Value::String(entry.last_used.clone()),
        );
    }
    value
}

/// Renders the store's state into an envelope.
fn store_fields(report: &StoreReport, envelope: &mut Map<String, Value>) {
    envelope.insert(
        "store".to_owned(),
        json!({
            "path": report.path,
            "kept": report.kept,
            "bytes": report.bytes,
            "cap_bytes": report.cap_bytes,
            "evicted": report.evicted,
        }),
    );
}

/// A required string argument.
fn text<'a>(arguments: &'a Value, name: &str) -> Result<&'a str, ErrorEnvelope> {
    arguments
        .get(name)
        .and_then(Value::as_str)
        .ok_or_else(|| argument(name, "it is required and must be a string"))
}

/// An optional string argument; `null` and an absent key are both "not supplied".
fn optional_text<'a>(arguments: &'a Value, name: &str) -> Result<Option<&'a str>, ErrorEnvelope> {
    match arguments.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_str()
            .map(Some)
            .ok_or_else(|| argument(name, "it must be a string when it is supplied")),
    }
}

/// An optional non-negative integer argument.
fn optional_integer(arguments: &Value, name: &str) -> Result<Option<u64>, ErrorEnvelope> {
    match arguments.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value.as_u64().map(Some).ok_or_else(|| {
            argument(
                name,
                "it must be a non-negative integer when it is supplied",
            )
        }),
    }
}

/// An optional boolean argument.
fn optional_flag(arguments: &Value, name: &str) -> Result<Option<bool>, ErrorEnvelope> {
    match arguments.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_bool()
            .map(Some)
            .ok_or_else(|| argument(name, "it must be a boolean when it is supplied")),
    }
}

/// The number of items a list capability returns, clamped to what it may ask for.
fn limit(arguments: &Value) -> Result<usize, ErrorEnvelope> {
    Ok(
        optional_integer(arguments, "limit")?.map_or(DEFAULT_LIMIT, |value| {
            usize::try_from(value)
                .unwrap_or(MAX_LIMIT)
                .clamp(1, MAX_LIMIT)
        }),
    )
}

/// The context budget, in tokens.
fn budget(arguments: &Value) -> Result<u64, ErrorEnvelope> {
    Ok(optional_integer(arguments, "budget_tokens")?.unwrap_or(DEFAULT_BUDGET_TOKENS))
}

/// A refused argument, naming the parameter.
fn argument(parameter: &str, reason: &str) -> ErrorEnvelope {
    ErrorEnvelope::new(
        crate::replen_bridge::ErrorCode::ToolInvalidArgument,
        format!("`{parameter}` is refused: {reason}"),
        json!({"parameter": parameter, "reason": reason}),
        "",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replen_research::http::Answer;
    use crate::replen_research::http::Fetcher;
    use crate::replen_testkit::TempDir;
    use std::sync::Mutex;

    const CROSSREF_SEARCH: &str = r#"{"message":{"items":[
      {"DOI":"10.1145/x","title":["Two-layer sparse compression"],
       "author":[{"given":"Ladis","family":"Kavan"}],"container-title":["TOG"],
       "issued":{"date-parts":[[2012]]},"type":"journal-article",
       "abstract":"<jats:p>We present a method.</jats:p>",
       "is-referenced-by-count":18,"URL":"https://doi.org/10.1145/x"}
    ]}}"#;

    const CROSSREF_SINGLE: &str = r#"{"message":{
      "DOI":"10.1145/x","title":["Two-layer sparse compression"],
      "author":[{"given":"Ladis","family":"Kavan"}],"container-title":["TOG"],
      "issued":{"date-parts":[[2012]]},"type":"journal-article",
      "abstract":"<jats:p>We present a method.</jats:p>",
      "is-referenced-by-count":18,"URL":"https://doi.org/10.1145/x"
    }}"#;

    #[derive(Debug)]
    struct Canned {
        routes: Vec<(String, u16, String)>,
        seen: Mutex<Vec<String>>,
    }

    impl Canned {
        fn new() -> Self {
            Self {
                routes: Vec::new(),
                seen: Mutex::new(Vec::new()),
            }
        }

        fn route(mut self, needle: &str, status: u16, body: &str) -> Self {
            self.routes
                .push((needle.to_owned(), status, body.to_owned()));
            self
        }
    }

    impl Fetcher for Canned {
        fn get(&self, url: &str, _accept: &str) -> Result<Answer, ResearchError> {
            if let Ok(mut seen) = self.seen.lock() {
                seen.push(url.to_owned());
            }
            for (needle, status, body) in &self.routes {
                if url.contains(needle) {
                    return Ok(Answer {
                        status: *status,
                        body: body.clone(),
                    });
                }
            }
            Err(ResearchError::Unavailable {
                source: url.to_owned(),
                detail: "no canned route matches this URL".to_owned(),
            })
        }
    }

    fn research(dir: &TempDir) -> Result<Research, Box<dyn std::error::Error>> {
        let fetcher = Canned::new()
            .route("query.bibliographic", 200, CROSSREF_SEARCH)
            .route("/works/", 200, CROSSREF_SINGLE);
        Ok(Research::declared(dir.path())?
            .with_sources(Sources::new(Arc::new(fetcher)))
            .with_store(Store::at(dir.path(), dir.join("kept.jsonl"))))
    }

    #[test]
    fn search_returns_an_envelope_with_the_sources_that_answered()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = TempDir::new("research-tools-search")?;
        let research = research(&dir)?;
        let payload =
            research.search("order independent transparency", Some("crossref"), 5, 4_000)?;
        assert_eq!(payload["ok"], Value::Bool(true));
        assert_eq!(payload["returned"], Value::from(1));
        assert_eq!(payload["truncated"], Value::Bool(false));
        assert_eq!(payload["sources_answered"][0], "crossref");
        assert!(
            payload["budget_basis"]
                .as_str()
                .unwrap_or_default()
                .contains("no tokenizer")
        );
        assert_eq!(payload["items"][0]["abstract"], "We present a method.");
        Ok(())
    }

    /// The feed a search returns when one entry names no identifier.
    ///
    /// Crossref answers with a title and nothing else for the second item: no
    /// DOI, no arXiv id, no `OpenAlex` id. It is not a result, because there is
    /// nothing to cite and nothing to fetch it again by.
    const CROSSREF_MIXED: &str = r#"{"message":{"items":[
      {"DOI":"10.1145/x","title":["Two-layer sparse compression"],
       "author":[{"given":"Ladis","family":"Kavan"}],"issued":{"date-parts":[[2012]]},
       "abstract":"<jats:p>We present a method.</jats:p>"},
      {"title":["A paper that names no identifier"],"author":[{"given":"A","family":"B"}]}
    ]}}"#;

    #[test]
    fn a_finding_cites_its_identifiers_and_access_times() -> Result<(), Box<dyn std::error::Error>>
    {
        // The pair a plan's finding copies out of this payload: `id` and
        // `accessed_at`. A plan cites both or it cites a memory, so every item
        // carries both - and an entry with no identifier is dropped rather than
        // returned with an empty `id` a finding could copy.
        let dir = TempDir::new("research-tools-cites")?;
        let fetcher = Canned::new()
            .route("query.bibliographic", 200, CROSSREF_MIXED)
            .route("/works/", 200, CROSSREF_SINGLE);
        let research = Research::declared(dir.path())?
            .with_sources(Sources::new(Arc::new(fetcher)))
            .with_store(Store::at(dir.path(), dir.join("kept.jsonl")));
        let payload = research.search(
            "order independent transparency",
            Some("crossref"),
            10,
            4_000,
        )?;
        let items = payload["items"]
            .as_array()
            .ok_or("the payload carries no items")?;
        assert_eq!(
            items.len(),
            1,
            "the entry with no identifier was returned: {payload}"
        );
        for item in items {
            let id = item["id"].as_str().ok_or("an item with no `id`")?;
            assert_eq!(id, "doi:10.1145/x", "the id is not the canonical form");
            let accessed = item["accessed_at"]
                .as_str()
                .ok_or("an item with no `accessed_at`")?;
            assert_eq!(
                accessed.len(),
                20,
                "`{accessed}` is not an RFC 3339 instant"
            );
            assert!(
                accessed.ends_with('Z') && accessed.as_bytes().get(10) == Some(&b'T'),
                "`{accessed}` is not `YYYY-MM-DDTHH:MM:SSZ`"
            );
        }

        // `get` answers with the same pair, so a finding read from one work
        // cites it exactly as a search would have.
        let read = research.get("doi:10.1145/x", KeepPolicy::Refresh, 4_000)?;
        let read_item = &read["items"][0];
        assert_eq!(read_item["id"], "doi:10.1145/x");
        assert_eq!(
            read_item["accessed_at"].as_str().map(str::len),
            Some(20),
            "the read record lost its access instant"
        );
        Ok(())
    }

    #[test]
    fn an_unknown_scope_is_refused_rather_than_defaulted() -> Result<(), Box<dyn std::error::Error>>
    {
        let dir = TempDir::new("research-tools-scope")?;
        let research = research(&dir)?;
        let error = research
            .search("x", Some("scopus"), 5, 4_000)
            .err()
            .ok_or("scopus must be refused")?;
        assert_eq!(error.code(), "research-invalid-argument");
        Ok(())
    }

    #[test]
    fn a_small_budget_still_keeps_the_first_item() -> Result<(), Box<dyn std::error::Error>> {
        let dir = TempDir::new("research-tools-budget")?;
        let research = research(&dir)?;
        let payload = research.search("x", Some("crossref"), 10, 1)?;
        assert_eq!(payload["returned"], Value::from(1));
        assert_eq!(payload["truncated"], Value::Bool(false));
        Ok(())
    }

    #[test]
    fn get_keeps_a_work_only_when_asked() -> Result<(), Box<dyn std::error::Error>> {
        let dir = TempDir::new("research-tools-keep")?;
        let research = research(&dir)?;
        let read = research.get("doi:10.1145/x", KeepPolicy::Refresh, 4_000)?;
        assert_eq!(read["kept"], Value::Bool(false));
        assert_eq!(read["store"]["kept"], Value::from(0));
        assert!(
            read["citation"]
                .as_str()
                .unwrap_or_default()
                .contains("doi:10.1145/x")
        );

        let kept = research.get("10.1145/x", KeepPolicy::Keep, 4_000)?;
        assert_eq!(kept["kept"], Value::Bool(true));
        assert_eq!(kept["store"]["kept"], Value::from(1));

        let library = research.library(Some("sparse"), 10, 4_000)?;
        assert_eq!(library["returned"], Value::from(1));
        assert_eq!(library["items"][0]["id"], "doi:10.1145/x");
        Ok(())
    }

    #[test]
    fn the_store_grows_only_on_an_explicit_keep() -> Result<(), Box<dyn std::error::Error>> {
        let dir = TempDir::new("research-tools-grow")?;
        let research = research(&dir)?;
        for _ in 0..3 {
            research.get("doi:10.1145/x", KeepPolicy::Refresh, 4_000)?;
            research.search("x", Some("crossref"), 5, 4_000)?;
        }
        let library = research.library(None, 10, 4_000)?;
        assert_eq!(library["store"]["kept"], Value::from(0));
        assert_eq!(library["returned"], Value::from(0));
        research.get("doi:10.1145/x", KeepPolicy::Keep, 4_000)?;
        let library = research.library(None, 10, 4_000)?;
        assert_eq!(library["store"]["kept"], Value::from(1));
        Ok(())
    }

    #[test]
    fn library_with_nothing_kept_is_empty_and_says_so() -> Result<(), Box<dyn std::error::Error>> {
        let dir = TempDir::new("research-tools-empty")?;
        let research = research(&dir)?;
        let payload = research.library(None, 10, 4_000)?;
        assert_eq!(payload["returned"], Value::from(0));
        assert_eq!(payload["store"]["kept"], Value::from(0));
        Ok(())
    }

    #[test]
    fn a_malformed_identifier_is_an_argument_error_not_a_search()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = TempDir::new("research-tools-badid")?;
        let research = research(&dir)?;
        let error = research
            .get("two-layer sparse compression", KeepPolicy::Refresh, 4_000)
            .err()
            .ok_or("a title must be refused")?;
        assert_eq!(error.code(), "research-invalid-argument");
        Ok(())
    }

    /// The feed the arXiv API answers for an id it cannot parse: a `200` Atom
    /// feed whose only entry is an error, not a paper.
    const ARXIV_ERROR_FEED: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
    <feed xmlns="http://www.w3.org/2005/Atom">
      <title type="html">ArXiv Query: search_query=&amp;id_list=not-an-id&amp;start=0&amp;max_results=10</title>
      <id>http://arxiv.org/api/errors#incorrect_id_format_for_not-an-id</id>
      <opensearch:totalResults xmlns:opensearch="http://a9.com/-/spec/opensearch/1.1/">0</opensearch:totalResults>
      <entry>
        <id>http://arxiv.org/api/errors#incorrect_id_format_for_not-an-id</id>
        <title>Error</title>
        <summary>incorrect id format for not-an-id</summary>
      </entry>
    </feed>"#;

    #[test]
    fn an_arxiv_error_answer_never_reaches_the_store() -> Result<(), Box<dyn std::error::Error>> {
        // The model-facing path the class was reported through: `get` on an id
        // the API cannot parse. Its error entry was projected as a work, so a
        // `keep: true` call wrote a record no source published into the store.
        let dir = TempDir::new("research-tools-arxiv-error")?;
        let fetcher = Canned::new().route("export.arxiv.org", 200, ARXIV_ERROR_FEED);
        let research = Research::declared(dir.path())?
            .with_sources(Sources::new(Arc::new(fetcher)))
            .with_store(Store::at(dir.path(), dir.join("kept.jsonl")));
        let error = research
            .get("arxiv:not-an-id", KeepPolicy::Keep, 4_000)
            .err()
            .ok_or("an error entry must not answer as a work")?;
        assert_eq!(error.code(), "research-not-found", "{error}");
        let library = research.library(None, 10, 4_000)?;
        assert_eq!(
            library["store"]["kept"],
            Value::from(0),
            "the fabricated record was kept"
        );
        assert_eq!(library["returned"], Value::from(0));
        Ok(())
    }

    #[test]
    fn a_prefix_with_nothing_behind_it_never_reaches_a_source()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = TempDir::new("research-tools-emptyid")?;
        let research = research(&dir)?;
        for raw in ["doi:", "arxiv:", "openalex:"] {
            let error = research
                .get(raw, KeepPolicy::Refresh, 4_000)
                .err()
                .ok_or("a bare prefix must be refused before any request")?;
            assert_eq!(error.code(), "research-invalid-argument", "{raw}");
        }
        Ok(())
    }

    #[test]
    fn the_namespace_declares_four_capabilities() -> Result<(), Box<dyn std::error::Error>> {
        let names: Vec<String> = schemas()?
            .iter()
            .map(|schema| schema.name.clone())
            .collect();
        assert_eq!(
            names,
            vec![
                "research.search",
                "research.get",
                "research.citations",
                "research.library",
            ]
        );
        Ok(())
    }

    #[test]
    fn declaring_the_namespace_refuses_no_schema() -> Result<(), Box<dyn std::error::Error>> {
        let dir = TempDir::new("research-tools-declare")?;
        let research = research(&dir)?;
        let mut bridge = Bridge::new()?;
        declare(&mut bridge, &research)?;
        assert_eq!(
            bridge
                .schemas()
                .filter(|schema| schema.namespace() == NAMESPACE)
                .count(),
            4
        );
        Ok(())
    }
}
