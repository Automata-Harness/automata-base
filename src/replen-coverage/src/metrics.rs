//! The seven coverage metrics, as data.
//!
//! A metric is an answer to one question about the code a compile saw. This
//! module produces all seven, and it produces an [`MetricValue::Unknown`] with
//! a typed [`MetricUnknown`] reason whenever an input is missing. A missing
//! input is never a zero: an absent manifest, an off switch, an empty target
//! population or a review with no merge time is a different answer from a
//! measured 0%.
//!
//! | metric | value |
//! |---|---|
//! | `public_api` | covered public-API symbols over the manifest symbols the compile saw |
//! | `critical` | covered critical-category symbols over all critical symbols |
//! | `module` | modules with a covered overview note over all modules |
//! | `stale` | notes with at least one stale claim |
//! | `orphan` | orphaned claims |
//! | `uncovered` | uncovered symbols whose tier is `required` |
//! | `review_latency` | mean seconds from a code commit to a note review |
//!
//! # Where the inputs come from
//!
//! The public API is the [`Manifest`] V4.8b builds,
//! selected by the symbol's project and language ([`Manifests`]); it is never
//! inferred from `pub`. The critical categories are the policy's closed set and
//! the caller's [`Categories`] map; the module rule is the policy's
//! [`OverviewRule`]. Stale and orphan counts read
//! the [`CompileReport`] directly, and the uncovered count asks the same tier
//! policy the gap report asks, so no denominator is invented outside the
//! policy.
//!
//! # The public-API denominator
//!
//! `public_api` counts a symbol when it is in the compile catalog **and** the
//! manifest names it: the denominator is the manifest symbols the compile saw,
//! not every entry of the manifest. A manifest entry the catalog never saw is
//! not a target of this report, because the report answers a question about the
//! code the compile saw; checking a manifest against the catalog is a different
//! question, and this metric does not answer it. The consequence is one-sided
//! and must be stated: dropping an entry from the denominator can only raise the
//! ratio, so a manifest that names code the catalog is missing reads better than
//! it is. A caller that needs that comparison must make it itself.
//!
//! # The critical denominator
//!
//! `critical` counts a catalog symbol when the caller's [`Categories`] map
//! classifies it into one of the policy's critical categories. A catalog symbol
//! the map does not classify is [`MetricUnknown::MissingCategory`]: a partial
//! map would shrink the denominator and report a plausible ratio over a
//! population the caller did not prove, which is the one thing an unknown must
//! not become. The map must therefore be total over the catalog.
//!
//! # What a module is
//!
//! Under `selector = "path"`, a module is the directory of a symbol's file.
//! Under `selector = "file"` or `path-or-file`, a module is the file itself:
//! those policies describe a repository whose modules are one file each, and a
//! path overview then covers every file it names. `selector = "none"` defines
//! no module at all, so module coverage is [`MetricUnknown::NoModuleRule`],
//! not 0%.
//!
//! # Review latency
//!
//! A note's review event supplies the time of the review; the claim's
//! `reviewed_commit` supplies the code commit the review was against, and the
//! caller's [`CommitTimes`] maps that commit to the time it landed. A note no
//! claim of which has a reviewed commit is **excluded** from the mean and
//! counted in [`MetricValue::Mean::excluded`]. A reviewed note whose event or
//! commit time is missing is unknown, because dropping it would bias the mean
//! without saying so.
//!
//! # What this module does not do
//!
//! It renders nothing and gates nothing. A threshold, a percentage or a card is
//! a consumer's decision; this slice publishes the values.
//!
//! # Example
//!
//! ```
//! use replen_base::replen_coverage::gaps::{Categories, Manifests};
//! use replen_base::replen_coverage::lock::Lockfile;
//! use replen_base::replen_coverage::metrics::{MetricReport, MetricUnknown, MetricValue};
//! use replen_base::replen_coverage::policy::{Metric, Policy};
//! use replen_base::replen_coverage::resolve::{Compiler, MemorySources};
//!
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
//! let compiler = Compiler::new(Vec::new(), Box::new(MemorySources::new()));
//! let report = compiler.compile(&[], &Lockfile::new());
//! let metrics = MetricReport::compute(
//!     &report,
//!     &policy,
//!     &Manifests::new(),
//!     &Categories::new(),
//!     None,
//! );
//! assert_eq!(metrics.get(Metric::Stale), &MetricValue::Count(0));
//! assert_eq!(
//!     metrics.get(Metric::PublicApi),
//!     &MetricValue::Unknown(MetricUnknown::NoTargets)
//! );
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

use std::collections::{BTreeMap, BTreeSet};

use crate::replen_graph::{ProjectKey, SymbolRef};
use crate::replen_vault::NotePath;

use crate::replen_coverage::gaps::{Categories, Manifests};
use crate::replen_coverage::hash::Language;
use crate::replen_coverage::lock::ClaimKind;
use crate::replen_coverage::manifest::Manifest;
use crate::replen_coverage::policy::{
    Metric, OverviewRule, Policy, Provenance, Requirement, Target, TargetShape, Tier,
};
use crate::replen_coverage::resolve::{CompileReport, Status};

/// One review event: a human reviewed `note` at `reviewed_at`.
///
/// `reviewed_at` is Unix seconds. The event says *when* the review happened;
/// *what* code it covered is the reviewed claim's `reviewed_commit`, which
/// [`CommitTimes`] turns into a merge time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewEvent {
    note: NotePath,
    reviewed_at: u64,
}

impl ReviewEvent {
    /// A review of `note` at `reviewed_at`, in Unix seconds.
    #[must_use]
    pub const fn new(note: NotePath, reviewed_at: u64) -> Self {
        Self { note, reviewed_at }
    }

    /// The note the human reviewed.
    #[must_use]
    pub const fn note(&self) -> &NotePath {
        &self.note
    }

    /// When the review happened, in Unix seconds.
    #[must_use]
    pub const fn reviewed_at(&self) -> u64 {
        self.reviewed_at
    }
}

/// The review events the caller knows, keyed by note.
///
/// A second event for one note replaces the first: a note has one latest
/// review, and the mean must not count the same note twice.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReviewLog {
    entries: BTreeMap<NotePath, u64>,
}

impl ReviewLog {
    /// An empty log.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Record `event`, returning the time it replaced.
    pub fn record(&mut self, event: ReviewEvent) -> Option<u64> {
        self.entries.insert(event.note, event.reviewed_at)
    }

    /// When `note` was reviewed, in Unix seconds, when an event exists.
    #[must_use]
    pub fn reviewed_at(&self, note: &NotePath) -> Option<u64> {
        self.entries.get(note).copied()
    }

    /// How many notes have a review event.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether no note has a review event.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// When each code commit landed, keyed by commit id.
///
/// The caller reads this from its git layer; this crate does not shell out to
/// git and does not parse a commit object. The values are Unix seconds.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommitTimes {
    entries: BTreeMap<String, u64>,
}

impl CommitTimes {
    /// An empty map.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Record that `commit` landed at `merged_at`, returning the time it
    /// replaced.
    pub fn record(&mut self, commit: impl Into<String>, merged_at: u64) -> Option<u64> {
        self.entries.insert(commit.into(), merged_at)
    }

    /// When `commit` landed, in Unix seconds, when the caller supplied it.
    #[must_use]
    pub fn merged_at(&self, commit: &str) -> Option<u64> {
        self.entries.get(commit).copied()
    }

    /// How many commits have a time.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether no commit has a time.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// The review-side facts review latency needs.
#[derive(Debug, Clone, Copy)]
pub struct ReviewFacts<'a> {
    reviews: &'a ReviewLog,
    commits: &'a CommitTimes,
}

impl<'a> ReviewFacts<'a> {
    /// Bundle the review events and commit times.
    #[must_use]
    pub const fn new(reviews: &'a ReviewLog, commits: &'a CommitTimes) -> Self {
        Self { reviews, commits }
    }

    /// The review events.
    #[must_use]
    pub const fn reviews(&self) -> &ReviewLog {
        self.reviews
    }

    /// The commit times.
    #[must_use]
    pub const fn commits(&self) -> &CommitTimes {
        self.commits
    }
}

/// Why a metric could not be computed.
///
/// Every variant names the input that was missing or unusable. A metric with a
/// complete input is never unknown, and a zero on a complete input is a
/// [`MetricValue::Count`] or a [`MetricValue::Ratio`] numerator of zero, never
/// an `Unknown`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MetricUnknown {
    /// The policy switched the metric off, so it was not computed.
    Disabled,
    /// A symbol's path names no language whose manifest this crate can read.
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
    /// The metric has no target to count, so its denominator is zero.
    ///
    /// A ratio over nothing is undefined; reporting 0% would invent a
    /// denominator the policy and the manifest did not supply.
    NoTargets,
    /// The policy's module-overview rule is `none`, so no module exists to
    /// measure.
    NoModuleRule,
    /// A catalog symbol has no category in the caller's [`Categories`] map, so
    /// the critical denominator is incomplete.
    ///
    /// A map that classifies only some of the catalog cannot say whether the
    /// unclassified symbols are critical, and skipping them would understate
    /// the denominator. The metric is unknown rather than a ratio over a
    /// population the caller did not prove; the map must be total.
    MissingCategory {
        /// The catalog symbol the map does not classify.
        symbol: SymbolRef,
    },
    /// The review facts were not supplied, so no latency can be computed.
    MissingReviewFacts,
    /// A reviewed note has no review event.
    MissingReviewTime {
        /// The note the reviewed claim belongs to.
        note: NotePath,
    },
    /// A reviewed commit has no merge time in [`CommitTimes`].
    MissingMergeTime {
        /// The commit the review was against.
        commit: String,
    },
    /// One note's claims were reviewed against different commits.
    AmbiguousReviewCommit {
        /// The note whose claims disagree.
        note: NotePath,
    },
    /// A review event is earlier than the merge it describes.
    ReviewBeforeMerge {
        /// The note whose event is earlier.
        note: NotePath,
    },
    /// No note has a review, so the mean has no sample.
    NoReviewedNotes {
        /// How many notes were excluded because no claim of theirs is
        /// reviewed.
        excluded: u64,
    },
    /// The tier policy refused a target.
    ///
    /// The targets this module builds are authored symbols, a shape
    /// [`Policy::tier`] accepts; a refusal means the policy changed underneath
    /// the metrics, and the answer is unknown rather than a guess.
    PolicyRefused {
        /// The path whose target the policy refused.
        path: String,
    },
}

/// One metric's value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MetricValue {
    /// A coverage ratio. `denominator` is never zero in this variant.
    Ratio {
        /// How many targets are covered.
        numerator: u64,
        /// How many targets the policy and the manifest name.
        denominator: u64,
    },
    /// A count computed over a complete report. Zero is a measured zero.
    Count(u64),
    /// A mean review latency, in whole seconds.
    Mean {
        /// The mean, truncated to whole seconds.
        seconds: u64,
        /// How many reviewed notes the mean is over.
        samples: u64,
        /// How many notes were excluded because no claim of theirs is
        /// reviewed.
        excluded: u64,
    },
    /// The input the metric needs was not available.
    Unknown(MetricUnknown),
}

impl MetricValue {
    /// Whether the value is an unknown rather than a number.
    #[must_use]
    pub const fn is_unknown(&self) -> bool {
        matches!(self, Self::Unknown(_))
    }

    /// The typed reason, when the value is unknown.
    #[must_use]
    pub const fn unknown(&self) -> Option<&MetricUnknown> {
        match self {
            Self::Ratio { .. } | Self::Count(_) | Self::Mean { .. } => None,
            Self::Unknown(reason) => Some(reason),
        }
    }
}

/// The seven metrics, each a value or a typed unknown.
///
/// Every metric is present, in [`Metric::ALL`] order. A consumer reads one with
/// [`MetricReport::get`]; an off switch, a missing manifest, an empty target
/// population or a missing review time is `Unknown`, never a number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetricReport {
    public_api: MetricValue,
    critical: MetricValue,
    module: MetricValue,
    stale: MetricValue,
    orphan: MetricValue,
    uncovered: MetricValue,
    review_latency: MetricValue,
}

impl MetricReport {
    /// Compute all seven metrics from the compile report and the policy facts.
    ///
    /// `facts` is `None` when the caller has no review events or commit times;
    /// review latency is then [`MetricUnknown::MissingReviewFacts`] and every
    /// other metric is still computed. Each metric whose policy switch is off
    /// is [`MetricUnknown::Disabled`].
    #[must_use]
    pub fn compute(
        report: &CompileReport,
        policy: &Policy,
        manifests: &Manifests,
        categories: &Categories,
        facts: Option<ReviewFacts<'_>>,
    ) -> Self {
        let universe = Universe::of(report);
        Self {
            public_api: public_api(policy, manifests, &universe),
            critical: critical(policy, categories, &universe),
            module: module(report, policy, &universe),
            stale: stale(report, policy),
            orphan: orphan(report, policy),
            uncovered: uncovered(report, policy, manifests, categories),
            review_latency: review_latency(report, policy, facts),
        }
    }

    /// The value of `metric`.
    #[must_use]
    pub const fn get(&self, metric: Metric) -> &MetricValue {
        match metric {
            Metric::PublicApi => &self.public_api,
            Metric::Critical => &self.critical,
            Metric::Module => &self.module,
            Metric::Stale => &self.stale,
            Metric::Orphan => &self.orphan,
            Metric::Uncovered => &self.uncovered,
            Metric::ReviewLatency => &self.review_latency,
        }
    }

    /// The seven values, in [`Metric::ALL`] order.
    #[must_use]
    pub fn values(&self) -> [(Metric, &MetricValue); Metric::ALL.len()] {
        Metric::ALL.map(|metric| (metric, self.get(metric)))
    }
}

/// The catalog the metrics measure, split by what a reviewed claim covers.
struct Universe {
    /// Every catalog symbol the compile saw.
    all: BTreeSet<SymbolRef>,
    /// The symbols a fresh or stale claim names.
    covered: BTreeSet<SymbolRef>,
}

impl Universe {
    /// Collect the catalog from the covered claims and the uncovered rows.
    ///
    /// The union is the whole catalog: the resolver lists every catalog symbol
    /// no covered claim names as uncovered, so a draft claim's symbol is in
    /// the uncovered list even though the claim resolved.
    fn of(report: &CompileReport) -> Self {
        let mut covered = BTreeSet::new();
        for claim in report.claims() {
            if !claim.status().is_covered() {
                continue;
            }
            if let Some(fingerprint) = claim.fingerprint() {
                covered.extend(fingerprint.nodes().keys().cloned());
            }
        }
        let mut all: BTreeSet<SymbolRef> = report
            .uncovered()
            .iter()
            .map(|row| row.symbol().clone())
            .collect();
        all.extend(covered.iter().cloned());
        Self { all, covered }
    }
}

/// Public API coverage: covered public symbols over manifest symbols the
/// compile saw.
///
/// The denominator is the intersection of the catalog with the manifest, not
/// the whole manifest; [`public_api`]'s module doc says why and what that
/// costs. A symbol the catalog never saw is not a target of this report.
fn public_api(policy: &Policy, manifests: &Manifests, universe: &Universe) -> MetricValue {
    if !policy.metrics().enabled(Metric::PublicApi) {
        return disabled();
    }
    let mut numerator = 0u64;
    let mut denominator = 0u64;
    for symbol in &universe.all {
        let path = file_of(symbol);
        let Some(language) = Language::of_path(path) else {
            return MetricValue::Unknown(MetricUnknown::UnsupportedLanguage {
                path: path.to_owned(),
            });
        };
        let Some(manifest) = manifests.get(symbol.project(), language) else {
            return MetricValue::Unknown(MetricUnknown::MissingManifest {
                project: symbol.project().clone(),
                language,
                path: path.to_owned(),
            });
        };
        // The catalog is the universe: a manifest entry the compile never saw
        // is not in it, and this metric does not invent one.
        if !manifest.contains(symbol) {
            continue;
        }
        denominator += 1;
        if universe.covered.contains(symbol) {
            numerator += 1;
        }
    }
    ratio(numerator, denominator)
}

/// Critical coverage: covered critical symbols over all critical symbols.
///
/// Every catalog symbol must be classified by `categories`. An unclassified
/// symbol makes the metric [`MetricUnknown::MissingCategory`]: skipping it
/// would shrink the denominator and report a plausible ratio over a population
/// the caller did not prove.
fn critical(policy: &Policy, categories: &Categories, universe: &Universe) -> MetricValue {
    if !policy.metrics().enabled(Metric::Critical) {
        return disabled();
    }
    let mut numerator = 0u64;
    let mut denominator = 0u64;
    for symbol in &universe.all {
        let Some(category) = categories.get(symbol) else {
            return MetricValue::Unknown(MetricUnknown::MissingCategory {
                symbol: symbol.clone(),
            });
        };
        if !policy.is_critical(category) {
            continue;
        }
        denominator += 1;
        if universe.covered.contains(symbol) {
            numerator += 1;
        }
    }
    ratio(numerator, denominator)
}

/// Module coverage: modules with a covered overview note over all modules.
fn module(report: &CompileReport, policy: &Policy, universe: &Universe) -> MetricValue {
    if !policy.metrics().enabled(Metric::Module) {
        return disabled();
    }
    let rule = policy.overview_rule();
    if rule == OverviewRule::None {
        return MetricValue::Unknown(MetricUnknown::NoModuleRule);
    }
    let mut modules = BTreeSet::new();
    for symbol in &universe.all {
        if let Some(unit) = module_unit(file_of(symbol), rule) {
            modules.insert(unit);
        }
    }
    let mut covered = BTreeSet::new();
    for claim in report.claims() {
        if !claim.status().is_covered() {
            continue;
        }
        if !rule.is_overview(shape_of(claim.kind())) {
            continue;
        }
        let Some(fingerprint) = claim.fingerprint() else {
            continue;
        };
        for symbol in fingerprint.nodes().keys() {
            if let Some(unit) = module_unit(file_of(symbol), rule) {
                covered.insert(unit);
            }
        }
    }
    ratio(
        as_u64(modules.intersection(&covered).count()),
        as_u64(modules.len()),
    )
}

/// Stale count: notes with at least one stale claim.
fn stale(report: &CompileReport, policy: &Policy) -> MetricValue {
    if !policy.metrics().enabled(Metric::Stale) {
        return disabled();
    }
    let notes: BTreeSet<&str> = report
        .claims()
        .iter()
        .filter(|claim| matches!(claim.status(), Status::Stale(_)))
        .map(|claim| claim.note().as_str())
        .collect();
    MetricValue::Count(as_u64(notes.len()))
}

/// Orphan count: claims whose target no longer resolves.
fn orphan(report: &CompileReport, policy: &Policy) -> MetricValue {
    if !policy.metrics().enabled(Metric::Orphan) {
        return disabled();
    }
    let orphans = report
        .claims()
        .iter()
        .filter(|claim| claim.status() == Status::Orphaned)
        .count();
    MetricValue::Count(as_u64(orphans))
}

/// Uncovered count: uncovered symbols whose tier is `required`.
fn uncovered(
    report: &CompileReport,
    policy: &Policy,
    manifests: &Manifests,
    categories: &Categories,
) -> MetricValue {
    if !policy.metrics().enabled(Metric::Uncovered) {
        return disabled();
    }
    let mut count = 0u64;
    for row in report.uncovered() {
        let path = row.file();
        if policy.exemption_for(path).is_some() {
            continue;
        }
        let symbol = row.symbol();
        let Some(language) = Language::of_path(path) else {
            return MetricValue::Unknown(MetricUnknown::UnsupportedLanguage {
                path: path.to_owned(),
            });
        };
        let Some(manifest) = manifests.get(symbol.project(), language) else {
            return MetricValue::Unknown(MetricUnknown::MissingManifest {
                project: symbol.project().clone(),
                language,
                path: path.to_owned(),
            });
        };
        let target = Target {
            path,
            shape: TargetShape::Symbol,
            category: categories.get(symbol).map(String::as_str),
            provenance: Provenance::Authored,
            symbol: Some(symbol),
        };
        let tier = match tier_of(policy, manifest, &target) {
            Ok(tier) => tier,
            Err(unknown) => return MetricValue::Unknown(unknown),
        };
        if policy.requirement(tier) == Requirement::Required {
            count += 1;
        }
    }
    MetricValue::Count(count)
}

/// The tier the policy gives one target, or the unknown its refusal means.
///
/// [`uncovered`] builds authored symbol targets, a shape [`Policy::tier`]
/// accepts, so a refusal cannot come from those inputs: the branch is a guard
/// against a policy that changed underneath the metrics, and the answer is
/// unknown rather than a guess. This function is the one place a refusal
/// becomes [`MetricUnknown::PolicyRefused`], which is why the test can prove
/// the mapping with a target the policy does refuse.
fn tier_of(
    policy: &Policy,
    manifest: &Manifest,
    target: &Target<'_>,
) -> Result<Tier, MetricUnknown> {
    policy
        .tier(target, manifest)
        .map_err(|_| MetricUnknown::PolicyRefused {
            path: target.path.to_owned(),
        })
}

/// Mean review latency: reviewed notes' review time minus their code merge
/// time.
fn review_latency(
    report: &CompileReport,
    policy: &Policy,
    facts: Option<ReviewFacts<'_>>,
) -> MetricValue {
    if !policy.metrics().enabled(Metric::ReviewLatency) {
        return disabled();
    }
    let Some(facts) = facts else {
        return MetricValue::Unknown(MetricUnknown::MissingReviewFacts);
    };
    let mut per_note: BTreeMap<&NotePath, BTreeSet<&str>> = BTreeMap::new();
    for claim in report.claims() {
        let commits = per_note.entry(claim.note()).or_default();
        if let Some(commit) = claim.reviewed_commit() {
            commits.insert(commit);
        }
    }
    let mut samples = 0u64;
    let mut total = 0u64;
    let mut excluded = 0u64;
    for (note, commits) in per_note {
        let mut commits = commits.into_iter();
        let Some(commit) = commits.next() else {
            excluded += 1;
            continue;
        };
        if commits.next().is_some() {
            return MetricValue::Unknown(MetricUnknown::AmbiguousReviewCommit {
                note: note.clone(),
            });
        }
        let Some(reviewed_at) = facts.reviews.reviewed_at(note) else {
            return MetricValue::Unknown(MetricUnknown::MissingReviewTime { note: note.clone() });
        };
        let Some(merged_at) = facts.commits.merged_at(commit) else {
            return MetricValue::Unknown(MetricUnknown::MissingMergeTime {
                commit: commit.to_owned(),
            });
        };
        let Some(latency) = reviewed_at.checked_sub(merged_at) else {
            return MetricValue::Unknown(MetricUnknown::ReviewBeforeMerge { note: note.clone() });
        };
        samples += 1;
        total = total.saturating_add(latency);
    }
    // A mean over no sample is undefined; `checked_div` returns `None` exactly
    // when `samples` is zero, which is the unknown this metric reports.
    let Some(seconds) = total.checked_div(samples) else {
        return MetricValue::Unknown(MetricUnknown::NoReviewedNotes { excluded });
    };
    MetricValue::Mean {
        seconds,
        samples,
        excluded,
    }
}

/// The unknown answer for a metric whose policy switch is off.
const fn disabled() -> MetricValue {
    MetricValue::Unknown(MetricUnknown::Disabled)
}

/// A ratio, or `NoTargets` when there is nothing to divide by.
const fn ratio(numerator: u64, denominator: u64) -> MetricValue {
    if denominator == 0 {
        MetricValue::Unknown(MetricUnknown::NoTargets)
    } else {
        MetricValue::Ratio {
            numerator,
            denominator,
        }
    }
}

/// The file a resolved symbol lives in.
fn file_of(symbol: &SymbolRef) -> &str {
    symbol
        .key()
        .split_once('#')
        .map_or_else(|| symbol.key(), |(path, _)| path)
}

/// The module unit a file belongs to under `rule`.
fn module_unit(path: &str, rule: OverviewRule) -> Option<&str> {
    match rule {
        OverviewRule::None => None,
        OverviewRule::Path => Some(
            path.rsplit_once('/')
                .map_or(".", |(directory, _)| directory),
        ),
        OverviewRule::File | OverviewRule::PathOrFile => Some(path),
    }
}

/// The target shape a claim kind names.
const fn shape_of(kind: ClaimKind) -> TargetShape {
    match kind {
        ClaimKind::Symbol => TargetShape::Symbol,
        ClaimKind::File => TargetShape::File,
        ClaimKind::Path => TargetShape::Path,
        ClaimKind::Query => TargetShape::Query,
    }
}

/// A length as a metric count. The cast cannot truncate on a supported host;
/// saturation keeps the value total if it ever could.
fn as_u64(value: usize) -> u64 {
    u64::try_from(value).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod metrics_tests {
    //! The metric tests. Every name begins `metric_` and the module is named
    //! `metrics_tests`, so both item evidence filters - `metric_` and
    //! `metrics_` - select exactly this module.

    use std::error::Error;

    use crate::replen_graph::{ProjectKey, Range, SymbolRef};
    use crate::replen_vault::{CodeSymbol, NotePath};

    use crate::replen_coverage::gaps::{Categories, Manifests};
    use crate::replen_coverage::hash::Language;
    use crate::replen_coverage::lock::Lockfile;
    use crate::replen_coverage::manifest::Manifest;
    use crate::replen_coverage::metrics::{
        CommitTimes, MetricReport, MetricUnknown, MetricValue, ReviewEvent, ReviewFacts, ReviewLog,
        tier_of,
    };
    use crate::replen_coverage::policy::{Metric, Policy, Provenance, Target, TargetShape};
    use crate::replen_coverage::resolve::Compiler;
    use crate::replen_coverage::resolve::support;

    type Test = Result<(), Box<dyn Error>>;

    /// One policy from `fixtures/coverage/policy/`.
    fn policy(name: &str) -> Result<Policy, Box<dyn Error>> {
        Ok(Policy::parse(
            &support::fixture(&format!("policy/{name}"))?,
            format!("fixtures/coverage/policy/{name}"),
        )?)
    }

    /// One policy from `fixtures/coverage/metrics/`.
    fn metric_policy(name: &str) -> Result<Policy, Box<dyn Error>> {
        Ok(Policy::parse(
            &support::fixture(&format!("metrics/{name}"))?,
            format!("fixtures/coverage/metrics/{name}"),
        )?)
    }

    /// The three manifests the fixture world's projects need.
    fn manifests() -> Result<Manifests, Box<dyn Error>> {
        let mut manifests = Manifests::new();
        manifests.insert(manifest(
            Language::Rust,
            "kernel",
            &support::fixture("manifest/rust.txt")?,
        )?);
        manifests.insert(manifest(
            Language::Python,
            "runtime",
            &support::fixture("manifest/python.py")?,
        )?);
        manifests.insert(manifest(
            Language::Cpp,
            "net",
            &support::fixture("manifest/headers.txt")?,
        )?);
        Ok(manifests)
    }

    /// One manifest built from `text`.
    fn manifest(language: Language, project: &str, text: &str) -> Result<Manifest, Box<dyn Error>> {
        let project = ProjectKey::parse(project)?;
        Ok(Manifest::parse(language, &project, text)?)
    }

    /// The categories fixture, keyed by the fixture symbols.
    fn categories() -> Result<Categories, Box<dyn Error>> {
        categories_from("metrics/categories.tsv")
    }

    /// One categories map from `fixtures/coverage/<name>`.
    ///
    /// A line is `project<TAB>symbol<TAB>category`: the symbol's project is
    /// part of its identity, so a map cannot key a `runtime` symbol under
    /// `kernel`.
    fn categories_from(name: &str) -> Result<Categories, Box<dyn Error>> {
        let text = support::fixture(name)?;
        let mut categories = Categories::new();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let mut fields = line.split('\t');
            let (Some(project), Some(symbol), Some(category), None) =
                (fields.next(), fields.next(), fields.next(), fields.next())
            else {
                return Err(format!(
                    "{name}: a categories line is not project<TAB>symbol<TAB>category"
                )
                .into());
            };
            categories.insert(
                SymbolRef::new(&ProjectKey::parse(project)?, symbol)?,
                category.to_owned(),
            );
        }
        Ok(categories)
    }

    /// The review events fixture.
    fn reviews() -> Result<ReviewLog, Box<dyn Error>> {
        reviews_from("metrics/reviews.tsv")
    }

    /// One review log from `fixtures/coverage/<name>`.
    fn reviews_from(name: &str) -> Result<ReviewLog, Box<dyn Error>> {
        let text = support::fixture(name)?;
        let mut reviews = ReviewLog::new();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (note, reviewed_at) = line.split_once('\t').ok_or("a reviews line has no tab")?;
            reviews.record(ReviewEvent::new(
                NotePath::parse(note)?,
                reviewed_at.parse()?,
            ));
        }
        Ok(reviews)
    }

    /// The commit times fixture.
    fn commits() -> Result<CommitTimes, Box<dyn Error>> {
        commits_from("metrics/merges.tsv")
    }

    /// One commit-time map from `fixtures/coverage/<name>`.
    fn commits_from(name: &str) -> Result<CommitTimes, Box<dyn Error>> {
        let text = support::fixture(name)?;
        let mut commits = CommitTimes::new();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (commit, merged_at) = line.split_once('\t').ok_or("a merges line has no tab")?;
            commits.record(commit, merged_at.parse()?);
        }
        Ok(commits)
    }

    #[test]
    fn metric_all_seven_are_named_in_order() -> Test {
        let world = support::world("lib.rs", "mod.py", "load.cc")?;
        let report = world.compile(&[], &Lockfile::new());
        let policy = policy("valid.toml")?;
        let metrics =
            MetricReport::compute(&report, &policy, &manifests()?, &Categories::new(), None);
        let names: Vec<&str> = metrics
            .values()
            .into_iter()
            .map(|(metric, _)| metric.as_str())
            .collect();
        assert_eq!(
            names,
            [
                "public_api",
                "critical",
                "module",
                "stale",
                "orphan",
                "uncovered",
                "review_latency",
            ]
        );
        Ok(())
    }

    #[test]
    fn metric_public_api_coverage_reads_the_manifest() -> Test {
        let world = support::world("lib.rs", "mod.py", "load.cc")?;
        let policy = policy("valid.toml")?;
        let manifests = manifests()?;
        let categories = Categories::new();

        // No note: both public symbols are uncovered, so the ratio is a
        // measured zero, not an unknown.
        let report = world.compile(&[], &Lockfile::new());
        let metrics = MetricReport::compute(&report, &policy, &manifests, &categories, None);
        assert_eq!(
            metrics.get(Metric::PublicApi),
            &MetricValue::Ratio {
                numerator: 0,
                denominator: 2
            }
        );

        // One of the two public symbols is covered.
        let open = support::note("open.md")?;
        let lock = support::review_all(&world, std::slice::from_ref(&open), "8f1c2a4")?;
        let report = world.compile(std::slice::from_ref(&open), &lock);
        let metrics = MetricReport::compute(&report, &policy, &manifests, &categories, None);
        assert_eq!(
            metrics.get(Metric::PublicApi),
            &MetricValue::Ratio {
                numerator: 1,
                denominator: 2
            }
        );

        // No manifest is not an empty manifest: the metric is unknown, and it
        // is distinct from the zero ratio the empty note set produced.
        let metrics = MetricReport::compute(&report, &policy, &Manifests::new(), &categories, None);
        assert!(matches!(
            metrics.get(Metric::PublicApi),
            MetricValue::Unknown(MetricUnknown::MissingManifest { .. })
        ));
        assert_ne!(
            metrics.get(Metric::PublicApi),
            &MetricValue::Ratio {
                numerator: 0,
                denominator: 0
            }
        );
        Ok(())
    }

    #[test]
    fn metric_critical_coverage_reads_the_policy_categories() -> Test {
        let world = support::world("lib.rs", "mod.py", "load.cc")?;
        let policy = policy("valid.toml")?;
        let manifests = manifests()?;
        let categories = categories()?;
        let open = support::note("open.md")?;
        let lock = support::review_all(&world, std::slice::from_ref(&open), "8f1c2a4")?;
        let report = world.compile(std::slice::from_ref(&open), &lock);
        let metrics = MetricReport::compute(&report, &policy, &manifests, &categories, None);
        assert_eq!(
            metrics.get(Metric::Critical),
            &MetricValue::Ratio {
                numerator: 1,
                denominator: 2
            },
            "open is covered; helper is critical and uncovered; caller is not critical"
        );

        // An empty map classifies nothing, so the critical denominator is not
        // proven rather than zero: the metric is unknown, not 0% coverage.
        let metrics = MetricReport::compute(&report, &policy, &manifests, &Categories::new(), None);
        assert!(
            matches!(
                metrics.get(Metric::Critical),
                MetricValue::Unknown(MetricUnknown::MissingCategory { .. })
            ),
            "an unclassified catalog cannot read as a critical ratio"
        );
        Ok(())
    }

    #[test]
    fn metric_module_coverage_follows_the_overview_rule() -> Test {
        let world = support::world("lib.rs", "mod.py", "load.cc")?;
        let manifests = manifests()?;
        let categories = Categories::new();

        // Three directories; only the Python path overview names one.
        let path = support::note("path.md")?;
        let lock = support::review_all(&world, std::slice::from_ref(&path), "8f1c2a4")?;
        let report = world.compile(std::slice::from_ref(&path), &lock);
        let metrics = MetricReport::compute(
            &report,
            &policy("valid.toml")?,
            &manifests,
            &categories,
            None,
        );
        assert_eq!(
            metrics.get(Metric::Module),
            &MetricValue::Ratio {
                numerator: 1,
                denominator: 3
            },
            "path.md covers sources/python only"
        );

        // A file claim is not a module overview under `selector = "path"`.
        let file = support::note("file.md")?;
        let lock = support::review_all(&world, std::slice::from_ref(&file), "8f1c2a4")?;
        let report = world.compile(std::slice::from_ref(&file), &lock);
        let metrics = MetricReport::compute(
            &report,
            &policy("valid.toml")?,
            &manifests,
            &categories,
            None,
        );
        assert_eq!(
            metrics.get(Metric::Module),
            &MetricValue::Ratio {
                numerator: 0,
                denominator: 3
            }
        );

        // Under `selector = "file"` each fixture file is a module, and the
        // file claim names one of the five.
        let metrics = MetricReport::compute(
            &report,
            &metric_policy("file-overview.toml")?,
            &manifests,
            &categories,
            None,
        );
        assert_eq!(
            metrics.get(Metric::Module),
            &MetricValue::Ratio {
                numerator: 1,
                denominator: 5
            }
        );
        Ok(())
    }

    #[test]
    fn metric_stale_count_counts_notes_not_claims() -> Test {
        let world = support::world("lib.rs", "mod.py", "load.cc")?;
        let policy = policy("valid.toml")?;
        let manifests = manifests()?;
        let categories = Categories::new();

        // A complete report with no stale claim is a measured zero.
        let report = world.compile(&[], &Lockfile::new());
        let metrics = MetricReport::compute(&report, &policy, &manifests, &categories, None);
        assert_eq!(metrics.get(Metric::Stale), &MetricValue::Count(0));

        // One note with two stale claims is one stale note.
        let note = support::note("metrics-two-claims.md")?;
        let lock = support::review_all(&world, std::slice::from_ref(&note), "8f1c2a4")?;
        let stale = support::world("metrics-stale.rs", "mod.py", "load.cc")?;
        let report = stale.compile(std::slice::from_ref(&note), &lock);
        assert_eq!(
            report
                .claims()
                .iter()
                .filter(|claim| matches!(
                    claim.status(),
                    crate::replen_coverage::resolve::Status::Stale(_)
                ))
                .count(),
            2,
            "both claims moved"
        );
        let metrics = MetricReport::compute(&report, &policy, &manifests, &categories, None);
        assert_eq!(metrics.get(Metric::Stale), &MetricValue::Count(1));
        Ok(())
    }

    #[test]
    fn metric_orphan_count_counts_claims() -> Test {
        let world = support::world("lib.rs", "mod.py", "load.cc")?;
        let policy = policy("valid.toml")?;
        let manifests = manifests()?;
        let categories = Categories::new();

        let report = world.compile(&[], &Lockfile::new());
        let metrics = MetricReport::compute(&report, &policy, &manifests, &categories, None);
        assert_eq!(metrics.get(Metric::Orphan), &MetricValue::Count(0));

        let orphan = support::note("orphan.md")?;
        let lock = support::review_all(&world, std::slice::from_ref(&orphan), "8f1c2a4")?;
        let without = support::world_dropping("lib.rs", "mod.py", "load.cc", Some("helper"))?;
        let report = without.compile(std::slice::from_ref(&orphan), &lock);
        let metrics = MetricReport::compute(&report, &policy, &manifests, &categories, None);
        assert_eq!(metrics.get(Metric::Orphan), &MetricValue::Count(1));
        Ok(())
    }

    #[test]
    fn metric_uncovered_count_counts_required_symbols() -> Test {
        let world = support::world("lib.rs", "mod.py", "load.cc")?;
        let policy = policy("valid.toml")?;
        let manifests = manifests()?;
        let categories = Categories::new();

        // The two public symbols (Rust open and Python open) are required; the
        // other uncovered symbols are low and are not counted.
        let report = world.compile(&[], &Lockfile::new());
        let metrics = MetricReport::compute(&report, &policy, &manifests, &categories, None);
        assert_eq!(metrics.get(Metric::Uncovered), &MetricValue::Count(2));

        let open = support::note("open.md")?;
        let lock = support::review_all(&world, std::slice::from_ref(&open), "8f1c2a4")?;
        let report = world.compile(std::slice::from_ref(&open), &lock);
        let metrics = MetricReport::compute(&report, &policy, &manifests, &categories, None);
        assert_eq!(metrics.get(Metric::Uncovered), &MetricValue::Count(1));

        let metrics = MetricReport::compute(&report, &policy, &Manifests::new(), &categories, None);
        assert!(matches!(
            metrics.get(Metric::Uncovered),
            MetricValue::Unknown(MetricUnknown::MissingManifest { .. })
        ));
        Ok(())
    }

    #[test]
    fn metric_review_latency_means_reviewed_notes() -> Test {
        let world = support::world("lib.rs", "mod.py", "load.cc")?;
        let policy = policy("valid.toml")?;
        let manifests = manifests()?;
        let categories = Categories::new();
        let open = support::note("open.md")?;
        let caller = support::note("caller.md")?;
        let generated = support::note("generated.md")?;
        let reviewed = [open.clone(), caller.clone()];
        let lock = support::review_all(&world, &reviewed, "8f1c2a4")?;

        // open and caller are reviewed; generated is not, so it is excluded
        // from the mean and counted separately.
        let notes = [open, caller, generated];
        let report = world.compile(&notes, &lock);
        let reviews = reviews()?;
        let commits = commits()?;
        let metrics = MetricReport::compute(
            &report,
            &policy,
            &manifests,
            &categories,
            Some(ReviewFacts::new(&reviews, &commits)),
        );
        assert_eq!(
            metrics.get(Metric::ReviewLatency),
            &MetricValue::Mean {
                seconds: 800,
                samples: 2,
                excluded: 1
            }
        );
        Ok(())
    }

    #[test]
    fn metric_review_latency_missing_input_is_unknown() -> Test {
        let world = support::world("lib.rs", "mod.py", "load.cc")?;
        let policy = policy("valid.toml")?;
        let manifests = manifests()?;
        let categories = Categories::new();
        let open = support::note("open.md")?;
        let caller = support::note("caller.md")?;
        let reviewed = [open.clone(), caller.clone()];
        let lock = support::review_all(&world, &reviewed, "8f1c2a4")?;
        let notes = [open, caller];
        let report = world.compile(&notes, &lock);

        let metrics = MetricReport::compute(&report, &policy, &manifests, &categories, None);
        assert_eq!(
            metrics.get(Metric::ReviewLatency),
            &MetricValue::Unknown(MetricUnknown::MissingReviewFacts)
        );

        let empty_reviews = ReviewLog::new();
        let commits = commits()?;
        let metrics = MetricReport::compute(
            &report,
            &policy,
            &manifests,
            &categories,
            Some(ReviewFacts::new(&empty_reviews, &commits)),
        );
        assert!(matches!(
            metrics.get(Metric::ReviewLatency),
            MetricValue::Unknown(MetricUnknown::MissingReviewTime { .. })
        ));

        let reviews = reviews()?;
        let empty_commits = CommitTimes::new();
        let metrics = MetricReport::compute(
            &report,
            &policy,
            &manifests,
            &categories,
            Some(ReviewFacts::new(&reviews, &empty_commits)),
        );
        assert_eq!(
            metrics.get(Metric::ReviewLatency),
            &MetricValue::Unknown(MetricUnknown::MissingMergeTime {
                commit: "8f1c2a4".to_owned()
            })
        );

        // No reviewed note at all: the mean has no sample, and the excluded
        // count says how many notes were left out.
        let generated = support::note("generated.md")?;
        let unreviewed = world.compile(std::slice::from_ref(&generated), &Lockfile::new());
        let metrics = MetricReport::compute(
            &unreviewed,
            &policy,
            &manifests,
            &categories,
            Some(ReviewFacts::new(&reviews, &commits)),
        );
        assert_eq!(
            metrics.get(Metric::ReviewLatency),
            &MetricValue::Unknown(MetricUnknown::NoReviewedNotes { excluded: 1 })
        );
        Ok(())
    }

    #[test]
    fn metric_module_without_a_rule_is_unknown() -> Test {
        let world = support::world("lib.rs", "mod.py", "load.cc")?;
        let report = world.compile(&[], &Lockfile::new());
        // `selector = "none"` defines no module at all: there is no denominator
        // to divide by, so the answer is unknown, not 0%.
        let metrics = MetricReport::compute(
            &report,
            &metric_policy("no-module-rule.toml")?,
            &manifests()?,
            &categories()?,
            None,
        );
        assert_eq!(
            metrics.get(Metric::Module),
            &MetricValue::Unknown(MetricUnknown::NoModuleRule)
        );
        assert_ne!(
            metrics.get(Metric::Module),
            &MetricValue::Ratio {
                numerator: 0,
                denominator: 0
            }
        );
        Ok(())
    }

    #[test]
    fn metric_unsupported_language_is_unknown() -> Test {
        let path = support::fixture("metrics/unsupported-path.txt")?
            .trim()
            .to_owned();
        let mut catalog = support::catalog(
            &support::fixture("sources/rust/lib.rs")?,
            &support::fixture("sources/python/mod.py")?,
            &support::fixture("sources/cpp/load.cc")?,
        )?;
        // A catalog symbol whose file names no language this crate reads: no
        // manifest can be selected for it, so no denominator can be built.
        catalog.push(CodeSymbol::new(
            support::id("kernel", &path, "note")?,
            "note",
            path.clone(),
            Range::new(0, 0, 1, 0)?,
        )?);
        let world = Compiler::new(
            catalog,
            Box::new(support::sources("lib.rs", "mod.py", "load.cc")?),
        );
        let report = world.compile(&[], &Lockfile::new());
        let metrics = MetricReport::compute(
            &report,
            &policy("valid.toml")?,
            &manifests()?,
            &categories()?,
            None,
        );
        assert_eq!(
            metrics.get(Metric::PublicApi),
            &MetricValue::Unknown(MetricUnknown::UnsupportedLanguage { path })
        );
        Ok(())
    }

    #[test]
    fn metric_a_refused_target_is_unknown_not_skipped() -> Test {
        let policy = policy("valid.toml")?;
        let manifest = manifest(
            Language::Rust,
            "kernel",
            &support::fixture("manifest/rust.txt")?,
        )?;
        // `uncovered` always carries the symbol identity, a target this policy
        // accepts, so its refusal branch is defensive. The mapping it would
        // take is `tier_of`, and the fixture's target is one the policy does
        // refuse: the mapping must be an unknown, never a skipped row.
        let text = support::fixture("metrics/refused-target.tsv")?;
        let line = text
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty() && !line.starts_with('#'))
            .ok_or("the refused-target fixture has no target")?;
        let mut fields = line.split('\t');
        let (Some(path), Some(shape), Some(symbol)) = (fields.next(), fields.next(), fields.next())
        else {
            return Err("a refused-target line is not path<TAB>shape<TAB>symbol".into());
        };
        assert_eq!(fields.next(), None, "the fixture has extra fields");
        let shape = TargetShape::of(shape).ok_or("the fixture's shape is not a shape")?;
        assert_eq!(symbol, "none", "the fixture's target carries no symbol");
        let target = Target {
            path,
            shape,
            category: None,
            provenance: Provenance::Authored,
            symbol: None,
        };
        assert_eq!(
            tier_of(&policy, &manifest, &target),
            Err(MetricUnknown::PolicyRefused {
                path: path.to_owned()
            })
        );
        Ok(())
    }

    #[test]
    fn metric_ambiguous_review_commit_is_unknown() -> Test {
        let world = support::world("lib.rs", "mod.py", "load.cc")?;
        let note = support::note("metrics-two-claims.md")?;
        // One note, two claims, two reviewed commits: "the note's latency" is
        // not one number, so the mean is unknown rather than an average over
        // an arbitrary choice.
        let mut lock = Lockfile::new();
        let first = world.compile(std::slice::from_ref(&note), &lock);
        for (index, claim) in first.claims().iter().enumerate() {
            let commit = if index == 0 { "8f1c2a4" } else { "0badc0de" };
            lock.mark_reviewed(&world.review(&note, claim.id(), commit)?);
        }
        let second = world.compile(std::slice::from_ref(&note), &lock);
        lock.apply(&second);
        let report = world.compile(std::slice::from_ref(&note), &lock);
        assert_eq!(
            report
                .claims()
                .iter()
                .filter(|claim| claim.reviewed_commit().is_some())
                .count(),
            2,
            "both claims are reviewed, against different commits"
        );
        let reviews = reviews_from("metrics/reviews-ambiguous.tsv")?;
        let commits = commits_from("metrics/merges-ambiguous.tsv")?;
        let metrics = MetricReport::compute(
            &report,
            &policy("valid.toml")?,
            &manifests()?,
            &categories()?,
            Some(ReviewFacts::new(&reviews, &commits)),
        );
        assert_eq!(
            metrics.get(Metric::ReviewLatency),
            &MetricValue::Unknown(MetricUnknown::AmbiguousReviewCommit {
                note: note.path().clone()
            })
        );
        Ok(())
    }

    #[test]
    fn metric_review_before_merge_is_unknown() -> Test {
        let world = support::world("lib.rs", "mod.py", "load.cc")?;
        let open = support::note("open.md")?;
        let lock = support::review_all(&world, std::slice::from_ref(&open), "8f1c2a4")?;
        let report = world.compile(std::slice::from_ref(&open), &lock);
        let reviews = reviews_from("metrics/reviews-before-merge.tsv")?;
        let commits = commits()?;
        // A review earlier than the merge it describes cannot be a latency;
        // clamping it to zero would report a measured answer to an input that
        // contradicts itself.
        let metrics = MetricReport::compute(
            &report,
            &policy("valid.toml")?,
            &manifests()?,
            &categories()?,
            Some(ReviewFacts::new(&reviews, &commits)),
        );
        assert_eq!(
            metrics.get(Metric::ReviewLatency),
            &MetricValue::Unknown(MetricUnknown::ReviewBeforeMerge {
                note: open.path().clone()
            })
        );
        Ok(())
    }

    #[test]
    fn metric_public_api_denominator_is_the_manifest_the_compile_saw() -> Test {
        let world = support::world("lib.rs", "mod.py", "load.cc")?;
        let report = world.compile(&[], &Lockfile::new());
        let base = manifest(
            Language::Rust,
            "kernel",
            &support::fixture("manifest/rust.txt")?,
        )?;
        let text = format!(
            "{}\n{}",
            support::fixture("manifest/rust.txt")?,
            support::fixture("manifest/rust-unseen.txt")?
        );
        let extra = manifest(Language::Rust, "kernel", &text)?;
        assert_eq!(extra.len(), base.len() + 1, "the fixture adds one entry");
        assert!(
            !report
                .uncovered()
                .iter()
                .any(|row| row.symbol().key().contains("never_seen")),
            "the catalog never saw the extra entry"
        );

        let mut manifests = manifests()?;
        manifests.insert(extra);
        let metrics = MetricReport::compute(
            &report,
            &policy("valid.toml")?,
            &manifests,
            &categories()?,
            None,
        );
        // The denominator is the manifest symbols the compile saw, not every
        // entry of the manifest: the unseen entry is not counted, so the ratio
        // is the same one the smaller manifest produced.
        assert_eq!(
            metrics.get(Metric::PublicApi),
            &MetricValue::Ratio {
                numerator: 0,
                denominator: 2
            }
        );
        Ok(())
    }

    #[test]
    fn metric_partial_categories_cannot_read_as_coverage() -> Test {
        let world = support::world("lib.rs", "mod.py", "load.cc")?;
        let open = support::note("open.md")?;
        let lock = support::review_all(&world, std::slice::from_ref(&open), "8f1c2a4")?;
        let report = world.compile(std::slice::from_ref(&open), &lock);

        // The map classifies all but one catalog symbol, and that symbol is
        // critical and uncovered. Skipping it would turn the true 1/2 into a
        // 1/1 - 100% coverage of the symbols the map happens to name - so the
        // metric is unknown and names the symbol it cannot classify.
        let partial = categories_from("metrics/partial-categories.tsv")?;
        let metrics = MetricReport::compute(
            &report,
            &policy("valid.toml")?,
            &manifests()?,
            &partial,
            None,
        );
        assert_eq!(
            metrics.get(Metric::Critical),
            &MetricValue::Unknown(MetricUnknown::MissingCategory {
                symbol: support::id("kernel", "sources/rust/lib.rs", "helper")?
            })
        );
        assert_ne!(
            metrics.get(Metric::Critical),
            &MetricValue::Ratio {
                numerator: 1,
                denominator: 1
            },
            "a partial map must not read as 100%"
        );

        // The total map is a ratio over the whole catalog, not an unknown.
        let metrics = MetricReport::compute(
            &report,
            &policy("valid.toml")?,
            &manifests()?,
            &categories()?,
            None,
        );
        assert_eq!(
            metrics.get(Metric::Critical),
            &MetricValue::Ratio {
                numerator: 1,
                denominator: 2
            }
        );
        Ok(())
    }

    #[test]
    fn metric_a_disabled_metric_is_unknown_not_zero() -> Test {
        let world = support::world("lib.rs", "mod.py", "load.cc")?;
        let report = world.compile(&[], &Lockfile::new());
        let policy = metric_policy("disabled.toml")?;
        let metrics =
            MetricReport::compute(&report, &policy, &manifests()?, &Categories::new(), None);
        for metric in Metric::ALL {
            assert_eq!(
                metrics.get(metric),
                &MetricValue::Unknown(MetricUnknown::Disabled),
                "{metric} must be unknown when its switch is off"
            );
        }
        assert_ne!(metrics.get(Metric::Stale), &MetricValue::Count(0));
        Ok(())
    }
}
