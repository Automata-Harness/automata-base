//! The gap report: which symbols lack a note, and how urgent each absence is.
//!
//! The tier policy ([`crate::replen_coverage::policy`]) says what documentation a target needs.
//! This module turns a [`CompileReport`] into the answer a human acts on: the
//! symbols with no reviewed note, the claims that no longer match the code, and
//! the exemptions that are deliberately silent.
//!
//! # A gap is data
//!
//! One [`Gap`] carries the symbol, the path, the tier, the status, the severity
//! and the reason. Severity is not a second status; it is the action rank the
//! status and tier produce:
//!
//! | status | severity |
//! |---|---|
//! | `stale:signature` | `high` |
//! | `orphaned` | `high` |
//! | `stale:body`, `stale:snippet` | `medium` |
//! | `stale:dependency` | `low` |
//! | `uncovered` | the symbol's tier |
//!
//! An uncovered symbol takes its tier's rank because the tier is the policy's
//! answer to how much the symbol matters: a public-API symbol with no note is
//! `high`; a private one is `low`. `draft` and `unknown` claims are not gaps of
//! their own: neither counts as coverage, so the resolver already lists their
//! symbols as uncovered, and that is the row the report ranks.
//!
//! # The public API comes from the manifest
//!
//! A symbol is public when its project's [`Manifest`] for its language names
//! it, never because its source says `pub`. The report takes a [`Manifests`]
//! map keyed by project and language, selects the manifest by the symbol's path
//! extension, and asks the tier policy with that manifest as the
//! [`crate::replen_coverage::policy::PublicApi`] answer. A language with no manifest is a typed
//! [`GapError`] (exit 2): a missing manifest is not an empty one, and the
//! report refuses rather than rank every symbol private.
//!
//! The C++ manifest is the list of public headers. The one header input is the
//! `[manifest.cpp] headers = [...]` list in `coverage.toml` under the marker: the policy
//! reads that array and builds the manifest through
//! [`Manifest::from_cpp_headers`], which is the one conversion. This module
//! consumes the resulting [`Manifest`] and reads no config a second time.
//! V4.8b owns the list and V4.8f the typed header input.
//!
//! # Exemptions are separated
//!
//! A symbol whose path an [`Exemption`] covers is absent from
//! [`GapReport::gaps`] and present in [`GapReport::exemptions`], with the
//! exemption's kind, reason and review date. An exemption is the policy's word
//! for "do not count this", so it is not a low-priority gap; making it one
//! would give a generated file's missing note the same standing as an
//! undocumented public function.
//!
//! # The order
//!
//! The report is sorted by the full key: severity (highest first), then tier
//! (highest first), then the status spelling, then path, symbol and note. A
//! gap whose target no longer resolves has no tier, so it sorts after every
//! real tier on the same severity. The sort is stable, the key is total, and
//! two runs over the same inputs therefore produce the same order and
//! [`GapReport::top`] returns the same first N. No timestamp and no model
//! enters the answer.
//!
//! # What this module does not do
//!
//! It does not parse source, read `coverage.toml` under the marker, render a report or
//! create a draft. V4.8d turns a high gap into a module draft; V4.8e owns the
//! metrics; a renderer belongs to another crate.
//!
//! # Example
//!
//! ```
//! use replen_base::replen_coverage::gaps::{GapReport, Manifests};
//! use replen_base::replen_coverage::hash::Language;
//! use replen_base::replen_coverage::lock::Lockfile;
//! use replen_base::replen_coverage::manifest::Manifest;
//! use replen_base::replen_coverage::policy::Policy;
//! use replen_base::replen_coverage::resolve::{Compiler, MemorySources};
//! use replen_base::replen_graph::{ProjectKey, Range, SymbolRef};
//! use replen_base::replen_vault::{CodeSymbol, Vocabulary};
//!
//! let project = ProjectKey::parse("kernel")?;
//! let id = SymbolRef::new(&project, "src/lib.rs#open")?;
//! let symbol = CodeSymbol::new(id, "open", "src/lib.rs", Range::new(0, 0, 0, 1)?)?;
//! let compiler = Compiler::new(vec![symbol], Box::new(MemorySources::new()))
//!     .with_vocabulary(Vocabulary::new().with_projects(["kernel"]));
//! let report = compiler.compile(&[], &Lockfile::new());
//! let policy = Policy::parse(
//!     r#"
//! [tiers]
//! high = "required"
//! medium = "reported"
//! low = "reported"
//! exempt = "ignored"
//!
//! [critical]
//! categories = ["kernel", "security", "protocol", "data-format"]
//!
//! [module_overview]
//! selector = "path"
//!
//! [metrics]
//! public_api = true
//! critical = true
//! module = true
//! stale = true
//! orphan = true
//! uncovered = true
//! review_latency = true
//! "#,
//!     replen_base::replen_coverage::policy_path(),
//! )?;
//! let mut manifests = Manifests::new();
//! manifests.insert(Manifest::parse(
//!     Language::Rust,
//!     &project,
//!     "pub fn kernel::open()\n",
//! )?);
//! let gaps = GapReport::rank(&report, &policy, &manifests)?;
//! assert_eq!(gaps.gaps().len(), 1);
//! assert_eq!(gaps.gaps()[0].severity().as_str(), "high");
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

use std::cmp::{Ordering, Reverse};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use crate::replen_graph::{ProjectKey, SymbolRef};
use crate::replen_vault::NotePath;

use crate::replen_coverage::hash::Language;
use crate::replen_coverage::manifest::Manifest;
use crate::replen_coverage::policy::{
    Exemption, ExemptionKind, Policy, PolicyError, Provenance, ReviewDate, Target, TargetShape,
    Tier,
};
use crate::replen_coverage::resolve::{
    CompileReport, CompiledClaim, Detail, StaleReason, Status, Uncovered,
};

/// The category each symbol declares, when the caller knows it.
///
/// The policy treats a symbol in a critical category as `high` even when it is
/// not on the public API manifest. The catalog does not carry the category, so
/// the caller supplies the facts it has; an empty map is a valid input and
/// means no symbol declares one.
pub type Categories = BTreeMap<SymbolRef, String>;

/// The severity of one gap, lowest first.
///
/// The ordering is the report's rank: `Reverse` puts [`Severity::High`] first.
/// Severity is derived from the status and, for an uncovered symbol, from the
/// tier; it is never an independent judgement a tool may raise or lower.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Severity {
    /// A moved dependency: the documentation still describes the symbol.
    Low,
    /// A moved body or snippet: the note needs a review, not an author.
    Medium,
    /// A moved signature, an orphaned claim, or a high-tier symbol with no note.
    High,
}

impl Severity {
    /// The three severities, highest first.
    pub const ALL: [Self; 3] = [Self::High, Self::Medium, Self::Low];

    /// The spelling a report uses.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }

    /// The severity a claim status carries, when the status is a gap.
    ///
    /// A moved signature and an orphaned claim are `high`; a moved body or
    /// snippet is `medium`; a moved dependency is `low`. `uncovered` returns
    /// `None` because its severity is its tier's rank
    /// ([`Severity::of_tier`]). A fresh, draft or unknown claim is not a gap on
    /// its own: a draft or unknown claim does not count as coverage, so the
    /// resolver lists its symbol as uncovered and that row takes the tier's
    /// rank.
    #[must_use]
    pub const fn of_status(status: Status) -> Option<Self> {
        match status {
            Status::Stale(StaleReason::Signature) | Status::Orphaned => Some(Self::High),
            Status::Stale(StaleReason::Body | StaleReason::Snippet) => Some(Self::Medium),
            Status::Stale(StaleReason::Dependency) => Some(Self::Low),
            Status::Fresh | Status::Uncovered | Status::Unknown(_) | Status::Draft => None,
        }
    }

    /// The severity an uncovered symbol takes from its tier.
    ///
    /// `high`, `medium` and `low` map to themselves. `exempt` returns `None`
    /// because an exempt symbol never enters the gap list; it appears in
    /// [`GapReport::exemptions`] instead.
    #[must_use]
    pub const fn of_tier(tier: Tier) -> Option<Self> {
        match tier {
            Tier::High => Some(Self::High),
            Tier::Medium => Some(Self::Medium),
            Tier::Low => Some(Self::Low),
            Tier::Exempt => None,
        }
    }
}

impl fmt::Display for Severity {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Why a gap exists, in the terms the status and tier policy use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum GapReason {
    /// The declaration or its doc moved.
    SignatureMoved,
    /// The canonical body moved.
    BodyMoved,
    /// The fence's text moved, or no longer occurs in the source.
    SnippetMoved,
    /// A directly referenced symbol's signature moved.
    DependencyMoved,
    /// The claimed symbol set gained this symbol.
    SymbolAdded,
    /// The claimed symbol set lost this symbol.
    SymbolRemoved,
    /// No reviewed note names the symbol.
    NoNote,
    /// The note's target no longer resolves.
    OrphanedTarget,
}

impl GapReason {
    /// The spelling a report uses.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SignatureMoved => "signature-moved",
            Self::BodyMoved => "body-moved",
            Self::SnippetMoved => "snippet-moved",
            Self::DependencyMoved => "dependency-moved",
            Self::SymbolAdded => "symbol-added",
            Self::SymbolRemoved => "symbol-removed",
            Self::NoNote => "no-note",
            Self::OrphanedTarget => "orphaned-target",
        }
    }

    /// The reason a stale status names.
    const fn of_stale(reason: StaleReason) -> Self {
        match reason {
            StaleReason::Signature => Self::SignatureMoved,
            StaleReason::Body => Self::BodyMoved,
            StaleReason::Snippet => Self::SnippetMoved,
            StaleReason::Dependency => Self::DependencyMoved,
        }
    }
}

impl fmt::Display for GapReason {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// What a gap's symbol field holds.
///
/// A stale claim's symbol still resolves, so the identity is exact. An orphaned
/// claim's target does not resolve any more, so the only identity left is the
/// text the note wrote; a stale claim whose status names no single symbol keeps
/// that text for the same reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GapSymbol {
    /// The code still exists; this is its identity.
    Resolved(SymbolRef),
    /// The note's target no longer resolves, or the status names no single
    /// symbol; this is the text the note wrote.
    Named(String),
}

impl GapSymbol {
    /// The symbol as a report writes it: the key for a resolved identity, or
    /// the target text for a named one.
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            Self::Resolved(symbol) => symbol.key(),
            Self::Named(name) => name,
        }
    }

    /// The resolved identity, when the code still exists.
    #[must_use]
    pub const fn symbol(&self) -> Option<&SymbolRef> {
        match self {
            Self::Resolved(symbol) => Some(symbol),
            Self::Named(_) => None,
        }
    }
}

impl fmt::Display for GapSymbol {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// One documentation gap, as data.
///
/// `path` is the code file the symbol lives in. When the target no longer
/// resolves there is no code path left, so `path` is the note that declares the
/// broken claim. `tier` is `None` only for a gap whose target does not resolve:
/// the policy has nothing to classify.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gap {
    symbol: GapSymbol,
    path: String,
    note: Option<NotePath>,
    tier: Option<Tier>,
    status: Status,
    severity: Severity,
    reason: GapReason,
}

impl Gap {
    /// The symbol the gap is about.
    #[must_use]
    pub const fn symbol(&self) -> &GapSymbol {
        &self.symbol
    }

    /// The repository-relative path: the code file, or the note for an
    /// orphaned claim whose code path is gone.
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    /// The note that declares the claim, when the gap comes from a claim.
    #[must_use]
    pub const fn note(&self) -> Option<&NotePath> {
        self.note.as_ref()
    }

    /// The policy tier, when the target still resolves.
    #[must_use]
    pub const fn tier(&self) -> Option<Tier> {
        self.tier
    }

    /// The status the resolver produced.
    #[must_use]
    pub const fn status(&self) -> Status {
        self.status
    }

    /// The action rank the status and tier produce.
    #[must_use]
    pub const fn severity(&self) -> Severity {
        self.severity
    }

    /// Why the gap exists.
    #[must_use]
    pub const fn reason(&self) -> GapReason {
        self.reason
    }
}

/// One exempt symbol, kept out of the gap list and visible with its exemption.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExemptSymbol {
    symbol: SymbolRef,
    path: String,
    kind: ExemptionKind,
    reason: String,
    review_date: ReviewDate,
}

impl ExemptSymbol {
    /// The exempt symbol.
    #[must_use]
    pub const fn symbol(&self) -> &SymbolRef {
        &self.symbol
    }

    /// The repository-relative path the exemption covers.
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    /// Why the path is exempt.
    #[must_use]
    pub const fn kind(&self) -> ExemptionKind {
        self.kind
    }

    /// The reason a human wrote in the policy.
    #[must_use]
    pub fn reason(&self) -> &str {
        &self.reason
    }

    /// The day a human must review the exemption again.
    #[must_use]
    pub const fn review_date(&self) -> ReviewDate {
        self.review_date
    }
}

/// The public API manifests the report may ask, one per project and language.
///
/// A manifest is a fact about a project ([`Manifest::project`]), and two
/// projects may use the same language, so the key is the pair. Keying by
/// language alone would answer one project's symbols with another project's
/// surface.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Manifests {
    entries: BTreeMap<(ProjectKey, Language), Manifest>,
}

impl Manifests {
    /// An empty map.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Add or replace the manifest for its project and language.
    pub fn insert(&mut self, manifest: Manifest) -> Option<Manifest> {
        let key = (manifest.project().clone(), manifest.language());
        self.entries.insert(key, manifest)
    }

    /// The manifest for `project` and `language`, when one was supplied.
    #[must_use]
    pub fn get(&self, project: &ProjectKey, language: Language) -> Option<&Manifest> {
        self.entries.get(&(project.clone(), language))
    }

    /// How many manifests the map holds.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the map holds no manifest.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// The gaps and exemptions one compile produced.
///
/// The report is a value: a renderer or a planner reads it and no method
/// renders or writes anything. [`GapReport::rank`] is the constructor that
/// ranks a compile.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GapReport {
    gaps: Vec<Gap>,
    exemptions: Vec<ExemptSymbol>,
}

impl GapReport {
    /// Rank the gaps in `report` with no categories.
    ///
    /// # Errors
    ///
    /// [`GapErrorKind::UnsupportedLanguage`] when a symbol's path names no
    /// language, [`GapErrorKind::MissingManifest`] when the symbol's project
    /// has no manifest for that language, and [`GapErrorKind::Policy`] when the
    /// policy refuses a target.
    pub fn rank(
        report: &CompileReport,
        policy: &Policy,
        manifests: &Manifests,
    ) -> Result<Self, GapError> {
        Self::rank_with(report, policy, manifests, &Categories::new())
    }

    /// Rank the gaps in `report`, with the categories the caller knows.
    ///
    /// # Errors
    ///
    /// The same refusals [`GapReport::rank`] documents.
    pub fn rank_with(
        report: &CompileReport,
        policy: &Policy,
        manifests: &Manifests,
        categories: &Categories,
    ) -> Result<Self, GapError> {
        let mut builder = Builder {
            policy,
            manifests,
            categories,
            gaps: Vec::new(),
            exemptions: Vec::new(),
            exempted: BTreeSet::new(),
        };
        for row in report.uncovered() {
            builder.uncovered(row)?;
        }
        for claim in report.claims() {
            match claim.status() {
                Status::Stale(_) => builder.stale(claim)?,
                Status::Orphaned => builder.orphaned(claim),
                Status::Fresh | Status::Uncovered | Status::Unknown(_) | Status::Draft => {}
            }
            builder.covered(claim);
        }
        Ok(builder.finish())
    }

    /// The gaps, in report order.
    #[must_use]
    pub fn gaps(&self) -> &[Gap] {
        &self.gaps
    }

    /// The exempt symbols, in path and symbol order.
    #[must_use]
    pub fn exemptions(&self) -> &[ExemptSymbol] {
        &self.exemptions
    }

    /// The first `count` gaps, or every gap when `count` is larger.
    ///
    /// The full list is deterministic, so the first N is stable across runs
    /// over the same inputs.
    #[must_use]
    pub fn top(&self, count: usize) -> &[Gap] {
        &self.gaps[..count.min(self.gaps.len())]
    }

    /// How many gaps the report holds.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.gaps.len()
    }

    /// Whether the report holds no gap. An exemption is not a gap.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.gaps.is_empty()
    }

    /// How many gaps carry `severity`.
    #[must_use]
    pub fn count(&self, severity: Severity) -> usize {
        self.gaps
            .iter()
            .filter(|gap| gap.severity == severity)
            .count()
    }
}

/// A gap report that could not be produced.
#[derive(Debug)]
pub struct GapError {
    kind: GapErrorKind,
}

impl GapError {
    /// An error of `kind`.
    const fn new(kind: GapErrorKind) -> Self {
        Self { kind }
    }

    /// The error for a policy refusal.
    const fn policy(error: PolicyError) -> Self {
        Self::new(GapErrorKind::Policy(error))
    }

    /// What went wrong.
    #[must_use]
    pub const fn kind(&self) -> &GapErrorKind {
        &self.kind
    }

    /// The process exit code this refusal maps to.
    ///
    /// A missing or unsupported manifest is `2`: the report cannot rank the
    /// public API without it, and a missing manifest is not an empty one. A
    /// policy refusal is `1`: the policy file is the input a human fixes.
    #[must_use]
    pub const fn exit_code(&self) -> u8 {
        match &self.kind {
            GapErrorKind::UnsupportedLanguage { .. } | GapErrorKind::MissingManifest { .. } => 2,
            GapErrorKind::Policy(_) => 1,
        }
    }

    /// Whether the report could not be produced at all.
    #[must_use]
    pub const fn is_cannot_run(&self) -> bool {
        self.exit_code() == 2
    }
}

impl fmt::Display for GapError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.kind)
    }
}

impl std::error::Error for GapError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match &self.kind {
            GapErrorKind::Policy(error) => Some(error),
            GapErrorKind::UnsupportedLanguage { .. } | GapErrorKind::MissingManifest { .. } => None,
        }
    }
}

/// What prevented the gap report.
#[derive(Debug)]
pub enum GapErrorKind {
    /// The symbol's path names no language whose manifest this crate can read.
    UnsupportedLanguage {
        /// The repository-relative path.
        path: String,
    },
    /// No manifest was supplied for the symbol's project and language.
    MissingManifest {
        /// The symbol's project.
        project: ProjectKey,
        /// The language its path names.
        language: Language,
        /// The path that needed the manifest.
        path: String,
    },
    /// The tier policy refused a target.
    Policy(PolicyError),
}

impl fmt::Display for GapErrorKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedLanguage { path } => write!(
                formatter,
                "`{path}` names no language with a public API manifest"
            ),
            Self::MissingManifest {
                project,
                language,
                path,
            } => write!(
                formatter,
                "the {} public API manifest for project `{project}` is missing, so `{path}` \
                 cannot be ranked; a missing manifest is not an empty one",
                language.name()
            ),
            Self::Policy(error) => write!(formatter, "{error}"),
        }
    }
}

/// The report under construction.
struct Builder<'a> {
    policy: &'a Policy,
    manifests: &'a Manifests,
    categories: &'a Categories,
    gaps: Vec<Gap>,
    exemptions: Vec<ExemptSymbol>,
    exempted: BTreeSet<SymbolRef>,
}

impl Builder<'_> {
    /// Rank one symbol no reviewed claim names.
    fn uncovered(&mut self, row: &Uncovered) -> Result<(), GapError> {
        self.symbol_gap(
            row.symbol(),
            row.file(),
            None,
            None,
            Status::Uncovered,
            GapReason::NoNote,
        )
    }

    /// Rank one claim whose status is stale.
    fn stale(&mut self, claim: &CompiledClaim) -> Result<(), GapError> {
        let Status::Stale(stale) = claim.status() else {
            return Ok(());
        };
        match claim.detail() {
            Some(Detail::Node { symbol, reason }) => self.symbol_gap(
                symbol,
                file_of(symbol),
                Some(claim.note()),
                Severity::of_status(claim.status()),
                claim.status(),
                GapReason::of_stale(*reason),
            ),
            Some(Detail::Membership { added, removed }) => {
                for symbol in added {
                    self.symbol_gap(
                        symbol,
                        file_of(symbol),
                        Some(claim.note()),
                        Severity::of_status(Status::Stale(StaleReason::Body)),
                        Status::Stale(StaleReason::Body),
                        GapReason::SymbolAdded,
                    )?;
                }
                for symbol in removed {
                    self.symbol_gap(
                        symbol,
                        file_of(symbol),
                        Some(claim.note()),
                        Severity::of_status(Status::Stale(StaleReason::Body)),
                        Status::Stale(StaleReason::Body),
                        GapReason::SymbolRemoved,
                    )?;
                }
                Ok(())
            }
            Some(Detail::Snippet) | None => {
                let nodes: Vec<&SymbolRef> = claim
                    .fingerprint()
                    .map_or_default(|fingerprint| fingerprint.nodes().keys().collect());
                for symbol in nodes {
                    self.symbol_gap(
                        symbol,
                        file_of(symbol),
                        Some(claim.note()),
                        Severity::of_status(claim.status()),
                        claim.status(),
                        GapReason::of_stale(stale),
                    )?;
                }
                if claim
                    .fingerprint()
                    .is_none_or(|fingerprint| fingerprint.nodes().is_empty())
                {
                    self.named_gap(claim, GapReason::of_stale(stale));
                }
                Ok(())
            }
        }
    }

    /// Record the exempt symbols a covered claim names.
    ///
    /// A fresh claim's symbol is not a gap, but the policy still ignores its
    /// path, and the exemption report is the one place a human sees why. The
    /// stale path already records its exempt symbols; `exempt` dedups.
    fn covered(&mut self, claim: &CompiledClaim) {
        if !claim.status().is_covered() {
            return;
        }
        let Some(fingerprint) = claim.fingerprint() else {
            return;
        };
        for symbol in fingerprint.nodes().keys() {
            let path = file_of(symbol);
            if let Some(exemption) = self.policy.exemption_for(path).cloned() {
                self.exempt(symbol, path, &exemption);
            }
        }
    }

    /// Rank one orphaned claim. The target does not resolve, so there is no
    /// tier to ask the policy for.
    fn orphaned(&mut self, claim: &CompiledClaim) {
        self.gaps.push(Gap {
            symbol: GapSymbol::Named(claim.target().to_owned()),
            path: claim.note().as_str().to_owned(),
            note: Some(claim.note().clone()),
            tier: None,
            status: Status::Orphaned,
            severity: Severity::High,
            reason: GapReason::OrphanedTarget,
        });
    }

    /// Rank one resolved symbol, or move it to the exemption report.
    fn symbol_gap(
        &mut self,
        symbol: &SymbolRef,
        path: &str,
        note: Option<&NotePath>,
        severity: Option<Severity>,
        status: Status,
        reason: GapReason,
    ) -> Result<(), GapError> {
        if let Some(exemption) = self.policy.exemption_for(path).cloned() {
            self.exempt(symbol, path, &exemption);
            return Ok(());
        }
        let tier = self.tier(symbol, path)?;
        let Some(severity) = severity.or_else(|| Severity::of_tier(tier)) else {
            // An authored target is never exempt; an override cannot exempt.
            // If a future policy says otherwise, only the exemption report can
            // carry the row, and it has no entry to name.
            return Ok(());
        };
        self.gaps.push(Gap {
            symbol: GapSymbol::Resolved(symbol.clone()),
            path: path.to_owned(),
            note: note.cloned(),
            tier: Some(tier),
            status,
            severity,
            reason,
        });
        Ok(())
    }

    /// Rank a stale claim whose status names no symbol.
    fn named_gap(&mut self, claim: &CompiledClaim, reason: GapReason) {
        self.gaps.push(Gap {
            symbol: GapSymbol::Named(claim.target().to_owned()),
            path: claim.note().as_str().to_owned(),
            note: Some(claim.note().clone()),
            tier: None,
            status: claim.status(),
            severity: Severity::of_status(claim.status()).unwrap_or(Severity::High),
            reason,
        });
    }

    /// Record one exempt symbol, once.
    fn exempt(&mut self, symbol: &SymbolRef, path: &str, exemption: &Exemption) {
        if !self.exempted.insert(symbol.clone()) {
            return;
        }
        self.exemptions.push(ExemptSymbol {
            symbol: symbol.clone(),
            path: path.to_owned(),
            kind: exemption.kind(),
            reason: exemption.reason().to_owned(),
            review_date: exemption.review_date(),
        });
    }

    /// The tier policy's answer for one symbol, through its manifest.
    fn tier(&self, symbol: &SymbolRef, path: &str) -> Result<Tier, GapError> {
        let Some(language) = Language::of_path(path) else {
            return Err(GapError::new(GapErrorKind::UnsupportedLanguage {
                path: path.to_owned(),
            }));
        };
        let Some(manifest) = self.manifests.get(symbol.project(), language) else {
            return Err(GapError::new(GapErrorKind::MissingManifest {
                project: symbol.project().clone(),
                language,
                path: path.to_owned(),
            }));
        };
        let target = Target {
            path,
            shape: TargetShape::Symbol,
            category: self.categories.get(symbol).map(String::as_str),
            provenance: Provenance::Authored,
            symbol: Some(symbol),
        };
        self.policy
            .tier(&target, manifest)
            .map_err(GapError::policy)
    }

    /// Order the accumulators and produce the report.
    fn finish(mut self) -> GapReport {
        self.gaps.sort_by(gap_order);
        self.exemptions.sort_by(|left, right| {
            (left.path.as_str(), left.symbol.key()).cmp(&(right.path.as_str(), right.symbol.key()))
        });
        GapReport {
            gaps: self.gaps,
            exemptions: self.exemptions,
        }
    }
}

/// One gap's place in the total order.
///
/// Severity first, then tier, status, path, symbol and note. The keys after
/// severity break ties, which makes the order total and the first N stable.
fn gap_key(gap: &Gap) -> (Reverse<Severity>, Reverse<Tier>, &str, &str, &str, &str) {
    (
        Reverse(gap.severity),
        Reverse(gap.tier.unwrap_or(Tier::Exempt)),
        gap.status.as_str(),
        gap.path.as_str(),
        gap.symbol.as_str(),
        gap.note.as_ref().map_or("", NotePath::as_str),
    )
}

/// The report's order.
fn gap_order(left: &Gap, right: &Gap) -> Ordering {
    gap_key(left).cmp(&gap_key(right))
}

/// The code file a resolved symbol lives in.
fn file_of(symbol: &SymbolRef) -> &str {
    symbol
        .key()
        .split_once('#')
        .map_or_else(|| symbol.key(), |(path, _)| path)
}

#[cfg(test)]
mod gap_tests {
    //! The gap tests. Every name begins `gap_` so the item's evidence command
    //! (`cargo test -- gap_`) selects exactly this module.

    use std::error::Error;

    use crate::replen_graph::{ProjectKey, Range, SymbolRef};
    use crate::replen_vault::{CodeSymbol, NotePath, Vocabulary};

    use crate::replen_coverage::gaps::{
        Categories, Gap, GapError, GapErrorKind, GapReason, GapReport, Manifests, Severity,
    };
    use crate::replen_coverage::hash::Language;
    use crate::replen_coverage::lock::Lockfile;
    use crate::replen_coverage::manifest::Manifest;
    use crate::replen_coverage::policy::{ExemptionKind, Policy, Tier};
    use crate::replen_coverage::resolve::{
        CompiledClaim, Compiler, MemorySources, NoteDocument, StaleReason, Status, UnknownReason,
        support,
    };

    type Test = Result<(), Box<dyn Error>>;

    /// The committed coverage fixtures.
    const ROOT: &str = concat!(
        concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-coverage"),
        "/../../fixtures/coverage"
    );

    /// One committed fixture.
    fn fixture(name: &str) -> Result<String, Box<dyn Error>> {
        let path = std::path::Path::new(ROOT).join(name);
        std::fs::read_to_string(&path)
            .map_err(|error| format!("{}: {error}", path.display()).into())
    }

    /// The policy fixture, parsed with its own fixture name.
    fn policy(name: &str) -> Result<Policy, Box<dyn Error>> {
        Ok(Policy::parse(
            &fixture(&format!("policy/{name}"))?,
            format!("fixtures/coverage/policy/{name}"),
        )?)
    }

    /// One manifest built from `text`.
    fn manifest(language: Language, project: &str, text: &str) -> Result<Manifest, Box<dyn Error>> {
        let project = ProjectKey::parse(project)?;
        Ok(Manifest::parse(language, &project, text)?)
    }

    /// One manifest built from a fixture.
    fn fixture_manifest(
        language: Language,
        project: &str,
        name: &str,
    ) -> Result<Manifest, Box<dyn Error>> {
        manifest(language, project, &fixture(name)?)
    }

    /// The three manifests the support world's projects need.
    fn support_manifests() -> Result<Manifests, Box<dyn Error>> {
        let mut manifests = Manifests::new();
        manifests.insert(fixture_manifest(
            Language::Rust,
            "kernel",
            "manifest/rust.txt",
        )?);
        manifests.insert(fixture_manifest(
            Language::Python,
            "runtime",
            "manifest/python.py",
        )?);
        manifests.insert(fixture_manifest(
            Language::Cpp,
            "net",
            "manifest/headers.txt",
        )?);
        Ok(manifests)
    }

    /// A compiler over a catalog with no source text and no notes.
    fn uncovered_world(entries: &[(&str, &str, &str)]) -> Result<Compiler, Box<dyn Error>> {
        let mut symbols = Vec::new();
        for (project, file, human) in entries {
            let project = ProjectKey::parse(project)?;
            let id = SymbolRef::new(&project, format!("{file}#{human}"))?;
            symbols.push(CodeSymbol::new(id, *human, *file, Range::new(0, 0, 0, 1)?)?);
        }
        Ok(
            Compiler::new(symbols, Box::new(MemorySources::new())).with_vocabulary(
                Vocabulary::new().with_projects(["kernel", "runtime", "net", "web", "client"]),
            ),
        )
    }

    /// The gap for one symbol key.
    fn gap_for<'a>(report: &'a GapReport, symbol: &str) -> Result<&'a Gap, Box<dyn Error>> {
        report
            .gaps()
            .iter()
            .find(|gap| gap.symbol().as_str() == symbol)
            .ok_or_else(|| format!("no gap for `{symbol}`").into())
    }

    /// The report position of one symbol key.
    fn position(report: &GapReport, symbol: &str) -> Result<usize, Box<dyn Error>> {
        report
            .gaps()
            .iter()
            .position(|gap| gap.symbol().as_str() == symbol)
            .ok_or_else(|| format!("no gap for `{symbol}`").into())
    }

    #[test]
    fn gap_severity_follows_the_status() -> Test {
        let policy = policy("valid.toml")?;
        let manifests = support_manifests()?;
        let open = support::note("open.md")?;
        let base = support::world("lib.rs", "mod.py", "load.cc")?;
        let lock = support::review_all(&base, std::slice::from_ref(&open), "8f1c2a4")?;

        // stale:signature is high.
        let signature = support::world("signature.rs", "mod.py", "load.cc")?;
        let report = signature.compile(std::slice::from_ref(&open), &lock);
        let gaps = GapReport::rank(&report, &policy, &manifests)?;
        let gap = gap_for(&gaps, "sources/rust/lib.rs#open")?;
        assert_eq!(gap.status(), Status::Stale(StaleReason::Signature));
        assert_eq!(gap.severity(), Severity::High, "a moved signature is high");

        // stale:body is medium.
        let body = support::world("body.rs", "mod.py", "load.cc")?;
        let report = body.compile(std::slice::from_ref(&open), &lock);
        let gaps = GapReport::rank(&report, &policy, &manifests)?;
        let gap = gap_for(&gaps, "sources/rust/lib.rs#open")?;
        assert_eq!(gap.status(), Status::Stale(StaleReason::Body));
        assert_eq!(gap.severity(), Severity::Medium, "a moved body is medium");

        // stale:snippet is medium.
        let snippet = support::note("snippet.md")?;
        let lock = support::review_all(&base, std::slice::from_ref(&snippet), "8f1c2a4")?;
        let edited = NoteDocument::new(
            snippet.path().clone(),
            snippet.source().replace("attempts += 1;", "attempts += 2;"),
        );
        let report = base.compile(&[edited], &lock);
        let gaps = GapReport::rank(&report, &policy, &manifests)?;
        let gap = gap_for(&gaps, "sources/rust/lib.rs#open")?;
        assert_eq!(gap.status(), Status::Stale(StaleReason::Snippet));
        assert_eq!(
            gap.severity(),
            Severity::Medium,
            "a moved snippet is medium"
        );

        // stale:dependency is low.
        let caller = support::note("caller.md")?;
        let lock = support::review_all(&base, std::slice::from_ref(&caller), "8f1c2a4")?;
        let dependency = support::world("dep.rs", "mod.py", "load.cc")?;
        let report = dependency.compile(std::slice::from_ref(&caller), &lock);
        let gaps = GapReport::rank(&report, &policy, &manifests)?;
        let gap = gap_for(&gaps, "sources/rust/lib.rs#caller")?;
        assert_eq!(gap.status(), Status::Stale(StaleReason::Dependency));
        assert_eq!(gap.severity(), Severity::Low, "a moved dependency is low");

        // orphaned is high, and has no tier to classify.
        let orphan = support::note("orphan.md")?;
        let lock = support::review_all(&base, std::slice::from_ref(&orphan), "8f1c2a4")?;
        let without = support::world_dropping("lib.rs", "mod.py", "load.cc", Some("helper"))?;
        let report = without.compile(std::slice::from_ref(&orphan), &lock);
        let gaps = GapReport::rank(&report, &policy, &manifests)?;
        let gap = gap_for(&gaps, "kernel::helper")?;
        assert_eq!(gap.status(), Status::Orphaned);
        assert_eq!(gap.severity(), Severity::High, "an orphan is high");
        assert_eq!(gap.tier(), None, "there is no code left to classify");
        assert_eq!(gap.path(), "internal/coverage/orphan.md");
        assert_eq!(gap.reason(), GapReason::OrphanedTarget);
        Ok(())
    }

    #[test]
    fn gap_public_symbol_without_a_note_ranks_above_a_private_one() -> Test {
        let compiler = uncovered_world(&[
            ("kernel", "src/lib.rs", "open"),
            ("kernel", "src/lib.rs", "helper"),
        ])?;
        let report = compiler.compile(&[], &Lockfile::new());
        let policy = policy("valid.toml")?;
        let mut manifests = Manifests::new();
        manifests.insert(manifest(
            Language::Rust,
            "kernel",
            "pub fn kernel::open()\n",
        )?);
        let gaps = GapReport::rank(&report, &policy, &manifests)?;
        assert_eq!(gaps.gaps().len(), 2);
        let public = gap_for(&gaps, "src/lib.rs#open")?;
        assert_eq!(public.tier(), Some(Tier::High));
        assert_eq!(public.severity(), Severity::High);
        let private = gap_for(&gaps, "src/lib.rs#helper")?;
        assert_eq!(private.tier(), Some(Tier::Low));
        assert_eq!(private.severity(), Severity::Low);
        assert_eq!(
            gaps.gaps()[0].symbol().as_str(),
            "src/lib.rs#open",
            "the public symbol with no note ranks first"
        );
        Ok(())
    }

    #[test]
    fn gap_internal_symbol_is_not_public() -> Test {
        let compiler = uncovered_world(&[("kernel", "src/lib.rs", "hidden")])?;
        let report = compiler.compile(&[], &Lockfile::new());
        let policy = policy("valid.toml")?;
        let mut manifests = Manifests::new();
        // An explicit empty manifest: the catalog carries no visibility at all,
        // so only the manifest could make this symbol public.
        manifests.insert(manifest(Language::Rust, "kernel", "impl kernel::Kernel\n")?);
        let gaps = GapReport::rank(&report, &policy, &manifests)?;
        let gap = gap_for(&gaps, "src/lib.rs#hidden")?;
        assert_eq!(gap.tier(), Some(Tier::Low));
        assert_eq!(gap.severity(), Severity::Low);
        Ok(())
    }

    #[test]
    fn gap_uncovered_takes_its_tier_rank() -> Test {
        let compiler = uncovered_world(&[
            ("kernel", "crates/private/src/lib.rs", "raised"),
            ("kernel", "crates/module/src/lib.rs", "surface"),
            ("kernel", "crates/plain/src/lib.rs", "helper"),
        ])?;
        let report = compiler.compile(&[], &Lockfile::new());
        let text = format!(
            "{}\n[[overrides]]\npath = \"crates/module/src/lib.rs\"\ntier = \"medium\"\n",
            fixture("policy/valid.toml")?
        );
        let policy = Policy::parse(&text, "fixtures/coverage/policy/gaps.toml")?;
        let mut manifests = Manifests::new();
        manifests.insert(manifest(Language::Rust, "kernel", "impl kernel::Kernel\n")?);
        let gaps = GapReport::rank(&report, &policy, &manifests)?;
        let raised = gap_for(&gaps, "crates/private/src/lib.rs#raised")?;
        assert_eq!(raised.tier(), Some(Tier::High), "the override raises it");
        assert_eq!(raised.severity(), Severity::High);
        let surface = gap_for(&gaps, "crates/module/src/lib.rs#surface")?;
        assert_eq!(surface.tier(), Some(Tier::Medium));
        assert_eq!(surface.severity(), Severity::Medium);
        let plain = gap_for(&gaps, "crates/plain/src/lib.rs#helper")?;
        assert_eq!(plain.tier(), Some(Tier::Low));
        assert_eq!(plain.severity(), Severity::Low);
        Ok(())
    }

    #[test]
    fn gap_critical_category_takes_the_tier_policy() -> Test {
        let compiler = uncovered_world(&[("kernel", "src/internal.rs", "tick")])?;
        let report = compiler.compile(&[], &Lockfile::new());
        let policy = policy("valid.toml")?;
        let project = ProjectKey::parse("kernel")?;
        let mut manifests = Manifests::new();
        manifests.insert(manifest(Language::Rust, "kernel", "impl kernel::Kernel\n")?);
        let mut categories = Categories::new();
        categories.insert(
            SymbolRef::new(&project, "src/internal.rs#tick")?,
            "kernel".to_owned(),
        );
        let gaps = GapReport::rank_with(&report, &policy, &manifests, &categories)?;
        let gap = gap_for(&gaps, "src/internal.rs#tick")?;
        assert_eq!(gap.tier(), Some(Tier::High));
        assert_eq!(gap.severity(), Severity::High);
        Ok(())
    }

    #[test]
    fn gap_manifest_is_selected_by_project_and_language() -> Test {
        let compiler = uncovered_world(&[
            ("kernel", "src/a.rs", "open"),
            ("runtime", "src/b.rs", "open"),
        ])?;
        let report = compiler.compile(&[], &Lockfile::new());
        let policy = policy("valid.toml")?;
        let mut manifests = Manifests::new();
        manifests.insert(manifest(
            Language::Rust,
            "kernel",
            "pub fn kernel::open()\n",
        )?);
        manifests.insert(manifest(
            Language::Rust,
            "runtime",
            "pub fn runtime::open()\n",
        )?);
        let gaps = GapReport::rank(&report, &policy, &manifests)?;
        assert_eq!(gaps.gaps().len(), 2);
        for gap in gaps.gaps() {
            assert_eq!(
                gap.tier(),
                Some(Tier::High),
                "{} must read its own project's manifest",
                gap.symbol()
            );
        }
        Ok(())
    }

    #[test]
    fn gap_cpp_public_header_comes_from_the_manifest() -> Test {
        let compiler = uncovered_world(&[
            ("net", "include/kernel/kernel.hpp", "kernel::Kernel::wait"),
            ("net", "src/kernel.cc", "kernel::Kernel::wait"),
        ])?;
        let report = compiler.compile(&[], &Lockfile::new());
        let policy = policy("valid.toml")?;
        let mut manifests = Manifests::new();
        manifests.insert(fixture_manifest(
            Language::Cpp,
            "net",
            "manifest/headers.txt",
        )?);
        let gaps = GapReport::rank(&report, &policy, &manifests)?;
        let public = gap_for(&gaps, "include/kernel/kernel.hpp#kernel::Kernel::wait")?;
        assert_eq!(public.tier(), Some(Tier::High));
        assert_eq!(public.severity(), Severity::High);
        let private = gap_for(&gaps, "src/kernel.cc#kernel::Kernel::wait")?;
        assert_eq!(private.tier(), Some(Tier::Low));
        assert_eq!(private.severity(), Severity::Low);
        Ok(())
    }

    #[test]
    fn gap_typescript_and_luau_manifests_are_selected() -> Test {
        let compiler = uncovered_world(&[
            ("web", "web/api.ts", "open"),
            ("client", "src/api.luau", "open"),
        ])?;
        let report = compiler.compile(&[], &Lockfile::new());
        let policy = policy("valid.toml")?;
        let mut manifests = Manifests::new();
        manifests.insert(manifest(
            Language::TypeScript,
            "web",
            "export function open(): void {}\n",
        )?);
        manifests.insert(manifest(
            Language::Luau,
            "client",
            "return { open = open }\n",
        )?);
        let gaps = GapReport::rank(&report, &policy, &manifests)?;
        assert_eq!(gaps.gaps().len(), 2);
        for gap in gaps.gaps() {
            assert_eq!(
                gap.tier(),
                Some(Tier::High),
                "{} must read its own language's manifest",
                gap.symbol()
            );
        }
        Ok(())
    }

    #[test]
    fn gap_exempt_symbol_is_separated_with_reason_and_date() -> Test {
        let compiler = uncovered_world(&[("kernel", "generated/schema.rs", "load")])?;
        let report = compiler.compile(&[], &Lockfile::new());
        let policy = policy("valid.toml")?;
        // No manifest: an exempt symbol never asks the public API question.
        let manifests = Manifests::new();
        let gaps = GapReport::rank(&report, &policy, &manifests)?;
        assert!(gaps.gaps().is_empty(), "the exempt symbol is not a gap");
        assert_eq!(gaps.exemptions().len(), 1);
        let exempt = gaps
            .exemptions()
            .first()
            .ok_or("the exemption report is empty")?;
        assert_eq!(exempt.symbol().key(), "generated/schema.rs#load");
        assert_eq!(exempt.path(), "generated/schema.rs");
        assert_eq!(exempt.kind(), ExemptionKind::Generated);
        assert!(exempt.reason().contains("generator"), "{}", exempt.reason());
        assert_eq!(exempt.review_date().to_string(), "2027-01-31");
        Ok(())
    }

    #[test]
    fn gap_a_covered_exempt_symbol_is_in_the_exemption_report() -> Test {
        let open = support::note("open.md")?;
        let base = support::world("lib.rs", "mod.py", "load.cc")?;
        let lock = support::review_all(&base, std::slice::from_ref(&open), "8f1c2a4")?;
        let report = base.compile(std::slice::from_ref(&open), &lock);
        let text = format!(
            "{}\n[[exemptions]]\npath = \"sources/rust/lib.rs\"\nkind = \"generated\"\n\
             reason = \"the whole fixture file is generated\"\nreview_date = \"2027-04-30\"\n",
            fixture("policy/valid.toml")?
        );
        let policy = Policy::parse(&text, "fixtures/coverage/policy/gaps-exempt.toml")?;
        let manifests = support_manifests()?;
        let gaps = GapReport::rank(&report, &policy, &manifests)?;
        assert!(
            gap_for(&gaps, "sources/rust/lib.rs#open").is_err(),
            "a covered exempt symbol is not a gap"
        );
        let exempt = gaps
            .exemptions()
            .iter()
            .find(|row| row.symbol().key() == "sources/rust/lib.rs#open")
            .ok_or("the covered exempt symbol is not in the exemption report")?;
        assert_eq!(exempt.kind(), ExemptionKind::Generated);
        assert_eq!(exempt.reason(), "the whole fixture file is generated");
        assert_eq!(exempt.review_date().to_string(), "2027-04-30");
        Ok(())
    }

    #[test]
    fn gap_a_covered_symbol_is_absent() -> Test {
        let open = support::note("open.md")?;
        let base = support::world("lib.rs", "mod.py", "load.cc")?;
        let lock = support::review_all(&base, std::slice::from_ref(&open), "8f1c2a4")?;
        let report = base.compile(std::slice::from_ref(&open), &lock);
        let policy = policy("valid.toml")?;
        let manifests = support_manifests()?;
        let gaps = GapReport::rank(&report, &policy, &manifests)?;
        assert!(
            gap_for(&gaps, "sources/rust/lib.rs#open").is_err(),
            "a covered symbol is not a gap"
        );
        Ok(())
    }

    #[test]
    fn gap_an_unknown_claim_is_not_covered() -> Test {
        let base = support::world("lib.rs", "mod.py", "load.cc")?;
        let report = base.compile(&[support::note("generated.md")?], &Lockfile::new());
        let claim = report
            .claims()
            .first()
            .ok_or("the generated claim is not in the report")?;
        assert_eq!(claim.status(), Status::Unknown(UnknownReason::Generated));
        let policy = policy("valid.toml")?;
        let manifests = support_manifests()?;
        let gaps = GapReport::rank(&report, &policy, &manifests)?;
        let gap = gap_for(&gaps, "sources/rust/generated.rs#generated")?;
        assert_eq!(gap.status(), Status::Uncovered);
        assert_eq!(gap.reason(), GapReason::NoNote);
        Ok(())
    }

    #[test]
    fn gap_the_order_is_stable_and_top_n_is_a_prefix() -> Test {
        let compiler = uncovered_world(&[
            ("kernel", "crates/public/src/lib.rs", "surface"),
            ("kernel", "crates/private/src/lib.rs", "raised"),
            ("kernel", "crates/anchor/src/lib.rs", "other"),
            ("kernel", "crates/plain/src/lib.rs", "helper"),
        ])?;
        let report = compiler.compile(&[], &Lockfile::new());
        let policy = policy("valid.toml")?;
        let mut manifests = Manifests::new();
        manifests.insert(manifest(
            Language::Rust,
            "kernel",
            "pub fn kernel::surface()\n",
        )?);
        let first = GapReport::rank(&report, &policy, &manifests)?;
        let second = GapReport::rank(&report, &policy, &manifests)?;
        assert_eq!(first.gaps(), second.gaps(), "two runs must agree");
        let order: Vec<&str> = first
            .gaps()
            .iter()
            .map(|gap| gap.symbol().as_str())
            .collect();
        assert_eq!(
            order,
            [
                "crates/private/src/lib.rs#raised",
                "crates/public/src/lib.rs#surface",
                "crates/anchor/src/lib.rs#other",
                "crates/plain/src/lib.rs#helper",
            ]
        );
        assert_eq!(first.top(2), &first.gaps()[..2]);
        assert_eq!(first.top(99), first.gaps());
        assert_eq!(first.count(Severity::High), 2);
        assert_eq!(first.count(Severity::Low), 2);
        Ok(())
    }

    #[test]
    fn gap_same_severity_rows_follow_the_path_not_the_insertion_order() -> Test {
        let notes = [support::note("open.md")?, support::note("python.md")?];
        let base = support::world("lib.rs", "mod.py", "load.cc")?;
        let lock = support::review_all(&base, &notes, "8f1c2a4")?;
        let changed = support::world("body.rs", "body.py", "load.cc")?;
        let report = changed.compile(&notes, &lock);
        let claim_order: Vec<&str> = report.claims().iter().map(CompiledClaim::target).collect();
        assert_eq!(
            claim_order,
            ["kernel::open", "runtime::open"],
            "the claims arrive in note order, which is the reverse of their paths"
        );
        let policy = policy("valid.toml")?;
        let manifests = support_manifests()?;
        let gaps = GapReport::rank(&report, &policy, &manifests)?;
        let rust = gap_for(&gaps, "sources/rust/lib.rs#open")?;
        let python = gap_for(&gaps, "sources/python/mod.py#open")?;
        assert_eq!(rust.status(), Status::Stale(StaleReason::Body));
        assert_eq!(python.status(), Status::Stale(StaleReason::Body));
        assert_eq!(rust.severity(), Severity::Medium);
        assert_eq!(python.severity(), Severity::Medium);
        assert!(
            position(&gaps, "sources/python/mod.py#open")?
                < position(&gaps, "sources/rust/lib.rs#open")?,
            "two same-severity gaps are ordered by path, not by insertion order"
        );
        Ok(())
    }

    #[test]
    fn gap_a_tier_breaks_a_high_severity_tie() -> Test {
        let orphan = support::note("orphan.md")?;
        // The orphan arrives first: its note path sorts before `open.md`, and
        // its status and path would also put it first. Only the tier key can
        // put the public signature gap ahead of it.
        let orphan = NoteDocument::new(
            NotePath::parse("internal/coverage/aaa-orphan.md")?,
            orphan.source().to_owned(),
        );
        let notes = [support::note("open.md")?, orphan];
        let base = support::world("lib.rs", "mod.py", "load.cc")?;
        let lock = support::review_all(&base, &notes, "8f1c2a4")?;
        let changed = support::world_dropping("signature.rs", "mod.py", "load.cc", Some("helper"))?;
        let report = changed.compile(&notes, &lock);
        let policy = policy("valid.toml")?;
        let manifests = support_manifests()?;
        let gaps = GapReport::rank(&report, &policy, &manifests)?;
        let signature = gap_for(&gaps, "sources/rust/lib.rs#open")?;
        let orphan = gap_for(&gaps, "kernel::helper")?;
        assert_eq!(signature.status(), Status::Stale(StaleReason::Signature));
        assert_eq!(signature.severity(), Severity::High);
        assert_eq!(signature.tier(), Some(Tier::High));
        assert_eq!(orphan.status(), Status::Orphaned);
        assert_eq!(orphan.severity(), Severity::High);
        assert_eq!(orphan.tier(), None, "an orphan has no tier to classify");
        assert!(
            position(&gaps, "sources/rust/lib.rs#open")? < position(&gaps, "kernel::helper")?,
            "the tier breaks the high-severity tie before the status or path does"
        );
        Ok(())
    }

    /// A snippet note for `net::load` whose path sorts before `open.md`, so
    /// the status key is the only one that can put the body gap first.
    const LOAD_SNIPPET: &str = "---\n\
        title: The loader, shown\n\
        visibility: internal\n\
        ---\n\
        \n\
        # The loader, shown\n\
        \n\
        <!-- ai:source symbol=net::load -->\n\
        \n\
        ```cpp\n\
        int load(int value) {\n\
          return value + 1;\n\
        }\n\
        ```\n";

    #[test]
    fn gap_status_breaks_a_medium_severity_tie() -> Test {
        let open = support::note("open.md")?;
        let load = NoteDocument::new(
            NotePath::parse("internal/coverage/aaa-load.md")?,
            LOAD_SNIPPET.to_owned(),
        );
        let notes = [open, load];
        let base = support::world("lib.rs", "mod.py", "load.cc")?;
        let lock = support::review_all(&base, &notes, "8f1c2a4")?;
        let edited = NoteDocument::new(
            notes[1].path().clone(),
            notes[1]
                .source()
                .replace("return value + 1;", "return value + 2;"),
        );
        let changed = support::world("body.rs", "mod.py", "load.cc")?;
        let report = changed.compile(&[notes[0].clone(), edited], &lock);
        let text = format!(
            "{}\n[[overrides]]\npath = \"sources/cpp/load.cc\"\ntier = \"high\"\n",
            fixture("policy/valid.toml")?
        );
        let policy = Policy::parse(&text, "fixtures/coverage/policy/gaps-status.toml")?;
        let manifests = support_manifests()?;
        let gaps = GapReport::rank(&report, &policy, &manifests)?;
        let body = gap_for(&gaps, "sources/rust/lib.rs#open")?;
        let snippet = gap_for(&gaps, "sources/cpp/load.cc#load")?;
        assert_eq!(body.status(), Status::Stale(StaleReason::Body));
        assert_eq!(snippet.status(), Status::Stale(StaleReason::Snippet));
        assert_eq!(body.tier(), Some(Tier::High));
        assert_eq!(snippet.tier(), Some(Tier::High));
        assert_eq!(body.severity(), Severity::Medium);
        assert_eq!(snippet.severity(), Severity::Medium);
        assert!(
            position(&gaps, "sources/rust/lib.rs#open")?
                < position(&gaps, "sources/cpp/load.cc#load")?,
            "the status breaks the medium-severity tie before the path or note does"
        );
        Ok(())
    }

    #[test]
    fn gap_a_policy_refusal_maps_to_exit_one() -> Test {
        // `rank` always builds an authored symbol target, so this mapping is
        // not reachable from it; the constructor is still the only way a
        // caller with a policy refusal can wrap one, and its exit code is 1.
        let Err(error) = Policy::parse("[tiers]\n", "fixtures/coverage/policy/gaps-error.toml")
        else {
            return Err("an incomplete tier table was accepted".into());
        };
        let refusal = GapError::policy(error);
        assert!(
            matches!(refusal.kind(), GapErrorKind::Policy(_)),
            "{refusal}"
        );
        assert_eq!(refusal.exit_code(), 1, "a policy refusal is exit 1");
        assert!(!refusal.is_cannot_run(), "the policy is fixable");
        assert!(refusal.source().is_some(), "the policy error is the source");
        Ok(())
    }

    #[test]
    fn gap_unsupported_language_refuses() -> Test {
        let policy = policy("valid.toml")?;

        let compiler = uncovered_world(&[("kernel", "src/lib.rs", "open")])?;
        let report = compiler.compile(&[], &Lockfile::new());
        let manifests = Manifests::new();
        let Err(error) = GapReport::rank(&report, &policy, &manifests) else {
            return Err("a missing manifest was read as an empty one".into());
        };
        assert!(
            matches!(
                error.kind(),
                GapErrorKind::MissingManifest {
                    language: Language::Rust,
                    ..
                }
            ),
            "{error}"
        );
        assert_eq!(error.exit_code(), 2);
        assert!(error.is_cannot_run());

        let compiler = uncovered_world(&[("kernel", "Makefile", "build")])?;
        let report = compiler.compile(&[], &Lockfile::new());
        let Err(error) = GapReport::rank(&report, &policy, &manifests) else {
            return Err("a path with no language was ranked".into());
        };
        assert!(
            matches!(
                error.kind(),
                GapErrorKind::UnsupportedLanguage { path } if path == "Makefile"
            ),
            "{error}"
        );
        assert_eq!(error.exit_code(), 2);
        Ok(())
    }
}
