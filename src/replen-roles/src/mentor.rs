//! The mentor's answer: claims with their evidence, or an honest refusal.
//!
//! # Every claim carries its evidence and its confidence
//!
//! An explanation is not prose. It is a list of [`Claim`]s, and each one names
//! the evidence it rests on and the confidence that evidence earns. The
//! confidence values are the graph's own lattice - `exact`, `resolved`,
//! `heuristic`, `unresolved` ([`Confidence`]) - and there is no fifth value.
//!
//! A claim with no evidence is refused by [`Explanation::from_json`], with a
//! typed [`ExplanationError`], rather than dropped. The JSON Schema this module
//! publishes ([`schema`]) requires the `evidence` key, and the typed reader
//! refuses an empty locator, a missing source and a claim whose confidence is
//! stronger than its evidence. The schema cannot check provenance - a JSON
//! Schema cannot see that a string is a `SCIP` occurrence - so the prompt says
//! what the reader enforces where it can and the model must judge the rest.
//!
//! # The graph's lattice, mirrored
//!
//! [`Confidence`] repeats `crate::replen_graph::Confidence`'s four tags because the census
//! does not declare `replen-graph` as a dependency of this crate. The tags are the
//! contract, not a second lattice: [`Confidence::ALL`] has exactly the four
//! values the graph stores, and the mentor's schema admits exactly those.
//!
//! # "I cannot tell from here" is an answer
//!
//! [`Explanation::cannot_tell`] carries a [`CannotTellReason`]: `no-evidence`,
//! `evidence-conflicts`, `heuristic-only` or `version-mismatch`. Refusing to
//! answer is better than answering with a guess, so the type makes the refusal
//! a first-class shape rather than an empty claim list.
//!
//! # The five sources
//!
//! [`EvidenceSource`] names the five sources the prompt teaches: the code, the
//! graph, the vault, the records and the dependency index. A vault note and a
//! graph answer carry an [`EvidenceStatus`] so a stale claim is reported stale
//! rather than repeated; a dependency answer carries the version it came from,
//! and a version that does not match the lockfile is `version-mismatch`, not
//! `exact`.

use core::fmt;

use serde::{Deserialize, Deserializer, Serialize, de};
use serde_json::Value;

/// The graph's confidence lattice, mirrored by name.
///
/// The graph stores these four tags and no others. `exact` is a precise
/// indexer's answer, `resolved` is a deterministic resolution with one
/// candidate, `heuristic` is one name match, and `unresolved` is a reference
/// whose target the graph does not hold.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Confidence {
    /// A precise indexer saw this occurrence.
    Exact,
    /// Resolution found exactly one candidate in scope.
    Resolved,
    /// A name matched and nothing confirmed it.
    Heuristic,
    /// A reference with no target in the graph.
    Unresolved,
}

impl Confidence {
    /// Every value, strongest first, which is the graph's order.
    pub const ALL: [Self; 4] = [
        Self::Exact,
        Self::Resolved,
        Self::Heuristic,
        Self::Unresolved,
    ];

    /// The tag the graph stores and the schema admits.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Exact => "exact",
            Self::Resolved => "resolved",
            Self::Heuristic => "heuristic",
            Self::Unresolved => "unresolved",
        }
    }

    /// Read a tag back, or `None` when it is not one of the four.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|confidence| confidence.as_str() == text)
    }
}

impl fmt::Display for Confidence {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Where a claim's evidence comes from.
///
/// The five sources the mentor's prompt teaches, and the only five the schema
/// admits. They answer different questions and are authoritative in different
/// circumstances; see the prompt for the table.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EvidenceSource {
    /// The code at this commit.
    Code,
    /// The code graph: a symbol, an edge, its confidence.
    Graph,
    /// The vault: intent and history.
    Vault,
    /// A record such as an `ADR`.
    Record,
    /// The dependency index: a dependency's `API` at a version.
    Dependency,
}

impl EvidenceSource {
    /// Every source, in the prompt's order.
    pub const ALL: [Self; 5] = [
        Self::Code,
        Self::Graph,
        Self::Vault,
        Self::Record,
        Self::Dependency,
    ];

    /// The tag the schema admits.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Code => "code",
            Self::Graph => "graph",
            Self::Vault => "vault",
            Self::Record => "record",
            Self::Dependency => "dependency",
        }
    }
}

impl fmt::Display for EvidenceSource {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Whether a source's claim is still current.
///
/// The status is part of the evidence, not the claim's prose. A vault note whose
/// claim's hash moved is [`Self::Stale`]; a graph answer whose index is behind
/// the tree is [`Self::Stale`]; a dependency answer whose version is not the
/// lockfile's is [`Self::VersionMismatch`]. The code and a record are never
/// stale - the code is the commit, and a record is dated - so their evidence
/// carries no status at all.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EvidenceStatus {
    /// The note still covers the code it names, the index is at the tree, or
    /// the version matches.
    Fresh,
    /// A vault claim's hash moved, or the graph's index is behind the tree;
    /// report it rather than repeating it.
    Stale,
    /// The dependency index's version is not the lockfile's.
    VersionMismatch,
}

impl EvidenceStatus {
    /// The tag the schema admits.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Fresh => "fresh",
            Self::Stale => "stale",
            Self::VersionMismatch => "version-mismatch",
        }
    }
}

impl fmt::Display for EvidenceStatus {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Why the mentor cannot answer from where it stands.
///
/// A named reason, not an apology. The four are the ones the item names, and a
/// refusal to answer is a valid explanation.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CannotTellReason {
    /// There is no evidence for the claim in reach.
    NoEvidence,
    /// The evidence that exists points two ways.
    EvidenceConflicts,
    /// The only evidence is a heuristic match.
    HeuristicOnly,
    /// The dependency index's version is not the lockfile's.
    VersionMismatch,
}

impl CannotTellReason {
    /// Every reason, in the order the prompt names them.
    pub const ALL: [Self; 4] = [
        Self::NoEvidence,
        Self::EvidenceConflicts,
        Self::HeuristicOnly,
        Self::VersionMismatch,
    ];

    /// The tag the schema admits.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NoEvidence => "no-evidence",
            Self::EvidenceConflicts => "evidence-conflicts",
            Self::HeuristicOnly => "heuristic-only",
            Self::VersionMismatch => "version-mismatch",
        }
    }
}

impl fmt::Display for CannotTellReason {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// One piece of evidence for one claim.
///
/// `at` is the locator in the source's own spelling: `path:line` for the code,
/// a symbol or edge for the graph, a note path for the vault, an `ADR` id for a
/// record, and a crate and version for the dependency index. `detail` is one
/// sentence saying why this evidence supports the claim. `status` is the
/// freshness of a vault note or a graph answer, or the dependency version the
/// answer came from; the code and a record carry none.
#[derive(Clone, PartialEq, Eq, Debug, Serialize)]
pub struct ClaimEvidence {
    source: EvidenceSource,
    at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<EvidenceStatus>,
}

impl ClaimEvidence {
    /// Evidence from `source` at `at`, with no detail and no status.
    ///
    /// # Errors
    ///
    /// [`ExplanationError::EmptyLocator`] when `at` is blank, and
    /// [`ExplanationError::MissingStatus`] when the source needs a status.
    pub fn of(
        source: EvidenceSource,
        at: impl Into<String>,
        detail: Option<String>,
        status: Option<EvidenceStatus>,
    ) -> Result<Self, ExplanationError> {
        let at = at.into();
        Self::checked(0, source, &at, detail, status)
    }

    /// The source this evidence is from.
    #[must_use]
    pub const fn source(&self) -> EvidenceSource {
        self.source
    }

    /// The locator in the source's own spelling.
    #[must_use]
    pub fn at(&self) -> &str {
        &self.at
    }

    /// The sentence saying why the evidence supports the claim.
    #[must_use]
    pub fn detail(&self) -> Option<&str> {
        self.detail.as_deref()
    }

    /// The source's freshness: a vault note's or a graph answer's status, or a
    /// dependency version's; the code and a record carry `None`.
    #[must_use]
    pub const fn status(&self) -> Option<EvidenceStatus> {
        self.status
    }

    /// Whether this evidence can support an `exact` claim.
    ///
    /// `exact` needs a file and a line or a `SCIP`-derived edge. The locator is
    /// a string, so this is the one place the type can check the convention the
    /// prompt teaches.
    fn names_exact_provenance(&self) -> bool {
        match self.source {
            EvidenceSource::Code => file_and_line(&self.at),
            EvidenceSource::Graph => {
                let at = self.at.to_lowercase();
                at.contains("scip")
                    || self
                        .detail
                        .as_deref()
                        .is_some_and(|detail| detail.to_lowercase().contains("scip"))
            }
            EvidenceSource::Vault | EvidenceSource::Record | EvidenceSource::Dependency => false,
        }
    }

    /// Read one evidence object, with the claim's index for the refusal.
    fn from_wire(index: usize, wire: WireEvidence) -> Result<Self, ExplanationError> {
        let Some(source) = wire.source else {
            return Err(ExplanationError::MissingSource { index });
        };
        Self::checked(
            index,
            source,
            wire.at.as_deref().unwrap_or_default(),
            wire.detail,
            wire.status,
        )
    }

    /// The one constructor, including the source/status rules.
    fn checked(
        index: usize,
        source: EvidenceSource,
        at: &str,
        detail: Option<String>,
        status: Option<EvidenceStatus>,
    ) -> Result<Self, ExplanationError> {
        let at = at.trim().to_owned();
        if at.is_empty() {
            return Err(ExplanationError::EmptyLocator { index });
        }
        let detail = detail
            .map(|detail| detail.trim().to_owned())
            .filter(|detail| !detail.is_empty());
        match source {
            EvidenceSource::Code | EvidenceSource::Record => {
                if let Some(status) = status {
                    return Err(ExplanationError::StatusNotForSource {
                        index,
                        source,
                        status,
                    });
                }
            }
            // The graph is the vault's shape for freshness: the index is
            // either at the tree (`fresh`) or behind it (`stale`). A version
            // belongs to the dependency index and to no other source.
            EvidenceSource::Graph => {
                if status == Some(EvidenceStatus::VersionMismatch) {
                    return Err(ExplanationError::StatusNotForSource {
                        index,
                        source,
                        status: EvidenceStatus::VersionMismatch,
                    });
                }
            }
            EvidenceSource::Vault => match status {
                None => return Err(ExplanationError::MissingStatus { index, source }),
                Some(EvidenceStatus::VersionMismatch) => {
                    return Err(ExplanationError::StatusNotForSource {
                        index,
                        source,
                        status: EvidenceStatus::VersionMismatch,
                    });
                }
                Some(EvidenceStatus::Fresh | EvidenceStatus::Stale) => {}
            },
            EvidenceSource::Dependency => match status {
                None => return Err(ExplanationError::MissingStatus { index, source }),
                Some(EvidenceStatus::Stale) => {
                    return Err(ExplanationError::StatusNotForSource {
                        index,
                        source,
                        status: EvidenceStatus::Stale,
                    });
                }
                Some(EvidenceStatus::Fresh | EvidenceStatus::VersionMismatch) => {}
            },
        }
        Ok(Self {
            source,
            at,
            detail,
            status,
        })
    }
}

impl<'de> Deserialize<'de> for ClaimEvidence {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let wire = WireEvidence::deserialize(deserializer)?;
        Self::from_wire(0, wire).map_err(de::Error::custom)
    }
}

/// Whether `at` looks like a file and a line: a non-empty path, a colon, and a
/// positive decimal line number.
fn file_and_line(at: &str) -> bool {
    let Some((path, line)) = at.rsplit_once(':') else {
        return false;
    };
    !path.trim().is_empty() && line.parse::<u32>().is_ok_and(|line| line > 0)
}

/// One claim, with everything needed to judge it.
///
/// The fields are private and [`Claim::of`] is the only public constructor, so a
/// claim that exists has already passed the evidence and confidence checks.
#[derive(Clone, PartialEq, Eq, Debug, Serialize)]
pub struct Claim {
    #[serde(rename = "claim")]
    text: String,
    kind: String,
    evidence: ClaimEvidence,
    confidence: Confidence,
    #[serde(skip_serializing_if = "Option::is_none")]
    note: Option<String>,
}

impl Claim {
    /// A claim of `kind`, supported by `evidence`, at `confidence`.
    ///
    /// # Errors
    ///
    /// [`ExplanationError`] names the defect: an empty claim or kind, an exact
    /// claim whose evidence is not a file and line or a `SCIP` edge, a
    /// heuristic claim with no note, or a stale vault claim whose note does not
    /// report it stale.
    pub fn of(
        claim: impl Into<String>,
        kind: impl Into<String>,
        evidence: ClaimEvidence,
        confidence: Confidence,
        note: Option<String>,
    ) -> Result<Self, ExplanationError> {
        let claim = claim.into();
        let kind = kind.into();
        Self::checked(0, &claim, &kind, evidence, confidence, note)
    }

    /// The claim itself.
    #[must_use]
    pub fn claim(&self) -> &str {
        &self.text
    }

    /// What kind of claim it is, such as `behaviour`.
    #[must_use]
    pub fn kind(&self) -> &str {
        &self.kind
    }

    /// The evidence it rests on.
    #[must_use]
    pub const fn evidence(&self) -> &ClaimEvidence {
        &self.evidence
    }

    /// How strongly the evidence supports it.
    #[must_use]
    pub const fn confidence(&self) -> Confidence {
        self.confidence
    }

    /// What the confidence does not say, when it needs saying.
    #[must_use]
    pub fn note(&self) -> Option<&str> {
        self.note.as_deref()
    }

    /// Read one claim, with its index for the refusal.
    fn from_wire(index: usize, wire: WireClaim) -> Result<Self, ExplanationError> {
        let Some(evidence) = wire.evidence else {
            return Err(ExplanationError::NoEvidence {
                index,
                claim: wire.text,
            });
        };
        let evidence = ClaimEvidence::from_wire(index, evidence)?;
        Self::checked(
            index,
            &wire.text,
            &wire.kind,
            evidence,
            wire.confidence,
            wire.note,
        )
    }

    /// The one constructor, including the confidence rules.
    fn checked(
        index: usize,
        claim: &str,
        kind: &str,
        evidence: ClaimEvidence,
        confidence: Confidence,
        note: Option<String>,
    ) -> Result<Self, ExplanationError> {
        let claim = claim.trim().to_owned();
        if claim.is_empty() {
            return Err(ExplanationError::EmptyClaim { index });
        }
        let kind = kind.trim().to_owned();
        if kind.is_empty() {
            return Err(ExplanationError::EmptyKind { index });
        }
        let note = note
            .map(|note| note.trim().to_owned())
            .filter(|note| !note.is_empty());
        if confidence == Confidence::Exact && !evidence.names_exact_provenance() {
            return Err(ExplanationError::UnearnedExact { index, claim });
        }
        if confidence == Confidence::Heuristic && note.is_none() {
            return Err(ExplanationError::HeuristicWithoutNote { index, claim });
        }
        if evidence.source() == EvidenceSource::Vault
            && evidence.status() == Some(EvidenceStatus::Stale)
            && !note
                .as_deref()
                .is_some_and(|note| note.to_lowercase().contains("stale"))
        {
            return Err(ExplanationError::StaleVaultNotReported { index });
        }
        Ok(Self {
            text: claim,
            kind,
            evidence,
            confidence,
            note,
        })
    }
}

impl<'de> Deserialize<'de> for Claim {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let wire = WireClaim::deserialize(deserializer)?;
        Self::from_wire(0, wire).map_err(de::Error::custom)
    }
}

/// The mentor's answer: claims, or a named refusal to answer.
///
/// The two shapes are exclusive, and the answer is opaque: the one field is
/// private and the only constructors are [`Self::claims`], [`Self::cannot_tell`]
/// and [`Self::from_json`], each of which refuses an empty claim list and a
/// blank cannot-tell note. The JSON uses an `answer` tag so a reader can tell
/// which one it has before reading further.
///
/// The old public variant is not a second door:
///
/// ```ignore
/// use replen_base::replen_roles::Explanation;
///
/// // There is no public `Claims` variant, so an empty answer cannot be built
/// // around the constructor's refusal.
/// let empty = Explanation::Claims { claims: vec![] };
/// # let _ = empty;
/// ```
#[derive(Clone, PartialEq, Eq, Debug, Serialize)]
#[serde(transparent)]
pub struct Explanation {
    answer: Answer,
}

/// The two shapes behind [`Explanation`], private so the constructors are the
/// only doors.
#[derive(Clone, PartialEq, Eq, Debug, Serialize)]
#[serde(tag = "answer", rename_all = "kebab-case")]
enum Answer {
    /// The answer is a non-empty list of claims.
    Claims {
        /// The claims, each with its evidence and confidence.
        claims: Vec<Claim>,
    },
    /// The mentor cannot tell from where it stands, for the named reason.
    CannotTell {
        /// Why the answer is impossible or would be a guess.
        reason: CannotTellReason,
        /// What a reader would need, when that is worth a sentence.
        #[serde(skip_serializing_if = "Option::is_none")]
        note: Option<String>,
    },
}

impl Explanation {
    /// An explanation made of claims.
    ///
    /// # Errors
    ///
    /// [`ExplanationError::Empty`] when there is no claim. An empty explanation
    /// is a refusal with no reason, which is the one answer the type does not
    /// allow.
    pub fn claims(claims: Vec<Claim>) -> Result<Self, ExplanationError> {
        if claims.is_empty() {
            return Err(ExplanationError::Empty);
        }
        Ok(Self {
            answer: Answer::Claims { claims },
        })
    }

    /// An explanation that cannot tell, with its reason.
    ///
    /// # Errors
    ///
    /// [`ExplanationError::EmptyNote`] when a note is present but blank.
    pub fn cannot_tell(
        reason: CannotTellReason,
        note: Option<String>,
    ) -> Result<Self, ExplanationError> {
        let note = match note {
            Some(note) if note.trim().is_empty() => return Err(ExplanationError::EmptyNote),
            Some(note) => Some(note.trim().to_owned()),
            None => None,
        };
        Ok(Self {
            answer: Answer::CannotTell { reason, note },
        })
    }

    /// Read an explanation from its JSON value, with a typed refusal.
    ///
    /// # Errors
    ///
    /// [`ExplanationError`] naming the first defect. The JSON Schema in
    /// [`schema`] refuses a missing `evidence` key; this reader also refuses an
    /// empty claim list, a blank locator, an unearned `exact` and a heuristic
    /// claim with no note.
    pub fn from_json(value: &Value) -> Result<Self, ExplanationError> {
        let wire: WireExplanation =
            serde_json::from_value(value.clone()).map_err(|error| ExplanationError::Shape {
                detail: error.to_string(),
            })?;
        match wire {
            WireExplanation::Claims { claims } => {
                if claims.is_empty() {
                    return Err(ExplanationError::Empty);
                }
                let claims = claims
                    .into_iter()
                    .enumerate()
                    .map(|(index, claim)| Claim::from_wire(index, claim))
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(Self {
                    answer: Answer::Claims { claims },
                })
            }
            WireExplanation::CannotTell { reason, note } => Self::cannot_tell(reason, note),
        }
    }

    /// The answer as the JSON value the schema checks.
    ///
    /// # Errors
    ///
    /// [`serde_json::Error`] when a value cannot be encoded, which a type built
    /// from strings and enums does not do in practice.
    pub fn to_value(&self) -> Result<Value, serde_json::Error> {
        serde_json::to_value(self)
    }
}

impl<'de> Deserialize<'de> for Explanation {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = Value::deserialize(deserializer)?;
        Self::from_json(&value).map_err(de::Error::custom)
    }
}

/// Why an answer is not an explanation.
///
/// Every variant names the claim by index (and often by its text), so a model
/// given one complaint can fix it without guessing which claim was refused.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ExplanationError {
    /// The JSON does not have the shape of an explanation.
    Shape {
        /// What `serde` said.
        detail: String,
    },
    /// An explanation with no claim and no reason.
    Empty,
    /// A claim's text is empty.
    EmptyClaim {
        /// The claim's index in the list.
        index: usize,
    },
    /// A claim's kind is empty.
    EmptyKind {
        /// The claim's index in the list.
        index: usize,
    },
    /// A claim carries no evidence.
    NoEvidence {
        /// The claim's index in the list.
        index: usize,
        /// The claim's text, so the refusal names it.
        claim: String,
    },
    /// Evidence has no source.
    MissingSource {
        /// The claim's index in the list.
        index: usize,
    },
    /// Evidence's locator is blank.
    EmptyLocator {
        /// The claim's index in the list.
        index: usize,
    },
    /// A vault or dependency evidence entry has no freshness status.
    MissingStatus {
        /// The claim's index in the list.
        index: usize,
        /// The source whose status is missing.
        source: EvidenceSource,
    },
    /// A status belongs to another source, or to no source at all.
    StatusNotForSource {
        /// The claim's index in the list.
        index: usize,
        /// The source that cannot carry the status.
        source: EvidenceSource,
        /// The status offered.
        status: EvidenceStatus,
    },
    /// A stale vault claim is repeated without being reported stale.
    StaleVaultNotReported {
        /// The claim's index in the list.
        index: usize,
    },
    /// An `exact` claim's evidence is not a file and line or a `SCIP` edge.
    UnearnedExact {
        /// The claim's index in the list.
        index: usize,
        /// The claim's text, so the refusal names it.
        claim: String,
    },
    /// A `heuristic` claim carries no note saying what the match is.
    HeuristicWithoutNote {
        /// The claim's index in the list.
        index: usize,
        /// The claim's text, so the refusal names it.
        claim: String,
    },
    /// A cannot-tell note is present but blank.
    EmptyNote,
}

impl ExplanationError {
    /// The dotted name a caller branches on.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::Shape { .. } => "mentor.shape",
            Self::Empty => "mentor.empty",
            Self::EmptyClaim { .. } => "mentor.claim",
            Self::EmptyKind { .. } => "mentor.kind",
            Self::NoEvidence { .. } => "mentor.no_evidence",
            Self::MissingSource { .. } => "mentor.source",
            Self::EmptyLocator { .. } => "mentor.locator",
            Self::MissingStatus { .. } => "mentor.missing_status",
            Self::StatusNotForSource { .. } => "mentor.status_source",
            Self::StaleVaultNotReported { .. } => "mentor.stale_vault",
            Self::UnearnedExact { .. } => "mentor.exact",
            Self::HeuristicWithoutNote { .. } => "mentor.heuristic",
            Self::EmptyNote => "mentor.note",
        }
    }

    /// Where in the answer the defect is, as a JSON path.
    ///
    /// The schema walk and the typed reader spell a missing key differently.
    /// Inside the claims alternative the walk reports the object whose
    /// `required` list is short, with the missing key named in the detail: a
    /// claim with no `evidence` is `$.claims[0]`. The refusal a caller gets
    /// from [`OutputSchema::validate`](crate::replen_roles::OutputSchema::validate) is the
    /// top-level `anyOf`'s, though, so its path is `$` and the alternative's
    /// `$.claims[0]` is quoted in the detail. The reader reports the key it
    /// wanted, at its full location: the same defect is
    /// `$.claims[0].evidence`, and a missing `source` is
    /// `$.claims[0].evidence.source`. A value that survives deserialization
    /// and is wrong is named at its own path by the reader's own check; any
    /// refusal `serde` makes - a missing key such as `claim`, `kind` or
    /// `confidence`, or a value outside a closed set such as an unknown
    /// `source` - is a [`Self::Shape`] refusal at `$`, because deserialization
    /// stops before the reader can name the value.
    ///
    /// [`Role::validate_output`](crate::replen_roles::Role::validate_output) runs the walk
    /// before the reader, so a report both refuse carries the walk's spelling;
    /// a report only the reader refuses - an empty claim list, a blank note -
    /// carries the reader's.
    #[must_use]
    pub fn path(&self) -> String {
        match self {
            Self::Shape { .. } => String::from("$"),
            Self::Empty => String::from("$.claims"),
            Self::EmptyClaim { index } => format!("$.claims[{index}].claim"),
            Self::EmptyKind { index } => format!("$.claims[{index}].kind"),
            Self::NoEvidence { index, .. } => format!("$.claims[{index}].evidence"),
            Self::MissingSource { index } => format!("$.claims[{index}].evidence.source"),
            Self::EmptyLocator { index } => format!("$.claims[{index}].evidence.at"),
            Self::MissingStatus { index, .. } => format!("$.claims[{index}].evidence.status"),
            Self::StatusNotForSource { index, .. } => {
                format!("$.claims[{index}].evidence.status")
            }
            Self::StaleVaultNotReported { index } | Self::HeuristicWithoutNote { index, .. } => {
                format!("$.claims[{index}].note")
            }
            Self::UnearnedExact { index, .. } => format!("$.claims[{index}].confidence"),
            Self::EmptyNote => String::from("$.note"),
        }
    }

    /// What the model is told, and what to do instead.
    #[must_use]
    pub fn message(&self) -> String {
        match self {
            Self::Shape { detail } => format!("the answer is not an explanation: {detail}"),
            Self::Empty => String::from(
                "an explanation needs at least one claim, or a named reason it cannot tell",
            ),
            Self::EmptyClaim { index } => {
                format!("claim {index} has no text; a claim is a sentence")
            }
            Self::EmptyKind { index } => {
                format!("claim {index} has no kind; say what kind of claim it is")
            }
            Self::NoEvidence { index, claim } => format!(
                "claim {index} (`{claim}`) has no evidence; a claim with no evidence is refused, \
                 not dropped"
            ),
            Self::MissingSource { index } => {
                format!("claim {index}'s evidence has no source; name one of the five sources")
            }
            Self::EmptyLocator { index } => format!(
                "claim {index}'s evidence has no locator; name the file and line, the edge, the \
                 note, the record or the version"
            ),
            Self::MissingStatus { index, source } => format!(
                "claim {index}'s {source} evidence needs a status: `fresh` or `stale` for the \
                 vault, `fresh` or `version-mismatch` for the dependency index"
            ),
            Self::StatusNotForSource {
                index,
                source,
                status,
            } => format!(
                "claim {index} gives `{status}` to {source} evidence; that status belongs to \
                 another source"
            ),
            Self::StaleVaultNotReported { index } => format!(
                "claim {index} repeats a stale vault claim; say `stale` in the note rather than \
                 presenting it as current"
            ),
            Self::UnearnedExact { index, claim } => format!(
                "claim {index} (`{claim}`) is `exact` but its evidence is not a file and line or \
                 a SCIP-derived edge"
            ),
            Self::HeuristicWithoutNote { index, claim } => format!(
                "claim {index} (`{claim}`) is `heuristic` and needs a note; a heuristic is one \
                 name match and must not be stated as fact"
            ),
            Self::EmptyNote => String::from("a cannot-tell note is blank; omit it or say why"),
        }
    }
}

impl fmt::Display for ExplanationError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.code(), self.message())
    }
}

impl std::error::Error for ExplanationError {}

/// The JSON Schema for an [`Explanation`].
///
/// `Role::of(RoleId::Mentor)` carries this schema, so the role and the typed
/// reader cannot drift into two different contracts. The schema checks shape:
/// the `evidence` key is required, a source or confidence outside the closed
/// sets is refused, and an unknown key is refused. It is shape only: an empty
/// `claims` array, a blank cannot-tell note and a vault or dependency evidence
/// entry with no `status` all pass this schema and are refused by
/// [`Explanation::from_json`], which
/// [`Role::validate_output`](crate::replen_roles::Role::validate_output) runs after the walk.
/// The schema cannot check that a string is a `SCIP` occurrence or a file and
/// line either; the reader checks what the string convention allows, and the
/// prompt teaches the rest.
#[must_use]
pub fn schema() -> Value {
    serde_json::json!({
        "anyOf": [
            {
                "type": "object",
                "properties": {
                    "answer": { "enum": ["claims"] },
                    "claims": {
                        "type": "array",
                        "items": claim_schema()
                    }
                },
                "required": ["answer", "claims"],
                "additionalProperties": false
            },
            {
                "type": "object",
                "properties": {
                    "answer": { "enum": ["cannot-tell"] },
                    "reason": {
                        "enum": ["no-evidence", "evidence-conflicts", "heuristic-only", "version-mismatch"]
                    },
                    "note": { "type": "string" }
                },
                "required": ["answer", "reason"],
                "additionalProperties": false
            }
        ]
    })
}

/// The schema of one claim.
fn claim_schema() -> Value {
    serde_json::json!({
        "type": "object",
        "properties": {
            "claim": { "type": "string" },
            "kind": { "type": "string" },
            "evidence": {
                "type": "object",
                "properties": {
                    "source": { "enum": ["code", "graph", "vault", "record", "dependency"] },
                    "at": { "type": "string" },
                    "detail": { "type": "string" },
                    "status": { "enum": ["fresh", "stale", "version-mismatch"] }
                },
                "required": ["source", "at"],
                "additionalProperties": false
            },
            "confidence": { "enum": ["exact", "resolved", "heuristic", "unresolved"] },
            "note": { "type": "string" }
        },
        "required": ["claim", "kind", "evidence", "confidence"],
        "additionalProperties": false
    })
}

/// The wire shape of an explanation, so the typed reader can refuse an absent
/// evidence field instead of `serde` doing it first with a string error.
#[derive(Deserialize)]
#[serde(tag = "answer", rename_all = "kebab-case", deny_unknown_fields)]
enum WireExplanation {
    Claims {
        claims: Vec<WireClaim>,
    },
    CannotTell {
        reason: CannotTellReason,
        note: Option<String>,
    },
}

/// The wire shape of a claim.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireClaim {
    #[serde(rename = "claim")]
    text: String,
    kind: String,
    evidence: Option<WireEvidence>,
    confidence: Confidence,
    note: Option<String>,
}

/// The wire shape of a piece of evidence.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireEvidence {
    source: Option<EvidenceSource>,
    at: Option<String>,
    detail: Option<String>,
    status: Option<EvidenceStatus>,
}
