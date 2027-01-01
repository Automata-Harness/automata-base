//! The capabilities the bridge declares by default.
//!
//! Four: `capability.list` and `capability.describe` describe the capability
//! surface, `error.catalog` describes the closed set of refusal codes, and
//! `labels.suggest` routes a prompt to the graph terms a model may choose from.
//!
//! They are not all answered the same way. `capability.list` and
//! `capability.describe` are answered from the schema table, which is why a
//! capability declared after a listing appears in the next one. `error.catalog`
//! is answered from the compiled code catalogue in `replen-errors`, not from the
//! table. `labels.suggest` is a native handler over the router this crate wires
//! to `replen-labels`.
//!
//! # Why the first two belong here
//!
//! Every other namespace belongs to a crate that owns a subsystem - `ai.fs` to
//! `replen-tools` (`R2.5`), `ai.git` to `R2.6` - and the surface itself has no
//! other owner. `capability.list` and `capability.describe` are about the
//! capability surface rather than about the workspace, so this crate is where
//! they live.
//!
//! # Why `error.catalog` is declared here
//!
//! It is the same kind of answer as `capability.list`: a description of the
//! host's own surface rather than of the workspace. The taxonomy and the
//! catalogue live in `replen-errors`, which `R2.10` owns; this crate declares the
//! capability that reads them, so the assembled bridge keeps one declaration
//! table.
//!
//! # Why `labels.suggest` is declared here, against that rule
//!
//! The rule is that the crate owning the subsystem declares the capability, and
//! `replen-labels` owns the router. The one thing it does not own is the default
//! assembly: `Bridge::new` is what the host starts from and what
//! `examples/generate_stubs.rs` reads, so a capability declared only by a
//! builder another crate calls would have no generated stub. The Python package
//! would then have no way to install the namespace - `install()` builds
//! `ai.labels` from `_stubs.NAMESPACES`, and a hand-written module is never
//! consulted - and the host would answer `labels.suggest` with `tool.unknown`.
//!
//! So the schema and the thin adapter live here, the router and the pinned
//! model stay in `replen-labels` and `replen-embed`, and the dependency points from
//! this crate to them. When the daemon assembles a per-workspace bridge, a
//! workspace registry arrives the same way: by being handed to a builder. This
//! default stays the registry the build ships, which is what a host with no
//! workspace handle can honestly offer.
//!
//! # The one namespace this crate does not own
//!
//! `ai.knowledge` is `replen-knowledge`'s. That crate owns the ten schemas, the ten
//! handlers and the workspace they read, and it declares them with its own
//! `tools::declare` on a bridge that has one. The declaration cannot live in
//! [`crate::replen_bridge::bridge::Bridge::new`]: `replen-knowledge` already depends on this
//! crate for [`NativeHandler`], so a normal dependency here would be a cycle,
//! and a copy of the ten schemas in this file would be the second declaration
//! [`crate::replen_bridge::schema`] exists to prevent.
//!
//! The consequence is about where the stub table comes from, not about whether
//! the capability exists. The Python modules are generated from a bridge, and
//! `install()` reads `_stubs.NAMESPACES`, so a namespace with no generated
//! module cannot be installed and a cell cannot reach it. [`stub_bridge`] is the
//! composition: the default table, plus a closure that declares the namespaces
//! another crate owns. `examples/generate_stubs.rs` and `tests/stub_drift.rs`
//! both call it, so the committed stub and the schema it is compared with come
//! from one table rather than two, and a host that has a workspace passes the
//! same closure the workspace's `Knowledge`.
//!
//! # The four questions `K3.10` left open
//!
//! Each is answered where the code that decides it lives, and none is deferred:
//!
//! - **Per-item freshness is `V4.5`'s, and it landed.** `crate::replen_knowledge::fusion`
//!   reads the compiled coverage rows, tags every item `fresh`, `uncovered` or
//!   `stale:*` with the claims behind it, and halves a stale item's score, so
//!   freshness changes the order and not only a label. Both fused capabilities
//!   return that, and `index_status` remains the answer about the graph itself.
//! - **`ai.knowledge` declares no `reindex`.** `replen-knowledge` reads the derived
//!   graph and never writes it: the pipeline is `replen-index`, and `index_status`
//!   names it in `rebuild`. A `reindex` here would be a second indexing
//!   pipeline or `Graph::rebuild`, which empties the symbol half
//!   `replen-knowledge` cannot restore.
//! - **A budget of zero reports no usable minimum.** The caller asked for
//!   nothing, so `minimum` is null and `budget_too_small` is false even when
//!   `truncated` is true: a raise nobody wanted is not a raise, and inventing
//!   one would be the host arguing with the call.
//! - **`replen-mcp` does not grow shared protocol types first.** The tool list is
//!   a projection of the one schema table and `tools/call` goes through
//!   [`crate::replen_bridge::bridge::Bridge::call`]; `replen-mcp` keeps the frame. A type there
//!   describing the same shape would be a third declaration of it beside the
//!   Rust schema and the generated Python one.
//!
//! # They are ordinary capabilities
//!
//! Each is declared with a determinism, run through the registry twice on first
//! use, memoized on agreement. That is not ceremony. A catalog that answered
//! differently on two identical calls would be a catalog a model cannot plan
//! against, and the cheapest way to say so is to declare it deterministic and
//! let the registry prove it.
//!
//! # Why the catalog may declare itself deterministic
//!
//! `capability.list` reads the schema table, and the table changes:
//! [`crate::replen_bridge::bridge::Bridge`] exists so a capability can be declared after the
//! surface is published. World state that moves is what makes a deterministic
//! declaration a lie
//! (`crate::replen_bridge::schema` states the rule), so the question is whether the table is
//! world state. It is not: it is the host's own declaration, it moves only
//! through `declare`, and the registry keys its memo on the table's declaration
//! generation. So the two facts hold together - the catalog is a function of the
//! table, and the memo is dropped when the table changes - and a capability
//! declared after a listing appears in the next one. Declaring it
//! `Nondeterministic` instead would have been the other honest answer, and it is
//! the wrong one: it would withdraw a claim the capability does keep, and it
//! would hide the memo bug rather than fix it.
//!
//! `labels.suggest` may declare itself deterministic for the same reason the
//! router does: the registry it indexes is fixed when this build was made, the
//! embedding model is pinned and pure, and no argument names a file, a clock or
//! a provider. Usage counts - the one signal that would be world state - are not
//! consulted yet, and the result says so rather than reporting a zero.
//!
//! # Why they are enough to test the seam
//!
//! A capability surface with no capability is a surface nobody can check. These
//! four exercise every part of the route - the schema, the stub generator, the
//! argument check, the registry's two runs, the memo, the typed error - and
//! `labels.suggest` does it against the real registry and the real pinned model
//! rather than a stand-in. The native tools arrive in `R2.5` and `R2.6`, and
//! they arrive by being declared in `Bridge::declare` with a handler, which is
//! the same route these take.

use std::sync::OnceLock;

use crate::replen_core::WORKSPACE_MARKER;
use crate::replen_embed::LocalEmbedder;
use crate::replen_kernel::capability::{CallContext, Determinism};
use crate::replen_labels::{
    Candidate, Router, RouterConfig, RouterError, Thresholds, Usage, format,
};
use serde_json::{Value, json};

use crate::replen_bridge::bridge::{Bridge, DeclareError, Handler, NativeHandler};
use crate::replen_bridge::error::{ErrorCode, ErrorEnvelope};
use crate::replen_bridge::schema::{CapabilitySchema, SchemaError, ValueKind};

/// The four schemas and the handler each one is answered by.
pub(crate) fn declared() -> Result<Vec<(CapabilitySchema, Handler)>, DeclareError> {
    Ok(vec![
        (list()?, Handler::DescriptorTable),
        (describe()?, Handler::Describe),
        (catalog()?, Handler::ErrorCatalog),
        (suggest()?, Handler::Native(suggest_handler())),
    ])
}

/// The hand-written prompts for the namespaces this crate declares.
pub(crate) const fn prompts() -> [(&'static str, &'static str); 3] {
    [
        ("capability", CAPABILITY_PROMPT),
        ("error", ERROR_PROMPT),
        ("labels", LABELS_PROMPT),
    ]
}

const CAPABILITY_PROMPT: &str = r#"### ai.capability
Namespace: ai.capability
Available tools: list, describe

Purpose:
  Discover the declared capabilities and read one capability's full contract.

When to use / when not to use:
  Use list() before calling a capability not used in this session, and
  describe(name=...) before an unfamiliar call for its arguments and result
  shape. Do not use list() for one capability's arguments; use describe. Not
  for refusal codes: use ai.error.catalog instead.

How to use:
  list() takes no arguments and returns count and capabilities sorted by name;
  entries carry name (e.g. capability.list), determinism, deferral, cancellable
  and summary.
  describe(name="labels.suggest") takes the required catalog name without the
  ai. prefix and returns those fields plus docstring, parameters, returns and
  returns_doc; parameters carry name, annotation, required and description.
  deferral is never, optional or always; background=True is only for optional
  or always and returns a job handle whose wait() returns the value later;
  cancellable says whether a job can be stopped.
  Pass arguments by keyword.

Good practices:
- Call list() first, then describe(name=...) for unfamiliar calls.
- Pass the catalog string from list() to describe; do not add ai.
- Call list() again after a declaration; it is not stale.

Bad practices:
- Do not guess a capability name or call from memory; check list().
- Do not call describe(name="ai.capability.list"); use "capability.list".
- Do not cache list() across declarations.

Limits and refusals:
- describe requires name as a string; missing, extra or wrongly typed arguments
  return tool.invalid_argument naming the parameter.
- An unknown name returns tool.unknown; details carry declared, the names
  consulted.
- Both run in the cell (deferral never, not cancellable); background=True
  returns tool.invalid_argument; a missed deadline returns kernel.timeout."#;

const ERROR_PROMPT: &str = r#"### ai.error
Namespace: ai.error
Available tools: catalog

Purpose:
  Read the closed set of refusal codes and what each code means: its class,
  category, retryability, hint and next actions.

When to use / when not to use:
  Use catalog() after a refusal when the code and its one-sentence message are
  not enough, or to list every code and category. Use
  catalog(code="tool.invalid_argument") for one code's full entry. Do not use
  it for a capability's arguments; use ai.capability.describe instead. Not for
  workspace data or success-path results.

How to use:
  ai.error.catalog() takes no argument and returns count, categories and codes;
  each entry carries code, class, category and retryable.
  ai.error.catalog(code="tool.unknown") returns those four fields plus hint,
  next_actions (in order) and docs_link (the docs/errors.md section).
  class is terminal, retryable or needs-human; retryable is true only for the
  retryable class.

Good practices:
- Branch on the refusal's code, not its prose, and read the catalog entry
  before deciding a retry can succeed.
- Pass the exact code string from the refusal; follow next_actions in order.
- Omit code for the list; pass a string when you name one code.

Bad practices:
- Do not treat every refusal as retryable; the class decides.
- Do not parse an error message for a structured detail; read error.details.
- Do not pass a code that is not in the catalog.

Limits and refusals:
- code is an optional string; an unknown code is refused with
  tool.invalid_argument naming code, and the refusal points back to
  error.catalog() with no argument.
- Extra or wrongly typed arguments are refused with tool.invalid_argument
  naming the parameter.
- Runs in the cell (deferral never, not cancellable); background=True is
  refused with tool.invalid_argument. A call past the deadline returns
  kernel.timeout."#;

const LABELS_PROMPT: &str = r#"### ai.labels
Namespace: ai.labels
Available tools: suggest

Purpose:
  Route a prompt to the closest curated and open graph labels, best first; it
  never assigns one.

When to use / when not to use:
  Use suggest before annotating or grounding a search or classification in
  workspace vocabulary. Do not use it to assign or record a label: it has no
  assignment path. Not a general semantic search; it returns curated and open
  candidates only, never a core facet.

How to use:
  ai.labels.suggest(text="...") requires text with a letter or digit;
  optional k is an integer 1 to 20, default 5.
  It returns query, model, registry, count and candidates (best first).
  Candidates carry name, definition, aliases, usage (always null), score,
  strength, signals (bm25 score/rank, embedding rank/cosine, alias, parent_of,
  legs) and explanation. strength is strong on two agreeing signals or exact
  alias, weak on one; terms below weak are omitted.
  Example: rows = ai.labels.suggest(text="find notes and symbols", k=5)

Good practices:
- Use suggest to ground a query or classification before writing it.
- Treat returned terms as candidates, not a decision; read strength, signals
  and explanation.

Bad practices:
- Do not invent labels outside the returned candidates.
- Do not use suggest to assign a label or for general search.
- Do not read usage: null as zero; no counts to consult.

Limits and refusals:
- text with no letter or digit returns tool.invalid_argument naming text; k
  outside 1..20 or non-integer returns tool.invalid_argument naming k, checked
  not clamped.
- Extra or mistyped arguments return tool.invalid_argument naming the
  parameter.
- Other routing failures return tool.failed; a missed deadline returns
  kernel.timeout; an unloadable palette returns internal.unexpected.
- Runs in the cell (deferral never, not cancellable); background=True returns
  tool.invalid_argument."#;

/// The table the Python stubs are written from: this crate's defaults, plus
/// every namespace another crate declares on top of them.
///
/// `ai.knowledge` is the one that matters today. [`crate::replen_bridge::bridge::Bridge::new`]
/// cannot declare it - [`crate::replen_bridge::bridge::Bridge`] would have to depend on
/// `replen-knowledge`, which already depends on this crate for [`NativeHandler`] -
/// and the Python package cannot install a namespace without a generated stub,
/// because `install()` reads `_stubs.NAMESPACES`. So the foreign declaration
/// arrives as a value: `declare` runs on the default table and the caller
/// supplies whatever the foreign handlers need, which for `ai.knowledge` is a
/// workspace.
///
/// The generator and the drift test both call this, and that is the point: the
/// stub that is committed and the schema it is compared against come from one
/// table, and the closure is where the owner's own `declare` is called rather
/// than where its schemas are restated.
///
/// # Errors
///
/// [`DeclareError`] from this crate's defaults or from `declare`. A namespace
/// declared twice is refused here rather than silently replacing one of the
/// two: two declarations for one name is the drift this function exists to
/// make impossible.
pub fn stub_bridge<F>(declare: F) -> Result<Bridge, DeclareError>
where
    F: FnOnce(&mut Bridge) -> Result<(), DeclareError>,
{
    let mut bridge = Bridge::new()?;
    declare(&mut bridge)?;
    Ok(bridge)
}

/// `capability.list`: what this host declares.
///
/// # Errors
///
/// [`SchemaError`] when the constant capability name is not `namespace.member`.
/// The name is a constant, so a failure is a bug in it.
pub fn list() -> Result<CapabilitySchema, SchemaError> {
    Ok(CapabilitySchema::new(
        "capability.list",
        Determinism::Deterministic,
        "The capabilities this host declares, with each one's determinism, deferral and cancellation class.",
    )?
    .described(
        "Read this before calling anything you have not called in this session: it is the \
         catalog, and it is the same table `ai.capability.describe` answers from.\n\
         \n\
         Not for one capability's arguments: `ai.capability.describe` answers those, and \
         this returns only the summary each entry carries.\n\
         \n\
         Each entry carries `name` (`namespace.member`), `determinism`, `deferral`, \
         `cancellable` and `summary`. A `deterministic` capability is proved so: its first \
         call with a given set of arguments is run twice and the two results are compared, \
         and a later identical call returns the stored result without running anything. A \
         `nondeterministic` one is run once every time, because caching a model call or a \
         clock read would make the word mean `wrong in a way that looks stable`.\n\
         \n\
         `deferral` is `never`, `optional` or `always`. `never` runs in the cell and has no \
         job. `optional` may be called with `background=True`: the call returns \
         `{'job': '<call>'}` and the cell may end, and `wait()` on that handle in a later \
         cell returns the value. `always` only runs as a job. `cancellable` says whether a \
         running job can be stopped without ending the session.\n\
         \n\
         The stored result is keyed on the table it was computed from, so declaring a \
         capability after a listing does not leave the listing stale: the next call runs \
         again and names the new capability. Call it again rather than caching the answer \
         in a cell.\n\
         \n\
         The result is `{\"count\": int, \"capabilities\": [{\"name\", \"determinism\", \
         \"deferral\", \"cancellable\", \"summary\"}]}`.",
    )
    .returns(
        "dict",
        "`count` and `capabilities`, the latter sorted by name.",
    ))
}

/// `capability.describe`: one capability, in full.
///
/// # Errors
///
/// [`SchemaError`] when this crate's constant declaration is not a valid
/// capability: a name that is not `namespace.member`, or a parameter that is not
/// a Python identifier or is declared twice. The declaration is a constant, so a
/// failure is a bug in it.
pub fn describe() -> Result<CapabilitySchema, SchemaError> {
    Ok(CapabilitySchema::new(
        "capability.describe",
        Determinism::Deterministic,
        "One capability in full: its determinism, deferral, summary, long help and arguments.",
    )?
    .described(
        "The long form of one entry in `ai.capability.list`, which is what `help(ai.fs.read)` \
         shows when the namespace has a generated stub and what this answers when it does \
         not.\n\
         \n\
         Not for the whole catalog: `ai.capability.list` lists every capability, and this \
         answers exactly one.\n\
         \n\
         `deferral` is `never`, `optional` or `always`, and `cancellable` says whether a \
         job can be stopped. A call with `background=True` is a job when the class permits \
         it: the answer is `{'job': '<call>'}`, and `wait()` on that handle in a later cell \
         returns the value. This is the field to read before deferring a call.\n\
         \n\
         `parameters` carries one entry per keyword argument, with `name`, `annotation` \
         (the Python type, `int | None` for one that may be left out), `required` and \
         `description`. A call that passes an argument the schema does not declare, leaves \
         out one it requires, or passes the wrong type is refused with \
         `tool.invalid_argument`, and the refusal names the parameter rather than the \
         schema.",
    )
    .parameter(
        "name",
        ValueKind::String,
        "The capability, as `namespace.member`, such as `ai.fs.read`.",
    )?
    .returns(
        "dict",
        "`name`, `determinism`, `deferral`, `cancellable`, `summary`, `docstring`, `parameters`, `returns`, `returns_doc`.",
    ))
}

/// The registry this build ships, read from the checkout under the marker.
///
/// The path is the file `replen-labels` owns and the golden set measures against.
/// The path is built from the marker constant because `include_str!` takes a
/// literal, so the file is read at run time; the palette is built once per
/// process, so every call in one process sees the same vocabulary. A binary run
/// without its build checkout cannot build the palette, and the refusal names
/// the missing path. A workspace registry replaces it by being handed to a
/// builder when the daemon has a workspace handle.
fn shipped_registry() -> Result<String, String> {
    let path = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-bridge"))
        .join("..")
        .join("..")
        .join(WORKSPACE_MARKER)
        .join("labels.toml");
    shipped_registry_at(&path)
}

/// Read the registry at `path`, naming the path in the refusal.
fn shipped_registry_at(path: &std::path::Path) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|error| {
        format!(
            "the label registry the checkout ships at {} is unreadable: {error}",
            path.display()
        )
    })
}

/// The registry file every refusal about a term outside the palette names.
fn registry_source() -> String {
    format!("{WORKSPACE_MARKER}/labels.toml")
}

/// How many candidates `labels.suggest` returns when `k` is left out.
pub const SUGGEST_DEFAULT_K: usize = 5;

/// The most candidates one call may ask for.
///
/// A bound rather than a suggestion: the whole answer crosses in one frame.
/// The shipped palette has fewer model-writable terms than this, so the test
/// at the maximum measures the largest answer this build can produce against
/// `RESULT_INLINE_CAP_CHARS`; it proves that answer fits, not a hypothetical
/// twenty-candidate one. A workspace registry that grows the palette is
/// stopped at the same cap by `Bridge::call`, which refuses an oversized value
/// rather than letting the runtime discover a frame it cannot encode.
pub const SUGGEST_MAX_K: usize = 20;

/// `labels.suggest`: the graph labels a prompt is closest to.
///
/// # Errors
///
/// [`SchemaError`] when this crate's constant declaration is not a valid
/// capability: a name that is not `namespace.member`, or a parameter that is not
/// a Python identifier or is declared twice. The declaration is a constant, so a
/// failure is a bug in it.
pub fn suggest() -> Result<CapabilitySchema, SchemaError> {
    Ok(CapabilitySchema::new(
        "labels.suggest",
        Determinism::Deterministic,
        "The graph labels a prompt is closest to, best first, with the signals that matched.",
    )?
    .described(
        "Ask this before annotating anything: it maps a prompt to the terms a model may \
         choose from, and it never attaches one. The index holds the curated and open layers \
         only; a core facet is not a candidate, because a model cannot select one.\n\
         \n\
         Do not use it to assign a label: it returns candidates and has no assignment path, \
         and a term is recorded elsewhere.\n\
         \n\
         The score is the reciprocal-rank fusion of two independent legs - BM25 over a \
         term's name, definition, aliases and examples, and cosine similarity under the \
         pinned local embedding model - normalised so that agreement at the top of both is \
         `1.0`. `strength` is `strong` when two signals agree or an exact alias matched, and \
         `weak` when one did; a term below the weak threshold is not returned at all. A weak \
         candidate may be shown and is never auto-assigned: this capability returns \
         candidates and has no assignment path.\n\
         \n\
         `signals` is the explanation: the BM25 rank and score, the embedding rank and \
         cosine, whether an alias spelling appeared, and the child whose parent expansion \
         produced the candidate. `explanation` renders the same facts as one sentence.\n\
         \n\
         `model` names the embedding identity the cosine was measured under, \
         `id@version/dimensions`. A query embedded under a different identity is refused \
         rather than compared, and no vector from another model version is served.\n\
         \n\
         `usage` is `null`: this host has no assignment counts to consult, and a zero would \
         claim the term is unused rather than that nobody looked.\n\
         \n\
         A prompt with no letter or digit in it is refused with `tool.invalid_argument` \
         naming `text`. `k` is between 1 and 20 and defaults to 5.",
    )
    .parameter(
        "text",
        ValueKind::String,
        "The prompt to route; it needs at least one letter or digit.",
    )?
    .optional_parameter(
        "k",
        ValueKind::Integer,
        "How many candidates, at most; 1 to 20, and 5 when left out.",
    )?
    .returns(
        "dict",
        "`query`, `model`, `registry`, `count` and `candidates`, the last best first.",
    ))
}

/// The router the handler answers from, built once per process.
///
/// A process-global is right while the palette is the registry this build ships:
/// it is a pure function of the registry read at first use and the pinned model,
/// so two
/// bridges cannot want two different ones. The `OnceLock` is what makes the
/// first `labels.suggest` pay for the embeddings and every later call reuse
/// them; the router itself already re-embeds only what changed, but nothing here
/// changes between calls.
fn palette() -> &'static Result<Palette, String> {
    static PALETTE: OnceLock<Result<Palette, String>> = OnceLock::new();
    PALETTE.get_or_init(build_palette)
}

/// The index and the embedder that produced it, together so they cannot be
/// paired wrongly.
struct Palette {
    router: Router,
    embedder: LocalEmbedder,
}

/// Load the shipped registry and embed it under the pinned model.
fn build_palette() -> Result<Palette, String> {
    let text = shipped_registry()?;
    let registry = format::load(&text)
        .map_err(|error| format!("the label registry this build ships does not load: {error}"))?;
    let embedder = LocalEmbedder::pinned();
    let router = Router::build(
        &registry,
        registry_source(),
        RouterConfig::default(),
        Thresholds::default(),
        &embedder,
    )
    .map_err(|error| format!("the label palette this build ships does not build: {error}"))?;
    Ok(Palette { router, embedder })
}

/// The handler behind `labels.suggest`.
fn suggest_handler() -> NativeHandler {
    Box::new(|arguments: &Value, context: &CallContext| {
        if context.expired() {
            return Err(ErrorEnvelope::new(
                ErrorCode::KernelTimeout,
                "`labels.suggest` did not finish within the cell's deadline",
                json!({"capability": "labels.suggest"}),
                "",
            ));
        }
        answer(arguments)
    })
}

/// Route one prompt, or refuse it with a code the model can branch on.
fn answer(arguments: &Value) -> Result<Value, ErrorEnvelope> {
    let text = arguments
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let k = count(arguments)?;
    let palette = palette().as_ref().map_err(|reason| {
        ErrorEnvelope::new(
            ErrorCode::InternalUnexpected,
            reason.clone(),
            json!({"capability": "labels.suggest"}),
            "",
        )
    })?;
    let suggestions = palette
        .router
        .suggest(text, k, &Usage::new(), &palette.embedder)
        .map_err(|error| refusal(&error))?;
    Ok(json!({
        "query": suggestions.query(),
        "model": suggestions.model().to_string(),
        "registry": suggestions.registry(),
        "count": suggestions.candidates().len(),
        "candidates": suggestions
            .candidates()
            .iter()
            .map(candidate)
            .collect::<Vec<Value>>(),
    }))
}

/// How many candidates the call asked for, checked rather than clamped.
///
/// A `k` outside the range is the caller's mistake and is named as one: a clamp
/// would report a list shorter than the request with no word about why.
fn count(arguments: &Value) -> Result<usize, ErrorEnvelope> {
    let Some(value) = arguments.get("k") else {
        return Ok(SUGGEST_DEFAULT_K);
    };
    match value.as_i64().and_then(|k| usize::try_from(k).ok()) {
        Some(k) if (1..=SUGGEST_MAX_K).contains(&k) => Ok(k),
        _ => Err(ErrorEnvelope::new(
            ErrorCode::ToolInvalidArgument,
            format!("`k` is not usable: it is between 1 and {SUGGEST_MAX_K} candidates"),
            json!({
                "capability": "labels.suggest",
                "parameter": "k",
                "accepted": format!("1..={SUGGEST_MAX_K}"),
            }),
            "",
        )),
    }
}

/// One candidate, with the fields the item names and the signals that explain
/// it.
fn candidate(candidate: &Candidate) -> Value {
    let signals = candidate.signals();
    json!({
        "name": candidate.name().to_string(),
        "definition": candidate.definition(),
        "aliases": candidate.aliases(),
        "usage": Value::Null,
        "score": candidate.score(),
        "strength": candidate.strength().tag(),
        "signals": {
            "bm25_rank": signals.bm25_rank,
            "bm25_score": signals.bm25_score,
            "embedding_rank": signals.embedding_rank,
            "cosine": signals.cosine,
            "alias": signals.alias,
            "parent_of": signals.parent_of.map(crate::replen_labels::TermId::value),
            "legs": signals.legs(),
        },
        "explanation": candidate.explain(),
    })
}

/// Turn the router's refusal into an envelope from the closed set.
///
/// `label.router` is the router's own reason, carried in `details`: the
/// documented code is the one the model branches on, and the family is the
/// detail that says which decision refused. An empty prompt is an argument the
/// schema could not reject on type alone, so it keeps `tool.invalid_argument`
/// and names the parameter; every other failure ran and could not answer.
fn refusal(error: &RouterError) -> ErrorEnvelope {
    let code = match error {
        RouterError::EmptyQuery | RouterError::Config { .. } => ErrorCode::ToolInvalidArgument,
        _ => ErrorCode::ToolFailed,
    };
    let parameter = match error {
        RouterError::EmptyQuery => Some("text"),
        RouterError::Config { field, .. } => Some(*field),
        _ => None,
    };
    let message = match error {
        RouterError::EmptyQuery => String::from(
            "`text` is not usable: it has no letter or digit, so there is nothing to route",
        ),
        RouterError::Config { field, reason } => {
            format!("`{field}` is not usable: {reason}")
        }
        other => format!("`labels.suggest` could not route the prompt: {other}"),
    };
    let mut details = json!({
        "capability": "labels.suggest",
        "reason": error.code(),
    });
    if let Some(parameter) = parameter {
        details["parameter"] = Value::String(parameter.to_owned());
    }
    ErrorEnvelope::new(code, message, details, "")
}

/// `error.catalog`: every code in the closed set, and what to do about each.
///
/// A model that receives a refusal has the code and one sentence. The catalogue is
/// where it reads what the code means when the sentence is not enough: the hint,
/// the next actions, the class and the section of `docs/errors.md` that documents
/// it. It belongs beside `capability.list` because it is the same kind of answer -
/// a description of the host's own surface rather than of the workspace - and
/// because a model that cannot look a code up has to guess, which is the failure
/// the whole taxonomy exists to prevent.
///
/// # Errors
///
/// [`SchemaError`] when this crate's constant declaration is not a valid
/// capability: a name that is not `namespace.member`, or a parameter that is not
/// a Python identifier or is declared twice. The declaration is a constant, so a
/// failure is a bug in it.
pub fn catalog() -> Result<CapabilitySchema, SchemaError> {
    Ok(CapabilitySchema::new(
        "error.catalog",
        Determinism::Deterministic,
        "Every code in the closed set, with its class, and what to do about it.",
    )?
    .described(
        "Read this after a refusal when the sentence is not enough. With no argument it \
         answers the list: `count`, `categories`, and `codes`, one entry per code with \
         `code`, `class`, `category` and `retryable`.\n\
         \n\
         Not for a capability's arguments: `ai.capability.describe` answers those, and \
         this answers a refusal code.\n\
         \n\
         With `code`, it answers that one code in full: the four fields above plus `hint` \
         (what the code means, naming the thing to fix), `next_actions` (what to do, in \
         order) and `docs_link` (the section of `docs/errors.md` that documents it).\n\
         \n\
         `class` is one of `terminal`, `retryable` and `needs-human`, and it is the only \
         source of `retryable`: a `terminal` refusal cannot succeed on the same input, a \
         `retryable` one may succeed later, and a `needs-human` one waits for a person. \
         The catalogue is the closed set `docs/errors.md` declares, including the protocol \
         codes a client rather than this host raises: a code that is not in this catalogue \
         is not a code in the set.\n\
         \n\
         The result is `{\"count\": int, \"categories\": [str], \"codes\": [{\"code\", \
         \"class\", \"category\", \"retryable\"}]}` without an argument, and the full entry \
         with one.",
    )
    .optional_parameter(
        "code",
        ValueKind::String,
        "One code to describe in full, such as `tool.invalid_argument`. Leave it out for the list.",
    )?
    .returns(
        "dict",
        "`count`, `categories` and `codes`; with `code`, one entry in full.",
    ))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use crate::replen_kernel::capability::CallCancels;
    use crate::replen_kernel::deadline::Deadline;
    use crate::replen_kernel::protocol::{CallEvent, CallId, CellId, RESULT_INLINE_CAP_CHARS};

    use super::*;
    use crate::replen_bridge::Bridge;

    #[test]
    fn every_default_capability_declares_a_determinism_and_a_docstring() -> Result<(), SchemaError>
    {
        for schema in [list()?, describe()?, catalog()?, suggest()?] {
            assert_eq!(schema.determinism, Determinism::Deterministic);
            assert_ne!(schema.summary, "");
            assert!(
                schema.docstring.len() > schema.summary.len(),
                "`{}` has a long help, not a summary repeated",
                schema.name
            );
            assert_ne!(schema.returns_doc, "");
        }
        Ok(())
    }

    #[test]
    fn describe_takes_exactly_one_argument() -> Result<(), SchemaError> {
        let schema = describe()?;
        assert_eq!(schema.accepted(), "name");
        assert!(schema.parameters.iter().all(|p| !p.optional));
        Ok(())
    }

    #[test]
    fn suggest_takes_a_required_text_and_an_optional_k() -> Result<(), SchemaError> {
        let schema = suggest()?;
        assert_eq!(schema.accepted(), "text, k");
        assert_eq!(schema.parameters.len(), 2);
        assert!(!schema.parameters[0].optional);
        assert!(schema.parameters[1].optional);
        assert_eq!(schema.parameters[1].annotation(), "int | None");
        Ok(())
    }

    /// Count sentences the way the prompt gate does: a `.`, `!` or `?` followed
    /// by a space or the end. A dotted path has no space after its dot, so
    /// `ai.capability.describe` is one word here, not three sentences.
    fn sentences(text: &str) -> usize {
        let mut count = 0;
        let bytes = text.as_bytes();
        for (index, byte) in bytes.iter().enumerate() {
            if matches!(byte, b'.' | b'!' | b'?') {
                let next = bytes.get(index + 1);
                if next.is_none_or(|b| *b == b' ' || *b == b'\n') {
                    count += 1;
                }
            }
        }
        count
    }

    /// The "when not to" markers, read from the Python gate.
    ///
    /// The gate is the one place the markers live; this test parses its
    /// `WHEN_NOT_TO_MARKERS` tuple rather than restating the list, so the Rust
    /// assertion and the Python check cannot disagree about what a clause
    /// naming the case a description does not own looks like. An empty result
    /// is a parse failure and the caller asserts against it rather than
    /// panicking here: the workspace lints refuse `expect` and `unwrap`.
    fn when_not_to_markers() -> Vec<String> {
        const SOURCE: &str = include_str!("../tests/fixtures/prompts.py");
        let Some(start) = SOURCE.find("WHEN_NOT_TO_MARKERS = (") else {
            return Vec::new();
        };
        let rest = &SOURCE[start..];
        let Some(end) = rest.find("\n)\n") else {
            return Vec::new();
        };
        let mut markers = Vec::new();
        for line in rest[..end].lines().skip(1) {
            let Some(rest) = line.trim().strip_prefix('"') else {
                continue;
            };
            let Some(inner) = rest.split('"').next() else {
                continue;
            };
            markers.push(inner.to_owned());
        }
        markers
    }

    /// The five-part shape, asserted on the schema rather than on the prose in
    /// the gate: the description is long enough to carry the limits, it names
    /// the case it does not own, its parameters are named after the thing they
    /// carry, a closed set is not declared as a free string, and it says what
    /// the call returns.
    #[test]
    fn every_capability_description_has_the_five_parts() -> Result<(), SchemaError> {
        const BARE: [&str; 8] = [
            "value", "data", "item", "thing", "arg", "args", "input", "output",
        ];
        let markers = when_not_to_markers();
        assert!(
            markers.len() >= 4,
            "the marker list parsed to {} entries from scripts/gates/prompts.py",
            markers.len()
        );
        for schema in [list()?, describe()?, catalog()?, suggest()?] {
            let name = &schema.name;
            assert!(
                sentences(&schema.docstring) >= 3,
                "{name}: the description is {} sentence(s), the floor is three",
                sentences(&schema.docstring)
            );
            let lowered = schema.docstring.to_lowercase();
            assert!(
                markers
                    .iter()
                    .any(|clause| lowered.contains(clause.as_str())),
                "{name}: the description names no case it does not own"
            );
            // Part five: what the call returns. The stub renders this as the
            // `Returns:` section, and an empty one would leave the model
            // without the half of the answer that says what it gets back.
            assert!(
                !schema.returns_doc.trim().is_empty(),
                "{name}: the description never says what the call returns"
            );
            for parameter in &schema.parameters {
                assert!(
                    !parameter.description.is_empty(),
                    "{name}: `{}` has no description",
                    parameter.name
                );
                assert!(
                    !BARE.contains(&parameter.name.as_str()),
                    "{name}: `{}` is a bare noun",
                    parameter.name
                );
                assert!(
                    !(parameter.description.to_lowercase().contains("one of")
                        && parameter.kind == ValueKind::String),
                    "{name}: `{}` enumerates a closed set but is a free string",
                    parameter.name
                );
            }
        }
        Ok(())
    }

    /// Call `labels.suggest` through the bridge, the one door a cell uses.
    fn run(bridge: &mut Bridge, arguments: Value) -> Result<Value, Box<dyn std::error::Error>> {
        let cell = CellId::new("cell-1")?;
        let event = CallEvent {
            id: cell.clone(),
            call: CallId::new("call-1")?,
            capability: String::from("labels.suggest"),
            arguments,
            background: false,
        };
        let context = CallContext::new(
            cell,
            Deadline::after(Duration::from_secs(5)),
            Arc::new(CallCancels::new()),
        );
        Ok(bridge.call(&event, &context)?)
    }

    /// The refusal inside a helper error, so a test can read its code.
    fn envelope<'a>(
        error: &'a (dyn std::error::Error + 'static),
    ) -> Result<&'a ErrorEnvelope, String> {
        error
            .downcast_ref::<ErrorEnvelope>()
            .ok_or_else(|| format!("the refusal is not an envelope: {error}"))
    }

    #[test]
    fn labels_suggest_answers_with_and_without_k() -> Result<(), Box<dyn std::error::Error>> {
        let mut bridge = Bridge::new()?;
        let prompt = "find the notes and symbols that answer a question";

        // The no-argument form is what the generated stub sends as `{"text": ...}`:
        // the optional `k` is left out, not sent as `null`.
        let default = run(&mut bridge, json!({"text": prompt}))?;
        let candidates = default["candidates"]
            .as_array()
            .ok_or("the candidates are a list")?;
        assert!(!candidates.is_empty(), "{default}");
        assert!(candidates.len() <= SUGGEST_DEFAULT_K, "{default}");
        assert_eq!(candidates[0]["name"], "category/retrieval");

        let one = run(&mut bridge, json!({"text": prompt, "k": 1}))?;
        assert_eq!(one["count"], 1, "{one}");
        assert_eq!(one["candidates"][0]["name"], "category/retrieval");
        Ok(())
    }

    #[test]
    fn labels_suggest_result_names_the_pinned_model_and_the_contract()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut bridge = Bridge::new()?;
        let value = run(
            &mut bridge,
            json!({"text": "find the notes and symbols that answer a question"}),
        )?;

        // The identity is read from the model that produced the cosine, never
        // restated in this handler; a literal here is the defect the review
        // checklist names.
        let pinned = crate::replen_embed::ModelIdentity::local().to_string();
        assert_eq!(value["model"].as_str(), Some(pinned.as_str()));
        assert_eq!(value["registry"], registry_source().as_str());
        assert_eq!(
            value["query"],
            "find the notes and symbols that answer a question"
        );

        let fields: Vec<&str> = value
            .as_object()
            .ok_or("the answer is an object")?
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            fields,
            ["candidates", "count", "model", "query", "registry"],
            "the result carries exactly the documented fields"
        );

        let candidate = &value["candidates"][0];
        let fields: Vec<&str> = candidate
            .as_object()
            .ok_or("a candidate is an object")?
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            fields,
            [
                "aliases",
                "definition",
                "explanation",
                "name",
                "score",
                "signals",
                "strength",
                "usage"
            ],
            "a candidate carries exactly the documented fields"
        );
        assert!(candidate["definition"].is_string());
        assert!(candidate["aliases"].is_array());
        assert!(
            candidate["usage"].is_null(),
            "a host with no counts reports null, not a zero that reads as unused"
        );
        assert!(
            matches!(candidate["strength"].as_str(), Some("strong" | "weak")),
            "{}",
            candidate["strength"]
        );
        assert!(
            candidate["signals"]["legs"].as_u64().unwrap_or_default() >= 2,
            "the golden prompt should carry both legs: {}",
            candidate["signals"]
        );
        let explanation = candidate["explanation"]
            .as_str()
            .ok_or("the explanation is a string")?;
        let name = candidate["name"].as_str().ok_or("the name is a string")?;
        assert!(explanation.contains(name), "{explanation}");
        assert!(explanation.contains("bm25 rank"), "{explanation}");
        assert!(explanation.contains("embedding rank"), "{explanation}");
        Ok(())
    }

    #[test]
    fn a_missing_shipped_registry_names_the_path() {
        let missing =
            std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-bridge"))
                .join("no-such-registry")
                .join("labels.toml");
        let Err(error) = shipped_registry_at(&missing) else {
            panic!("a missing registry must be refused");
        };
        assert!(
            error.contains(&missing.display().to_string()),
            "the refusal must name the path: {error}"
        );
        assert!(error.contains("unreadable"), "{error}");
    }

    #[test]
    fn labels_suggest_at_the_maximum_k_fits_one_frame() -> Result<(), Box<dyn std::error::Error>> {
        // `Bridge::call` refuses a value past the frame cap. This measures the
        // largest answer the shipped palette can produce, at the largest `k`
        // the schema accepts; the manual char count below is the second check,
        // on the encoded value rather than on the bridge's estimate.
        let mut bridge = Bridge::new()?;
        let value = run(
            &mut bridge,
            json!({
                "text": "the graph, the vault and the records that describe the tree",
                "k": SUGGEST_MAX_K,
            }),
        )?;
        assert!(value["count"].as_u64().unwrap_or_default() <= SUGGEST_MAX_K as u64);
        // The largest answer this build can produce is every model-writable
        // term in the shipped registry. Asserting it is not a count written
        // here: it is what makes the measurement below the worst case rather
        // than whatever a prompt happened to match.
        let registry = format::load(&shipped_registry()?)?;
        let palette = registry
            .entries()
            .filter(|entry| entry.key().is_model_writable())
            .count();
        assert_eq!(
            value["count"], palette,
            "the maximum-k answer was not the whole palette: {value}"
        );
        let chars = serde_json::to_string(&value)?.chars().count();
        assert!(
            chars <= RESULT_INLINE_CAP_CHARS,
            "the maximum answer is {chars} characters"
        );
        Ok(())
    }

    #[test]
    fn labels_suggest_refuses_an_unroutable_prompt_and_a_bad_k()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut bridge = Bridge::new()?;

        let error = run(&mut bridge, json!({"text": "!!!"}))
            .err()
            .ok_or("a prompt with no word was routed")?;
        let error = envelope(&*error)?;
        assert_eq!(error.code.as_str(), "tool.invalid_argument");
        assert_eq!(error.details["parameter"], "text");

        let over_cap = i64::try_from(SUGGEST_MAX_K).map_or(i64::MAX, |cap| cap + 1);
        for k in [0, -1, over_cap] {
            let error = run(&mut bridge, json!({"text": "a label", "k": k}))
                .err()
                .ok_or_else(|| format!("`k={k}` was accepted"))?;
            let error = envelope(&*error)?;
            assert_eq!(error.code.as_str(), "tool.invalid_argument", "k={k}");
            assert_eq!(error.details["parameter"], "k", "k={k}");
        }
        Ok(())
    }

    #[test]
    fn labels_suggest_is_memoized_as_deterministic() -> Result<(), Box<dyn std::error::Error>> {
        // The declaration is load-bearing: the first call is run twice and the
        // two answers compared, and every later identical call is served from
        // the memo. Two calls that disagree would poison the capability.
        let mut bridge = Bridge::new()?;
        let arguments = json!({"text": "a gate script that checks the tree"});
        let first = run(&mut bridge, arguments.clone())?;
        let second = run(&mut bridge, arguments)?;
        assert_eq!(first, second);
        assert_eq!(bridge.calls(), 2, "both calls were answered by the bridge");
        Ok(())
    }
}
