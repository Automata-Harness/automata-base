//! Distillation: from a session's definitions to a ranked candidate set.
//!
//! # The deterministic half
//!
//! A session's log says which helpers were defined, how often they were called,
//! and what their bodies reach. [`mine`] turns that into a candidate list with
//! seven signals - reuse, generality, testability, value, novelty, complexity
//! and risk - each with a weight an operator can move. There is no model call
//! here, no clock, no socket and no filesystem read: the input is a
//! [`Definitions`] and the output is a function of it, which is why two folds of
//! one log produce the same list element for element.
//!
//! # Rejection is the default
//!
//! A helper that is a one-line wrapper, a lambda, a closure over a live session
//! object, a hardcoded path or credential, an `eval`/`exec`, a duplicate of a
//! native tool, or a candidate with no cell behind it is not a candidate. It is
//! a [`Rejected`] with a [`RejectionCode`] and a detail, because "why was this
//! not proposed" is a question a reader asks and silence is not an answer.
//!
//! # A stored rejection is not resurfaced
//!
//! [`Rejections`] is the durable half of a human decision. Once a subject is
//! recorded, [`mine`] leaves it out of the candidate list entirely; the reason
//! stays readable through [`Rejections::reason`] and survives
//! [`Rejections::store`]/[`Rejections::load`]. A rejection that came back on the
//! next session would be a decision the harness forgot.
//!
//! # A candidate is a `skill_candidate` node
//!
//! Every accepted proposal is one [`CandidateNode`] whose kind is
//! [`SKILL_CANDIDATE`]. It carries the subject's source, its score and risk, the
//! reasons for and against, and the cell positions it was drawn from. It is
//! still not a skill: [`crate::replen_skills::distill_synthesis`] is the only path from a node
//! to a draft, and a draft still needs the clean room before it is tested.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use crate::replen_events::Seq;
use toml::{Table, Value};

use crate::replen_skills::session::{
    Callable, Candidate as SessionCandidate, Definitions, Effect, Policy as SessionPolicy, Reason,
    Risk, Subject,
};

/// The graph kind every candidate node carries.
pub const SKILL_CANDIDATE: &str = "skill_candidate";

/// How many candidates one session may propose unless a policy says otherwise.
pub const DEFAULT_CAP: usize = 8;

/// The signals a candidate is scored on.
///
/// Each answers a different question, and every one of them is capped before it
/// is weighted, so a single popular helper cannot drown the rest.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum Signal {
    /// How many places the source shows calling it, plus repeated runs.
    Reuse,
    /// Whether the body can take its values as parameters rather than read them.
    Generality,
    /// Whether a clean room can exercise it with captured examples.
    Testability,
    /// How many distinct tasks called it.
    Value,
    /// Whether the project does not already have this name.
    Novelty,
    /// How many lines of body there are, with one-liners already refused.
    Complexity,
    /// What it would cost to trust, counted against the score.
    Risk,
}

impl Signal {
    /// Every signal, in the order the score applies them.
    pub const ALL: [Self; 7] = [
        Self::Reuse,
        Self::Generality,
        Self::Testability,
        Self::Value,
        Self::Novelty,
        Self::Complexity,
        Self::Risk,
    ];

    /// The word a pane and a reason use.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Reuse => "reuse",
            Self::Generality => "generality",
            Self::Testability => "testability",
            Self::Value => "value",
            Self::Novelty => "novelty",
            Self::Complexity => "complexity",
            Self::Risk => "risk",
        }
    }

    /// The question the signal answers, in one line.
    #[must_use]
    pub const fn question(self) -> &'static str {
        match self {
            Self::Reuse => "how many places call it",
            Self::Generality => "how few values are hardcoded",
            Self::Testability => "how testable it is outside the session",
            Self::Value => "how many tasks called it",
            Self::Novelty => "whether the project already has it",
            Self::Complexity => "how much body it has",
            Self::Risk => "what it would cost to trust",
        }
    }
}

impl fmt::Display for Signal {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// What each signal is worth, in points.
///
/// The default is a starting point, not a constant of the crate: "reusable" is a
/// judgement about a project, so an operator moves the weights rather than
/// forking the module.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct DistillWeights {
    /// Per place that calls it, capped at ten.
    pub reuse: u32,
    /// Per level of generality, capped at three.
    pub generality: u32,
    /// Per level of testability, capped at three.
    pub testability: u32,
    /// Per distinct task that called it, capped at five.
    pub value: u32,
    /// Per level of novelty, capped at two.
    pub novelty: u32,
    /// Per line of body, capped at ten.
    pub complexity: u32,
    /// Against, per level of risk, capped at three.
    pub risk: u32,
}

impl Default for DistillWeights {
    fn default() -> Self {
        Self {
            reuse: 3,
            generality: 2,
            testability: 2,
            value: 4,
            novelty: 3,
            complexity: 2,
            risk: 3,
        }
    }
}

impl DistillWeights {
    /// One signal's weight.
    #[must_use]
    pub const fn of(self, signal: Signal) -> u32 {
        match signal {
            Signal::Reuse => self.reuse,
            Signal::Generality => self.generality,
            Signal::Testability => self.testability,
            Signal::Value => self.value,
            Signal::Novelty => self.novelty,
            Signal::Complexity => self.complexity,
            Signal::Risk => self.risk,
        }
    }
}

/// How a session is mined.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct DistillPolicy {
    /// What each signal is worth.
    pub weights: DistillWeights,
    /// The score at or above which a subject is a candidate.
    pub min_score: u32,
    /// The most candidates one session may propose.
    pub cap: usize,
}

impl Default for DistillPolicy {
    fn default() -> Self {
        Self {
            weights: DistillWeights::default(),
            min_score: 8,
            cap: DEFAULT_CAP,
        }
    }
}

/// The clean-room state of a draft.
///
/// It is derived from a clean-room report and never stored beside the draft: a
/// stored flag would stay `tested` after the module changed.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum TestState {
    /// No clean-room run has been recorded.
    Untested,
    /// The clean room reported every test passed.
    Tested,
    /// The clean room reported at least one failure or refusal.
    Failed,
}

impl TestState {
    /// The word a pane prints.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Untested => "untested",
            Self::Tested => "tested",
            Self::Failed => "failed",
        }
    }
}

impl fmt::Display for TestState {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Why a subject is not a candidate.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum RejectionCode {
    /// A lambda, by name or in the source.
    Lambda,
    /// A body of one statement, which costs more to package than to rewrite.
    OneLineWrapper,
    /// A function that reads a live object from the session.
    LiveObject,
    /// A hardcoded absolute path.
    AbsolutePath,
    /// A hardcoded credential.
    Credential,
    /// A hardcoded email address.
    Email,
    /// An `eval` or `exec` call.
    EvalExec,
    /// A name a native tool already owns.
    NativeToolDuplicate,
    /// No cell position behind it, so it cannot be traced to the log.
    Untraceable,
    /// A score below the policy's minimum.
    BelowMinimum,
    /// Passed every check but fell outside the candidate cap.
    OverCap,
    /// The same source was already proposed under an earlier subject.
    Duplicate,
    /// A human rejected it, and the reason is stored.
    RejectedByReview,
}

impl RejectionCode {
    /// The word a pane and a report use.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Lambda => "lambda",
            Self::OneLineWrapper => "one-line-wrapper",
            Self::LiveObject => "live-object",
            Self::AbsolutePath => "absolute-path",
            Self::Credential => "credential",
            Self::Email => "email",
            Self::EvalExec => "eval-exec",
            Self::NativeToolDuplicate => "native-tool-duplicate",
            Self::Untraceable => "untraceable",
            Self::BelowMinimum => "below-minimum",
            Self::OverCap => "over-cap",
            Self::Duplicate => "duplicate",
            Self::RejectedByReview => "rejected-by-review",
        }
    }
}

impl fmt::Display for RejectionCode {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// One proposal that was not accepted, with the reason it was not.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Rejected {
    /// What the node is, which is [`SKILL_CANDIDATE`] for every rejection.
    pub kind: &'static str,
    /// The subject's name or source hash.
    pub subject: String,
    /// Why it is not a candidate.
    pub code: RejectionCode,
    /// The one-line detail a reader acts on.
    pub detail: String,
    /// The score it would have had, when one was computed.
    pub score: u32,
    /// The reasons for, already weighted.
    pub support: Vec<Reason>,
    /// The reasons against, already weighted.
    pub against: Vec<Reason>,
}

impl Rejected {
    /// One line for a pane or a report.
    #[must_use]
    pub fn line(&self) -> String {
        format!(
            "{} rejected={} {}",
            self.subject,
            self.code.as_str(),
            self.detail
        )
    }
}

/// One accepted proposal: a `skill_candidate` node.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct CandidateNode {
    /// The node identity, `skill_candidate:<subject>`.
    pub id: String,
    /// The node kind, always [`SKILL_CANDIDATE`].
    pub kind: &'static str,
    /// The subject's name or source hash.
    pub subject: String,
    /// The source the session ran, cut to the definition for a callable.
    pub source: String,
    /// The weighted score, clamped at zero.
    pub score: u32,
    /// How many places in the source called it.
    pub calls: u64,
    /// What it would cost to trust.
    pub risk: Risk,
    /// The clean-room state, which is `untested` until synthesis and a run.
    pub test: TestState,
    /// Every signal that added to the score.
    pub support: Vec<Reason>,
    /// Every signal that subtracted from it.
    pub against: Vec<Reason>,
    /// The log positions it was drawn from.
    pub provenance: Vec<Seq>,
}

impl CandidateNode {
    /// Build the node for one subject.
    #[must_use]
    pub fn of(subject: &str, source: &str) -> Self {
        Self {
            id: format!("{SKILL_CANDIDATE}:{subject}"),
            kind: SKILL_CANDIDATE,
            subject: subject.to_owned(),
            source: source.to_owned(),
            score: 0,
            calls: 0,
            risk: Risk::Low,
            test: TestState::Untested,
            support: Vec::new(),
            against: Vec::new(),
            provenance: Vec::new(),
        }
    }

    /// One line for a pane or a report.
    #[must_use]
    pub fn line(&self) -> String {
        format!(
            "{} score={} calls={} risk={} test={}",
            self.subject,
            self.score,
            self.calls,
            self.risk.as_str(),
            self.test.as_str(),
        )
    }

    /// The labels a graph query looks the node up by.
    #[must_use]
    pub fn labels(&self) -> [String; 3] {
        [
            String::from("kind/skill_candidate"),
            format!("risk/{}", self.risk.as_str()),
            format!("test/{}", self.test.as_str()),
        ]
    }
}

/// The result of assessing one subject: a node, or a rejection.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Assessment {
    /// The subject passed every default refusal.
    Candidate(Box<CandidateNode>),
    /// The subject is not a candidate, and the reason says why.
    Rejected(Box<Rejected>),
}

impl Assessment {
    /// The node, when the subject was accepted.
    #[must_use]
    pub fn candidate(&self) -> Option<&CandidateNode> {
        match self {
            Self::Candidate(node) => Some(node),
            Self::Rejected(_) => None,
        }
    }

    /// The rejection, when the subject was refused.
    #[must_use]
    pub fn rejected(&self) -> Option<&Rejected> {
        match self {
            Self::Rejected(rejected) => Some(rejected),
            Self::Candidate(_) => None,
        }
    }
}

/// What the project already has, for the novelty signal and the refusals.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct MinerContext {
    installed: BTreeSet<String>,
    native_tools: BTreeSet<String>,
}

impl MinerContext {
    /// An empty context: nothing installed and no native tool named.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Add the names the catalog already installs.
    #[must_use]
    pub fn with_installed<I, S>(mut self, names: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.installed.extend(names.into_iter().map(Into::into));
        self
    }

    /// Add the names the native tools already own.
    #[must_use]
    pub fn with_native_tools<I, S>(mut self, names: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.native_tools.extend(names.into_iter().map(Into::into));
        self
    }

    /// Whether the catalog already installs `name`.
    #[must_use]
    pub fn has_installed(&self, name: &str) -> bool {
        self.installed.contains(name)
    }

    /// Whether a native tool already owns `name`.
    #[must_use]
    pub fn is_native_tool(&self, name: &str) -> bool {
        self.native_tools.contains(name)
    }
}

/// The durable record of subjects a human refused.
///
/// A recorded subject is not resurfaced by [`mine`]; its reason stays readable
/// and survives a round trip through [`Rejections::store`] and
/// [`Rejections::load`].
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Rejections {
    recorded: BTreeMap<String, RejectionRecord>,
}

/// One stored rejection.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct RejectionRecord {
    /// The subject that was refused.
    pub subject: String,
    /// Why it was refused.
    pub reason: String,
    /// Which rule refused it.
    pub code: RejectionCode,
}

impl Rejections {
    /// No recorded rejections.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// How many rejections are recorded.
    #[must_use]
    pub fn len(&self) -> usize {
        self.recorded.len()
    }

    /// Whether nothing is recorded.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.recorded.is_empty()
    }

    /// Whether `subject` was refused.
    #[must_use]
    pub fn contains(&self, subject: &str) -> bool {
        self.recorded.contains_key(subject)
    }

    /// The stored reason for `subject`, when there is one.
    #[must_use]
    pub fn reason(&self, subject: &str) -> Option<&str> {
        self.recorded
            .get(subject)
            .map(|record| record.reason.as_str())
    }

    /// One record, by subject.
    #[must_use]
    pub fn get(&self, subject: &str) -> Option<&RejectionRecord> {
        self.recorded.get(subject)
    }

    /// Every record, in subject order.
    pub fn iter(&self) -> impl Iterator<Item = &RejectionRecord> {
        self.recorded.values()
    }

    /// Record a human rejection.
    ///
    /// # Errors
    ///
    /// [`DistillError::EmptySubject`] or [`DistillError::EmptyReason`] when
    /// either half is blank: a rejection nobody can act on is not a record.
    pub fn record(
        &mut self,
        subject: &str,
        reason: &str,
    ) -> Result<&RejectionRecord, DistillError> {
        let subject = subject.trim();
        if subject.is_empty() {
            return Err(DistillError::EmptySubject);
        }
        let reason = reason.trim();
        if reason.is_empty() {
            return Err(DistillError::EmptyReason);
        }
        let _ = self.recorded.insert(
            subject.to_owned(),
            RejectionRecord {
                subject: subject.to_owned(),
                reason: reason.to_owned(),
                code: RejectionCode::RejectedByReview,
            },
        );
        self.recorded.get(subject).ok_or(DistillError::EmptySubject)
    }

    /// Read a rejection store from disk.
    ///
    /// A missing file is an empty store: a workspace that has never rejected
    /// anything is a normal workspace.
    ///
    /// # Errors
    ///
    /// [`DistillError::Io`] when the file exists and cannot be read, and
    /// [`DistillError::Toml`] when it is not the shape this module writes.
    pub fn load(path: &Path) -> Result<Self, DistillError> {
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Self::new()),
            Err(source) => {
                return Err(DistillError::Io {
                    path: path.to_path_buf(),
                    source: source.to_string(),
                });
            }
        };
        let root = text.parse::<Table>().map_err(|error| DistillError::Toml {
            path: path.to_path_buf(),
            message: error.to_string(),
        })?;
        let mut store = Self::new();
        let rows = root
            .get("rejection")
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice);
        for row in rows {
            let subject =
                row.get("subject")
                    .and_then(Value::as_str)
                    .ok_or_else(|| DistillError::Toml {
                        path: path.to_path_buf(),
                        message: String::from("a rejection has no `subject`"),
                    })?;
            let reason =
                row.get("reason")
                    .and_then(Value::as_str)
                    .ok_or_else(|| DistillError::Toml {
                        path: path.to_path_buf(),
                        message: String::from("a rejection has no `reason`"),
                    })?;
            let _ = store.record(subject, reason)?;
        }
        Ok(store)
    }

    /// Write the store, deterministically.
    ///
    /// # Errors
    ///
    /// [`DistillError::Io`] when the parent cannot be created or the file
    /// cannot be written.
    pub fn store(&self, path: &Path) -> Result<(), DistillError> {
        let rows: Vec<Value> = self
            .recorded
            .values()
            .map(|record| {
                let mut row = Table::new();
                let _ = row.insert("subject".to_owned(), Value::String(record.subject.clone()));
                let _ = row.insert("reason".to_owned(), Value::String(record.reason.clone()));
                Value::Table(row)
            })
            .collect();
        let mut root = Table::new();
        let _ = root.insert("rejection".to_owned(), Value::Array(rows));
        let text = toml::to_string(&root).map_err(|error| DistillError::Toml {
            path: path.to_path_buf(),
            message: error.to_string(),
        })?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|source| DistillError::Io {
                path: parent.to_path_buf(),
                source: source.to_string(),
            })?;
        }
        fs::write(path, text).map_err(|source| DistillError::Io {
            path: path.to_path_buf(),
            source: source.to_string(),
        })
    }
}

/// The session-end notice: one status line, carried as a value.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct SessionNotice {
    /// How many defect-free reusable helpers the session had.
    pub reusable: usize,
    /// How many became candidates.
    pub candidates: usize,
    /// The one line a status bar prints.
    pub text: String,
}

impl SessionNotice {
    /// Build the notice for a report.
    #[must_use]
    pub fn of(reusable: usize, candidates: usize) -> Self {
        let helper = if reusable == 1 { "helper" } else { "helpers" };
        let candidate = if candidates == 1 {
            "candidate"
        } else {
            "candidates"
        };
        Self {
            reusable,
            candidates,
            text: format!("{reusable} reusable {helper} found, {candidates} {candidate}"),
        }
    }
}

/// Everything one session's mining produced.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct DistillReport {
    /// How many defect-free reusable helpers were found before the cap.
    pub found: usize,
    /// The accepted nodes, best first and at most the policy's cap.
    pub candidates: Vec<CandidateNode>,
    /// Everything refused, including below-minimum and over-cap subjects.
    pub rejected: Vec<Rejected>,
    /// The line the session end prints.
    pub notice: SessionNotice,
}

impl DistillReport {
    /// Whether the session produced neither a candidate nor a rejection.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.candidates.is_empty() && self.rejected.is_empty()
    }

    /// The node named `subject`, when it is a candidate.
    #[must_use]
    pub fn candidate(&self, subject: &str) -> Option<&CandidateNode> {
        self.candidates.iter().find(|node| node.subject == subject)
    }

    /// The rejection named `subject`, when it was refused in this run.
    #[must_use]
    pub fn rejection(&self, subject: &str) -> Option<&Rejected> {
        self.rejected.iter().find(|node| node.subject == subject)
    }
}

/// What mining one session can fail at.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum DistillError {
    /// A rejection named no subject.
    EmptySubject,
    /// A rejection carried no reason.
    EmptyReason,
    /// A store could not be read or written.
    Io {
        /// The path that could not be read or written.
        path: PathBuf,
        /// The operating system's answer.
        source: String,
    },
    /// A store was not the TOML shape this module writes.
    Toml {
        /// The file that was read.
        path: PathBuf,
        /// What was wrong with it.
        message: String,
    },
}

impl fmt::Display for DistillError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptySubject => formatter.write_str(
                "a rejection needs a subject; an empty one cannot be kept out of the next session",
            ),
            Self::EmptyReason => formatter.write_str(
                "a rejection needs a reason; an empty one leaves the next reader with nothing to \
                 act on",
            ),
            Self::Io { path, source } => {
                write!(
                    formatter,
                    "cannot read or write {}: {source}",
                    path.display()
                )
            }
            Self::Toml { path, message } => {
                write!(
                    formatter,
                    "{}: the rejection store is malformed: {message}",
                    path.display()
                )
            }
        }
    }
}

impl std::error::Error for DistillError {}

/// Mine one session's definitions.
///
/// The order is total and independent of discovery order: score descending, then
/// subject ascending. `rejections` is consulted before anything else, so a
/// subject a human refused is absent from both the candidate list and the
/// rejection list of this run.
#[must_use]
pub fn mine(
    definitions: &Definitions,
    policy: &DistillPolicy,
    context: &MinerContext,
    rejections: &Rejections,
) -> DistillReport {
    let by_name: BTreeMap<&str, &Callable> = definitions
        .callables()
        .iter()
        .map(|callable| (callable.name.as_str(), callable))
        .collect();
    let base = definitions.candidates(&SessionPolicy::default());
    let mut found = 0_usize;
    let mut viable: Vec<CandidateNode> = Vec::new();
    let mut rejected: Vec<Rejected> = Vec::new();

    for candidate in &base {
        let subject = candidate.subject.name();
        if rejections.contains(subject) {
            continue;
        }
        let source = match &candidate.subject {
            Subject::Callable(name) => by_name
                .get(name.as_str())
                .and_then(|callable| definitions.source_of(callable)),
            Subject::Sequence(hash) => definitions.source(hash).map(str::to_owned),
        }
        .unwrap_or_default();
        let callable = match &candidate.subject {
            Subject::Callable(name) => by_name.get(name.as_str()).copied(),
            Subject::Sequence(_) => None,
        };
        match assess(candidate, &source, callable, policy, context) {
            Assessment::Candidate(node) => {
                found = found.saturating_add(1);
                let node = *node;
                if node.score < policy.min_score {
                    rejected.push(rejected_from(
                        &node,
                        RejectionCode::BelowMinimum,
                        format!(
                            "score {} is below the minimum {}",
                            node.score, policy.min_score
                        ),
                    ));
                } else {
                    viable.push(node);
                }
            }
            Assessment::Rejected(node) => rejected.push(*node),
        }
    }

    viable.sort_by(|left, right| {
        right
            .score
            .cmp(&left.score)
            .then_with(|| left.subject.cmp(&right.subject))
    });
    // The same source can arrive twice: a callable and the repeated cell that
    // defined it. The list is deduped by source, keeping the best-scored node;
    // on an equal score the lexicographically smaller subject wins, because the
    // sort above orders ties that way, and the loser is recorded rather than
    // silently dropped.
    let mut seen_sources: BTreeSet<String> = BTreeSet::new();
    let mut unique: Vec<CandidateNode> = Vec::with_capacity(viable.len());
    for node in viable {
        if seen_sources.insert(node.source.trim().to_owned()) {
            unique.push(node);
        } else {
            rejected.push(rejected_from(
                &node,
                RejectionCode::Duplicate,
                String::from("the same source was already proposed under another subject"),
            ));
        }
    }
    let mut viable = unique;
    while viable.len() > policy.cap {
        let node = viable.pop().unwrap_or_else(|| CandidateNode::of("", ""));
        rejected.push(rejected_from(
            &node,
            RejectionCode::OverCap,
            format!("the session cap is {} candidates", policy.cap),
        ));
    }
    rejected.sort_by(|left, right| left.subject.cmp(&right.subject));

    DistillReport {
        found,
        notice: SessionNotice::of(found, viable.len()),
        candidates: viable,
        rejected,
    }
}

/// Assess one subject without mining a whole session.
///
/// This is the seam the miner is built on, and it is public so a caller with one
/// candidate can ask the same question: a subject with no provenance is refused
/// as [`RejectionCode::Untraceable`], because nothing can point at the cell it
/// came from.
#[must_use]
pub fn assess(
    candidate: &SessionCandidate,
    source: &str,
    callable: Option<&Callable>,
    policy: &DistillPolicy,
    context: &MinerContext,
) -> Assessment {
    let subject = candidate.subject.name();
    if candidate.provenance.is_empty() {
        return Assessment::Rejected(Box::new(Rejected {
            kind: SKILL_CANDIDATE,
            subject: subject.to_owned(),
            code: RejectionCode::Untraceable,
            detail: String::from("no cell position backs it, so it cannot be traced to the log"),
            score: 0,
            support: Vec::new(),
            against: Vec::new(),
        }));
    }

    let scan = scan(source);
    if let Some((code, detail)) = refusal(candidate, callable, source, &scan, context) {
        return Assessment::Rejected(Box::new(Rejected {
            kind: SKILL_CANDIDATE,
            subject: subject.to_owned(),
            code,
            detail,
            score: 0,
            support: Vec::new(),
            against: Vec::new(),
        }));
    }

    let risk = candidate.judgement.risk;
    let mut tally = Tally::default();
    score_subject(
        candidate, callable, &scan, subject, policy, context, &mut tally,
    );

    let score = u32::try_from(tally.score.max(0)).unwrap_or(u32::MAX);
    let mut node = CandidateNode::of(subject, source);
    node.score = score;
    node.calls = candidate.facts.call_sites;
    node.risk = risk;
    node.support = tally.support;
    node.against = tally.against;
    node.provenance.clone_from(&candidate.provenance);
    Assessment::Candidate(Box::new(node))
}

/// The running score and the reasons on both sides.
#[derive(Default)]
struct Tally {
    score: i64,
    support: Vec<Reason>,
    against: Vec<Reason>,
}

/// Apply every signal and the risk penalty to one score.
fn score_subject(
    candidate: &SessionCandidate,
    callable: Option<&Callable>,
    scan: &Scan,
    subject: &str,
    policy: &DistillPolicy,
    context: &MinerContext,
    tally: &mut Tally,
) {
    let reuse = candidate
        .facts
        .call_sites
        .saturating_add(candidate.facts.repeats.saturating_sub(1));
    add(
        tally,
        Signal::Reuse,
        policy.weights.reuse,
        reuse,
        10,
        "call sites in the log",
    );
    add(
        tally,
        Signal::Value,
        policy.weights.value,
        candidate.facts.tasks,
        5,
        "distinct tasks",
    );
    add(
        tally,
        Signal::Generality,
        policy.weights.generality,
        generality_level(callable, scan),
        3,
        "levels of generality",
    );
    add(
        tally,
        Signal::Testability,
        policy.weights.testability,
        testability_level(callable),
        3,
        "levels of testability",
    );
    add(
        tally,
        Signal::Novelty,
        policy.weights.novelty,
        novelty_level(subject, context),
        2,
        "levels of novelty",
    );
    if let Some(callable) = callable {
        add(
            tally,
            Signal::Complexity,
            policy.weights.complexity,
            callable.lines(),
            10,
            "lines of body",
        );
    }
    let risk_level = match candidate.judgement.risk {
        Risk::Low => 0,
        Risk::Medium => 1,
        Risk::High => 3,
    };
    if risk_level > 0 {
        let delta = i64::from(policy.weights.risk).saturating_mul(risk_level);
        tally.score = tally.score.saturating_sub(delta);
        tally.against.push(Reason {
            signal: Signal::Risk.as_str(),
            weight: i32::try_from(delta).map_or(i32::MIN, |value| -value),
            detail: format!("{} risk", candidate.judgement.risk.as_str()),
        });
    }
}

/// The first default refusal, if any.
fn refusal(
    candidate: &SessionCandidate,
    callable: Option<&Callable>,
    source: &str,
    scan: &Scan,
    context: &MinerContext,
) -> Option<(RejectionCode, String)> {
    let subject = candidate.subject.name();
    if scan.words.contains("lambda") {
        return Some((
            RejectionCode::Lambda,
            String::from("a lambda has no name a skill can declare"),
        ));
    }
    if let Some(callable) = callable {
        if body_statements(source) <= 1 {
            return Some((
                RejectionCode::OneLineWrapper,
                String::from("a one-statement body costs more to package than to rewrite"),
            ));
        }
        if callable.effect == Effect::Session
            && callable.free.iter().any(|name| {
                !is_constant_name(name) && !callable.dependencies.iter().any(|dep| dep == name)
            })
        {
            return Some((
                RejectionCode::LiveObject,
                format!(
                    "it reads `{}` from the session, which a clean room does not have",
                    first_live_name(callable).unwrap_or("a live object")
                ),
            ));
        }
    }
    if let Some(marker) = absolute_path_marker(&scan.strings) {
        return Some((
            RejectionCode::AbsolutePath,
            format!("the source hardcodes the absolute path `{marker}`"),
        ));
    }
    if let Some(prefix) = credential_prefix(&scan.strings) {
        return Some((
            RejectionCode::Credential,
            format!("the source hardcodes a credential with the prefix `{prefix}`"),
        ));
    }
    if credential_assignment(source).is_some() {
        return Some((
            RejectionCode::Credential,
            String::from("the source assigns a credential-shaped name to a literal"),
        ));
    }
    if let Some(address) = email(&scan.strings) {
        return Some((
            RejectionCode::Email,
            format!("the source hardcodes the email address `{address}`"),
        ));
    }
    if scan.words.contains("eval") || scan.words.contains("exec") {
        return Some((
            RejectionCode::EvalExec,
            String::from("a skill may not ship `eval` or `exec`"),
        ));
    }
    if context.is_native_tool(subject) {
        return Some((
            RejectionCode::NativeToolDuplicate,
            format!("a native tool already owns the name `{subject}`"),
        ));
    }
    None
}

/// Turn an accepted node into a rejection, keeping its reasons.
fn rejected_from(node: &CandidateNode, code: RejectionCode, detail: String) -> Rejected {
    Rejected {
        kind: SKILL_CANDIDATE,
        subject: node.subject.clone(),
        code,
        detail,
        score: node.score,
        support: node.support.clone(),
        against: node.against.clone(),
    }
}

/// Add one weighted, capped signal to a tally.
fn add(tally: &mut Tally, signal: Signal, weight: u32, count: u64, cap: u64, unit: &str) {
    if count == 0 {
        return;
    }
    let counted = count.min(cap);
    let delta = i64::from(weight).saturating_mul(i64::try_from(counted).unwrap_or(i64::MAX));
    if delta == 0 {
        return;
    }
    tally.score = tally.score.saturating_add(delta);
    tally.support.push(Reason {
        signal: signal.as_str(),
        weight: i32::try_from(delta).unwrap_or(i32::MAX),
        detail: format!("{count} {unit}"),
    });
}

/// How many levels of generality a subject has: pure, no magic literal, documented.
fn generality_level(callable: Option<&Callable>, scan: &Scan) -> u64 {
    let mut level = 0;
    match callable {
        Some(callable) if callable.effect == Effect::Pure => level += 1,
        Some(callable) if callable.effect == Effect::Session => {}
        Some(_) => {}
        None => level += 1,
    }
    if magic_literals_of(scan).is_empty() {
        level += 1;
    }
    if callable.is_some_and(|callable| callable.docstring.is_some()) {
        level += 1;
    }
    level
}

/// How many levels of testability a subject has.
fn testability_level(callable: Option<&Callable>) -> u64 {
    callable.map_or(1, |callable| match callable.effect {
        Effect::Pure => 3,
        Effect::Session => 1,
        Effect::Host => 0,
    })
}

/// How novel a subject's name is: 2 new, 1 already installed, 0 a native tool.
fn novelty_level(subject: &str, context: &MinerContext) -> u64 {
    if context.is_native_tool(subject) {
        0
    } else if context.has_installed(subject) {
        1
    } else {
        2
    }
}

/// The free names that are live objects rather than constants.
fn first_live_name(callable: &Callable) -> Option<&str> {
    callable.free.iter().find_map(|name| {
        if is_constant_name(name) || callable.dependencies.iter().any(|dep| dep == name) {
            None
        } else {
            Some(name.as_str())
        }
    })
}

/// Whether a name is spelled like a constant: uppercase letters, digits, `_`.
fn is_constant_name(name: &str) -> bool {
    !name.is_empty()
        && name.chars().all(|character| {
            character.is_ascii_uppercase() || character.is_ascii_digit() || character == '_'
        })
        && name.chars().any(|character| character.is_ascii_uppercase())
}

/// How many statements a function body has, ignoring the header, docstrings,
/// blanks and comments.
fn body_statements(source: &str) -> u64 {
    let mut statements = 0_u64;
    let mut in_docstring = false;
    let mut seen_header = false;
    for line in source.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if !seen_header {
            seen_header = true;
            let after = trimmed.split_once(':').map(|(_, rest)| rest.trim());
            if after.is_some_and(|rest| !rest.is_empty()) {
                statements = statements.saturating_add(1);
            }
            continue;
        }
        if in_docstring {
            if trimmed.contains("\"\"\"") || trimmed.contains("'''") {
                in_docstring = false;
            }
            continue;
        }
        if (trimmed.starts_with("\"\"\"") || trimmed.starts_with("'''")) && {
            let quote = if trimmed.starts_with("\"\"\"") {
                "\"\"\""
            } else {
                "'''"
            };
            !trimmed
                .get(quote.len()..)
                .is_some_and(|rest| rest.contains(quote))
        } {
            in_docstring = true;
            continue;
        }
        if trimmed.starts_with("\"\"\"") || trimmed.starts_with("'''") {
            continue;
        }
        statements = statements.saturating_add(1);
    }
    statements
}

/// One lexical pass over Python source: words, string contents and numbers.
///
/// It is deliberately lexical rather than a parse: the questions it answers -
/// is there a `lambda`, what literals are written, what strings are written -
/// do not need a tree, and a tree would make the result depend on the grammar
/// version rather than on the bytes.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub(crate) struct Scan {
    /// Identifier-shaped words, lowercased only where a keyword is checked.
    pub(crate) words: BTreeSet<String>,
    /// The contents of every single-quoted string, unescaped.
    pub(crate) strings: Vec<String>,
    /// The numeric literals other than `0` and `1`.
    pub(crate) numbers: BTreeSet<String>,
}

/// Scan one source.
pub(crate) fn scan(source: &str) -> Scan {
    let chars: Vec<char> = source.chars().collect();
    let mut scan = Scan::default();
    let mut index = 0_usize;
    while index < chars.len() {
        let character = chars[index];
        if character == '#' {
            while index < chars.len() && chars[index] != '\n' {
                index += 1;
            }
            continue;
        }
        if character == '"' || character == '\'' {
            let quote = character;
            let triple = chars.get(index..index + 3).is_some_and(|slice| {
                slice.len() == 3 && slice.iter().all(|candidate| *candidate == quote)
            });
            if triple {
                index += 3;
                while index < chars.len() {
                    if chars.get(index..index + 3).is_some_and(|slice| {
                        slice.len() == 3 && slice.iter().all(|candidate| *candidate == quote)
                    }) {
                        index += 3;
                        break;
                    }
                    index += 1;
                }
                continue;
            }
            index += 1;
            let mut content = String::new();
            while index < chars.len() {
                let current = chars[index];
                if current == '\\' {
                    if let Some(next) = chars.get(index + 1) {
                        content.push(*next);
                    }
                    index += 2;
                    continue;
                }
                if current == quote {
                    index += 1;
                    break;
                }
                content.push(current);
                index += 1;
            }
            scan.strings.push(content);
            continue;
        }
        if character.is_ascii_digit()
            && !chars.get(index.wrapping_sub(1)).is_some_and(|previous| {
                previous.is_ascii_alphanumeric() || *previous == '_' || *previous == '.'
            })
        {
            let start = index;
            while index < chars.len()
                && (chars[index].is_ascii_alphanumeric()
                    || matches!(chars[index], '.' | '_' | '+' | '-'))
            {
                let previous = chars[index.saturating_sub(1)];
                if (chars[index] == '+' || chars[index] == '-') && !matches!(previous, 'e' | 'E') {
                    break;
                }
                index += 1;
            }
            let number: String = chars[start..index].iter().collect();
            if number != "0" && number != "1" {
                let _ = scan.numbers.insert(number);
            }
            continue;
        }
        if character.is_ascii_alphabetic() || character == '_' {
            let start = index;
            while index < chars.len()
                && (chars[index].is_ascii_alphanumeric() || chars[index] == '_')
            {
                index += 1;
            }
            let word: String = chars[start..index].iter().collect();
            let _ = scan.words.insert(word);
            continue;
        }
        index += 1;
    }
    scan
}

/// The magic literals in a scan: numbers other than 0/1 and string contents.
pub(crate) fn magic_literals_of(scan: &Scan) -> BTreeSet<String> {
    let mut literals: BTreeSet<String> = scan.numbers.iter().cloned().collect();
    for text in &scan.strings {
        let trimmed = text.trim();
        if trimmed.len() >= 2 {
            let _ = literals.insert(trimmed.to_owned());
        }
    }
    literals
}

/// The magic literals in one source.
#[must_use]
pub fn magic_literals(source: &str) -> BTreeSet<String> {
    magic_literals_of(&scan(source))
}

/// The first absolute-path marker in a set of strings.
fn absolute_path_marker(strings: &[String]) -> Option<String> {
    const MARKERS: [&str; 11] = [
        "/home/",
        "/Users/",
        "/root/",
        "/etc/",
        "/var/",
        "/opt/",
        "/tmp/",
        "/srv/",
        "/mnt/",
        "C:\\Users\\",
        "C:/Users/",
    ];
    const SUFFIXES: [&str; 12] = [
        ".json", ".txt", ".csv", ".py", ".md", ".toml", ".yaml", ".yml", ".log", ".db", ".sqlite",
        ".env",
    ];
    for text in strings {
        for marker in MARKERS {
            if text.contains(marker) {
                return Some(text.clone());
            }
        }
        if text.starts_with('/')
            && text.len() > 1
            && !text.starts_with("//")
            && SUFFIXES.iter().any(|suffix| text.ends_with(suffix))
        {
            return Some(text.clone());
        }
    }
    None
}

/// The first credential prefix in a set of strings.
fn credential_prefix(strings: &[String]) -> Option<&'static str> {
    const PREFIXES: [&str; 12] = [
        "sk-",
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "github_pat_",
        "xoxb-",
        "xoxp-",
        "xoxa-",
        "xoxr-",
        "xoxs-",
        "eyJ",
    ];
    PREFIXES.into_iter().find(|prefix| {
        strings
            .iter()
            .any(|text| text.starts_with(prefix) && text.len() > prefix.len())
    })
}

/// The credential-shaped name assigned to a literal, if any.
fn credential_assignment(source: &str) -> Option<&str> {
    const NAMES: [&str; 10] = [
        "token",
        "secret",
        "password",
        "passwd",
        "api_key",
        "apikey",
        "access_key",
        "private_key",
        "client_secret",
        "auth_token",
    ];
    for line in source.lines() {
        let code = line.split('#').next().unwrap_or_default();
        let Some((left, right)) = code.split_once('=') else {
            continue;
        };
        if code.contains("==") {
            continue;
        }
        let name = left
            .trim()
            .rsplit(['.', ' ', '\t', ':'])
            .next()
            .unwrap_or_default();
        if !NAMES.contains(&name) {
            continue;
        }
        let value = right.trim();
        let quoted = value.starts_with('"') || value.starts_with('\'');
        if quoted && value.len() > 2 {
            return Some(name);
        }
    }
    None
}

/// The first email address in a set of strings.
fn email(strings: &[String]) -> Option<String> {
    for text in strings {
        for word in text.split(|character: char| {
            character.is_whitespace() || matches!(character, ',' | ';' | '(' | ')' | '<' | '>')
        }) {
            if is_email(word) {
                return Some(word.to_owned());
            }
        }
    }
    None
}

/// Whether a word is shaped like an email address.
fn is_email(word: &str) -> bool {
    let Some((local, domain)) = word.split_once('@') else {
        return false;
    };
    if local.is_empty() || domain.contains('@') {
        return false;
    }
    let Some((host, suffix)) = domain.rsplit_once('.') else {
        return false;
    };
    !host.is_empty()
        && suffix.len() >= 2
        && suffix
            .chars()
            .all(|character| character.is_ascii_alphabetic())
        && local.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '+' | '-')
        })
}

#[cfg(test)]
#[path = "distill_tests.rs"]
mod tests;
