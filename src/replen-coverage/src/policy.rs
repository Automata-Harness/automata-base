//! The tier policy: what documentation a target needs, and what is exempt.
//!
//! Not every symbol needs a note. This module is the answer to *which ones do*,
//! and it answers from one file, `coverage.toml` under the marker ([`policy_path`]). The
//! tiers are [`Tier`]:
//!
//! | tier | resolved when | requirement |
//! |---|---|---|
//! | `high` | the target is on the public API manifest, or its category is critical | required and gated |
//! | `medium` | the target is a module overview | reported |
//! | `low` | the target is private | reported |
//! | `exempt` | generated, vendored or test-only code, with a dated exemption | ignored |
//!
//! The ladder is evaluated by [`Policy::tier`]. A public-API answer comes from
//! the [`PublicApi`] trait, never from a `pub` scan: V4.8b builds the manifest
//! per language, and this slice only owns the seam it plugs into. A test
//! supplies a fixture manifest, which is why the rule is exercised without a
//! parser.
//!
//! # The exemption is the only way down
//!
//! Generated, vendored and test-only code is exempt, not low, and an exemption
//! is a declaration in `coverage.toml` under the marker, not an inference from a directory
//! name. An [`Exemption`] carries the path glob, the [`ExemptionKind`], a
//! reason and a [`ReviewDate`]. A missing or unparseable date, or a reason that
//! says nothing, is a [`PolicyError`] naming the file and the line. A target
//! whose [`Provenance`] is not authored and that no matching entry covers is
//! refused with [`PolicyErrorKind::Unexempted`] rather than silently treated as
//! private.
//!
//! An [`Override`] is explicit per-path policy, and it can raise a target. It
//! cannot lower a critical category or a public-API symbol below `high`
//! ([`Policy::tier`] clamps the result), and it cannot exempt:
//! `tier = "exempt"` is a [`PolicyErrorKind::OverrideExempt`], because an
//! exemption needs the reason and the date that an override does not carry.
//!
//! # One file, a strict reader
//!
//! [`policy_path`] is the only policy file. This module reads a deliberately
//! small TOML subset - tables, array tables, basic strings, booleans and string
//! arrays - because the workspace's TOML crate is not a dependency of
//! `replen-coverage` and adding one would edit a census-owned manifest this item
//! does not own. The subset is strict in the way `SPEC.md` section 5 asks: an
//! unknown key is an error, and so is a duplicate key or table. A file that
//! needs a TOML feature outside the subset is a syntax error naming the line,
//! never a value quietly ignored.
//!
//! # The one manifest input
//!
//! The file carries exactly one manifest input: `[manifest.cpp] headers =
//! [...]`, the public C++ headers in file order. [`Policy::cpp_manifest`] feeds
//! that list to [`Manifest::from_cpp_headers`], so no caller joins the array
//! itself and there is no second header list. A C++ claim with no list is one
//! of two typed refusals: [`PolicyErrorKind::MissingKey`] when the table is
//! present and names no `headers` key, refused at parse, and
//! [`PolicyErrorKind::MissingTable`] when the table is absent, refused at use.
//! A list that cannot make a manifest - an empty one, or a path that is not
//! repository-relative - is [`PolicyErrorKind::CppManifest`]; none of them is
//! ever an empty manifest.
//!
//! # What this module does not do
//!
//! It does not scan source. It does not compute gaps, rank them or draft
//! items; V4.8c and V4.8d own those. It does not parse a note: the caller
//! supplies a [`Target`] with the target's shape and provenance, which keeps
//! the policy a pure function of a file and a few facts.
//!
//! # Example
//!
//! ```
//! use replen_base::replen_coverage::policy::{
//!     Policy, Provenance, PublicApi, Target, TargetShape, Tier,
//! };
//! use replen_base::replen_graph::{ProjectKey, SymbolRef};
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
//! let project = ProjectKey::parse("kernel")?;
//! let symbol = SymbolRef::new(&project, "src/lib.rs#spawn")?;
//! let public = |symbol: &SymbolRef| symbol.key() == "src/lib.rs#spawn";
//! let target = Target {
//!     path: "src/lib.rs",
//!     shape: TargetShape::Symbol,
//!     category: None,
//!     provenance: Provenance::Authored,
//!     symbol: Some(&symbol),
//! };
//! assert_eq!(policy.tier(&target, &public)?, Tier::High);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};

use crate::replen_core::WORKSPACE_MARKER;
use crate::replen_graph::{ProjectKey, SymbolRef};
use crate::replen_vault::symbols::glob_matches;

use crate::replen_coverage::manifest::{Manifest, ManifestError};

/// The one policy file, relative to the workspace root.
///
/// A function rather than a constant because a `const` cannot concatenate
/// [`WORKSPACE_MARKER`] with the rest of the path.
#[must_use]
pub fn policy_path() -> PathBuf {
    Path::new(WORKSPACE_MARKER).join("coverage.toml")
}

/// How much documentation a tier requires.
///
/// The mapping is fixed by the tier policy rather than free per file: `high` is
/// [`Requirement::Required`] and is the only tier a gate may enforce, `medium`
/// and `low` are [`Requirement::Reported`], and `exempt` is
/// [`Requirement::Ignored`]. The config states the mapping and
/// [`Policy::parse`] refuses a file that contradicts it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Requirement {
    /// A note must exist before the change can close.
    Required,
    /// The target appears in the coverage report, but does not gate.
    Reported,
    /// The target is not counted at all.
    Ignored,
}

impl Requirement {
    /// The spelling the policy file uses.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Required => "required",
            Self::Reported => "reported",
            Self::Ignored => "ignored",
        }
    }

    /// Parse the spelling the policy file uses.
    #[must_use]
    pub fn of(value: &str) -> Option<Self> {
        match value {
            "required" => Some(Self::Required),
            "reported" => Some(Self::Reported),
            "ignored" => Some(Self::Ignored),
            _ => None,
        }
    }
}

impl fmt::Display for Requirement {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// The four documentation tiers, in severity order.
///
/// The derived ordering is deliberately lowest first - `exempt` < `low` <
/// `medium` < `high` - because [`Policy::tier`] uses it to answer "is this
/// below `high`?" without a second table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Tier {
    /// Generated, vendored or test-only code with a dated exemption.
    Exempt,
    /// A private symbol: reported, never gated.
    Low,
    /// A module overview: reported, never gated.
    Medium,
    /// Public API or a critical category: required and gated.
    High,
}

impl Tier {
    /// The four tiers, highest first, as the policy file names them.
    pub const ALL: [Self; 4] = [Self::High, Self::Medium, Self::Low, Self::Exempt];

    /// The spelling the policy file uses.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::High => "high",
            Self::Medium => "medium",
            Self::Low => "low",
            Self::Exempt => "exempt",
        }
    }

    /// Parse the spelling the policy file uses.
    #[must_use]
    pub fn of(value: &str) -> Option<Self> {
        match value {
            "high" => Some(Self::High),
            "medium" => Some(Self::Medium),
            "low" => Some(Self::Low),
            "exempt" => Some(Self::Exempt),
            _ => None,
        }
    }
}

impl fmt::Display for Tier {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// A category whose symbols are `high` even when they are not public API.
///
/// The vocabulary is closed: these four names are the categories the tier
/// policy knows, and a fifth is a [`PolicyErrorKind::UnknownCategory`]. The
/// value a symbol declares arrives as a string; [`CriticalCategory::of`] is the
/// one place that string becomes a policy fact.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CriticalCategory {
    /// The kernel: process, namespace, sandbox and supervision.
    Kernel,
    /// Authentication, authorisation, secrets and the permission boundary.
    Security,
    /// The wire and the event vocabulary.
    Protocol,
    /// A serialized format that outlives one process.
    DataFormat,
}

impl CriticalCategory {
    /// The four categories, in the order the specification lists them.
    pub const ALL: [Self; 4] = [
        Self::Kernel,
        Self::Security,
        Self::Protocol,
        Self::DataFormat,
    ];

    /// The spelling the policy file uses.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Kernel => "kernel",
            Self::Security => "security",
            Self::Protocol => "protocol",
            Self::DataFormat => "data-format",
        }
    }

    /// Parse the spelling the policy file uses.
    #[must_use]
    pub fn of(value: &str) -> Option<Self> {
        match value {
            "kernel" => Some(Self::Kernel),
            "security" => Some(Self::Security),
            "protocol" => Some(Self::Protocol),
            "data-format" => Some(Self::DataFormat),
            _ => None,
        }
    }
}

impl fmt::Display for CriticalCategory {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// The shape of a coverage target, as the claim that names it.
///
/// The policy only needs to know the shape for the module-overview rule. The
/// mapping from [`crate::replen_coverage::claims::Selector`] to this type belongs to the
/// caller, which keeps the policy independent of the note grammar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TargetShape {
    /// One symbol.
    Symbol,
    /// One file.
    File,
    /// A path glob: a module or a directory.
    Path,
    /// A free query resolved by retrieval.
    Query,
}

impl TargetShape {
    /// The spelling a claim uses for this shape.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Symbol => "symbol",
            Self::File => "file",
            Self::Path => "path",
            Self::Query => "query",
        }
    }

    /// Parse the spelling a claim uses.
    #[must_use]
    pub fn of(value: &str) -> Option<Self> {
        match value {
            "symbol" => Some(Self::Symbol),
            "file" => Some(Self::File),
            "path" => Some(Self::Path),
            "query" => Some(Self::Query),
            _ => None,
        }
    }
}

/// Which claim shapes count as a module overview.
///
/// The rule is data because a repository whose modules are one file each may
/// want `file` to mean an overview too. `symbol` is not a legal value: a single
/// symbol is never a module overview, and accepting the spelling would let a
/// file claim to have lowered its own tier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OverviewRule {
    /// No shape is an overview; every non-symbol target falls through.
    None,
    /// A path glob is a module overview.
    Path,
    /// A file claim is a module overview.
    File,
    /// A path glob or a file claim is a module overview.
    PathOrFile,
}

impl OverviewRule {
    /// The spelling the policy file uses.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Path => "path",
            Self::File => "file",
            Self::PathOrFile => "path-or-file",
        }
    }

    /// Whether `shape` is a module overview under this rule.
    #[must_use]
    pub fn is_overview(self, shape: TargetShape) -> bool {
        match self {
            Self::None => false,
            Self::Path => shape == TargetShape::Path,
            Self::File => shape == TargetShape::File,
            Self::PathOrFile => matches!(shape, TargetShape::Path | TargetShape::File),
        }
    }

    fn of(value: &str) -> Option<Self> {
        match value {
            "none" => Some(Self::None),
            "path" => Some(Self::Path),
            "file" => Some(Self::File),
            "path-or-file" => Some(Self::PathOrFile),
            _ => None,
        }
    }
}

impl fmt::Display for OverviewRule {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Where a target comes from.
///
/// The first variant is ordinary authored source. The other three are the only
/// provenance a [`Exemption`] may cover, and each maps to one
/// [`ExemptionKind`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Provenance {
    /// Source a human wrote and maintains.
    Authored,
    /// Output of a generator; the generator or its schema is the surface.
    Generated,
    /// Upstream code kept verbatim.
    Vendored,
    /// Test-only code: unit tests, integration tests and fixtures.
    TestOnly,
}

impl Provenance {
    /// The spelling the policy file uses for this provenance, when it is one an
    /// exemption can name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Authored => "authored",
            Self::Generated => "generated",
            Self::Vendored => "vendored",
            Self::TestOnly => "test-only",
        }
    }

    /// The exemption kind that covers this provenance, when one can.
    #[must_use]
    pub const fn exemption_kind(self) -> Option<ExemptionKind> {
        match self {
            Self::Authored => None,
            Self::Generated => Some(ExemptionKind::Generated),
            Self::Vendored => Some(ExemptionKind::Vendored),
            Self::TestOnly => Some(ExemptionKind::TestOnly),
        }
    }
}

impl fmt::Display for Provenance {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Why a path is exempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ExemptionKind {
    /// The path is generated.
    Generated,
    /// The path is vendored from another project.
    Vendored,
    /// The path is test-only.
    TestOnly,
}

impl ExemptionKind {
    /// The spelling the policy file uses.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Generated => "generated",
            Self::Vendored => "vendored",
            Self::TestOnly => "test-only",
        }
    }

    /// Parse the spelling the policy file uses.
    #[must_use]
    pub fn of(value: &str) -> Option<Self> {
        match value {
            "generated" => Some(Self::Generated),
            "vendored" => Some(Self::Vendored),
            "test-only" => Some(Self::TestOnly),
            _ => None,
        }
    }
}

impl fmt::Display for ExemptionKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// The day an exemption must be looked at again.
///
/// A review date is a calendar date with no time and no timezone, so this type
/// has no clock: whether the date has passed is a question for the report
/// (V4.8e), not for parsing. The parser refuses a date that is not a real day,
/// including February 30 and February 29 outside a leap year.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ReviewDate {
    year: u32,
    month: u32,
    day: u32,
}

impl ReviewDate {
    /// The year.
    #[must_use]
    pub const fn year(self) -> u32 {
        self.year
    }

    /// The month, 1-based.
    #[must_use]
    pub const fn month(self) -> u32 {
        self.month
    }

    /// The day of the month, 1-based.
    #[must_use]
    pub const fn day(self) -> u32 {
        self.day
    }

    fn parse(text: &str) -> Option<Self> {
        let bytes = text.as_bytes();
        if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
            return None;
        }
        let year = digits(&bytes[0..4])?;
        let month = digits(&bytes[5..7])?;
        let day = digits(&bytes[8..10])?;
        let last = days_in_month(year, month)?;
        if day == 0 || day > last {
            return None;
        }
        Some(Self { year, month, day })
    }
}

impl fmt::Display for ReviewDate {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{:04}-{:02}-{:02}",
            self.year, self.month, self.day
        )
    }
}

/// Read the digits of one `YYYY-MM-DD` field.
fn digits(bytes: &[u8]) -> Option<u32> {
    bytes.iter().try_fold(0_u32, |value, byte| {
        byte.is_ascii_digit()
            .then(|| value * 10 + u32::from(byte - b'0'))
    })
}

/// The last day of `month`, or `None` when the month is not 1..=12.
const fn days_in_month(year: u32, month: u32) -> Option<u32> {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => Some(31),
        4 | 6 | 9 | 11 => Some(30),
        2 => Some(if is_leap(year) { 29 } else { 28 }),
        _ => None,
    }
}

/// Whether `year` is a leap year in the Gregorian calendar.
const fn is_leap(year: u32) -> bool {
    (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400)
}

/// One declaration that a path is exempt.
///
/// An entry exists only when all four fields do: a path, a kind, a reason and a
/// review date. [`Policy::parse`] refuses anything less, so an `Exemption`
/// value is evidence that the declaration is complete.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Exemption {
    path: String,
    kind: ExemptionKind,
    reason: String,
    review_date: ReviewDate,
}

impl Exemption {
    /// The repository-relative path glob this entry covers.
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    /// Why the path is exempt.
    #[must_use]
    pub const fn kind(&self) -> ExemptionKind {
        self.kind
    }

    /// The reason a human wrote. It is never empty and never a placeholder.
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

/// One explicit per-path tier.
///
/// An override can raise a target. A critical category is clamped to `high`
/// even when an override names a lower tier, and `exempt` is not a legal
/// override because an exemption needs the reason and the date only
/// [`Exemption`] carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Override {
    path: String,
    tier: Tier,
}

impl Override {
    /// The repository-relative path glob this override covers.
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    /// The tier this override names.
    #[must_use]
    pub const fn tier(&self) -> Tier {
        self.tier
    }
}

/// One of the seven coverage metrics.
///
/// The names are fixed so a later slice cannot add a metric by spelling it
/// differently in the config. A metric whose switch is off is not computed; an
/// uncomputed metric is `unknown`, never zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Metric {
    /// Public API coverage.
    PublicApi,
    /// Critical category coverage.
    Critical,
    /// Module coverage.
    Module,
    /// The number of stale notes.
    Stale,
    /// The number of orphaned claims.
    Orphan,
    /// The number of uncovered required symbols.
    Uncovered,
    /// The mean time from a code merge to a note review.
    ReviewLatency,
}

impl Metric {
    /// The seven metrics, in the order the epic lists them.
    pub const ALL: [Self; 7] = [
        Self::PublicApi,
        Self::Critical,
        Self::Module,
        Self::Stale,
        Self::Orphan,
        Self::Uncovered,
        Self::ReviewLatency,
    ];

    /// The key the policy file uses.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PublicApi => "public_api",
            Self::Critical => "critical",
            Self::Module => "module",
            Self::Stale => "stale",
            Self::Orphan => "orphan",
            Self::Uncovered => "uncovered",
            Self::ReviewLatency => "review_latency",
        }
    }

    /// Parse the key the policy file uses.
    #[must_use]
    pub fn of(value: &str) -> Option<Self> {
        match value {
            "public_api" => Some(Self::PublicApi),
            "critical" => Some(Self::Critical),
            "module" => Some(Self::Module),
            "stale" => Some(Self::Stale),
            "orphan" => Some(Self::Orphan),
            "uncovered" => Some(Self::Uncovered),
            "review_latency" => Some(Self::ReviewLatency),
            _ => None,
        }
    }
}

impl fmt::Display for Metric {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// The seven metrics switches.
///
/// Every switch is stated in the policy file; there is no default. That is what
/// lets V4.8e distinguish "off" from "zero": a metric that was not computed is
/// `unknown`, and the file says whether it was computed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Metrics {
    switches: BTreeMap<Metric, bool>,
}

impl Metrics {
    /// Whether `metric` is computed.
    #[must_use]
    pub fn enabled(&self, metric: Metric) -> bool {
        self.switches.get(&metric).copied().unwrap_or(false)
    }
}

/// The public API manifest, as the tier policy consults it.
///
/// This is the seam V4.8b fills. A symbol is `high` when this answers true; the
/// policy never asks whether a declaration says `pub`, because `pub` is the
/// language's spelling and the manifest is the project's surface. A closure
/// `Fn(&SymbolRef) -> bool` implements this trait, which is how a test supplies
/// a fixture manifest.
pub trait PublicApi {
    /// Whether `symbol` is on the public API manifest.
    fn is_public(&self, symbol: &SymbolRef) -> bool;
}

impl<F> PublicApi for F
where
    F: Fn(&SymbolRef) -> bool,
{
    fn is_public(&self, symbol: &SymbolRef) -> bool {
        self(symbol)
    }
}

/// The facts the policy needs about one target.
#[derive(Debug, Clone, Copy)]
pub struct Target<'a> {
    /// The repository-relative path the matching rules read: a symbol's file
    /// for a symbol target, or the claim's path for a path target.
    pub path: &'a str,
    /// The shape of the claim.
    pub shape: TargetShape,
    /// The category the symbol declares, when it declares one. A category
    /// outside the four critical names is not an error; it is simply not
    /// critical.
    pub category: Option<&'a str>,
    /// Where the target comes from.
    pub provenance: Provenance,
    /// The symbol identity, when the target is a symbol. This is what
    /// [`PublicApi`] is asked about; a path target has none.
    pub symbol: Option<&'a SymbolRef>,
}

/// The coverage policy, parsed and validated.
///
/// [`Policy::parse`] is the only constructor that reads text, and
/// [`Policy::load`] is the only constructor that reads a file. Neither can
/// produce a value with an incomplete exemption or a tier mapping that
/// contradicts the specification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Policy {
    file: PathBuf,
    tiers: BTreeMap<Tier, Requirement>,
    critical: BTreeSet<CriticalCategory>,
    overview: OverviewRule,
    metrics: Metrics,
    exemptions: Vec<Exemption>,
    overrides: Vec<Override>,
    cpp_headers: Option<Vec<String>>,
}

impl Policy {
    /// Read and validate the policy file at `path`.
    ///
    /// # Errors
    ///
    /// [`PolicyErrorKind::Read`] when the file cannot be read, and any parse or
    /// validation error [`Policy::parse`] can produce.
    pub fn load(path: impl AsRef<Path>) -> Result<Self, PolicyError> {
        let path = path.as_ref();
        let text = std::fs::read_to_string(path).map_err(|source| {
            PolicyError::file_only(path, PolicyErrorKind::Read(source.to_string()))
        })?;
        Self::parse(&text, path)
    }

    /// Parse and validate a policy document.
    ///
    /// `file` is the name errors carry; it is not opened.
    ///
    /// # Errors
    ///
    /// A [`PolicyError`] naming the file and the line for a syntax error, an
    /// unknown or duplicate key or table, a missing key or table, a value
    /// outside its vocabulary, an incomplete or unparseable exemption, or a
    /// tier mapping that does not match the four fixed requirements.
    pub fn parse(text: &str, file: impl Into<PathBuf>) -> Result<Self, PolicyError> {
        let file = file.into();
        let tables = parse_document(&file, text)?;
        validate(&file, &tables)
    }

    /// The file this policy was parsed from.
    #[must_use]
    pub fn file(&self) -> &Path {
        &self.file
    }

    /// What `tier` requires.
    #[must_use]
    pub fn requirement(&self, tier: Tier) -> Requirement {
        self.tiers
            .get(&tier)
            .copied()
            .unwrap_or(Requirement::Ignored)
    }

    /// The critical categories the file declares, which are all four.
    #[must_use]
    pub const fn critical(&self) -> &BTreeSet<CriticalCategory> {
        &self.critical
    }

    /// Whether `category` is one of the declared critical categories.
    #[must_use]
    pub fn is_critical(&self, category: &str) -> bool {
        CriticalCategory::of(category).is_some_and(|category| self.critical.contains(&category))
    }

    /// The module-overview rule.
    #[must_use]
    pub const fn overview_rule(&self) -> OverviewRule {
        self.overview
    }

    /// The metrics switches.
    #[must_use]
    pub const fn metrics(&self) -> &Metrics {
        &self.metrics
    }

    /// The exemptions, in file order.
    #[must_use]
    pub fn exemptions(&self) -> &[Exemption] {
        &self.exemptions
    }

    /// The overrides, in file order.
    #[must_use]
    pub fn overrides(&self) -> &[Override] {
        &self.overrides
    }

    /// The `[manifest.cpp] headers` list, in file order.
    ///
    /// `None` means the file has no `[manifest.cpp]` table, which is not the
    /// same as an empty list: a project with no C++ claim has no table, and a
    /// project with one must name its headers. [`Policy::cpp_manifest`] is the
    /// conversion to a [`Manifest`].
    #[must_use]
    pub fn cpp_headers(&self) -> Option<&[String]> {
        self.cpp_headers.as_deref()
    }

    /// The C++ public API manifest, built from `[manifest.cpp] headers`.
    ///
    /// This is the one conversion from the config's array to a manifest:
    /// [`Manifest::from_cpp_headers`] reads the list, so no caller joins the
    /// array itself. Ask for it only when the project has a C++ claim.
    ///
    /// # Errors
    ///
    /// [`PolicyErrorKind::MissingTable`] when the file carries no
    /// `[manifest.cpp]` table - the table is absent, refused here at use - and
    /// [`PolicyErrorKind::CppManifest`] when the list cannot make a manifest:
    /// an empty list, or a path that is not repository-relative. A table that is
    /// present but names no `headers` key never reaches this method: it is
    /// [`PolicyErrorKind::MissingKey`], refused at parse. A C++ claim with no
    /// usable list is a refusal, never an empty manifest. Both errors raised
    /// here name the policy file; there is no line to point at because the
    /// refusal is about the list as a whole.
    pub fn cpp_manifest(&self, project: &ProjectKey) -> Result<Manifest, PolicyError> {
        let Some(headers) = self.cpp_headers.as_deref() else {
            return Err(PolicyError::file_only(
                &self.file,
                PolicyErrorKind::MissingTable("manifest.cpp".to_owned()),
            ));
        };
        Manifest::from_cpp_headers(project, headers).map_err(|error| {
            PolicyError::file_only(&self.file, PolicyErrorKind::CppManifest(error))
        })
    }

    /// The first exemption whose path glob covers `path`.
    #[must_use]
    pub fn exemption_for(&self, path: &str) -> Option<&Exemption> {
        self.exemptions
            .iter()
            .find(|exemption| glob_matches(exemption.path(), path))
    }

    /// The first override whose path glob covers `path`.
    ///
    /// File order is the precedence rule: an override later in the file cannot
    /// silently replace an earlier one that already matched.
    #[must_use]
    pub fn override_for(&self, path: &str) -> Option<&Override> {
        self.overrides
            .iter()
            .find(|rule| glob_matches(rule.path(), path))
    }

    /// Resolve the tier a target belongs to.
    ///
    /// The ladder is evaluated in this order:
    ///
    /// 1. A symbol-shaped target with no symbol identity is
    ///    [`PolicyErrorKind::InconsistentTarget`]: the public API question
    ///    cannot be asked, so the target cannot be classified.
    /// 2. A non-authored target is exempt when a matching exemption of the
    ///    same kind exists, and [`PolicyErrorKind::Unexempted`] otherwise. This
    ///    answer is final: an override does not re-open it.
    /// 3. A critical category or a symbol on the public API manifest is `high`.
    /// 4. A module overview under [`Policy::overview_rule`] is `medium`.
    /// 5. Everything else is `low`.
    /// 6. A matching [`Override`] replaces the result, and a critical category
    ///    or a public-API symbol is clamped back to `high` when the override
    ///    named less.
    ///
    /// # Errors
    ///
    /// [`PolicyErrorKind::InconsistentTarget`] when the target says it is a
    /// symbol and carries no symbol identity. [`PolicyErrorKind::Unexempted`]
    /// when the target's provenance is not authored and no matching exemption
    /// entry of that kind covers its path. Both errors name the policy file;
    /// there is no line to point at because the declaration is not in it.
    pub fn tier(&self, target: &Target<'_>, api: &dyn PublicApi) -> Result<Tier, PolicyError> {
        if target.shape == TargetShape::Symbol && target.symbol.is_none() {
            return Err(PolicyError::file_only(
                &self.file,
                PolicyErrorKind::InconsistentTarget(target.path.to_owned()),
            ));
        }
        if let Some(kind) = target.provenance.exemption_kind() {
            let covered = self
                .exemption_for(target.path)
                .is_some_and(|exemption| exemption.kind() == kind);
            if !covered {
                return Err(PolicyError::file_only(
                    &self.file,
                    PolicyErrorKind::Unexempted {
                        path: target.path.to_owned(),
                        provenance: target.provenance,
                    },
                ));
            }
            return Ok(Tier::Exempt);
        }
        let critical = target
            .category
            .is_some_and(|category| self.is_critical(category));
        let public = target.symbol.is_some_and(|symbol| api.is_public(symbol));
        let base = if critical || public {
            Tier::High
        } else if self.overview.is_overview(target.shape) {
            Tier::Medium
        } else {
            Tier::Low
        };
        let tier = self.override_for(target.path).map_or(base, Override::tier);
        if (critical || public) && tier < Tier::High {
            Ok(Tier::High)
        } else {
            Ok(tier)
        }
    }
}

/// What a policy error is.
///
/// Every variant names the thing that is wrong in the terms the file uses. The
/// line lives on [`PolicyError`], not on the variant, so a message is
/// `file:line: kind` whenever a line exists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PolicyErrorKind {
    /// The file could not be read.
    Read(String),
    /// The document is outside the TOML subset this reader accepts.
    Syntax(String),
    /// A table this policy does not define.
    UnknownTable(String),
    /// A table written as `[name]` when it must be `[[name]]`, or the reverse.
    TableKind(String),
    /// A single table declared more than once.
    DuplicateTable(String),
    /// A required table is absent.
    MissingTable(String),
    /// A key the table does not define.
    UnknownKey(String),
    /// A key declared more than once in one table.
    DuplicateKey(String),
    /// A required key is absent.
    MissingKey(String),
    /// A value is not the type the key needs.
    WrongType {
        /// The key.
        key: String,
        /// What the key needs, as a short phrase.
        expected: &'static str,
    },
    /// A tier spelling outside `high`, `medium`, `low` and `exempt`.
    UnknownTier(String),
    /// A tier mapped to the requirement the specification does not give it.
    TierRule {
        /// The tier.
        tier: Tier,
        /// The requirement the file asked for.
        requirement: Requirement,
    },
    /// A requirement spelling outside `required`, `reported` and `ignored`.
    UnknownRequirement(String),
    /// A critical category outside the four the specification names.
    UnknownCategory(String),
    /// One of the four critical categories is not declared.
    MissingCategory(CriticalCategory),
    /// A critical category is declared more than once.
    DuplicateCategory(CriticalCategory),
    /// A module-overview selector outside `none`, `path`, `file` and
    /// `path-or-file`.
    UnknownSelector(String),
    /// An exemption kind outside `generated`, `vendored` and `test-only`.
    UnknownKind(String),
    /// The same path is exempted more than once.
    DuplicateExemption(String),
    /// An exemption has no `review_date`.
    MissingReviewDate(String),
    /// A review date is not a real `YYYY-MM-DD` day.
    UnparseableDate(String),
    /// A reason is empty, too short or a placeholder.
    EmptyReason(String),
    /// A path is not a repository-relative glob.
    InvalidPath(String),
    /// A path uses a glob feature this policy's matcher does not implement.
    UnsupportedGlob(String),
    /// An override asks for `exempt`, which needs a reason and a date.
    OverrideExempt(String),
    /// The same path has more than one override.
    DuplicateOverride(String),
    /// A symbol-shaped target carries no symbol identity.
    InconsistentTarget(String),
    /// A non-authored target is not covered by an exemption of its kind.
    Unexempted {
        /// The target path.
        path: String,
        /// The provenance the target declares.
        provenance: Provenance,
    },
    /// The `[manifest.cpp] headers` list does not make a manifest.
    CppManifest(ManifestError),
}

impl fmt::Display for PolicyErrorKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read(message) => {
                write!(formatter, "the policy file could not be read: {message}")
            }
            Self::Syntax(message) => write!(formatter, "the policy is not readable: {message}"),
            Self::UnknownTable(name) => write!(formatter, "unknown table `[{name}]`"),
            Self::TableKind(name) => write!(
                formatter,
                "`{name}` is written in the wrong table form; use `[{name}]` or `[[{name}]]` as its kind requires"
            ),
            Self::DuplicateTable(name) => {
                write!(formatter, "the table `[{name}]` is declared more than once")
            }
            Self::MissingTable(name) => write!(formatter, "the policy has no `[{name}]` table"),
            Self::UnknownKey(key) => write!(formatter, "unknown key `{key}`"),
            Self::DuplicateKey(key) => write!(formatter, "`{key}` is declared more than once"),
            Self::MissingKey(key) => write!(formatter, "missing required key `{key}`"),
            Self::WrongType { key, expected } => write!(formatter, "`{key}` must be {expected}"),
            Self::UnknownTier(tier) => write!(
                formatter,
                "unknown tier `{tier}`; expected `high`, `medium`, `low` or `exempt`"
            ),
            Self::TierRule { tier, requirement } => write!(
                formatter,
                "tier `{tier}` cannot be `{requirement}`; `high` is `required`, `medium` and `low` are `reported`, and `exempt` is `ignored`"
            ),
            Self::UnknownRequirement(requirement) => write!(
                formatter,
                "unknown requirement `{requirement}`; expected `required`, `reported` or `ignored`"
            ),
            Self::UnknownCategory(category) => write!(
                formatter,
                "unknown critical category `{category}`; expected `kernel`, `security`, `protocol` or `data-format`"
            ),
            Self::MissingCategory(category) => {
                write!(formatter, "critical category `{category}` is not declared")
            }
            Self::DuplicateCategory(category) => {
                write!(
                    formatter,
                    "critical category `{category}` is declared more than once"
                )
            }
            Self::UnknownSelector(selector) => write!(
                formatter,
                "unknown module-overview selector `{selector}`; expected `none`, `path`, `file` or `path-or-file`"
            ),
            Self::UnknownKind(kind) => write!(
                formatter,
                "unknown exemption kind `{kind}`; expected `generated`, `vendored` or `test-only`"
            ),
            Self::DuplicateExemption(path) => {
                write!(formatter, "`{path}` is exempted more than once")
            }
            Self::MissingReviewDate(path) => {
                write!(formatter, "the exemption for `{path}` has no `review_date`")
            }
            Self::UnparseableDate(date) => {
                write!(formatter, "`{date}` is not a real `YYYY-MM-DD` review date")
            }
            Self::EmptyReason(path) => {
                write!(
                    formatter,
                    "the exemption for `{path}` has a reason that says nothing"
                )
            }
            Self::InvalidPath(path) => {
                write!(formatter, "`{path}` is not a repository-relative path glob")
            }
            Self::UnsupportedGlob(path) => write!(
                formatter,
                "`{path}` uses a bracket class; the policy glob grammar supports `*`, `**` and `?` only"
            ),
            Self::OverrideExempt(path) => write!(
                formatter,
                "the override for `{path}` asks for `exempt`; an exemption needs a reason and a review date"
            ),
            Self::DuplicateOverride(path) => {
                write!(formatter, "`{path}` has more than one override")
            }
            Self::InconsistentTarget(path) => write!(
                formatter,
                "the symbol target at `{path}` carries no symbol identity"
            ),
            Self::Unexempted { path, provenance } => write!(
                formatter,
                "`{path}` is {provenance} but no exemption entry of that kind covers it"
            ),
            Self::CppManifest(error) => write!(
                formatter,
                "`[manifest.cpp] headers` does not make a manifest: {error}"
            ),
        }
    }
}

/// A parse or validation refusal, with the file and line it points at.
#[derive(Debug)]
pub struct PolicyError {
    file: PathBuf,
    line: Option<usize>,
    kind: PolicyErrorKind,
}

impl PolicyError {
    /// An error at one line of `file`.
    fn at(file: &Path, line: usize, kind: PolicyErrorKind) -> Self {
        Self {
            file: file.to_owned(),
            line: Some(line),
            kind,
        }
    }

    /// An error about `file` as a whole.
    fn file_only(file: &Path, kind: PolicyErrorKind) -> Self {
        Self {
            file: file.to_owned(),
            line: None,
            kind,
        }
    }

    /// The file the policy was read from.
    #[must_use]
    pub fn file(&self) -> &Path {
        &self.file
    }

    /// The 1-based line, when the error is about one.
    #[must_use]
    pub const fn line(&self) -> Option<usize> {
        self.line
    }

    /// What is wrong.
    #[must_use]
    pub const fn kind(&self) -> &PolicyErrorKind {
        &self.kind
    }
}

impl fmt::Display for PolicyError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.file.display())?;
        if let Some(line) = self.line {
            write!(formatter, ":{line}")?;
        }
        write!(formatter, ": {}", self.kind)
    }
}

impl std::error::Error for PolicyError {}

/// A syntax error at `line`.
fn syntax(file: &Path, line: usize, message: impl Into<String>) -> PolicyError {
    PolicyError::at(file, line, PolicyErrorKind::Syntax(message.into()))
}

/// One table as the document wrote it.
#[derive(Debug)]
struct Table {
    name: String,
    line: usize,
    array: bool,
    entries: Vec<Entry>,
}

#[derive(Clone, Copy)]
enum TableShape {
    Single,
    Array,
}

impl Table {
    const fn new(name: String, line: usize, shape: TableShape) -> Self {
        Self {
            name,
            line,
            array: matches!(shape, TableShape::Array),
            entries: Vec::new(),
        }
    }
}

/// One `key = value` assignment.
#[derive(Debug)]
struct Entry {
    line: usize,
    key: String,
    value: Value,
}

/// A value the policy schema can carry.
#[derive(Debug)]
enum Value {
    Str(String),
    Bool(bool),
    Int,
    List(Vec<String>),
}

/// The five single tables the policy defines.
///
/// `manifest.cpp` is the one dotted name the file accepts; its dotted spelling
/// is how the C++ header list is named, not a general nesting rule.
const SINGLE_TABLES: [&str; 5] = [
    "tiers",
    "critical",
    "module_overview",
    "metrics",
    "manifest.cpp",
];

/// The two array tables the policy defines.
const ARRAY_TABLES: [&str; 2] = ["exemptions", "overrides"];

/// Parse the document into tables, in file order.
fn parse_document(file: &Path, text: &str) -> Result<Vec<Table>, PolicyError> {
    let lines: Vec<&str> = text.lines().collect();
    let mut tables = vec![Table::new(String::new(), 1, TableShape::Single)];
    let mut index = 0;
    while index < lines.len() {
        let number = index + 1;
        let raw = lines[index];
        index += 1;
        let stripped = strip_comment(raw);
        let line = stripped.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("[[") {
            let Some(name) = rest.strip_suffix("]]") else {
                return Err(syntax(
                    file,
                    number,
                    "expected `]]` to close an array table",
                ));
            };
            let name = name.trim();
            if !valid_table_name(name) {
                return Err(syntax(
                    file,
                    number,
                    "expected a table name made of letters, digits, `_`, `-` or `.`",
                ));
            }
            tables.push(Table::new(name.to_owned(), number, TableShape::Array));
            continue;
        }
        if let Some(rest) = line.strip_prefix('[') {
            let Some(name) = rest.strip_suffix(']') else {
                return Err(syntax(file, number, "expected `]` to close a table"));
            };
            let name = name.trim();
            if !valid_table_name(name) {
                return Err(syntax(
                    file,
                    number,
                    "expected a table name made of letters, digits, `_`, `-` or `.`",
                ));
            }
            tables.push(Table::new(name.to_owned(), number, TableShape::Single));
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            return Err(syntax(
                file,
                number,
                "expected `key = value` or a table header",
            ));
        };
        let key = key.trim();
        if !valid_key(key) {
            return Err(syntax(
                file,
                number,
                "expected a key made of letters, digits, `_` or `-`",
            ));
        }
        let (value, consumed) = parse_value(file, number, value.trim(), &lines[index..])?;
        index += consumed;
        let Some(table) = tables.last_mut() else {
            return Err(syntax(file, number, "the document has no current table"));
        };
        if table.entries.iter().any(|entry| entry.key == key) {
            return Err(PolicyError::at(
                file,
                number,
                PolicyErrorKind::DuplicateKey(key.to_owned()),
            ));
        }
        table.entries.push(Entry {
            line: number,
            key: key.to_owned(),
            value,
        });
    }
    Ok(tables)
}

/// Whether `name` is a bare or dotted table name this reader accepts.
///
/// A table name is one or more bare keys joined by `.`, which is how
/// `[manifest.cpp]` is spelled. The strict reader still refuses a name outside
/// [`SINGLE_TABLES`] and [`ARRAY_TABLES`]; the dotted form is not a nesting
/// rule that invents tables.
fn valid_table_name(name: &str) -> bool {
    name.split('.').all(valid_key)
}

/// Whether `key` is a bare TOML key this reader accepts.
fn valid_key(key: &str) -> bool {
    !key.is_empty()
        && key.chars().all(|character| {
            character.is_ascii_alphanumeric() || character == '_' || character == '-'
        })
}

/// Strip a `# comment` outside a string.
fn strip_comment(line: &str) -> &str {
    let mut quoted = false;
    let mut escaped = false;
    for (index, character) in line.char_indices() {
        if quoted {
            if escaped {
                escaped = false;
            } else if character == '\\' {
                escaped = true;
            } else if character == '"' {
                quoted = false;
            }
            continue;
        }
        match character {
            '"' => quoted = true,
            '#' => return &line[..index],
            _ => {}
        }
    }
    line
}

/// Parse one value, consuming continuation lines when it is a multi-line array.
fn parse_value(
    file: &Path,
    line: usize,
    first: &str,
    rest: &[&str],
) -> Result<(Value, usize), PolicyError> {
    if first.starts_with('"') {
        let (value, tail) = parse_string(file, line, first)?;
        if !tail.trim().is_empty() {
            return Err(syntax(file, line, "unexpected text after a string"));
        }
        return Ok((Value::Str(value), 0));
    }
    match first {
        "true" => return Ok((Value::Bool(true), 0)),
        "false" => return Ok((Value::Bool(false), 0)),
        _ => {}
    }
    if first.starts_with('[') {
        let mut buffer = first.to_owned();
        let mut consumed = 0;
        while bracket_balance(&buffer) > 0 {
            let Some(next) = rest.get(consumed) else {
                return Err(syntax(file, line, "the array is not closed"));
            };
            buffer.push('\n');
            buffer.push_str(strip_comment(next));
            consumed += 1;
        }
        if bracket_balance(&buffer) != 0 {
            return Err(syntax(file, line, "the array has an unmatched `]`"));
        }
        return Ok((Value::List(parse_list(file, line, &buffer)?), consumed));
    }
    if first.parse::<i64>().is_ok() {
        return Ok((Value::Int, 0));
    }
    Err(syntax(
        file,
        line,
        "expected a string, `true`, `false`, an integer or a string array",
    ))
}

/// How many `[` brackets `text` has open outside strings.
fn bracket_balance(text: &str) -> i32 {
    let mut depth = 0;
    let mut quoted = false;
    let mut escaped = false;
    for character in text.chars() {
        if quoted {
            if escaped {
                escaped = false;
            } else if character == '\\' {
                escaped = true;
            } else if character == '"' {
                quoted = false;
            }
            continue;
        }
        match character {
            '"' => quoted = true,
            '[' => depth += 1,
            ']' => depth -= 1,
            _ => {}
        }
    }
    depth
}

/// Parse a string array body, including its brackets.
fn parse_list(file: &Path, line: usize, text: &str) -> Result<Vec<String>, PolicyError> {
    let Some(inner) = text
        .trim()
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
    else {
        return Err(syntax(file, line, "expected a string array"));
    };
    let Some(segments) = split_items(inner) else {
        return Err(syntax(
            file,
            line,
            "the string array has an unclosed string",
        ));
    };
    let mut items = Vec::new();
    for (position, segment) in segments.iter().enumerate() {
        let item = segment.trim();
        if item.is_empty() {
            if position + 1 == segments.len() {
                continue;
            }
            return Err(syntax(file, line, "the string array has an empty item"));
        }
        items.push(parse_string_item(file, line, item)?);
    }
    Ok(items)
}

/// Split an array body at commas outside strings.
fn split_items(inner: &str) -> Option<Vec<&str>> {
    let mut segments = Vec::new();
    let mut start = 0;
    let mut quoted = false;
    let mut escaped = false;
    for (index, character) in inner.char_indices() {
        if quoted {
            if escaped {
                escaped = false;
            } else if character == '\\' {
                escaped = true;
            } else if character == '"' {
                quoted = false;
            }
            continue;
        }
        match character {
            '"' => quoted = true,
            ',' => {
                segments.push(&inner[start..index]);
                start = index + 1;
            }
            _ => {}
        }
    }
    if quoted {
        return None;
    }
    segments.push(&inner[start..]);
    Some(segments)
}

/// Parse one array item as a basic string and nothing else.
fn parse_string_item(file: &Path, line: usize, item: &str) -> Result<String, PolicyError> {
    let (value, tail) = parse_string(file, line, item)?;
    if !tail.trim().is_empty() {
        return Err(syntax(file, line, "unexpected text after a string"));
    }
    Ok(value)
}

/// Parse a basic double-quoted string, returning its value and the tail.
fn parse_string<'a>(
    file: &Path,
    line: usize,
    text: &'a str,
) -> Result<(String, &'a str), PolicyError> {
    let mut characters = text.char_indices();
    let Some((_, '"')) = characters.next() else {
        return Err(syntax(file, line, "expected a double-quoted string"));
    };
    let mut value = String::new();
    while let Some((index, character)) = characters.next() {
        match character {
            '"' => return Ok((value, &text[index + 1..])),
            '\\' => {
                let Some((_, escaped)) = characters.next() else {
                    return Err(syntax(file, line, "the string ends with a backslash"));
                };
                match escaped {
                    '"' => value.push('"'),
                    '\\' => value.push('\\'),
                    'n' => value.push('\n'),
                    't' => value.push('\t'),
                    'r' => value.push('\r'),
                    other => {
                        return Err(syntax(
                            file,
                            line,
                            format!("unknown string escape `\\{other}`"),
                        ));
                    }
                }
            }
            other if other.is_control() => {
                return Err(syntax(
                    file,
                    line,
                    "a string cannot hold a control character",
                ));
            }
            other => value.push(other),
        }
    }
    Err(syntax(file, line, "the string is not closed"))
}

/// Validate the tables and assemble the policy.
fn validate(file: &Path, tables: &[Table]) -> Result<Policy, PolicyError> {
    if let Some(root) = tables.first()
        && let Some(entry) = root.entries.first()
    {
        return Err(PolicyError::at(
            file,
            entry.line,
            PolicyErrorKind::UnknownKey(entry.key.clone()),
        ));
    }
    let mut singles: BTreeMap<&str, &Table> = BTreeMap::new();
    let mut arrays: BTreeMap<&str, Vec<&Table>> = BTreeMap::new();
    for table in tables.iter().skip(1) {
        if SINGLE_TABLES.contains(&table.name.as_str()) {
            if table.array {
                return Err(PolicyError::at(
                    file,
                    table.line,
                    PolicyErrorKind::TableKind(table.name.clone()),
                ));
            }
            if singles.insert(table.name.as_str(), table).is_some() {
                return Err(PolicyError::at(
                    file,
                    table.line,
                    PolicyErrorKind::DuplicateTable(table.name.clone()),
                ));
            }
        } else if ARRAY_TABLES.contains(&table.name.as_str()) {
            if !table.array {
                return Err(PolicyError::at(
                    file,
                    table.line,
                    PolicyErrorKind::TableKind(table.name.clone()),
                ));
            }
            arrays.entry(table.name.as_str()).or_default().push(table);
        } else {
            return Err(PolicyError::at(
                file,
                table.line,
                PolicyErrorKind::UnknownTable(table.name.clone()),
            ));
        }
    }
    let tiers = parse_tiers(file, require_table(&singles, "tiers", file)?)?;
    let critical = parse_critical(file, require_table(&singles, "critical", file)?)?;
    let overview = parse_overview(file, require_table(&singles, "module_overview", file)?)?;
    let metrics = parse_metrics(file, require_table(&singles, "metrics", file)?)?;
    let exemptions = parse_exemptions(file, arrays.get("exemptions").map_or(&[], Vec::as_slice))?;
    let overrides = parse_overrides(file, arrays.get("overrides").map_or(&[], Vec::as_slice))?;
    let cpp_headers = match singles.get("manifest.cpp") {
        Some(table) => Some(parse_cpp_headers(file, table)?),
        None => None,
    };
    Ok(Policy {
        file: file.to_owned(),
        tiers,
        critical,
        overview,
        metrics,
        exemptions,
        overrides,
        cpp_headers,
    })
}

/// The one table named `name`, or a missing-table refusal.
fn require_table<'a>(
    singles: &'a BTreeMap<&str, &'a Table>,
    name: &str,
    file: &Path,
) -> Result<&'a Table, PolicyError> {
    singles
        .get(name)
        .copied()
        .ok_or_else(|| PolicyError::at(file, 1, PolicyErrorKind::MissingTable(name.to_owned())))
}

/// The entries of one table, refusing a duplicate key.
fn entries_of<'a>(
    table: &'a Table,
    file: &Path,
) -> Result<BTreeMap<&'a str, &'a Entry>, PolicyError> {
    let mut entries = BTreeMap::new();
    for entry in &table.entries {
        if entries.insert(entry.key.as_str(), entry).is_some() {
            return Err(PolicyError::at(
                file,
                entry.line,
                PolicyErrorKind::DuplicateKey(entry.key.clone()),
            ));
        }
    }
    Ok(entries)
}

/// Refuse a key that is not in `allowed`.
fn reject_unknown(
    entries: &BTreeMap<&str, &Entry>,
    allowed: &[&str],
    file: &Path,
) -> Result<(), PolicyError> {
    for (key, entry) in entries {
        if !allowed.contains(key) {
            return Err(PolicyError::at(
                file,
                entry.line,
                PolicyErrorKind::UnknownKey((*key).to_owned()),
            ));
        }
    }
    Ok(())
}

/// The entry named `key`, or a missing-key refusal at the table header.
fn require_key<'a>(
    entries: &'a BTreeMap<&str, &Entry>,
    key: &str,
    line: usize,
    file: &Path,
) -> Result<&'a Entry, PolicyError> {
    entries
        .get(key)
        .copied()
        .ok_or_else(|| PolicyError::at(file, line, PolicyErrorKind::MissingKey(key.to_owned())))
}

/// A string value, or a wrong-type refusal.
fn string_value<'a>(file: &Path, entry: &'a Entry) -> Result<&'a str, PolicyError> {
    match &entry.value {
        Value::Str(value) => Ok(value),
        _ => Err(PolicyError::at(
            file,
            entry.line,
            PolicyErrorKind::WrongType {
                key: entry.key.clone(),
                expected: "a string",
            },
        )),
    }
}

/// A boolean value, or a wrong-type refusal.
fn bool_value(file: &Path, entry: &Entry) -> Result<bool, PolicyError> {
    match entry.value {
        Value::Bool(value) => Ok(value),
        _ => Err(PolicyError::at(
            file,
            entry.line,
            PolicyErrorKind::WrongType {
                key: entry.key.clone(),
                expected: "`true` or `false`",
            },
        )),
    }
}

/// A string-list value, or a wrong-type refusal.
fn list_value<'a>(file: &Path, entry: &'a Entry) -> Result<&'a [String], PolicyError> {
    match &entry.value {
        Value::List(values) => Ok(values),
        _ => Err(PolicyError::at(
            file,
            entry.line,
            PolicyErrorKind::WrongType {
                key: entry.key.clone(),
                expected: "a string array",
            },
        )),
    }
}

/// Parse `[tiers]`, enforcing the fixed requirement per tier.
fn parse_tiers(file: &Path, table: &Table) -> Result<BTreeMap<Tier, Requirement>, PolicyError> {
    let entries = entries_of(table, file)?;
    reject_unknown(&entries, &["high", "medium", "low", "exempt"], file)?;
    let rules = [
        (Tier::High, "high", Requirement::Required),
        (Tier::Medium, "medium", Requirement::Reported),
        (Tier::Low, "low", Requirement::Reported),
        (Tier::Exempt, "exempt", Requirement::Ignored),
    ];
    let mut tiers = BTreeMap::new();
    for (tier, key, expected) in rules {
        let entry = require_key(&entries, key, table.line, file)?;
        let raw = string_value(file, entry)?;
        let Some(requirement) = Requirement::of(raw) else {
            return Err(PolicyError::at(
                file,
                entry.line,
                PolicyErrorKind::UnknownRequirement(raw.to_owned()),
            ));
        };
        if requirement != expected {
            return Err(PolicyError::at(
                file,
                entry.line,
                PolicyErrorKind::TierRule { tier, requirement },
            ));
        }
        tiers.insert(tier, requirement);
    }
    Ok(tiers)
}

/// Parse `[critical]`, requiring all four categories exactly once.
fn parse_critical(file: &Path, table: &Table) -> Result<BTreeSet<CriticalCategory>, PolicyError> {
    let entries = entries_of(table, file)?;
    reject_unknown(&entries, &["categories"], file)?;
    let entry = require_key(&entries, "categories", table.line, file)?;
    let mut categories = BTreeSet::new();
    for value in list_value(file, entry)? {
        let Some(category) = CriticalCategory::of(value) else {
            return Err(PolicyError::at(
                file,
                entry.line,
                PolicyErrorKind::UnknownCategory(value.clone()),
            ));
        };
        if !categories.insert(category) {
            return Err(PolicyError::at(
                file,
                entry.line,
                PolicyErrorKind::DuplicateCategory(category),
            ));
        }
    }
    for category in CriticalCategory::ALL {
        if !categories.contains(&category) {
            return Err(PolicyError::at(
                file,
                entry.line,
                PolicyErrorKind::MissingCategory(category),
            ));
        }
    }
    Ok(categories)
}

/// Parse `[module_overview]`.
fn parse_overview(file: &Path, table: &Table) -> Result<OverviewRule, PolicyError> {
    let entries = entries_of(table, file)?;
    reject_unknown(&entries, &["selector"], file)?;
    let entry = require_key(&entries, "selector", table.line, file)?;
    let raw = string_value(file, entry)?;
    OverviewRule::of(raw).ok_or_else(|| {
        PolicyError::at(
            file,
            entry.line,
            PolicyErrorKind::UnknownSelector(raw.to_owned()),
        )
    })
}

/// Parse `[metrics]`, requiring all seven switches.
fn parse_metrics(file: &Path, table: &Table) -> Result<Metrics, PolicyError> {
    let entries = entries_of(table, file)?;
    let keys: Vec<&str> = Metric::ALL.iter().map(|metric| metric.as_str()).collect();
    reject_unknown(&entries, &keys, file)?;
    let mut switches = BTreeMap::new();
    for metric in Metric::ALL {
        let entry = require_key(&entries, metric.as_str(), table.line, file)?;
        switches.insert(metric, bool_value(file, entry)?);
    }
    Ok(Metrics { switches })
}

/// Parse every `[[exemptions]]` entry.
fn parse_exemptions(file: &Path, tables: &[&Table]) -> Result<Vec<Exemption>, PolicyError> {
    let mut exemptions = Vec::new();
    let mut seen = BTreeSet::new();
    for table in tables {
        let entries = entries_of(table, file)?;
        reject_unknown(&entries, &["path", "kind", "reason", "review_date"], file)?;
        let path_entry = require_key(&entries, "path", table.line, file)?;
        let path = string_value(file, path_entry)?.to_owned();
        valid_glob(file, path_entry, &path)?;
        if !seen.insert(path.clone()) {
            return Err(PolicyError::at(
                file,
                path_entry.line,
                PolicyErrorKind::DuplicateExemption(path),
            ));
        }
        let kind_entry = require_key(&entries, "kind", table.line, file)?;
        let kind_raw = string_value(file, kind_entry)?;
        let Some(kind) = ExemptionKind::of(kind_raw) else {
            return Err(PolicyError::at(
                file,
                kind_entry.line,
                PolicyErrorKind::UnknownKind(kind_raw.to_owned()),
            ));
        };
        let reason_entry = require_key(&entries, "reason", table.line, file)?;
        let reason = string_value(file, reason_entry)?.to_owned();
        if !says_something(&reason) {
            return Err(PolicyError::at(
                file,
                reason_entry.line,
                PolicyErrorKind::EmptyReason(path),
            ));
        }
        let Some(date_entry) = entries.get("review_date") else {
            return Err(PolicyError::at(
                file,
                table.line,
                PolicyErrorKind::MissingReviewDate(path),
            ));
        };
        let date_raw = string_value(file, date_entry)?;
        let Some(review_date) = ReviewDate::parse(date_raw) else {
            return Err(PolicyError::at(
                file,
                date_entry.line,
                PolicyErrorKind::UnparseableDate(date_raw.to_owned()),
            ));
        };
        exemptions.push(Exemption {
            path,
            kind,
            reason,
            review_date,
        });
    }
    Ok(exemptions)
}

/// Parse every `[[overrides]]` entry.
fn parse_overrides(file: &Path, tables: &[&Table]) -> Result<Vec<Override>, PolicyError> {
    let mut overrides = Vec::new();
    let mut seen = BTreeSet::new();
    for table in tables {
        let entries = entries_of(table, file)?;
        reject_unknown(&entries, &["path", "tier"], file)?;
        let path_entry = require_key(&entries, "path", table.line, file)?;
        let path = string_value(file, path_entry)?.to_owned();
        valid_glob(file, path_entry, &path)?;
        if !seen.insert(path.clone()) {
            return Err(PolicyError::at(
                file,
                path_entry.line,
                PolicyErrorKind::DuplicateOverride(path),
            ));
        }
        let tier_entry = require_key(&entries, "tier", table.line, file)?;
        let tier_raw = string_value(file, tier_entry)?;
        let Some(tier) = Tier::of(tier_raw) else {
            return Err(PolicyError::at(
                file,
                tier_entry.line,
                PolicyErrorKind::UnknownTier(tier_raw.to_owned()),
            ));
        };
        if tier == Tier::Exempt {
            return Err(PolicyError::at(
                file,
                tier_entry.line,
                PolicyErrorKind::OverrideExempt(path),
            ));
        }
        overrides.push(Override { path, tier });
    }
    Ok(overrides)
}

/// Parse `[manifest.cpp]`, the one C++ header input.
///
/// `headers` is required when the table is present: a table that names no
/// header list is a missing key, not an empty list. An empty array is accepted
/// here and refused by [`Manifest::from_cpp_headers`], so the refusal names the
/// manifest rather than a missing key.
fn parse_cpp_headers(file: &Path, table: &Table) -> Result<Vec<String>, PolicyError> {
    let entries = entries_of(table, file)?;
    reject_unknown(&entries, &["headers"], file)?;
    let entry = require_key(&entries, "headers", table.line, file)?;
    Ok(list_value(file, entry)?.to_vec())
}

/// Refuse a path glob the policy matcher cannot answer.
///
/// The matcher is the vault's: `*`, `**` and `?` only. A bracket class would
/// be read literally, so a pattern that looks like `[abc]` would silently
/// match a file named with brackets rather than one character from the class.
/// The policy refuses the spelling instead of accepting a different meaning.
fn valid_glob(file: &Path, entry: &Entry, path: &str) -> Result<(), PolicyError> {
    let clean = !path.is_empty()
        && !path.starts_with('/')
        && !path.contains('\\')
        && !path.chars().any(char::is_control)
        && path
            .split('/')
            .all(|component| !component.is_empty() && component != "." && component != "..");
    if !clean {
        return Err(PolicyError::at(
            file,
            entry.line,
            PolicyErrorKind::InvalidPath(path.to_owned()),
        ));
    }
    if path.contains('[') || path.contains(']') {
        return Err(PolicyError::at(
            file,
            entry.line,
            PolicyErrorKind::UnsupportedGlob(path.to_owned()),
        ));
    }
    Ok(())
}

/// Whether a reason says more than nothing.
///
/// Empty and whitespace-only reasons are the obvious failure. The floor is
/// eight characters and a placeholder list, because `reason = "n/a"` is the
/// same silence spelled longer; a real reason names the generator, the upstream
/// project or the test that owns the code.
fn says_something(reason: &str) -> bool {
    let trimmed = reason.trim();
    trimmed.len() >= 8
        && !matches!(
            trimmed.to_ascii_lowercase().as_str(),
            "n/a" | "none" | "nothing" | "todo" | "tbd" | "no reason" | "not needed"
        )
}

#[cfg(test)]
mod tests {
    //! The policy tests. Every name begins `policy_` so the item's evidence
    //! command (`cargo test -- policy_`) selects exactly this module.

    use std::error::Error;
    use std::path::Path as FsPath;

    use crate::replen_graph::{ProjectKey, SymbolRef};

    use super::{
        CriticalCategory, Metric, OverviewRule, Policy, PolicyErrorKind, Provenance, PublicApi,
        Requirement, ReviewDate, Target, TargetShape, Tier, policy_path,
    };

    type Test = Result<(), Box<dyn Error>>;

    /// The policy fixtures.
    const ROOT: &str = concat!(
        concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-coverage"),
        "/../../fixtures/coverage/policy"
    );

    /// One committed fixture.
    fn fixture(name: &str) -> Result<String, Box<dyn Error>> {
        let path = FsPath::new(ROOT).join(name);
        std::fs::read_to_string(&path)
            .map_err(|error| format!("{}: {error}", path.display()).into())
    }

    /// The valid fixture, parsed with its own fixture name.
    fn policy(name: &str) -> Result<Policy, Box<dyn Error>> {
        let text = fixture(name)?;
        Ok(Policy::parse(
            &text,
            format!("fixtures/coverage/policy/{name}"),
        )?)
    }

    /// The public API manifest fixture.
    struct FixtureApi {
        symbols: Vec<String>,
    }

    impl FixtureApi {
        fn load() -> Result<Self, Box<dyn Error>> {
            let text = fixture("public-api.txt")?;
            let symbols = text
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty() && !line.starts_with('#'))
                .map(str::to_owned)
                .collect();
            Ok(Self { symbols })
        }
    }

    impl PublicApi for FixtureApi {
        fn is_public(&self, symbol: &SymbolRef) -> bool {
            let rendered = symbol.to_string();
            self.symbols.iter().any(|known| known == &rendered)
        }
    }

    /// A symbol in the `kernel` project.
    fn symbol(path: &str, key: &str) -> Result<SymbolRef, Box<dyn Error>> {
        let project = ProjectKey::parse("kernel")?;
        Ok(SymbolRef::new(&project, format!("{path}#{key}"))?)
    }

    /// An authored symbol target.
    fn symbol_target<'a>(
        path: &'a str,
        category: Option<&'a str>,
        symbol: &'a SymbolRef,
    ) -> Target<'a> {
        Target {
            path,
            shape: TargetShape::Symbol,
            category,
            provenance: Provenance::Authored,
            symbol: Some(symbol),
        }
    }

    /// The line `needle` appears on, 1-based.
    fn line_of(text: &str, needle: &str) -> usize {
        text.lines()
            .position(|line| line.trim() == needle)
            .map_or(0, |index| index + 1)
    }

    #[test]
    fn policy_parses_the_committed_file() -> Test {
        let path = FsPath::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-coverage"))
            .join("..")
            .join("..")
            .join(policy_path());
        let text = std::fs::read_to_string(&path)?;
        let policy = Policy::parse(&text, policy_path())?;
        assert_eq!(policy.requirement(Tier::High), Requirement::Required);
        assert_eq!(policy.requirement(Tier::Exempt), Requirement::Ignored);
        assert_eq!(policy.critical().len(), 4);
        assert!(policy.metrics().enabled(Metric::ReviewLatency));
        assert_ne!(policy.exemptions().len(), 0);
        for exemption in policy.exemptions() {
            assert_ne!(exemption.reason().trim(), "");
            assert!(exemption.review_date().year() >= 2026);
        }
        Ok(())
    }

    #[test]
    fn policy_tiers_resolve_to_their_fixed_requirements() -> Test {
        let policy = policy("valid.toml")?;
        assert_eq!(policy.requirement(Tier::High), Requirement::Required);
        assert_eq!(policy.requirement(Tier::Medium), Requirement::Reported);
        assert_eq!(policy.requirement(Tier::Low), Requirement::Reported);
        assert_eq!(policy.requirement(Tier::Exempt), Requirement::Ignored);
        assert_eq!(policy.overview_rule(), OverviewRule::Path);
        let metrics = policy.metrics();
        for metric in Metric::ALL {
            assert!(metrics.enabled(metric), "{metric} is off");
        }
        Ok(())
    }

    #[test]
    fn policy_public_api_is_high_through_the_manifest_fixture() -> Test {
        let policy = policy("valid.toml")?;
        let api = FixtureApi::load()?;
        let public = symbol("crates/replen-kernel/src/lib.rs", "spawn")?;
        assert_eq!(
            policy.tier(
                &symbol_target("crates/replen-kernel/src/lib.rs", None, &public),
                &api
            )?,
            Tier::High
        );
        let private = symbol("crates/replen-kernel/src/lib.rs", "helper")?;
        assert_eq!(
            policy.tier(
                &symbol_target("crates/replen-kernel/src/lib.rs", None, &private),
                &api
            )?,
            Tier::Low
        );
        Ok(())
    }

    #[test]
    fn policy_critical_category_is_high_without_the_manifest() -> Test {
        let policy = policy("valid.toml")?;
        let api = FixtureApi::load()?;
        let hidden = symbol("crates/replen-kernel/src/internal.rs", "tick")?;
        for category in CriticalCategory::ALL {
            assert_eq!(
                policy.tier(
                    &symbol_target(
                        "crates/replen-kernel/src/internal.rs",
                        Some(category.as_str()),
                        &hidden
                    ),
                    &api
                )?,
                Tier::High,
                "{category} is critical"
            );
        }
        assert_eq!(
            policy.tier(
                &symbol_target("crates/replen-kernel/src/internal.rs", Some("ui"), &hidden),
                &api
            )?,
            Tier::Low,
            "a category outside the four is not critical"
        );
        Ok(())
    }

    #[test]
    fn policy_module_overview_is_medium_and_a_file_is_not() -> Test {
        let policy = policy("valid.toml")?;
        let api = FixtureApi::load()?;
        let path = Target {
            path: "crates/replen-kernel/src/**",
            shape: TargetShape::Path,
            category: None,
            provenance: Provenance::Authored,
            symbol: None,
        };
        assert_eq!(policy.tier(&path, &api)?, Tier::Medium);
        let file = Target {
            path: "crates/replen-kernel/src/lib.rs",
            shape: TargetShape::File,
            category: None,
            provenance: Provenance::Authored,
            symbol: None,
        };
        assert_eq!(
            policy.tier(&file, &api)?,
            Tier::Low,
            "the fixture rule names `path`, not `file`"
        );
        Ok(())
    }

    #[test]
    fn policy_generated_vendored_and_test_only_are_exempt_not_low() -> Test {
        let policy = policy("valid.toml")?;
        let api = FixtureApi::load()?;
        let target = symbol("generated/schema.rs", "load")?;
        for (path, provenance) in [
            ("generated/schema.rs", Provenance::Generated),
            ("vendor/lib.rs", Provenance::Vendored),
            ("tests/flow.rs", Provenance::TestOnly),
        ] {
            let target = Target {
                path,
                shape: TargetShape::Symbol,
                category: None,
                provenance,
                symbol: Some(&target),
            };
            let tier = policy.tier(&target, &api)?;
            assert_eq!(tier, Tier::Exempt, "{path} is {provenance}");
            assert_ne!(tier, Tier::Low, "{path} is exempt, not low");
        }
        Ok(())
    }

    #[test]
    fn policy_exempt_without_an_entry_is_refused() -> Test {
        let policy = policy("valid.toml")?;
        let api = FixtureApi::load()?;
        let symbol = symbol("src/generated.rs", "load")?;
        let target = Target {
            path: "src/generated.rs",
            shape: TargetShape::Symbol,
            category: None,
            provenance: Provenance::Generated,
            symbol: Some(&symbol),
        };
        let Err(error) = policy.tier(&target, &api) else {
            return Err("a generated path without an exemption was accepted".into());
        };
        assert!(matches!(
            error.kind(),
            PolicyErrorKind::Unexempted {
                path,
                provenance: Provenance::Generated
            } if path == "src/generated.rs"
        ));
        assert_eq!(
            error.file().to_string_lossy(),
            "fixtures/coverage/policy/valid.toml",
            "the error names the policy file: {error}"
        );
        Ok(())
    }

    #[test]
    fn policy_override_raises_and_a_critical_category_cannot_be_lowered() -> Test {
        let policy = policy("valid.toml")?;
        let api = FixtureApi::load()?;
        let plain = symbol("crates/replen-kernel/src/lib.rs", "helper")?;
        assert_eq!(
            policy.tier(
                &symbol_target("crates/replen-kernel/src/lib.rs", None, &plain),
                &api
            )?,
            Tier::Low,
            "without an override a private symbol is low"
        );
        let raised = symbol("crates/private/src/lib.rs", "helper")?;
        assert_eq!(
            policy.tier(
                &symbol_target("crates/private/src/lib.rs", None, &raised),
                &api
            )?,
            Tier::High,
            "the explicit override raises a private symbol from low to high"
        );
        let critical = symbol("crates/critical/src/lib.rs", "load")?;
        assert_eq!(
            policy.tier(
                &symbol_target("crates/critical/src/lib.rs", Some("kernel"), &critical),
                &api
            )?,
            Tier::High,
            "the low override cannot lower a critical category"
        );
        Ok(())
    }

    #[test]
    fn policy_public_api_cannot_be_lowered_by_an_override() -> Test {
        let policy = policy("valid.toml")?;
        let api = FixtureApi::load()?;
        let public = symbol("crates/public-contract/src/lib.rs", "surface")?;
        assert_eq!(
            policy.tier(
                &symbol_target("crates/public-contract/src/lib.rs", None, &public),
                &api
            )?,
            Tier::High,
            "the low override cannot lower a public-API symbol"
        );
        let private = symbol("crates/public-contract/src/lib.rs", "helper")?;
        assert_eq!(
            policy.tier(
                &symbol_target("crates/public-contract/src/lib.rs", None, &private),
                &api
            )?,
            Tier::Low,
            "the same override applies to a non-public symbol"
        );
        Ok(())
    }

    #[test]
    fn policy_symbol_target_without_a_symbol_is_refused() -> Test {
        let policy = policy("valid.toml")?;
        let api = FixtureApi::load()?;
        let target = Target {
            path: "crates/replen-kernel/src/lib.rs",
            shape: TargetShape::Symbol,
            category: None,
            provenance: Provenance::Authored,
            symbol: None,
        };
        let Err(error) = policy.tier(&target, &api) else {
            return Err("a symbol target with no identity was classified".into());
        };
        assert!(matches!(
            error.kind(),
            PolicyErrorKind::InconsistentTarget(path) if path == "crates/replen-kernel/src/lib.rs"
        ));
        assert!(
            error.to_string().contains("carries no symbol identity"),
            "{error}"
        );
        assert_eq!(error.line(), None);
        Ok(())
    }

    #[test]
    fn policy_bracket_class_is_refused() -> Test {
        let name = "valid.toml";
        let text =
            fixture(name)?.replacen("path = \"generated/**\"", "path = \"generated/[ab]/**\"", 1);
        let Err(error) = Policy::parse(&text, format!("fixtures/coverage/policy/{name}")) else {
            return Err("a bracket class was accepted".into());
        };
        assert!(matches!(
            error.kind(),
            PolicyErrorKind::UnsupportedGlob(path) if path == "generated/[ab]/**"
        ));
        assert_eq!(
            error.line(),
            Some(line_of(&text, "path = \"generated/[ab]/**\"")),
            "{error}"
        );
        Ok(())
    }

    #[test]
    fn policy_missing_review_date_names_the_file_and_line() -> Test {
        let name = "no-review-date.toml";
        let text = fixture(name)?;
        let Err(error) = Policy::parse(&text, format!("fixtures/coverage/policy/{name}")) else {
            return Err("an exemption without a review date was accepted".into());
        };
        assert!(matches!(
            error.kind(),
            PolicyErrorKind::MissingReviewDate(path) if path == "generated/**"
        ));
        assert_eq!(
            error.line(),
            Some(line_of(&text, "[[exemptions]]")),
            "{error}"
        );
        assert!(
            error.to_string().contains(name),
            "the error names the file: {error}"
        );
        Ok(())
    }

    #[test]
    fn policy_unparseable_review_date_names_the_file_and_line() -> Test {
        let name = "bad-review-date.toml";
        let text = fixture(name)?;
        let Err(error) = Policy::parse(&text, format!("fixtures/coverage/policy/{name}")) else {
            return Err("an impossible date was accepted".into());
        };
        assert!(matches!(
            error.kind(),
            PolicyErrorKind::UnparseableDate(date) if date == "2027-02-30"
        ));
        assert_eq!(
            error.line(),
            Some(line_of(&text, "review_date = \"2027-02-30\"")),
            "{error}"
        );
        Ok(())
    }

    #[test]
    fn policy_empty_reason_names_the_file_and_line() -> Test {
        let name = "empty-reason.toml";
        let text = fixture(name)?;
        let Err(error) = Policy::parse(&text, format!("fixtures/coverage/policy/{name}")) else {
            return Err("a reason that says nothing was accepted".into());
        };
        assert!(matches!(
            error.kind(),
            PolicyErrorKind::EmptyReason(path) if path == "generated/**"
        ));
        assert_eq!(
            error.line(),
            Some(line_of(&text, "reason = \"   \"")),
            "{error}"
        );
        Ok(())
    }

    #[test]
    fn policy_unknown_key_is_refused_with_its_line() -> Test {
        let name = "unknown-metric.toml";
        let text = fixture(name)?;
        let Err(error) = Policy::parse(&text, format!("fixtures/coverage/policy/{name}")) else {
            return Err("an unknown metric was accepted".into());
        };
        assert!(matches!(
            error.kind(),
            PolicyErrorKind::UnknownKey(key) if key == "total"
        ));
        assert_eq!(error.line(), Some(line_of(&text, "total = true")));
        Ok(())
    }

    #[test]
    fn policy_unknown_critical_category_is_refused() -> Test {
        let name = "unknown-category.toml";
        let text = fixture(name)?;
        let Err(error) = Policy::parse(&text, format!("fixtures/coverage/policy/{name}")) else {
            return Err("an unknown critical category was accepted".into());
        };
        assert!(matches!(
            error.kind(),
            PolicyErrorKind::UnknownCategory(category) if category == "ui"
        ));
        assert!(error.line().is_some(), "{error}");
        Ok(())
    }

    #[test]
    fn policy_a_tier_cannot_be_made_required() -> Test {
        let name = "medium-required.toml";
        let text = fixture(name)?;
        let Err(error) = Policy::parse(&text, format!("fixtures/coverage/policy/{name}")) else {
            return Err("a second gated tier was accepted".into());
        };
        assert!(matches!(
            error.kind(),
            PolicyErrorKind::TierRule {
                tier: Tier::Medium,
                requirement: Requirement::Required
            }
        ));
        assert_eq!(error.line(), Some(line_of(&text, "medium = \"required\"")));
        Ok(())
    }

    #[test]
    fn policy_an_override_cannot_exempt() -> Test {
        let name = "override-exempt.toml";
        let text = fixture(name)?;
        let Err(error) = Policy::parse(&text, format!("fixtures/coverage/policy/{name}")) else {
            return Err("an override was allowed to exempt".into());
        };
        assert!(matches!(
            error.kind(),
            PolicyErrorKind::OverrideExempt(path) if path == "crates/other/src/lib.rs"
        ));
        assert!(error.line().is_some(), "{error}");
        Ok(())
    }

    #[test]
    fn policy_syntax_and_missing_tables_are_typed() -> Test {
        for (text, expected_line) in [
            ("[tiers\nhigh = \"required\"\n", 1),
            ("[critical]\ncategories = [\"kernel\",\n", 2),
        ] {
            let Err(error) = Policy::parse(text, policy_path()) else {
                return Err(format!("accepted malformed text: {text}").into());
            };
            assert!(
                matches!(error.kind(), PolicyErrorKind::Syntax(_)),
                "{error}"
            );
            assert_eq!(error.line(), Some(expected_line), "wrong line for {text:?}");
        }
        let Err(error) = Policy::parse("[critical]\n", policy_path()) else {
            return Err("a policy with no tiers table was accepted".into());
        };
        assert!(matches!(
            error.kind(),
            PolicyErrorKind::MissingTable(name) if name == "tiers"
        ));
        Ok(())
    }

    #[test]
    fn policy_review_date_rejects_a_non_day_and_accepts_a_leap_day() -> Test {
        let leap = ReviewDate::parse("2028-02-29").ok_or("a leap day is a date")?;
        assert_eq!(leap.day(), 29);
        assert!(ReviewDate::parse("2027-02-29").is_none());
        assert!(ReviewDate::parse("2027-13-01").is_none());
        assert!(ReviewDate::parse("27-01-01").is_none());
        Ok(())
    }

    #[test]
    fn policy_exemption_kind_matches_the_provenance() -> Test {
        let policy = policy("valid.toml")?;
        let api = FixtureApi::load()?;
        let symbol = symbol("generated/schema.rs", "load")?;
        let target = Target {
            path: "generated/schema.rs",
            shape: TargetShape::Symbol,
            category: None,
            provenance: Provenance::Vendored,
            symbol: Some(&symbol),
        };
        let Err(error) = policy.tier(&target, &api) else {
            return Err("a vendored target used a generated exemption".into());
        };
        assert!(matches!(
            error.kind(),
            PolicyErrorKind::Unexempted {
                provenance: Provenance::Vendored,
                ..
            }
        ));
        Ok(())
    }
}
