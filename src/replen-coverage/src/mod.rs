#![deny(missing_docs)]

//! Coverage as a compiler: claims in, hashes compared, statuses out.
//!
//! # What the feature is
//!
//! A note in the vault says what code it describes ([`claims`]). This crate
//! answers the one question no other part of the harness can: *is that still
//! true?* It does so deterministically (ADR-0002 rung 3, ADR-0006): it resolves
//! each claim against the code catalog, hashes what the claim names, compares
//! the hashes against the git-tracked lockfile, and emits a status. No model,
//! no prose similarity, no timestamp.
//!
//! The pieces are separate and each owns one question:
//!
//! | module | question |
//! |---|---|
//! | [`hash`] | what is the canonical hash of this symbol or fence? |
//! | [`resolve`] | which code does this claim name, and what is its status? |
//! | [`lock`] | what did a reviewer sign off, and what still holds? |
//! | [`policy`] | which targets need a note, and which are exempt? |
//! | [`manifest`] | which symbols does the project promise to its users? |
//! | [`gaps`] | which symbols have no note, and how urgent is each absence? |
//! | [`gaps_draft`] | what does a high gap become, and who may approve it? |
//! | [`metrics`] | what are the seven coverage numbers, and which input is missing? |
//! | [`report`] | which generated cards and Bases file does the vault show? |
//!
//! # The model
//!
//! Per symbol, [`hash::Fingerprint`] carries four hashes:
//!
//! - `signature`: the declaration (name, parameters, return type, generics,
//!   visibility) and the doc attached to it;
//! - `body`: the canonical body, with comments and layout gone and bound names
//!   alpha-normalized, so an identity-preserving rename changes nothing;
//! - `deps`: the signature hashes of the symbols it directly references;
//! - `api`: the same declaration and public docstring, only for symbols on the
//!   public-API manifest. The manifest is the authority (V4.8, [`manifest`]),
//!   never `pub` inferred here.
//!
//! Per selector, [`hash::ClaimFingerprint`] keeps every selected node's
//! fingerprint and an aggregate over them in symbol-identity order, so a file
//! or path claim can say *which* symbol moved rather than only that something
//! did.
//!
//! The statuses are `fresh`, `stale:signature`, `stale:body`, `stale:snippet`,
//! `stale:dependency`, `uncovered`, `orphaned`, `unknown` and `draft`
//! ([`resolve::Status`]). Every one of them is produced by a fixture in
//! `fixtures/coverage`, and `status_matrix_every_status_has_a_fixture` walks
//! them in one place.
//!
//! # The gap report
//!
//! The tier policy says what needs a note; [`gaps`] says what does not have one
//! and how urgent each absence is. A gap is data: symbol, path, tier, status,
//! severity and reason. Severity follows the status - a moved signature or an
//! orphaned claim is `high`, a moved body or snippet is `medium`, a moved
//! dependency is `low` - and an uncovered symbol takes its tier's rank. Exempt
//! symbols never appear as gaps; they are listed separately with the
//! exemption's reason and review date.
//!
//! The report reads the public API from the [`manifest`] for the symbol's
//! project and language, never from `pub`. A language with no manifest is a
//! typed refusal ([`gaps::GapError`]), never an empty list. The order is total
//! and deterministic, so [`gaps::GapReport::top`] returns the same first N
//! across runs.
//!
//! # What a gap becomes
//!
//! [`gaps_draft`] turns the report into work: one documentation item per
//! module for the high gaps, one sweep at the milestone boundary for the medium
//! ones, and a report for the rest. A draft is a value, not an item - the Plan
//! agent's approval is what makes it one, and nothing here writes the board under the marker or
//! a plan export. The size and the effort are the estimate's, so a draft chooses
//! no priority of its own.
//!
//! # The seven metrics are data
//!
//! [`metrics`] turns the same policy, manifest and compile report into seven
//! numbers: public API coverage, critical coverage, module coverage, stale
//! count, orphan count, uncovered count and mean review latency. A metric whose
//! input is missing - an off switch, an absent manifest, an empty target
//! population or a review with no merge time - is a typed
//! [`metrics::MetricUnknown`], never a zero. Stale and orphan counts read the
//! compile report; the uncovered count asks the tier policy, so it counts the
//! symbols a merge must have a note for. Review latency excludes a note with no
//! review and counts it in [`metrics::MetricValue::Mean::excluded`].
//!
//! # The lockfile is the durable state
//!
//! `vault/_meta/coverage.lock.json` under the marker ([`lock::lock_path`]) is git-tracked.
//! It holds one row per claim: the identity, the note, the kind, the target,
//! the last status a compile wrote, and - when a human reviewed it - the
//! fingerprint at review time and the commit. The index is derived and
//! disposable; deleting it must not change a single status, which is why the
//! hashes are in a file and not in a table (ADR-0006 decisions 2 and 4).
//!
//! A claim with no reviewed row is `draft`. That is the whole answer to "a
//! note cannot be marked fresh by editing alone": editing a note creates the
//! claim, and only [`resolve::Compiler::review`] produces the
//! [`resolve::Reviewed`] value that [`lock::Lockfile::mark_reviewed`] records.
//! There is no public constructor for it, so a caller cannot write the status
//! it wanted.
//!
//! # One claim vocabulary, not two
//!
//! V4.6 left two readers: [`crate::replen_vault::Claim`] reads a note's top-level
//! `claims:` list, and [`claims::Claim`] reads `ai.covers:`. They are
//! reconciled here rather than forked again. `ai.covers:` is authoritative for
//! a target's kind; a top-level `claims:` target is inferred as a symbol (`::`),
//! a glob (`*`, `?`, `[`) or a file (anything else), which is the vault's own
//! rule for a bare target; the union is deduplicated by target and kind, and
//! the same target declared with two kinds is a typed refusal. A note that
//! declares `ai.visibility` or `ai.category` differently from its top-level
//! `visibility` or `category` is refused by name: the top level wins the layout
//! question and the disagreement is shown, never silently resolved.
//!
//! # The boundary ADR-0010 draws
//!
//! The vault documents this repository; the index documents the world. A claim
//! whose symbol root is not a project this workspace hosts is **refused by
//! name** by the resolver, because there is nothing here to hash a dependency's
//! surface against. A note points at its local wrapper; it does not restate the
//! dependency's API.
//!
//! # What this crate does not do
//!
//! - It does not parse source. The canonical form is a token stream
//!   ([`hash::canonical`]); `replen-extract` owns the tree-sitter grammars and this
//!   crate's census row declares none. What the stream cannot understand is a
//!   typed [`hash::HashDefect`], which the resolver turns into `unknown`.
//! - It does not retrieve. A `query:` claim's node set is supplied by the
//!   retrieval layer ([`resolve::Compiler::with_queries`]); a query with no
//!   supplied set is `unknown`, never an empty success.
//! - It does not read the graph. The catalog is a `Vec<CodeSymbol>` and the
//!   direct-reference edges are supplied ([`resolve::Compiler::with_dependencies`]);
//!   wiring them from `replen-index` is the daemon's work.
//! - It does not write a note. Derived status lives in the lockfile and in
//!   reports, never in prose (ADR-0006 decision 5).
//!
//! # Example
//!
//! ```
//! use replen_base::replen_coverage::lock::Lockfile;
//! use replen_base::replen_coverage::resolve::{Compiler, MemorySources, NoteDocument};
//! use replen_base::replen_graph::{ProjectKey, Range, SymbolRef};
//! use replen_base::replen_vault::{CodeSymbol, NotePath, Vocabulary};
//!
//! let project = ProjectKey::parse("kernel")?;
//! let id = SymbolRef::new(&project, "src/lib.rs#spawn")?;
//! let symbol = CodeSymbol::new(id, "spawn", "src/lib.rs", Range::new(0, 0, 0, 18)?)?;
//! let mut sources = MemorySources::new();
//! sources.insert("src/lib.rs", "pub fn spawn() {}\n".to_owned());
//! let compiler = Compiler::new(vec![symbol], Box::new(sources))
//!     .with_vocabulary(Vocabulary::new().with_projects(["kernel"]));
//! let note = NoteDocument::new(
//!     NotePath::parse("public/spawn.md")?,
//!     "---\nai:\n  covers:\n    - symbol: kernel::spawn\n---\n# Spawn\n".to_owned(),
//! );
//! let report = compiler.compile(&[note], &Lockfile::new());
//! assert_eq!(report.claims().len(), 1);
//! assert_eq!(report.claims()[0].status().as_str(), "draft");
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

pub mod claims;
pub mod gaps;
pub mod gaps_draft;
pub mod hash;
pub mod lock;
pub mod manifest;
pub mod metrics;
pub mod policy;
pub mod report;
pub mod resolve;

pub use claims::{
    AiDeclarations, Claim, ClaimError, ClaimErrorKind, Origin, Selector, SelectorDefect,
    normalize_section_comments, render_callout,
};
pub use gaps::{
    Categories, ExemptSymbol, Gap, GapError, GapErrorKind, GapReason, GapReport, GapSymbol,
    Manifests, Severity,
};
pub use gaps_draft::{
    ApprovedDraft, Boundary, DraftError, DraftErrorKind, DraftKind, DraftPlan, DraftedSymbol,
    GapDraft, Module, Undrafted, UndraftedReason,
};
pub use hash::{
    ClaimFingerprint, Fingerprint, Hash, HashDefect, Language, Rename, SourceFile, canonical,
    contains, deps_hash,
};
pub use lock::{ClaimId, ClaimKind, FORMAT_VERSION, LockDefect, LockEntry, Lockfile, lock_path};
pub use manifest::{
    Invocation, Manifest, ManifestError, ManifestErrorKind, ProcessRunner, RustApi, ToolFailure,
    ToolRunner,
};
pub use metrics::{
    CommitTimes, MetricReport, MetricUnknown, MetricValue, ReviewEvent, ReviewFacts, ReviewLog,
};
pub use policy::{
    CriticalCategory, Exemption, ExemptionKind, Metric, Metrics, Override, OverviewRule, Policy,
    PolicyError, PolicyErrorKind, Provenance, PublicApi, Requirement, ReviewDate, Target,
    TargetShape, Tier, policy_path,
};
pub use report::{
    Card, Cards, CardsError, Counts, GENERATOR, REFRESH, UNRESOLVED_MODULE, WriteSummary,
    base_path, cards_dir, rank,
};
pub use resolve::{
    CompileReport, CompiledClaim, Compiler, Dependency, Detail, DiskSources, MemorySources,
    NoteDocument, Refusal, ReviewRefusal, Reviewed, SourceTree, StaleReason, Status, Uncovered,
    UnknownReason,
};
