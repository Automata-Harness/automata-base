//! What a gap becomes: one documentation item per module, never per symbol.
//!
//! [`crate::replen_coverage::gaps`] ranks absences; this module turns them into work. The
//! distinction it exists to hold is the one `SPEC.md` draws: *a tool may name a
//! gap; it may not invent a priority or a ready item.*
//!
//! # One item per module
//!
//! A module is the code file a gap's symbol lives in. Every `high` gap in one
//! module produces **one** [`GapDraft`], and the draft names every symbol and
//! its severity. Ten undocumented functions in `crates/x/src/lib.rs` are one
//! item, because the note they need is one note: a per-symbol item would
//! schedule ten lanes to write one file, and a single item for the whole report
//! would be a lane nobody can finish in a sitting.
//!
//! # The three severities, three answers
//!
//! | severity | at [`Boundary::Running`] | at [`Boundary::Closing`] |
//! |---|---|---|
//! | `high` | one draft per module | one draft per module |
//! | `medium` | reported | one sweep draft |
//! | `low` | reported | reported |
//!
//! Medium batches at the milestone boundary because a moved body is a review of
//! a note that already exists, and reviewing is what a boundary is for. Low is
//! reported only: a moved dependency still has a note that describes the
//! symbol, so nothing is missing that a lane could write.
//!
//! A module may appear in both a per-module draft and the sweep - its high gaps
//! are authored now, its medium ones reviewed at the boundary. The sweep holds
//! a key of its own rather than each module's, because the plan store refuses a
//! key held twice in one wave (`duplicate-exclusive-key`) and does not serialise
//! it: a sweep that repeated a module's key would make the plan holding both
//! drafts invalid, and neither could be created. What keeps the two out of one
//! wave is the scheduler's scope rule, which serialises two items whose globs
//! can name one path - and the sweep's scope names every module it sweeps.
//!
//! # No priority, and no ready item
//!
//! A [`GapDraft`] is not an item. It is a [`crate::replen_plan::Draft`]'s content plus the
//! approval that lets it become one:
//!
//! ```text
//! GapDraft --approve(Plan | Human)--> ApprovedDraft --into_plan_draft--> replen_base::replen_plan::Draft
//! ```
//!
//! There is no other route. [`GapDraft::approve`] refuses an actor that does not
//! own content ([`Role::may_mutate_content`]), and [`ApprovedDraft`] is the only
//! type with [`ApprovedDraft::into_plan_draft`], so a draft the Plan agent has
//! not approved cannot reach the plan store at all - not because a check would
//! catch it, but because the value to pass does not exist: the draft's content
//! is private, so not even a `&Revision` can be taken from an unapproved draft.
//!
//! The draft also chooses no priority. Size and effort are the estimate's
//! ([`crate::replen_plan::tools::Tools::estimate`]), and a [`crate::replen_plan::tools::Revision`]
//! has no field for them, so the item a draft becomes carries the board's
//! defaults until somebody estimates it.
//!
//! # Nothing here writes anything
//!
//! This crate writes no board file under the marker and no plan export. A draft is a value;
//! [`ApprovedDraft::into_plan_draft`] hands it to
//! [`crate::replen_plan::tools::Tools::create`], which is A6.2's one door into the plan
//! store, and the caller decides where the resulting [`crate::replen_plan::ItemChange`]
//! is persisted. Drafting is a pure function of the report, so the same gap set
//! produces the same drafts in the same order: modules by path, symbols in
//! report order.
//!
//! # A gap it cannot draft is reported, not guessed
//!
//! A draft needs a **derivable scope**: a module that is a legal scope glob and
//! exclusive key, and an evidence command derived from the crate the module
//! belongs to (`crates/<crate>/...` is `cargo test -p <crate> --locked`). A gap
//! whose target no longer resolves has no code module
//! ([`UndraftedReason::NoModule`]); a module outside `crates/` has no derivable
//! evidence ([`UndraftedReason::NoEvidence`]). Both appear in
//! [`DraftPlan::undrafted`] with the reason, and neither becomes an item. A
//! guessed scope would be a lane told to edit a path nobody chose.
//!
//! # Exemptions draft nothing
//!
//! [`crate::replen_coverage::gaps::GapReport`] keeps an exempt symbol out of its gap list, so a
//! module whose every symbol is exempt has no gaps and therefore no draft. The
//! test `gap_draft_a_module_of_only_exempt_symbols_drafts_nothing` pins that,
//! and it reds if the exemption split in [`crate::replen_coverage::gaps`] is removed.
//!
//! # Example
//!
//! ```
//! use replen_base::replen_coverage::gaps::{GapReport, Manifests};
//! use replen_base::replen_coverage::gaps_draft::{Boundary, DraftPlan};
//! use replen_base::replen_coverage::hash::Language;
//! use replen_base::replen_coverage::lock::Lockfile;
//! use replen_base::replen_coverage::manifest::Manifest;
//! use replen_base::replen_coverage::policy::Policy;
//! use replen_base::replen_coverage::resolve::{Compiler, MemorySources};
//! use replen_base::replen_graph::{ProjectKey, Range, SymbolRef};
//! use replen_base::replen_plan::Role;
//! use replen_base::replen_vault::{CodeSymbol, Vocabulary};
//!
//! let project = ProjectKey::parse("kernel")?;
//! let id = SymbolRef::new(&project, "crates/kernel/src/lib.rs#open")?;
//! let symbol = CodeSymbol::new(id, "open", "crates/kernel/src/lib.rs", Range::new(0, 0, 0, 1)?)?;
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
//! let plan = DraftPlan::draft(&gaps, Boundary::Running);
//! assert_eq!(plan.drafts().len(), 1, "one draft for the module");
//! assert_eq!(plan.drafts()[0].symbols().len(), 1, "naming every symbol");
//! let approved = plan.drafts()[0].clone().approve(Role::Plan)?;
//! assert_eq!(approved.approved_by(), Role::Plan);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use crate::replen_core::PlanId;
use crate::replen_plan::tools::Revision;
use crate::replen_plan::{Creator, ExclusiveKey, Glob, ModelCriterion, Role};

use crate::replen_coverage::gaps::{Gap, GapReason, GapSymbol, Severity};
use crate::replen_coverage::policy::Tier;
use crate::replen_coverage::resolve::Status;

/// Where in the milestone a report is read.
///
/// The boundary is an argument and not a clock reading: this crate has no clock,
/// and a draft that depended on the wall time would not be reproducible from its
/// inputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Boundary {
    /// The milestone is still running: only high gaps draft.
    Running,
    /// The milestone is closing: the medium gaps batch into one sweep draft.
    Closing,
}

impl Boundary {
    /// The spelling a report uses.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Closing => "closing",
        }
    }
}

impl fmt::Display for Boundary {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// The code file a gap's symbol lives in: the unit a draft is per.
///
/// The scope glob and the exclusive key are derived once, here, and a module is
/// only ever built from a path both accept. That is what makes "the draft's
/// scope is derivable" a fact about the type rather than a hope about the
/// caller: there is no [`Module`] whose scope this crate cannot name.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Module {
    path: String,
    scope: Glob,
    key: ExclusiveKey,
}

impl Module {
    /// The module a gap belongs to, when its target still resolves.
    ///
    /// An orphaned claim, or a stale claim whose status names no symbol, has no
    /// code left to name: [`GapSymbol::Named`] carries the text the note wrote,
    /// which is not a module. That gap is reported instead.
    fn of(gap: &Gap) -> Option<Self> {
        let GapSymbol::Resolved(symbol) = gap.symbol() else {
            return None;
        };
        let path = symbol
            .key()
            .split_once('#')
            .map_or_else(|| symbol.key(), |(path, _)| path);
        Self::parse(path)
    }

    /// The module `path` names, when it is a path a scope glob accepts.
    fn parse(path: &str) -> Option<Self> {
        Some(Self {
            path: path.to_owned(),
            scope: Glob::parse(path).ok()?,
            key: ExclusiveKey::parse(path).ok()?,
        })
    }

    /// The path, as the code catalog spells it.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.path
    }

    /// The scope glob the draft declares for this module.
    #[must_use]
    pub const fn scope(&self) -> &Glob {
        &self.scope
    }

    /// The exclusive key the draft holds for this module, so no two items in one
    /// wave write the same module's documentation.
    #[must_use]
    pub const fn key(&self) -> &ExclusiveKey {
        &self.key
    }
}

impl fmt::Display for Module {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.path)
    }
}

/// One symbol a draft names, with the severity and reason the report gave it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftedSymbol {
    symbol: GapSymbol,
    severity: Severity,
    status: Status,
    reason: GapReason,
    tier: Option<Tier>,
}

impl DraftedSymbol {
    /// The symbol, severity, status, reason and tier of one gap.
    fn of(gap: &Gap) -> Self {
        Self {
            symbol: gap.symbol().clone(),
            severity: gap.severity(),
            status: gap.status(),
            reason: gap.reason(),
            tier: gap.tier(),
        }
    }

    /// The symbol the gap was about.
    #[must_use]
    pub const fn symbol(&self) -> &GapSymbol {
        &self.symbol
    }

    /// The action rank the report produced.
    #[must_use]
    pub const fn severity(&self) -> Severity {
        self.severity
    }

    /// The status the resolver produced.
    #[must_use]
    pub const fn status(&self) -> Status {
        self.status
    }

    /// Why the gap exists.
    #[must_use]
    pub const fn reason(&self) -> GapReason {
        self.reason
    }

    /// The policy tier, when the target still resolves.
    #[must_use]
    pub const fn tier(&self) -> Option<Tier> {
        self.tier
    }

    /// The one-line entry the draft's description carries.
    fn line(&self) -> String {
        let tier = self
            .tier
            .map_or_else(String::new, |tier| format!(", tier `{tier}`"));
        format!(
            "`{}` - {} - {} (`{}`{tier})",
            self.symbol.as_str(),
            self.severity,
            self.reason,
            self.status.as_str()
        )
    }
}

/// What a draft is for: one module, or the medium sweep.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DraftKind {
    /// The high gaps of one module.
    Module,
    /// The medium gaps of every module, at the milestone boundary.
    Sweep,
}

impl DraftKind {
    /// The spelling a report uses.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Module => "module",
            Self::Sweep => "sweep",
        }
    }
}

impl fmt::Display for DraftKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// A proposed documentation item, before the Plan agent approves it.
///
/// This type is not an item and cannot become one: see [`GapDraft::approve`]. It
/// carries the content a [`crate::replen_plan::Draft`] would carry - title, description,
/// acceptance, scope and exclusive keys - and nothing else. In particular it
/// carries no size, no effort and no priority: those are the estimate's, and the
/// type has no field for them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GapDraft {
    kind: DraftKind,
    modules: Vec<Module>,
    symbols: Vec<DraftedSymbol>,
    severity: Severity,
    content: Revision,
}

impl GapDraft {
    /// What the draft is for.
    #[must_use]
    pub const fn kind(&self) -> DraftKind {
        self.kind
    }

    /// The modules the draft may touch, in path order.
    #[must_use]
    pub fn modules(&self) -> &[Module] {
        &self.modules
    }

    /// Every symbol the draft names, in report order.
    #[must_use]
    pub fn symbols(&self) -> &[DraftedSymbol] {
        &self.symbols
    }

    /// The highest severity the draft was raised for.
    #[must_use]
    pub const fn severity(&self) -> Severity {
        self.severity
    }

    /// The content the approved item will carry.
    ///
    /// Private on purpose, and this is the whole of the gate: a public accessor
    /// returning a `&Revision` would let a caller hand an unapproved draft's
    /// content to [`crate::replen_plan::Draft::of`] and [`crate::replen_plan::tools::Tools::create`],
    /// which makes an `open` item without [`GapDraft::approve`] ever running.
    /// `ApprovedDraft::into_plan_draft` is therefore the only route to a
    /// [`Revision`], and the test `gap_draft_hands_out_no_unapproved_revision`
    /// reds if a public method starts returning one.
    #[cfg(test)]
    #[must_use]
    const fn content(&self) -> &Revision {
        &self.content
    }

    /// Ask the Plan agent to approve the draft.
    ///
    /// The approval is the gate: an unapproved draft is not dispatchable, and
    /// this is the only way to obtain the [`ApprovedDraft`] that
    /// [`ApprovedDraft::into_plan_draft`] consumes.
    ///
    /// # Errors
    ///
    /// [`DraftErrorKind::ActorNotPermitted`] when `actor` does not own content
    /// ([`Role::may_mutate_content`]): an implementer or a reviewer may propose
    /// a draft, but only the Plan agent or the human may approve one.
    pub fn approve(self, actor: Role) -> Result<ApprovedDraft, DraftError> {
        if !actor.may_mutate_content() {
            return Err(DraftError {
                kind: DraftErrorKind::ActorNotPermitted { actor },
            });
        }
        Ok(ApprovedDraft {
            draft: self,
            approved_by: actor,
        })
    }
}

/// A draft the Plan agent has approved, and the only route into the plan store.
///
/// The type exists so that "an unapproved draft is not dispatchable" is a fact
/// about the values a caller can hold rather than a check a caller remembers to
/// run. There is no public constructor and no other way to reach
/// [`ApprovedDraft::into_plan_draft`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovedDraft {
    draft: GapDraft,
    approved_by: Role,
}

impl ApprovedDraft {
    /// The draft that was approved.
    #[must_use]
    pub const fn draft(&self) -> &GapDraft {
        &self.draft
    }

    /// Who approved it.
    #[must_use]
    pub const fn approved_by(&self) -> Role {
        self.approved_by
    }

    /// The [`crate::replen_plan::Draft`] A6.2's plan store creates the item from.
    ///
    /// The creator is [`Creator::Plan`] because a gap report wrote it, which is
    /// the fact the Orchestrator's human gate reads: an item the plan wrote may
    /// be withdrawn without asking the owner. Nothing is written here; the
    /// caller hands the value to [`crate::replen_plan::tools::Tools::create`].
    #[must_use]
    pub fn into_plan_draft(self, plan: PlanId) -> crate::replen_plan::Draft {
        crate::replen_plan::Draft::of(plan, Creator::Plan, self.draft.content)
    }
}

/// A gap that was not drafted, and why.
///
/// Reported rather than guessed: a draft whose scope this crate cannot derive
/// would be a lane told to edit a path nobody chose.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Undrafted {
    gap: Gap,
    reason: UndraftedReason,
}

impl Undrafted {
    /// The gap that was left alone.
    #[must_use]
    pub const fn gap(&self) -> &Gap {
        &self.gap
    }

    /// Why it was left alone.
    #[must_use]
    pub const fn reason(&self) -> UndraftedReason {
        self.reason
    }
}

/// Why a gap produced no draft.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UndraftedReason {
    /// The gap's target no longer resolves, or its path is not a scope glob, so
    /// there is no code module to name.
    NoModule,
    /// The module is not inside `crates/<crate>/`, so no evidence command is
    /// derivable and the draft would have nothing to prove itself with.
    NoEvidence,
}

impl UndraftedReason {
    /// The spelling a report uses.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NoModule => "no-module",
            Self::NoEvidence => "no-evidence",
        }
    }
}

impl fmt::Display for UndraftedReason {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Everything one report drafts, sweeps and reports.
///
/// The four lists are the whole answer: the drafts to approve, the sweep to
/// approve at the boundary, the gaps that are reported only, and the gaps that
/// could not be drafted. Nothing here is written anywhere.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DraftPlan {
    drafts: Vec<GapDraft>,
    sweep: Option<GapDraft>,
    reported: Vec<Gap>,
    undrafted: Vec<Undrafted>,
}

impl DraftPlan {
    /// Turn a gap report into drafts.
    ///
    /// The answer is a pure function of `report` and `boundary`: modules are
    /// ordered by path and the symbols within each draft keep the report's
    /// order, so two calls over the same report are equal.
    #[must_use]
    pub fn draft(report: &crate::replen_coverage::gaps::GapReport, boundary: Boundary) -> Self {
        let mut high: BTreeMap<Module, (String, Vec<DraftedSymbol>)> = BTreeMap::new();
        let mut medium: BTreeMap<Module, (String, Vec<DraftedSymbol>)> = BTreeMap::new();
        let mut evidence: BTreeMap<Module, Option<String>> = BTreeMap::new();
        let mut reported = Vec::new();
        let mut undrafted = Vec::new();

        for gap in report.gaps() {
            let severity = gap.severity();
            let drafted = match severity {
                Severity::High => true,
                Severity::Medium => boundary == Boundary::Closing,
                Severity::Low => false,
            };
            if !drafted {
                reported.push(gap.clone());
                continue;
            }
            let Some(module) = Module::of(gap) else {
                undrafted.push(Undrafted {
                    gap: gap.clone(),
                    reason: UndraftedReason::NoModule,
                });
                continue;
            };
            let command = evidence
                .entry(module.clone())
                .or_insert_with(|| evidence_of(&module))
                .clone();
            let Some(command) = command else {
                undrafted.push(Undrafted {
                    gap: gap.clone(),
                    reason: UndraftedReason::NoEvidence,
                });
                continue;
            };
            let bucket = match severity {
                Severity::High => &mut high,
                Severity::Medium | Severity::Low => &mut medium,
            };
            bucket
                .entry(module)
                .or_insert_with(|| (command, Vec::new()))
                .1
                .push(DraftedSymbol::of(gap));
        }

        let drafts = high
            .into_iter()
            .map(|(module, (command, symbols))| module_draft(module, command, symbols))
            .collect();
        let sweep = if medium.is_empty() {
            None
        } else {
            sweep_draft(medium)
        };
        Self {
            drafts,
            sweep,
            reported,
            undrafted,
        }
    }

    /// The per-module drafts, in module path order.
    #[must_use]
    pub fn drafts(&self) -> &[GapDraft] {
        &self.drafts
    }

    /// The medium sweep, when the boundary produced one.
    #[must_use]
    pub const fn sweep(&self) -> Option<&GapDraft> {
        self.sweep.as_ref()
    }

    /// The gaps that are reported and never drafted, in report order.
    #[must_use]
    pub fn reported(&self) -> &[Gap] {
        &self.reported
    }

    /// The gaps that could not be drafted, in report order.
    #[must_use]
    pub fn undrafted(&self) -> &[Undrafted] {
        &self.undrafted
    }

    /// How many drafts the report produced, the sweep included.
    #[must_use]
    pub fn len(&self) -> usize {
        self.drafts.len() + usize::from(self.sweep.is_some())
    }

    /// Whether the report produced no draft at all.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.drafts.is_empty() && self.sweep.is_none()
    }
}

/// A draft that could not be approved.
#[derive(Debug)]
pub struct DraftError {
    kind: DraftErrorKind,
}

impl DraftError {
    /// What went wrong.
    #[must_use]
    pub const fn kind(&self) -> &DraftErrorKind {
        &self.kind
    }
}

impl fmt::Display for DraftError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.kind)
    }
}

impl std::error::Error for DraftError {}

/// What prevented the approval.
#[derive(Debug)]
pub enum DraftErrorKind {
    /// The role that asked does not own an item's content.
    ActorNotPermitted {
        /// Who asked.
        actor: Role,
    },
}

impl fmt::Display for DraftErrorKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ActorNotPermitted { actor } => write!(
                formatter,
                "`{actor}` does not own an item's content, so it cannot approve a draft; \
                 only the Plan agent or the human may"
            ),
        }
    }
}

/// The exclusive key the medium sweep holds.
///
/// The sweep is one item covering every module's medium gaps, so it holds one
/// key rather than each module's. Repeating a module's key would collide with
/// that module's own draft: the plan store refuses a key held twice in one wave
/// (`duplicate-exclusive-key`) instead of serialising the two, so the plan
/// holding both drafts would not validate and neither could be created.
const SWEEP_KEY: &str = "coverage/sweep";

/// [`SWEEP_KEY`], as the plan store's key type.
///
/// [`ExclusiveKey`] validates on the way in and this crate may not `unwrap`, so
/// the constant is parsed here. A constant that stopped being a legal key would
/// make the sweep vanish, which
/// `gap_draft_medium_batches_into_one_sweep_at_the_boundary` reds on.
fn sweep_key() -> Option<ExclusiveKey> {
    ExclusiveKey::parse(SWEEP_KEY).ok()
}

/// The evidence command a module's crate implies.
///
/// `crates/<crate>/...` is `cargo test -p <crate> --locked`. A module outside
/// `crates/` has no crate this crate can name, and the answer is `None` rather
/// than a guess: the caller reports the gap and a human writes the evidence.
fn evidence_of(module: &Module) -> Option<String> {
    let rest = module.as_str().strip_prefix("crates/")?;
    let (name, tail) = rest.split_once('/')?;
    if tail.is_empty() {
        return None;
    }
    let mut bytes = name.bytes();
    if !bytes.next().is_some_and(|byte| byte.is_ascii_lowercase()) {
        return None;
    }
    if !name
        .bytes()
        .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
    {
        return None;
    }
    Some(format!("cargo test -p {name} --locked"))
}

/// One module's draft, from its high gaps.
fn module_draft(module: Module, command: String, symbols: Vec<DraftedSymbol>) -> GapDraft {
    let severity = symbols
        .iter()
        .map(|symbol| symbol.severity)
        .max()
        .unwrap_or(Severity::High);
    let title = format!(
        "The {module} module has {} high documentation gaps",
        symbols.len()
    );
    let mut lines: Vec<String> = vec![
        String::from(
            "Drafted from the coverage gap report: one documentation item per module, \
             never one per symbol.",
        ),
        String::new(),
        String::from("The module's high-severity gaps:"),
        String::new(),
    ];
    for symbol in &symbols {
        lines.push(symbol.line());
    }
    lines.push(String::new());
    lines.push(format!("Evidence: `{command}`."));
    lines.push(String::new());
    lines.push(String::from("Review checklist:"));
    lines.push(String::new());
    lines.push(String::from(
        "- [ ] Every symbol above has a reviewed note in the vault.",
    ));
    lines.push(String::from(
        "- [ ] The module's note names each symbol above.",
    ));
    lines.push(format!("- [ ] `{command}` is green."));
    let description = lines.join("\n");
    let content = Revision::new(title)
        .with_description(description)
        .with_acceptance([command])
        .with_scope([module.scope().clone()])
        .with_exclusive([module.key().clone()])
        .with_criteria([ModelCriterion::Role]);
    GapDraft {
        kind: DraftKind::Module,
        modules: vec![module],
        symbols,
        severity,
        content,
    }
}

/// The medium sweep, from every module's medium gaps.
///
/// [`None`] only when [`SWEEP_KEY`] is not a legal key, which the medium test
/// reds on: a sweep that could not name its own key would hold a module's.
fn sweep_draft(medium: BTreeMap<Module, (String, Vec<DraftedSymbol>)>) -> Option<GapDraft> {
    let key = sweep_key()?;
    let mut modules = Vec::new();
    let mut symbols = Vec::new();
    let mut commands = BTreeSet::new();
    for (module, (command, drafted)) in medium {
        modules.push(module);
        symbols.extend(drafted);
        commands.insert(command);
    }
    let severity = symbols
        .iter()
        .map(|symbol| symbol.severity)
        .max()
        .unwrap_or(Severity::Medium);
    let title = format!(
        "The milestone boundary sweeps {} medium documentation gaps",
        symbols.len()
    );
    let mut lines: Vec<String> = vec![
        String::from(
            "Drafted from the coverage gap report at the milestone boundary: the medium \
             severity gaps batch into this one sweep, so the boundary costs one item rather \
             than one per module.",
        ),
        String::new(),
        String::from("The medium-severity gaps:"),
        String::new(),
    ];
    for symbol in &symbols {
        lines.push(symbol.line());
    }
    lines.push(String::new());
    lines.push(String::from("Evidence:"));
    lines.push(String::new());
    for command in &commands {
        lines.push(format!("- `{command}`"));
    }
    lines.push(String::new());
    lines.push(String::from("Review checklist:"));
    lines.push(String::new());
    lines.push(String::from(
        "- [ ] Every symbol above has a reviewed note in the vault.",
    ));
    for command in &commands {
        lines.push(format!("- [ ] `{command}` is green."));
    }
    let description = lines.join("\n");
    let content = Revision::new(title)
        .with_description(description)
        .with_acceptance(commands)
        .with_scope(modules.iter().map(Module::scope).cloned())
        .with_exclusive([key])
        .with_criteria([ModelCriterion::Role]);
    Some(GapDraft {
        kind: DraftKind::Sweep,
        modules,
        symbols,
        severity,
        content,
    })
}

#[cfg(test)]
mod draft_tests {
    //! The draft tests. Every name begins `gap_draft` except the item's
    //! evidence test, `gap_creates_draft`, which the item names.

    use std::collections::BTreeMap;
    use std::error::Error;

    use crate::replen_core::{ItemId, PlanId};
    use crate::replen_graph::{ProjectKey, Range, SymbolRef};
    use crate::replen_plan::{
        Command, Creator, Effort, Glob, ItemState, KnownSkills, ModelCriterion, Plan, PlanName,
        Role, Size, Tools, WorkItem,
    };
    use crate::replen_vault::{CodeSymbol, Vocabulary};

    use crate::replen_coverage::gaps::{GapReport, Manifests, Severity};
    use crate::replen_coverage::gaps_draft::{
        Boundary, DraftErrorKind, DraftKind, DraftPlan, UndraftedReason,
    };
    use crate::replen_coverage::hash::Language;
    use crate::replen_coverage::lock::Lockfile;
    use crate::replen_coverage::manifest::Manifest;
    use crate::replen_coverage::policy::Policy;
    use crate::replen_coverage::resolve::{Compiler, MemorySources, Status, support};

    type Test = Result<(), Box<dyn Error>>;

    /// The committed coverage fixtures.
    const ROOT: &str = concat!(
        concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-coverage"),
        "/../../fixtures/coverage"
    );

    /// This module's own source, so a test can assert it writes nothing.
    const SOURCE: &str = include_str!("gaps_draft.rs");

    /// The production half of this file: everything before the test module.
    ///
    /// The structural tests below read it rather than the whole file, so a
    /// helper in a test cannot be mistaken for a property of the drafting code.
    fn production_source() -> &'static str {
        SOURCE
            .split_once("\n#[cfg(test)]")
            .map_or(SOURCE, |(production, _)| production)
    }

    /// The production half with its comment lines removed.
    ///
    /// Comments may name the board - the module documentation does - but the
    /// code may not.
    fn production_code() -> String {
        production_source()
            .lines()
            .filter(|line| !line.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// One committed fixture.
    fn fixture(name: &str) -> Result<String, Box<dyn Error>> {
        let path = std::path::Path::new(ROOT).join(name);
        std::fs::read_to_string(&path)
            .map_err(|error| format!("{}: {error}", path.display()).into())
    }

    /// The valid policy plus one extra block, parsed with its own fixture name.
    fn policy(extra: &str) -> Result<Policy, Box<dyn Error>> {
        let text = format!("{}\n{extra}", fixture("policy/valid.toml")?);
        Ok(Policy::parse(&text, "fixtures/coverage/policy/draft.toml")?)
    }

    /// The policy the drafting tests use: `crates/module/src/lib.rs` is medium,
    /// `crates/private/src/lib.rs` is high (from `valid.toml`), and everything
    /// else falls through to the public-API manifest.
    fn draft_policy() -> Result<Policy, Box<dyn Error>> {
        policy(
            "\n[[overrides]]\npath = \"crates/module/src/lib.rs\"\ntier = \"medium\"\n\
             \n[[overrides]]\npath = \"crates/plain/src/lib.rs\"\ntier = \"low\"\n",
        )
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

    /// The kernel Rust manifest, which makes `surface` public API.
    fn rust_manifests() -> Result<Manifests, Box<dyn Error>> {
        let project = ProjectKey::parse("kernel")?;
        let mut manifests = Manifests::new();
        manifests.insert(Manifest::parse(
            Language::Rust,
            &project,
            "pub fn kernel::surface()\n",
        )?);
        Ok(manifests)
    }

    /// The three manifests the support world's projects need.
    fn support_manifests() -> Result<Manifests, Box<dyn Error>> {
        let mut manifests = Manifests::new();
        for (language, project, name) in [
            (Language::Rust, "kernel", "manifest/rust.txt"),
            (Language::Python, "runtime", "manifest/python.py"),
            (Language::Cpp, "net", "manifest/headers.txt"),
        ] {
            let project_key = ProjectKey::parse(project)?;
            manifests.insert(Manifest::parse(language, &project_key, &fixture(name)?)?);
        }
        Ok(manifests)
    }

    /// A ranked report over `entries`.
    fn ranked(entries: &[(&str, &str, &str)]) -> Result<GapReport, Box<dyn Error>> {
        let compiler = uncovered_world(entries)?;
        let report = compiler.compile(&[], &Lockfile::new());
        Ok(GapReport::rank(
            &report,
            &draft_policy()?,
            &rust_manifests()?,
        )?)
    }

    /// A plan the drafting tests create items in.
    fn plan_for(id: PlanId) -> Result<Plan, Box<dyn Error>> {
        Ok(Plan::new(id, PlanName::parse("m6")?, 100))
    }

    #[test]
    fn gap_creates_draft() -> Test {
        // The item's evidence test: a high gap becomes a draft, the draft names
        // every symbol and its severity, and it is a real work item once the
        // Plan agent approves it.
        let gaps = ranked(&[
            ("kernel", "crates/public/src/lib.rs", "surface"),
            ("kernel", "crates/public/src/lib.rs", "helper"),
        ])?;
        assert_eq!(gaps.count(Severity::High), 1);

        let drafts = DraftPlan::draft(&gaps, Boundary::Running);
        assert_eq!(drafts.drafts().len(), 1, "one draft for the module");
        let draft = &drafts.drafts()[0];
        assert_eq!(draft.kind(), DraftKind::Module);
        assert_eq!(draft.modules().len(), 1);
        assert_eq!(draft.modules()[0].as_str(), "crates/public/src/lib.rs");
        assert_eq!(draft.severity(), Severity::High);
        assert!(
            draft
                .symbols()
                .iter()
                .any(|symbol| symbol.symbol().as_str() == "crates/public/src/lib.rs#surface"),
            "the draft names the public symbol"
        );
        assert!(
            draft.content().description.contains("high"),
            "the draft names each symbol's severity: {}",
            draft.content().description
        );
        assert!(
            draft.content().description.contains("Review checklist:"),
            "the draft carries a review checklist"
        );
        assert_eq!(
            draft.content().acceptance,
            ["cargo test -p public --locked"],
            "the evidence is derived from the module's crate"
        );

        // Approval is the gate, and the approved draft becomes an item through
        // A6.2's plan store.
        let approved = draft.clone().approve(Role::Plan)?;
        assert_eq!(approved.approved_by(), Role::Plan);
        let mut board: BTreeMap<PlanId, Plan> = BTreeMap::new();
        let id = PlanId::parse("plan_0000000000000000000000000a")?;
        board.insert(id, plan_for(id)?);
        let skills = KnownSkills::empty();
        let mut tools = Tools::new(&mut board, &skills);
        let change = tools.create(approved.into_plan_draft(id))?;
        let item = &change.after;
        assert_eq!(item.creator, Some(Creator::Plan));
        assert_eq!(item.state, ItemState::Open);
        assert_eq!(
            item.title,
            "The crates/public/src/lib.rs module has 1 high documentation gaps"
        );
        assert_eq!(item.acceptance, ["cargo test -p public --locked"]);
        assert_eq!(item.scope.len(), 1);
        assert_eq!(item.exclusive.len(), 1);
        assert!(
            item.description.contains("Review checklist:"),
            "the item carries the checklist: {}",
            item.description
        );
        Ok(())
    }

    #[test]
    fn gap_draft_is_one_per_module_not_one_per_symbol() -> Test {
        // Three high symbols in one module, one in another: two drafts, not
        // four. The module is the unit.
        let gaps = ranked(&[
            ("kernel", "crates/public/src/lib.rs", "surface"),
            ("kernel", "crates/private/src/lib.rs", "raised"),
            ("kernel", "crates/private/src/lib.rs", "also"),
            ("kernel", "crates/private/src/lib.rs", "third"),
        ])?;
        assert_eq!(gaps.count(Severity::High), 4);
        let drafts = DraftPlan::draft(&gaps, Boundary::Running);
        assert_eq!(drafts.drafts().len(), 2, "one draft per module");
        let order: Vec<&str> = drafts
            .drafts()
            .iter()
            .map(|draft| draft.modules()[0].as_str())
            .collect();
        assert_eq!(
            order,
            ["crates/private/src/lib.rs", "crates/public/src/lib.rs"],
            "drafts are ordered by module path"
        );
        let private = &drafts.drafts()[0];
        assert_eq!(private.symbols().len(), 3, "every symbol of the module");
        for symbol in private.symbols() {
            assert_eq!(symbol.severity(), Severity::High);
        }
        Ok(())
    }

    #[test]
    fn gap_draft_needs_plan_approval_before_it_is_an_item() -> Test {
        let gaps = ranked(&[("kernel", "crates/public/src/lib.rs", "surface")])?;
        let drafts = DraftPlan::draft(&gaps, Boundary::Running);
        let draft = drafts
            .drafts()
            .first()
            .ok_or("the high gap produced no draft")?
            .clone();

        // An actor that does not own content cannot approve, so it cannot reach
        // the plan store.
        for actor in [
            Role::Implementer,
            Role::Reviewer,
            Role::Orchestrator,
            Role::Coordinator,
        ] {
            let Err(error) = draft.clone().approve(actor) else {
                return Err(format!("`{actor}` must not be able to approve a draft").into());
            };
            assert!(
                matches!(
                    error.kind(),
                    DraftErrorKind::ActorNotPermitted { actor: refused } if *refused == actor
                ),
                "{error}"
            );
        }

        // The Plan agent and the human may.
        assert!(draft.clone().approve(Role::Plan).is_ok());
        assert!(draft.approve(Role::Human).is_ok());
        Ok(())
    }

    #[test]
    fn gap_draft_chooses_no_priority_of_its_own() -> Test {
        // The draft has no size and no effort field, and the item it becomes
        // carries the board's defaults until somebody estimates it.
        let gaps = ranked(&[("kernel", "crates/public/src/lib.rs", "surface")])?;
        let draft = DraftPlan::draft(&gaps, Boundary::Running)
            .drafts()
            .first()
            .ok_or("no draft")?
            .clone();
        let id = PlanId::parse("plan_0000000000000000000000000a")?;
        let mut board: BTreeMap<PlanId, Plan> = BTreeMap::new();
        board.insert(id, plan_for(id)?);
        let skills = KnownSkills::empty();
        let mut tools = Tools::new(&mut board, &skills);
        let change = tools.create(draft.approve(Role::Plan)?.into_plan_draft(id))?;
        assert_eq!(change.after.size, Size::M, "the estimate owns the size");
        assert_eq!(
            change.after.effort,
            Effort::Medium,
            "the estimate owns the effort"
        );
        Ok(())
    }

    #[test]
    fn gap_draft_medium_batches_into_one_sweep_at_the_boundary() -> Test {
        // Neither `other` nor `second` is on the manifest, so the override is
        // what makes them medium; a public symbol can never drop below high.
        let gaps = ranked(&[
            ("kernel", "crates/module/src/lib.rs", "other"),
            ("kernel", "crates/module/src/lib.rs", "second"),
            ("kernel", "crates/plain/src/lib.rs", "helper"),
        ])?;
        assert_eq!(gaps.count(Severity::Medium), 2);
        assert_eq!(gaps.count(Severity::Low), 1);

        // Mid-milestone, medium is reported and nothing sweeps.
        let running = DraftPlan::draft(&gaps, Boundary::Running);
        assert!(
            running.drafts().is_empty(),
            "no high gap, so no module draft"
        );
        assert!(running.sweep().is_none(), "the boundary has not come");
        assert_eq!(
            running.reported().len(),
            3,
            "two medium and one low are reported"
        );

        // At the boundary, the two medium gaps batch into one sweep.
        let closing = DraftPlan::draft(&gaps, Boundary::Closing);
        assert_eq!(closing.drafts(), []);
        let sweep = closing.sweep().ok_or("the boundary produced no sweep")?;
        assert_eq!(sweep.kind(), DraftKind::Sweep);
        assert_eq!(sweep.symbols().len(), 2, "one sweep, not one per symbol");
        assert_eq!(sweep.severity(), Severity::Medium);
        assert_eq!(
            closing.reported().len(),
            1,
            "only the low gap is still reported"
        );
        assert_eq!(closing.reported()[0].severity(), Severity::Low);
        assert_eq!(closing.len(), 1, "the sweep counts as one draft");
        Ok(())
    }

    #[test]
    fn gap_draft_low_is_reported_only() -> Test {
        let gaps = ranked(&[("kernel", "crates/plain/src/lib.rs", "helper")])?;
        assert_eq!(gaps.count(Severity::Low), 1);
        for boundary in [Boundary::Running, Boundary::Closing] {
            let drafts = DraftPlan::draft(&gaps, boundary);
            assert_eq!(drafts.drafts(), [], "a low gap drafts no module");
            assert!(drafts.sweep().is_none(), "a low gap never sweeps");
            assert!(drafts.is_empty());
            assert_eq!(drafts.reported().len(), 1, "it is reported at {boundary}");
            assert_eq!(drafts.reported()[0].severity(), Severity::Low);
        }
        Ok(())
    }

    #[test]
    fn gap_draft_a_module_of_only_exempt_symbols_drafts_nothing() -> Test {
        let gaps = ranked(&[("kernel", "generated/schema.rs", "load")])?;
        assert!(gaps.is_empty(), "an exempt symbol is not a gap");
        assert_eq!(gaps.exemptions().len(), 1);
        let drafts = DraftPlan::draft(&gaps, Boundary::Closing);
        assert!(
            drafts.is_empty(),
            "a module with only exempt symbols drafts nothing"
        );
        assert_eq!(drafts.reported(), []);
        assert_eq!(drafts.undrafted(), []);
        Ok(())
    }

    #[test]
    fn gap_draft_a_gap_with_no_module_is_reported_not_drafted() -> Test {
        // An orphaned claim's target no longer resolves, so there is no code
        // module to name: the gap is high, and it is reported, not drafted.
        let orphan = support::note("orphan.md")?;
        let base = support::world("lib.rs", "mod.py", "load.cc")?;
        let lock = support::review_all(&base, std::slice::from_ref(&orphan), "8f1c2a4")?;
        let without = support::world_dropping("lib.rs", "mod.py", "load.cc", Some("helper"))?;
        let report = without.compile(std::slice::from_ref(&orphan), &lock);
        let gaps = GapReport::rank(&report, &policy("")?, &support_manifests()?)?;
        let orphaned = gaps
            .gaps()
            .iter()
            .find(|gap| gap.status() == Status::Orphaned)
            .ok_or("the dropped symbol left no orphan gap")?;
        assert_eq!(orphaned.severity(), Severity::High, "an orphan is high");

        let drafts = DraftPlan::draft(&gaps, Boundary::Running);
        let without_module: Vec<&str> = drafts
            .undrafted()
            .iter()
            .filter(|undrafted| undrafted.reason() == UndraftedReason::NoModule)
            .map(|undrafted| undrafted.gap().symbol().as_str())
            .collect();
        assert_eq!(
            without_module,
            ["kernel::helper"],
            "the orphan is the gap with no module"
        );
        assert!(
            drafts.drafts().iter().all(|draft| draft
                .symbols()
                .iter()
                .all(|symbol| symbol.symbol().as_str() != "kernel::helper")),
            "no draft names the symbol whose code is gone"
        );
        Ok(())
    }

    #[test]
    fn gap_draft_a_module_outside_a_crate_is_reported_not_drafted() -> Test {
        // `sources/rust/lib.rs` is a legal scope glob, but it names no crate, so
        // no evidence command is derivable.
        let gaps = ranked(&[("kernel", "sources/rust/lib.rs", "surface")])?;
        assert_eq!(gaps.count(Severity::High), 1);
        let drafts = DraftPlan::draft(&gaps, Boundary::Running);
        assert_eq!(drafts.drafts(), [], "no evidence, so no draft");
        assert_eq!(drafts.reported(), []);
        assert_eq!(drafts.undrafted().len(), 1);
        assert_eq!(
            drafts.undrafted()[0].reason(),
            UndraftedReason::NoEvidence,
            "the reason is named"
        );
        assert_eq!(
            drafts.undrafted()[0].gap().symbol().as_str(),
            "sources/rust/lib.rs#surface"
        );
        Ok(())
    }

    #[test]
    fn gap_draft_is_deterministic() -> Test {
        let gaps = ranked(&[
            ("kernel", "crates/public/src/lib.rs", "surface"),
            ("kernel", "crates/private/src/lib.rs", "raised"),
            ("kernel", "crates/module/src/lib.rs", "medium"),
            ("kernel", "crates/plain/src/lib.rs", "helper"),
        ])?;
        for boundary in [Boundary::Running, Boundary::Closing] {
            let first = DraftPlan::draft(&gaps, boundary);
            let second = DraftPlan::draft(&gaps, boundary);
            assert_eq!(first, second, "two runs must agree at {boundary}");
            let order: Vec<&str> = first
                .drafts()
                .iter()
                .map(|draft| draft.modules()[0].as_str())
                .collect();
            let mut sorted = order.clone();
            sorted.sort_unstable();
            assert_eq!(order, sorted, "modules are in path order");
        }
        Ok(())
    }

    #[test]
    fn gap_draft_mutates_no_existing_item() -> Test {
        let gaps = ranked(&[("kernel", "crates/public/src/lib.rs", "surface")])?;
        let draft = DraftPlan::draft(&gaps, Boundary::Running)
            .drafts()
            .first()
            .ok_or("no draft")?
            .clone();
        let id = PlanId::parse("plan_0000000000000000000000000a")?;
        let mut board: BTreeMap<PlanId, Plan> = BTreeMap::new();
        let mut plan = plan_for(id)?;
        let skills = KnownSkills::empty();
        let existing = WorkItem::new(
            ItemId::parse("item_0000000000000000000000000b")?,
            id,
            "an item that was already there",
        )
        .with_creator(Creator::User)
        .with_acceptance(["cargo test -p replen-coverage --locked"])
        .with_scope([Glob::parse("crates/replen-coverage/**")?])
        .with_criteria([ModelCriterion::Role]);
        plan.apply(
            Command::Create {
                actor: Role::Plan,
                item: existing,
            },
            &skills,
        )?;
        board.insert(id, plan);
        let before: Vec<WorkItem> = board[&id].items().cloned().collect();

        let mut tools = Tools::new(&mut board, &skills);
        tools.create(draft.approve(Role::Plan)?.into_plan_draft(id))?;

        let after: Vec<WorkItem> = board[&id].items().cloned().collect();
        assert_eq!(after.len(), 2, "the draft added an item");
        assert!(after.contains(&before[0]), "the existing item is unchanged");
        Ok(())
    }

    #[test]
    fn gap_draft_writes_no_file() -> Test {
        // Only the production half is inspected: the test helpers below read a
        // fixture with `std::fs`, and that is a read in a test, not a write in
        // the drafting code.
        let code = production_code();
        // The needles are assembled at run time: a literal in this test's own
        // source would make the test find itself.
        let filesystem = ["std", "fs"].join("::");
        assert!(
            !code.contains(&filesystem),
            "the drafting module must not touch the filesystem"
        );
        let board = [crate::replen_core::WORKSPACE_MARKER, "todo"].join("/");
        assert!(
            !code.contains(&board),
            "the drafting module must not name the board's directory"
        );
        let create = ["File", "create"].join("::");
        assert!(
            !code.contains(&create),
            "the drafting module must not create a file"
        );
        Ok(())
    }

    #[test]
    fn gap_draft_leaves_the_crate_unchanged() -> Test {
        // The behavioural half of the test above. A source scan is a guardrail
        // an alias defeats; this asserts the fact the scan stands for - that
        // drafting a report writes nothing - by taking a snapshot of every file
        // in this crate before and after two drafting runs and comparing them.
        // The function takes no path, so there is nowhere for it to write.
        let root =
            std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-coverage"));
        let gaps = ranked(&[
            ("kernel", "crates/public/src/lib.rs", "surface"),
            ("kernel", "crates/module/src/lib.rs", "medium"),
        ])?;
        let before = snapshot(root)?;
        for boundary in [Boundary::Running, Boundary::Closing] {
            let plan = DraftPlan::draft(&gaps, boundary);
            assert!(
                !plan.is_empty(),
                "the snapshot is only worth taking if drafting happened"
            );
        }
        assert_eq!(
            snapshot(root)?,
            before,
            "drafting changed a file under {}",
            root.display()
        );
        Ok(())
    }

    /// A file's size and modification time.
    type Stamp = (u64, Option<std::time::SystemTime>);

    /// Every file under `root`, with its size and modification time.
    fn snapshot(
        root: &std::path::Path,
    ) -> Result<BTreeMap<std::path::PathBuf, Stamp>, Box<dyn Error>> {
        let mut files = BTreeMap::new();
        let mut pending = vec![root.to_path_buf()];
        while let Some(directory) = pending.pop() {
            for entry in std::fs::read_dir(&directory)? {
                let entry = entry?;
                let path = entry.path();
                let metadata = entry.metadata()?;
                if metadata.is_dir() {
                    pending.push(path);
                } else {
                    files.insert(path, (metadata.len(), metadata.modified().ok()));
                }
            }
        }
        Ok(files)
    }

    #[test]
    fn gap_draft_module_and_sweep_create_into_one_plan() -> Test {
        // One module can hold a high gap and a medium one: `surface` is public
        // API (high), `other` is overridden to medium in the same file. The
        // module draft is authored now and the medium gap is swept at the
        // boundary, and the plan that holds both must validate - the store
        // refuses a key held twice in one wave (`duplicate-exclusive-key`), it
        // does not serialise it, so the sweep must not repeat the module's key.
        let gaps = ranked(&[
            ("kernel", "crates/module/src/lib.rs", "surface"),
            ("kernel", "crates/module/src/lib.rs", "other"),
        ])?;
        assert_eq!(gaps.count(Severity::High), 1, "the public symbol");
        assert_eq!(gaps.count(Severity::Medium), 1, "the overridden symbol");

        let drafts = DraftPlan::draft(&gaps, Boundary::Closing);
        assert_eq!(drafts.drafts().len(), 1, "the high gap drafts the module");
        let module_draft = drafts.drafts()[0].clone();
        let sweep = drafts
            .sweep()
            .ok_or("the boundary produced no sweep")?
            .clone();
        assert_eq!(sweep.symbols().len(), 1, "the medium gap is swept");
        assert_eq!(
            sweep.modules()[0].as_str(),
            "crates/module/src/lib.rs",
            "the sweep names the module the module draft also names"
        );

        // The overlap is real, and the two keys must not meet.
        assert_eq!(
            module_draft.modules()[0].key(),
            sweep.modules()[0].key(),
            "both drafts are about the same module"
        );
        assert!(
            module_draft
                .content()
                .exclusive
                .iter()
                .all(|key| !sweep.content().exclusive.contains(key)),
            "the sweep must hold its own key, not the module's: {:?} vs {:?}",
            module_draft.content().exclusive,
            sweep.content().exclusive
        );

        let id = PlanId::parse("plan_0000000000000000000000000a")?;
        let mut board: BTreeMap<PlanId, Plan> = BTreeMap::new();
        board.insert(id, plan_for(id)?);
        let skills = KnownSkills::empty();
        {
            let mut tools = Tools::new(&mut board, &skills);
            let module_item =
                tools.create(module_draft.approve(Role::Plan)?.into_plan_draft(id))?;
            let sweep_item = tools.create(sweep.approve(Role::Plan)?.into_plan_draft(id))?;
            assert_eq!(module_item.after.state, ItemState::Open);
            assert_eq!(sweep_item.after.state, ItemState::Open);
        }
        assert_eq!(
            board[&id].items().count(),
            2,
            "the plan holds both drafts, so the store accepted them"
        );
        Ok(())
    }

    #[test]
    fn gap_draft_hands_out_no_unapproved_revision() -> Test {
        // The gate is the absence of a value, not a check: an unapproved draft
        // must have no way to yield a `Revision`, because
        // `crate::replen_plan::Draft::of` + `Tools::create` turn any `Revision` into an
        // `open` item. `ApprovedDraft::into_plan_draft` is the only route, so no
        // public method may return one and no field of the draft may be public.
        let code = production_code();
        let revision = ["Revi", "sion"].concat();
        for signature in public_signatures(&code) {
            assert!(
                !signature.contains(&revision),
                "a public method hands out a `Revision`, which bypasses the \
                 Plan agent's approval: {signature}"
            );
        }
        let public_field = ["pub", "content"].join(" ");
        assert!(
            !code.contains(&public_field),
            "the draft's content must stay private, or a caller can reach \
             `crate::replen_plan::Draft::of` without approving the draft"
        );
        Ok(())
    }

    /// Every `pub fn` signature in `code`, up to its opening brace.
    fn public_signatures(code: &str) -> Vec<&str> {
        code.match_indices("pub fn ")
            .map(|(start, _)| {
                let rest = &code[start..];
                &rest[..rest.find('{').unwrap_or(rest.len())]
            })
            .collect()
    }
}
