//! The skill lifecycle: ten states, one catalog, one audited journal.
//!
//! A skill is not installed because a directory exists. [`crate::replen_skills::catalog`]
//! answers what the layers *declare*; this module answers what the harness
//! *trusts*, and the answer is a state per name:
//!
//! | state | what it means |
//! |---|---|
//! | [`Stage::Observed`] | the lifecycle has seen it and judged nothing |
//! | [`Stage::Candidate`] | it survived the "worth distilling" screen |
//! | [`Stage::Distilling`] | a distillation attempt is writing it |
//! | [`Stage::Draft`] | a `SKILL.toml` exists and is being authored |
//! | [`Stage::Tested`] | the clean room ran it and everything passed |
//! | [`Stage::Reviewed`] | a reviewer approved the content |
//! | [`Stage::Active`] | installed, trusted, and in the catalog |
//! | [`Stage::Quarantined`] | its trust material no longer holds |
//! | [`Stage::Rejected`] | refused for a durable reason |
//! | [`Stage::Deprecated`] | kept in history, no longer offered |
//!
//! # Only `active` is in the catalog
//!
//! [`Lifecycle::catalog`] is the presentation filter: it returns the installed
//! skills whose stage is [`Stage::Active`], and nothing else. A quarantined
//! skill is still on disk and still parses; showing its instructions while its
//! code is refused would teach the model a procedure the harness will not run.
//! A deprecated skill stays in the journal for the reader who wants to know why
//! it went away, and leaves the catalog when it does.
//!
//! # Promotion has no shortcut and one door
//!
//! [`Stage::may_move_to`] is the transition table. It is linear from
//! `observed` to `reviewed`, and the only edge into `active` is `reviewed` ->
//! `active`, taken by [`Lifecycle::promote`]. [`Lifecycle::advance`] refuses
//! every state that carries evidence, so no caller reaches `tested`,
//! `reviewed`, `active`, `rejected`, `quarantined` or `deprecated` by asking
//! for the state: each has one function, and each function asks its question.
//!
//! The question promotion asks depends on where the skill is going:
//!
//! | target | requirement |
//! |---|---|
//! | project, first activation | explicit [`Approval::User`] |
//! | project, patch update | tests and a [`Approval::Reviewer`], when [`PromotionPolicy::allows_patch_update`]; otherwise a user |
//! | workspace or global | explicit [`Approval::User`] |
//! | public | a reviewer and every [`Export`] check |
//!
//! First activation is SPEC.md section 4 rung 5: a human decides it. A patch
//! update can be delegated to a reviewer and the test suite only when the
//! workspace says so, which is why the policy defaults to `false` and the safe
//! answer is the one that needs no configuration.
//!
//! # The journal is the record
//!
//! Every transition appends one line to `skill-lifecycle/audit.jsonl` under the marker, in
//! the canonical JSON encoding the event vocabulary already owns. The line
//! carries the state it came from, the state it went to, the version, the trust
//! material's digest, the actor, and the cause - the rejection reason, the
//! approval, the deprecation. [`Lifecycle::open`] replays the journal, so state
//! is derived from the record rather than kept beside it, and a line that
//! contradicts the state before it is refused instead of patched over. That is
//! what makes "every promotion is an audited event" a property of the format
//! rather than a promise of the call sites.
//!
//! # A rejection is durable and never resurfaces
//!
//! [`Lifecycle::reject`] requires a reason and writes it into the journal.
//! [`Lifecycle::observe`] refuses a rejected name with
//! [`LifecycleError::Rejected`], carrying that reason: re-observing the same
//! candidate does not create a fresh state, and no other function leaves
//! `rejected`. A different skill needs a different name.
//!
//! # Trust material is re-checked on use
//!
//! [`crate::replen_skills::trust::TrustMaterial`] is written beside the journal when a skill is
//! observed, tested and promoted. [`Lifecycle::verdict`] compares the recorded
//! hashes with the directory on disk, and [`Lifecycle::permits`] answers whether
//! a path is readable or writable *and* the skill is trusted. [`Lifecycle::recheck`]
//! turns a mismatch into a quarantine, so a file edited after promotion is
//! demoted rather than silently trusted.
//!
//! # Deprecation keeps the history
//!
//! A skill is deprecated when it has gone unused for a configured number of days
//! ([`Lifecycle::deprecate_unused`]), when another skill supersedes it
//! ([`Lifecycle::supersede`]), or when the operator removes it
//! ([`Lifecycle::remove`], [`Deprecation::Removed`]). None of the three deletes a
//! line: deprecation is the last transition of *one life*, and the journal is the
//! whole story of the skill. A removed name is free again: [`Lifecycle::observe`]
//! takes the `deprecated` -> `observed` edge and starts a second life, whose
//! lines are appended to the first rather than replacing them.
//!
//! # This module and the authoring surface
//!
//! [`crate::replen_skills::author`] keeps a three-state ledger for the drafts it writes
//! (`draft`, `rejected`, `promoted`). That ledger is the authoring surface's
//! coarse view of one directory; this module is the trust record of the whole
//! catalog. They are separate on purpose: the authoring verbs own the draft
//! directory, and this module owns what the harness will act on. A later command
//! surface joins them by observing what the author promoted; nothing here
//! rewrites `skill-drafts/ledger.toml` under the marker.

use core::fmt;
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use crate::replen_core::WORKSPACE_MARKER;
use crate::replen_events::json::Json;
use crate::replen_events::{Actor, Timestamp};

use crate::replen_skills::catalog::Catalog;
use crate::replen_skills::schema::{Access, Skill, SkillName, SkillNameError, Visibility};
use crate::replen_skills::trust::{CleanRoom, Signature, TrustMaterial};

/// The lifecycle directory, relative to the workspace root.
#[must_use]
pub fn lifecycle_dir() -> PathBuf {
    Path::new(WORKSPACE_MARKER).join("skill-lifecycle")
}

/// The append-only journal inside [`lifecycle_dir`].
pub const JOURNAL: &str = "audit.jsonl";

/// The trust-material directory inside [`lifecycle_dir`].
pub const TRUST_DIR: &str = "trust";

/// The format marker every journal row carries.
pub const JOURNAL_FORMAT: &str = "replen-skill-lifecycle 1";

/// How many milliseconds a day holds, for [`UnusedFor`].
pub const MILLIS_PER_DAY: i64 = 86_400_000;

/// The lifecycle state of one skill name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Stage {
    /// Seen, not judged.
    Observed,
    /// Worth distilling.
    Candidate,
    /// Being distilled.
    Distilling,
    /// Being authored.
    Draft,
    /// The clean room passed.
    Tested,
    /// A reviewer approved it.
    Reviewed,
    /// Trusted and in the catalog.
    Active,
    /// Its trust material no longer holds.
    Quarantined,
    /// Refused with a durable reason.
    Rejected,
    /// Withdrawn, with its history kept.
    Deprecated,
}

impl Stage {
    /// The ten states, in lifecycle order.
    pub const ALL: [Self; 10] = [
        Self::Observed,
        Self::Candidate,
        Self::Distilling,
        Self::Draft,
        Self::Tested,
        Self::Reviewed,
        Self::Active,
        Self::Quarantined,
        Self::Rejected,
        Self::Deprecated,
    ];

    /// The wire form.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Observed => "observed",
            Self::Candidate => "candidate",
            Self::Distilling => "distilling",
            Self::Draft => "draft",
            Self::Tested => "tested",
            Self::Reviewed => "reviewed",
            Self::Active => "active",
            Self::Quarantined => "quarantined",
            Self::Rejected => "rejected",
            Self::Deprecated => "deprecated",
        }
    }

    /// Parse the wire form. `None` is an unknown state, which the journal
    /// reader refuses rather than preserving: a state this build does not know
    /// is a state it cannot act on, and the closed list is the point.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "observed" => Some(Self::Observed),
            "candidate" => Some(Self::Candidate),
            "distilling" => Some(Self::Distilling),
            "draft" => Some(Self::Draft),
            "tested" => Some(Self::Tested),
            "reviewed" => Some(Self::Reviewed),
            "active" => Some(Self::Active),
            "quarantined" => Some(Self::Quarantined),
            "rejected" => Some(Self::Rejected),
            "deprecated" => Some(Self::Deprecated),
            _ => None,
        }
    }

    /// Whether this is the one state the catalog shows.
    #[must_use]
    pub const fn is_active(self) -> bool {
        matches!(self, Self::Active)
    }

    /// Whether this state has no successor.
    ///
    /// `rejected` is terminal because a rejection is durable. `deprecated` is
    /// not: it ends one life, and a later observation starts the next one under
    /// the same name, with every earlier line still in the journal. Only
    /// [`Lifecycle::observe`] may take the `deprecated` -> `observed` edge, so a
    /// withdrawn skill cannot be stepped or promoted back into the catalog.
    #[must_use]
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Rejected)
    }

    /// Whether the table allows `from` -> `to`.
    ///
    /// The linear edges are the work; the cross edges are the answers to
    /// something going wrong: `quarantined` from any non-terminal state,
    /// `rejected` from any state before the skill was trusted, and `deprecated`
    /// from `active`, which is the only state [`Lifecycle::deprecate_unused`],
    /// [`Lifecycle::supersede`] and [`Lifecycle::remove`] accept. `active` ->
    /// `draft` is the patch cycle: a new version is authored, tested and
    /// reviewed under the same name. `deprecated` -> `observed` is the other
    /// direction of a removal: an operator who re-adds the package starts a new
    /// life, and only [`Lifecycle::observe`] takes that edge.
    #[must_use]
    pub fn may_move_to(self, to: Self) -> bool {
        match to {
            Self::Quarantined => matches!(
                self,
                Self::Observed
                    | Self::Candidate
                    | Self::Distilling
                    | Self::Draft
                    | Self::Tested
                    | Self::Reviewed
                    | Self::Active
            ),
            Self::Rejected => matches!(
                self,
                Self::Observed
                    | Self::Candidate
                    | Self::Distilling
                    | Self::Draft
                    | Self::Tested
                    | Self::Reviewed
                    | Self::Quarantined
            ),
            Self::Deprecated => self == Self::Active,
            Self::Observed => self == Self::Deprecated,
            Self::Candidate
            | Self::Distilling
            | Self::Draft
            | Self::Tested
            | Self::Reviewed
            | Self::Active => {
                self.follows() == Some(to) || (self == Self::Active && to == Self::Draft)
            }
        }
    }

    /// The next state on the linear path, when there is one.
    const fn follows(self) -> Option<Self> {
        match self {
            Self::Observed => Some(Self::Candidate),
            Self::Candidate => Some(Self::Distilling),
            Self::Distilling => Some(Self::Draft),
            Self::Draft => Some(Self::Tested),
            Self::Tested => Some(Self::Reviewed),
            Self::Reviewed => Some(Self::Active),
            Self::Active | Self::Quarantined | Self::Rejected | Self::Deprecated => None,
        }
    }
}

impl fmt::Display for Stage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Where a promotion is going.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// The project's `skills` under the marker layer.
    Project,
    /// The workspace's `skills` under the marker layer.
    Workspace,
    /// The operator's `~/.config/replen/skills` layer.
    Global,
    /// Publication to a public catalog.
    Public,
}

impl Target {
    /// The wire form.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::Workspace => "workspace",
            Self::Global => "global",
            Self::Public => "public",
        }
    }

    /// Parse the wire form.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "project" => Some(Self::Project),
            "workspace" => Some(Self::Workspace),
            "global" => Some(Self::Global),
            "public" => Some(Self::Public),
            _ => None,
        }
    }
}

impl fmt::Display for Target {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Who approved a transition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Approval {
    /// The human owner. SPEC.md section 4 rung 5.
    User,
    /// A reviewer, named by the actor that reviewed.
    Reviewer {
        /// The reviewer.
        by: Actor,
    },
}

impl Approval {
    /// A reviewer approval.
    #[must_use]
    pub const fn reviewer(by: Actor) -> Self {
        Self::Reviewer { by }
    }

    /// The wire form: `user` or `reviewer:<actor>`.
    #[must_use]
    pub fn as_wire(&self) -> String {
        match self {
            Self::User => String::from("user"),
            Self::Reviewer { by } => format!("reviewer:{}", by.as_wire()),
        }
    }

    /// Parse the wire form.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        if text == "user" {
            return Some(Self::User);
        }
        let by = text.strip_prefix("reviewer:")?;
        Actor::parse(by).ok().map(|by| Self::Reviewer { by })
    }
}

/// What a workspace lets a delegated promotion do.
///
/// The default is the safe answer: `false`, so every project-local patch update
/// needs an explicit user approval. A workspace that trusts its reviewers and
/// its test suite can set it, and then a patch needs both of them instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PromotionPolicy {
    allow_patch_update: bool,
}

/// Whether a tested, reviewed patch may update a skill without user approval.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PatchUpdate {
    /// A tested, reviewed patch may skip the user approval.
    Allowed,
    /// A patch update needs explicit user approval.
    Forbidden,
}

impl PromotionPolicy {
    /// A policy that does or does not allow a tested, reviewed patch.
    #[must_use]
    pub const fn new(patch_update: PatchUpdate) -> Self {
        Self {
            allow_patch_update: matches!(patch_update, PatchUpdate::Allowed),
        }
    }

    /// Whether a tested, reviewed patch may skip the user approval.
    #[must_use]
    pub const fn allows_patch_update(self) -> bool {
        self.allow_patch_update
    }
}

/// A request to move a skill from `reviewed` to `active`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromotionRequest {
    target: Target,
    approval: Option<Approval>,
    tests_passed: bool,
}

impl PromotionRequest {
    /// A request for one target, with no approval and no test evidence yet.
    #[must_use]
    pub const fn new(target: Target) -> Self {
        Self {
            target,
            approval: None,
            tests_passed: false,
        }
    }

    /// Record who approved it.
    #[must_use]
    pub fn approved(mut self, approval: Approval) -> Self {
        self.approval = Some(approval);
        self
    }

    /// Record that the suite passed, for a patch update.
    #[must_use]
    pub const fn tests_passed(mut self) -> Self {
        self.tests_passed = true;
        self
    }

    /// The target.
    #[must_use]
    pub const fn target(&self) -> Target {
        self.target
    }

    /// The approval, when one was given.
    #[must_use]
    pub const fn approval(&self) -> Option<&Approval> {
        self.approval.as_ref()
    }

    /// Whether the request carries the human decision.
    #[must_use]
    pub const fn user_approved(&self) -> bool {
        matches!(self.approval, Some(Approval::User))
    }

    /// The reviewer, when the approval came from one.
    #[must_use]
    pub const fn reviewer(&self) -> Option<&Actor> {
        match &self.approval {
            Some(Approval::Reviewer { by }) => Some(by),
            Some(Approval::User) | None => None,
        }
    }

    /// Whether the request says the suite passed.
    #[must_use]
    pub const fn passed_tests(&self) -> bool {
        self.tests_passed
    }
}

/// The checks a public export has to pass, beyond a reviewer's approval.
///
/// The three are the ones a reader of a public catalog can check for themselves:
/// the declaration says the skill may be shown, the clean room ran it outside
/// the session that wrote it, and the record carries a signature. A signature
/// this build cannot verify still names an identity a reader can ask, which is
/// more than an unsigned export offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Export {
    public: bool,
    clean_room: bool,
    signed: bool,
}

impl Export {
    /// The checks a skill and its material pass.
    #[must_use]
    pub fn of(skill: &Skill, material: &TrustMaterial) -> Self {
        Self {
            public: skill.visibility() == Visibility::Public,
            clean_room: material.clean_room().is_passed(),
            signed: material.signature().is_some(),
        }
    }

    /// Whether the declaration says it may be published.
    #[must_use]
    pub const fn public(&self) -> bool {
        self.public
    }

    /// Whether the clean room passed.
    #[must_use]
    pub const fn clean_room(&self) -> bool {
        self.clean_room
    }

    /// Whether the trust record is signed.
    #[must_use]
    pub const fn signed(&self) -> bool {
        self.signed
    }

    /// Whether every check passed.
    #[must_use]
    pub const fn is_clean(&self) -> bool {
        self.public && self.clean_room && self.signed
    }

    /// The checks that did not pass, each with the reason it exists.
    #[must_use]
    pub fn missing(&self) -> Vec<&'static str> {
        let mut missing = Vec::new();
        if !self.public {
            missing.push("the declaration is not `visibility = \"public\"`");
        }
        if !self.clean_room {
            missing.push("the clean room did not pass");
        }
        if !self.signed {
            missing.push("the trust record carries no signature");
        }
        missing
    }
}

/// How long a skill may go unused before it is deprecated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnusedFor {
    days: u64,
    millis: i64,
}

impl UnusedFor {
    /// A period in whole days.
    ///
    /// # Errors
    ///
    /// [`LifecycleError::EmptyPeriod`] for zero days, which would deprecate a
    /// skill the moment it was promoted, and [`LifecycleError::PeriodOverflow`]
    /// when the period does not fit in a signed millisecond count.
    pub fn days(days: u64) -> Result<Self, LifecycleError> {
        if days == 0 {
            return Err(LifecycleError::EmptyPeriod);
        }
        let millis = days
            .checked_mul(MILLIS_PER_DAY.unsigned_abs())
            .and_then(|millis| i64::try_from(millis).ok())
            .ok_or(LifecycleError::PeriodOverflow)?;
        Ok(Self { days, millis })
    }

    /// The period in whole days.
    #[must_use]
    pub const fn as_days(self) -> u64 {
        self.days
    }

    /// The period in milliseconds.
    #[must_use]
    pub const fn as_millis(self) -> i64 {
        self.millis
    }
}

/// Why a skill was deprecated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Deprecation {
    /// Nothing used it for a configured period.
    Unused {
        /// The period, in days.
        days: u64,
        /// The last use the caller supplied.
        last_used: Timestamp,
        /// The moment the decision was taken.
        now: Timestamp,
    },
    /// Another skill supersedes it.
    Superseded {
        /// The successor.
        by: SkillName,
    },
    /// The operator removed it.
    ///
    /// An operator removal is neither non-use nor supersession: the skill is
    /// withdrawn on purpose, and the transition's actor names who withdrew it.
    /// The bytes are not deleted and the journal is not shortened.
    Removed,
}

/// Why a transition happened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cause {
    /// A move along the linear path.
    Step,
    /// The lifecycle first saw the skill, in `source` (a layer name, or a
    /// session).
    Observed {
        /// Where it was observed.
        source: String,
    },
    /// The clean room passed.
    Tested {
        /// The result.
        clean_room: CleanRoom,
    },
    /// A reviewer approved it.
    Reviewed {
        /// The reviewer's approval.
        reviewer: Approval,
    },
    /// It was promoted.
    Promoted {
        /// Where it went.
        target: Target,
        /// Who approved it.
        approval: Option<Approval>,
        /// Whether this was a patch update of an active skill.
        patch: bool,
    },
    /// It was rejected, with the durable reason.
    Rejected {
        /// Why.
        reason: String,
    },
    /// It was quarantined, with the reason.
    Quarantined {
        /// Why.
        reason: String,
    },
    /// It was deprecated.
    Deprecated {
        /// Why.
        why: Deprecation,
    },
}

/// One audited transition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Transition {
    at: Timestamp,
    name: SkillName,
    from: Option<Stage>,
    to: Stage,
    actor: Actor,
    version: String,
    digest: String,
    cause: Cause,
}

impl Transition {
    /// When it happened, as supplied by the caller.
    #[must_use]
    pub const fn at(&self) -> Timestamp {
        self.at
    }

    /// The skill it is about.
    #[must_use]
    pub const fn name(&self) -> &SkillName {
        &self.name
    }

    /// The state it came from. `None` is the first observation.
    #[must_use]
    pub const fn from(&self) -> Option<Stage> {
        self.from
    }

    /// The state it went to.
    #[must_use]
    pub const fn to(&self) -> Stage {
        self.to
    }

    /// Who did it.
    #[must_use]
    pub const fn actor(&self) -> &Actor {
        &self.actor
    }

    /// The declared version at the time.
    #[must_use]
    pub fn version(&self) -> &str {
        &self.version
    }

    /// The trust material's digest at the time.
    #[must_use]
    pub fn digest(&self) -> &str {
        &self.digest
    }

    /// Why it happened.
    #[must_use]
    pub const fn cause(&self) -> &Cause {
        &self.cause
    }
}

/// The replayed state of one skill, and every transition that produced it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct History {
    stage: Stage,
    version: String,
    digest: String,
    transitions: Vec<Transition>,
}

impl History {
    /// The current stage.
    #[must_use]
    pub const fn stage(&self) -> Stage {
        self.stage
    }

    /// The declared version of the most recent transition.
    #[must_use]
    pub fn version(&self) -> &str {
        &self.version
    }

    /// The trust material's digest of the most recent transition.
    #[must_use]
    pub fn digest(&self) -> &str {
        &self.digest
    }

    /// Every transition, oldest first.
    #[must_use]
    pub fn transitions(&self) -> &[Transition] {
        &self.transitions
    }

    /// The rejection reason, when the skill was rejected.
    #[must_use]
    pub fn rejection(&self) -> Option<&str> {
        self.transitions
            .iter()
            .find_map(|transition| match &transition.cause {
                Cause::Rejected { reason } => Some(reason.as_str()),
                _ => None,
            })
    }

    /// The most recent transition into `active`, when there is one.
    #[must_use]
    pub fn last_promotion(&self) -> Option<&Transition> {
        self.transitions
            .iter()
            .rev()
            .find(|transition| transition.to == Stage::Active)
    }

    /// The version promoted in the current life, when one was.
    ///
    /// A life starts at the most recent observation. A promotion before that
    /// belongs to an earlier life, so a removed skill that is re-observed and
    /// re-promoted may keep its version: it is a first activation again, not a
    /// patch of the life that was withdrawn. A patch update has no observation
    /// after its promotion, so its prior version is still found and still has
    /// to move.
    fn prior_promotion_version(&self) -> Option<String> {
        let life = self
            .transitions
            .iter()
            .rposition(|transition| transition.to == Stage::Observed)?;
        self.transitions[life..]
            .iter()
            .rev()
            .find(|transition| transition.to == Stage::Active)
            .map(|transition| transition.version.clone())
    }
}

/// The lifecycle's trust answer for an installed skill.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Recorded active, and the bytes still match the record.
    Trusted,
    /// Not trusted, for the named reason.
    Untrusted(Untrusted),
}

impl Verdict {
    /// Whether the skill may run.
    #[must_use]
    pub const fn is_trusted(&self) -> bool {
        matches!(self, Self::Trusted)
    }
}

/// Why a skill is not trusted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Untrusted {
    /// The lifecycle has no record of the name.
    NoRecord,
    /// It is in a state other than `active`.
    Stage(Stage),
    /// It is active but its trust material file is missing.
    NoMaterial,
    /// It is active but its trust material cannot be read.
    Unreadable(String),
    /// It is active but the bytes on disk no longer match the record.
    Stale(String),
}

/// The lifecycle journal for one workspace.
#[derive(Debug, Clone)]
pub struct Lifecycle {
    root: PathBuf,
    policy: PromotionPolicy,
    histories: BTreeMap<SkillName, History>,
}

#[derive(Clone, Copy)]
enum PromotionKind {
    Initial,
    Patch,
}

impl PromotionKind {
    const fn is_patch(self) -> bool {
        matches!(self, Self::Patch)
    }
}

impl Lifecycle {
    /// Open the journal under `root`, replaying every transition.
    ///
    /// # Errors
    ///
    /// [`LifecycleError::Read`] when the journal exists and cannot be read and
    /// [`LifecycleError::Corrupt`] when a line is not a transition or does not
    /// continue the state before it.
    pub fn open(root: impl Into<PathBuf>) -> Result<Self, LifecycleError> {
        let mut lifecycle = Self {
            root: root.into(),
            policy: PromotionPolicy::default(),
            histories: BTreeMap::new(),
        };
        lifecycle.replay()?;
        Ok(lifecycle)
    }

    /// Use `policy` for later promotions.
    #[must_use]
    pub const fn with_policy(mut self, policy: PromotionPolicy) -> Self {
        self.policy = policy;
        self
    }

    /// The workspace root the journal lives under.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The journal's path.
    #[must_use]
    pub fn journal_path(&self) -> PathBuf {
        self.root.join(lifecycle_dir()).join(JOURNAL)
    }

    /// The trust-material path for one name.
    #[must_use]
    pub fn trust_path(&self, name: &SkillName) -> PathBuf {
        self.root
            .join(lifecycle_dir())
            .join(TRUST_DIR)
            .join(format!("{}.toml", name.as_str()))
    }

    /// The recorded history for one name.
    ///
    /// # Errors
    ///
    /// [`LifecycleError::Name`] when `name` is not a slug.
    pub fn history(&self, name: &str) -> Result<Option<&History>, LifecycleError> {
        let name = parse_name(name)?;
        Ok(self.histories.get(&name))
    }

    /// The stage one name is in, when the lifecycle has seen it.
    ///
    /// # Errors
    ///
    /// [`LifecycleError::Name`] when `name` is not a slug.
    pub fn stage(&self, name: &str) -> Result<Option<Stage>, LifecycleError> {
        let name = parse_name(name)?;
        Ok(self.histories.get(&name).map(History::stage))
    }

    /// The trust material recorded for one name, when there is a file.
    ///
    /// # Errors
    ///
    /// [`LifecycleError::Name`] when `name` is not a slug and the errors
    /// [`TrustMaterial::parse`] reports when the file exists but is not a
    /// record.
    pub fn material(&self, name: &str) -> Result<Option<TrustMaterial>, LifecycleError> {
        let name = parse_name(name)?;
        let path = self.trust_path(&name);
        match fs::metadata(&path) {
            Ok(_) => TrustMaterial::parse(&path).map(Some),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(source) => Err(LifecycleError::Read { path, source }),
        }
    }

    /// Observe an installed skill, the first step of every lifecycle.
    ///
    /// It is idempotent for a live name: the existing stage is returned and no
    /// line is written. A rejected name is not: it is refused with its stored
    /// reason, because a rejection is not resurfaced. A `deprecated` name is
    /// observed again, because a removal frees the name: the observation starts
    /// a new life and every earlier line stays in the journal.
    ///
    /// # Errors
    ///
    /// [`LifecycleError::Rejected`] for a rejected name, and the errors
    /// [`TrustMaterial::of`] and the journal writer report when the skill cannot
    /// be hashed or the line cannot be written.
    pub fn observe(
        &mut self,
        skill: &Skill,
        at: Timestamp,
        actor: Actor,
    ) -> Result<Stage, LifecycleError> {
        let name = skill.name().clone();
        if let Some(history) = self.histories.get(&name) {
            if history.stage == Stage::Rejected {
                return Err(LifecycleError::Rejected {
                    name: name.to_string(),
                    reason: history.rejection().unwrap_or_default().to_owned(),
                });
            }
            if history.stage != Stage::Deprecated {
                return Ok(history.stage);
            }
            // A removed skill is observed again as a new life. The old lines
            // stay: the journal is the whole story of every life the name had.
        }
        let material = TrustMaterial::of(skill)?;
        self.write_material(&name, &material)?;
        let facts = Facts {
            version: material.version().to_owned(),
            digest: material.digest().to_owned(),
        };
        let cause = Cause::Observed {
            source: skill.layer().as_str().to_owned(),
        };
        self.append(&name, Stage::Observed, at, actor, facts, cause)?;
        Ok(Stage::Observed)
    }

    /// Move along the linear path, for the states that carry no evidence.
    ///
    /// It accepts only `candidate`, `distilling` and `draft`. Every other state
    /// has a function that asks its own question, which is how the module keeps
    /// "no path to active" structural rather than a rule a caller remembers.
    ///
    /// # Errors
    ///
    /// [`LifecycleError::NeedsEvidence`] for a state with its own function,
    /// [`LifecycleError::NoRecord`] for a name the lifecycle has not observed,
    /// and [`LifecycleError::NotAdjacent`] when the table has no such edge.
    pub fn advance(
        &mut self,
        name: &str,
        to: Stage,
        at: Timestamp,
        actor: Actor,
    ) -> Result<Stage, LifecycleError> {
        let name = self.known(name)?;
        if !matches!(to, Stage::Candidate | Stage::Distilling | Stage::Draft) {
            return Err(LifecycleError::NeedsEvidence {
                name: name.to_string(),
                to,
                what: evidence_for(to),
            });
        }
        if to == Stage::Draft && self.stage_of(&name)? == Stage::Active {
            return Err(LifecycleError::NeedsEvidence {
                name: name.to_string(),
                to,
                what: "`redraft`, which hashes the new version",
            });
        }
        let facts = self.current_facts(&name);
        self.append(&name, to, at, actor, facts, Cause::Step)?;
        Ok(to)
    }

    /// Start a new version of an active skill.
    ///
    /// It is the `active` -> `draft` edge. The skill leaves the catalog and
    /// loses its grants until the new version is promoted: [`Lifecycle::catalog`]
    /// shows only `active` skills, and [`Lifecycle::permits`] answers `false` for
    /// every other state. The new bytes are hashed now, so the material
    /// describes the version being worked on rather than the one being replaced,
    /// and the promotion that follows is a patch update.
    ///
    /// # Errors
    ///
    /// [`LifecycleError::NoRecord`] when the lifecycle has not observed the
    /// name, [`LifecycleError::NotActive`] when it is not `active`, and the
    /// errors [`TrustMaterial::of`] and the journal writer report.
    pub fn redraft(
        &mut self,
        skill: &Skill,
        at: Timestamp,
        actor: Actor,
    ) -> Result<Stage, LifecycleError> {
        let name = skill.name().clone();
        let stage = self.stage_of(&name)?;
        if stage != Stage::Active {
            return Err(LifecycleError::NotActive {
                name: name.to_string(),
                stage,
            });
        }
        let material = TrustMaterial::of(skill)?;
        self.write_material(&name, &material)?;
        let facts = Facts {
            version: material.version().to_owned(),
            digest: material.digest().to_owned(),
        };
        self.append(&name, Stage::Draft, at, actor, facts, Cause::Step)?;
        Ok(Stage::Draft)
    }

    /// Record that the clean room passed, and move `draft` -> `tested`.
    ///
    /// # Errors
    ///
    /// [`LifecycleError::TestsNotPassed`] when the result is not
    /// [`CleanRoom::Passed`], [`LifecycleError::NoRecord`] for an unknown name,
    /// [`LifecycleError::NoMaterial`] when the record has no trust material, and
    /// [`LifecycleError::NotAdjacent`] when the skill is not a draft.
    pub fn record_test(
        &mut self,
        name: &str,
        clean_room: CleanRoom,
        at: Timestamp,
        actor: Actor,
    ) -> Result<Stage, LifecycleError> {
        let name = self.known(name)?;
        if !clean_room.is_passed() {
            return Err(LifecycleError::TestsNotPassed {
                name: name.to_string(),
                status: clean_room.to_string(),
            });
        }
        let material = self.required_material(&name)?;
        let material = material.with_clean_room(clean_room.clone());
        self.write_material(&name, &material)?;
        let facts = Facts {
            version: material.version().to_owned(),
            digest: material.digest().to_owned(),
        };
        let cause = Cause::Tested { clean_room };
        self.append(&name, Stage::Tested, at, actor, facts, cause)?;
        Ok(Stage::Tested)
    }

    /// Record a reviewer's approval, and move `tested` -> `reviewed`.
    ///
    /// A `Some(signature)` is written into the trust material. The reviewer is
    /// the actor that vouches, so the signature and the approval are recorded
    /// together rather than in two unrelated places.
    ///
    /// # Errors
    ///
    /// [`LifecycleError::ReviewerRequired`] for an approval that is not a
    /// reviewer's, [`LifecycleError::NoRecord`] for an unknown name,
    /// [`LifecycleError::NoMaterial`] when there is no trust material, and
    /// [`LifecycleError::NotAdjacent`] when the skill is not tested.
    pub fn review(
        &mut self,
        name: &str,
        approval: Approval,
        signature: Option<Signature>,
        at: Timestamp,
        actor: Actor,
    ) -> Result<Stage, LifecycleError> {
        let name = self.known(name)?;
        if !matches!(approval, Approval::Reviewer { .. }) {
            return Err(LifecycleError::ReviewerRequired {
                name: name.to_string(),
            });
        }
        let material = self.required_material(&name)?;
        let material = match signature {
            Some(signature) => material.with_signature(signature),
            None => material,
        };
        self.write_material(&name, &material)?;
        let facts = Facts {
            version: material.version().to_owned(),
            digest: material.digest().to_owned(),
        };
        let cause = Cause::Reviewed { reviewer: approval };
        self.append(&name, Stage::Reviewed, at, actor, facts, cause)?;
        Ok(Stage::Reviewed)
    }

    /// Promote a reviewed skill to `active`, under the target's rules.
    ///
    /// # Errors
    ///
    /// [`LifecycleError::NoRecord`] for an unknown name,
    /// [`LifecycleError::NotReviewed`] when the skill is not reviewed,
    /// [`LifecycleError::NoMaterial`] when the record has no trust material,
    /// [`LifecycleError::MaterialStale`] when the bytes or the record no longer
    /// match (including a version that did not move), and one of
    /// [`LifecycleError::ApprovalRequired`], [`LifecycleError::ReviewerRequired`],
    /// [`LifecycleError::TestsRequired`] or
    /// [`LifecycleError::ExportCheckFailed`] for the target's rules.
    pub fn promote(
        &mut self,
        skill: &Skill,
        request: &PromotionRequest,
        at: Timestamp,
        actor: Actor,
    ) -> Result<Stage, LifecycleError> {
        let name = skill.name().clone();
        let Some(history) = self.histories.get(&name) else {
            return Err(LifecycleError::NoRecord {
                name: name.to_string(),
            });
        };
        let stage = history.stage;
        if stage != Stage::Reviewed {
            return Err(LifecycleError::NotReviewed {
                name: name.to_string(),
                stage,
            });
        }
        let recorded = history.digest.clone();
        let prior = history.prior_promotion_version();
        let material = self.required_material(&name)?;
        if material.digest() != recorded {
            return Err(LifecycleError::MaterialStale {
                name: name.to_string(),
                detail: String::from("the trust record is not the one the journal last recorded"),
            });
        }
        material.verify(skill)?;
        let patch = match prior {
            Some(version) if version == material.version() => {
                return Err(LifecycleError::VersionUnchanged {
                    name: name.to_string(),
                    version,
                });
            }
            Some(_) => true,
            None => false,
        };
        let export = Export::of(skill, &material);
        let kind = if patch {
            PromotionKind::Patch
        } else {
            PromotionKind::Initial
        };
        self.decide(&name, request, kind, export)?;
        let facts = Facts {
            version: material.version().to_owned(),
            digest: material.digest().to_owned(),
        };
        let cause = Cause::Promoted {
            target: request.target,
            approval: request.approval.clone(),
            patch,
        };
        self.append(&name, Stage::Active, at, actor, facts, cause)?;
        Ok(Stage::Active)
    }

    /// Reject a skill, storing the reason.
    ///
    /// # Errors
    ///
    /// [`LifecycleError::EmptyReason`] when no reason was given,
    /// [`LifecycleError::NoRecord`] for an unknown name, and
    /// [`LifecycleError::NotAdjacent`] when the table has no edge to `rejected`.
    pub fn reject(
        &mut self,
        name: &str,
        reason: &str,
        at: Timestamp,
        actor: Actor,
    ) -> Result<Stage, LifecycleError> {
        let reason = reason.trim();
        if reason.is_empty() {
            return Err(LifecycleError::EmptyReason);
        }
        let name = self.known(name)?;
        let facts = self.current_facts(&name);
        let cause = Cause::Rejected {
            reason: reason.to_owned(),
        };
        self.append(&name, Stage::Rejected, at, actor, facts, cause)?;
        Ok(Stage::Rejected)
    }

    /// Quarantine a skill: it leaves the catalog and loses every grant.
    ///
    /// # Errors
    ///
    /// [`LifecycleError::EmptyReason`] when no reason was given,
    /// [`LifecycleError::NoRecord`] for an unknown name, and
    /// [`LifecycleError::NotAdjacent`] when the state cannot be quarantined.
    pub fn quarantine(
        &mut self,
        name: &str,
        reason: &str,
        at: Timestamp,
        actor: Actor,
    ) -> Result<Stage, LifecycleError> {
        let reason = reason.trim();
        if reason.is_empty() {
            return Err(LifecycleError::EmptyReason);
        }
        let name = self.known(name)?;
        let facts = self.current_facts(&name);
        let cause = Cause::Quarantined {
            reason: reason.to_owned(),
        };
        self.append(&name, Stage::Quarantined, at, actor, facts, cause)?;
        Ok(Stage::Quarantined)
    }

    /// Deprecate an active skill that has gone unused for `unused`.
    ///
    /// Returns [`Stage::Active`] and writes nothing when the period has not
    /// elapsed: a check that found nothing to do is not an event. The caller
    /// supplies the last use and the current time, so the decision is
    /// reproducible from recorded facts rather than read from the clock here.
    ///
    /// # Errors
    ///
    /// [`LifecycleError::NoRecord`] for an unknown name,
    /// [`LifecycleError::NotActive`] when the skill is not active,
    /// [`LifecycleError::ClockWentBackwards`] when `last_used` is after `now`,
    /// and [`LifecycleError::ElapsedOverflow`] when the gap between them does
    /// not fit in a signed millisecond count.
    pub fn deprecate_unused(
        &mut self,
        name: &str,
        last_used: Timestamp,
        now: Timestamp,
        unused: UnusedFor,
        actor: Actor,
    ) -> Result<Stage, LifecycleError> {
        let name = self.known(name)?;
        let stage = self.stage_of(&name)?;
        if stage != Stage::Active {
            return Err(LifecycleError::NotActive {
                name: name.to_string(),
                stage,
            });
        }
        if last_used > now {
            return Err(LifecycleError::ClockWentBackwards {
                name: name.to_string(),
                last_used: last_used.millis(),
                now: now.millis(),
            });
        }
        let elapsed = now
            .millis()
            .checked_sub(last_used.millis())
            .ok_or_else(|| LifecycleError::ElapsedOverflow {
                name: name.to_string(),
                last_used: last_used.millis(),
                now: now.millis(),
            })?;
        if elapsed < unused.as_millis() {
            return Ok(Stage::Active);
        }
        let facts = self.current_facts(&name);
        let why = Deprecation::Unused {
            days: unused.as_days(),
            last_used,
            now,
        };
        self.append(
            &name,
            Stage::Deprecated,
            now,
            actor,
            facts,
            Cause::Deprecated { why },
        )?;
        Ok(Stage::Deprecated)
    }

    /// Deprecate an active skill because `by` supersedes it.
    ///
    /// # Errors
    ///
    /// [`LifecycleError::NoRecord`] for an unknown name,
    /// [`LifecycleError::NotActive`] when the skill is not active, and
    /// [`LifecycleError::SupersededByItself`] when `by` is `name`.
    pub fn supersede(
        &mut self,
        name: &str,
        by: &SkillName,
        at: Timestamp,
        actor: Actor,
    ) -> Result<Stage, LifecycleError> {
        let name = self.known(name)?;
        let stage = self.stage_of(&name)?;
        if stage != Stage::Active {
            return Err(LifecycleError::NotActive {
                name: name.to_string(),
                stage,
            });
        }
        if by == &name {
            return Err(LifecycleError::SupersededByItself {
                name: name.to_string(),
            });
        }
        let facts = self.current_facts(&name);
        let why = Deprecation::Superseded { by: by.clone() };
        self.append(
            &name,
            Stage::Deprecated,
            at,
            actor,
            facts,
            Cause::Deprecated { why },
        )?;
        Ok(Stage::Deprecated)
    }

    /// Deprecate an active skill because the operator removed it.
    ///
    /// It is the third deprecation cause, beside non-use and supersession: the
    /// skill is withdrawn on purpose, so there is no period to wait for and no
    /// successor to name. The transition's actor is the operator, and every
    /// earlier line stays in the journal. The bytes are left where they are:
    /// this function owns the record, not the layer, and the CLI's
    /// `skills remove` deletes the package directory after this decision.
    ///
    /// # Errors
    ///
    /// [`LifecycleError::NoRecord`] for a name the lifecycle has not observed
    /// and [`LifecycleError::NotActive`] when the skill is already withdrawn or
    /// never reached `active`.
    pub fn remove(
        &mut self,
        name: &str,
        at: Timestamp,
        actor: Actor,
    ) -> Result<Stage, LifecycleError> {
        let name = self.known(name)?;
        let stage = self.stage_of(&name)?;
        if stage != Stage::Active {
            return Err(LifecycleError::NotActive {
                name: name.to_string(),
                stage,
            });
        }
        let facts = self.current_facts(&name);
        let cause = Cause::Deprecated {
            why: Deprecation::Removed,
        };
        self.append(&name, Stage::Deprecated, at, actor, facts, cause)?;
        Ok(Stage::Deprecated)
    }

    /// The trust answer for an installed skill.
    #[must_use]
    pub fn verdict(&self, skill: &Skill) -> Verdict {
        let Some(history) = self.histories.get(skill.name()) else {
            return Verdict::Untrusted(Untrusted::NoRecord);
        };
        if !history.stage.is_active() {
            return Verdict::Untrusted(Untrusted::Stage(history.stage));
        }
        let material = match self.material(skill.name().as_str()) {
            Ok(Some(material)) => material,
            Ok(None) => return Verdict::Untrusted(Untrusted::NoMaterial),
            Err(error) => return Verdict::Untrusted(Untrusted::Unreadable(error.to_string())),
        };
        match material.verify(skill) {
            Ok(()) => Verdict::Trusted,
            Err(error) => Verdict::Untrusted(Untrusted::Stale(error.to_string())),
        }
    }

    /// Re-check an installed skill, quarantining it when its material is stale.
    ///
    /// A stale record is the one case where an `active` skill is demoted
    /// automatically: the bytes changed, so the approval recorded for the old
    /// bytes does not describe the new ones. Everything else is returned as the
    /// verdict it is.
    ///
    /// # Errors
    ///
    /// [`LifecycleError::NoRecord`] for a name the lifecycle has not observed
    /// and the journal writer's errors when a quarantine line cannot be
    /// written.
    pub fn recheck(
        &mut self,
        skill: &Skill,
        at: Timestamp,
        actor: Actor,
    ) -> Result<Verdict, LifecycleError> {
        let verdict = self.verdict(skill);
        match &verdict {
            Verdict::Untrusted(Untrusted::Stale(detail)) => {
                let reason = format!("trust material no longer matches: {detail}");
                self.quarantine(skill.name().as_str(), &reason, at, actor)?;
                Ok(self.verdict(skill))
            }
            Verdict::Trusted | Verdict::Untrusted(_) => Ok(verdict),
        }
    }

    /// Whether a trusted skill may touch `path` with `access`.
    ///
    /// It is [`Lifecycle::verdict`] and [`crate::replen_skills::trust::PermissionManifest::covers`]
    /// together: an untrusted skill holds no grant at all, and a trusted one is
    /// granted exactly the declaration. The grant covers only paths inside the
    /// skill directory, and this function only answers the question: containment
    /// is the sandbox's job, and nothing here enforces it.
    #[must_use]
    pub fn permits(&self, skill: &Skill, path: &Path, access: Access) -> bool {
        if !self.verdict(skill).is_trusted() {
            return false;
        }
        match self.material(skill.name().as_str()) {
            Ok(Some(material)) => material
                .permissions()
                .covers(skill.directory(), path, access),
            Ok(None) | Err(_) => false,
        }
    }

    /// The installed skills whose stage is `active`, in catalog order.
    ///
    /// This is the catalog as the harness may show it. A skill the layers
    /// declare but the lifecycle has not observed is not here, and neither is a
    /// quarantined or deprecated one: the filter is the stage, and only
    /// `active` is a promise that the code may run.
    #[must_use]
    pub fn catalog<'a>(&self, catalog: &'a Catalog) -> Vec<&'a Skill> {
        catalog
            .list()
            .into_iter()
            .filter(|skill| {
                self.histories
                    .get(skill.name())
                    .is_some_and(|history| history.stage.is_active())
            })
            .collect()
    }

    /// The rules for one promotion target.
    fn decide(
        &self,
        name: &SkillName,
        request: &PromotionRequest,
        kind: PromotionKind,
        export: Export,
    ) -> Result<(), LifecycleError> {
        let patch = kind.is_patch();
        match request.target {
            Target::Project => {
                if patch && self.policy.allows_patch_update() {
                    if !request.tests_passed {
                        return Err(LifecycleError::TestsRequired {
                            name: name.to_string(),
                        });
                    }
                    if request.reviewer().is_none() {
                        return Err(LifecycleError::ReviewerRequired {
                            name: name.to_string(),
                        });
                    }
                    Ok(())
                } else if request.user_approved() {
                    Ok(())
                } else {
                    Err(LifecycleError::ApprovalRequired {
                        name: name.to_string(),
                        target: Target::Project,
                        why: if patch {
                            "a patch update outside policy needs explicit user approval"
                        } else {
                            "first activation of a project-local skill needs user approval"
                        },
                    })
                }
            }
            Target::Workspace | Target::Global => {
                if request.user_approved() {
                    Ok(())
                } else {
                    Err(LifecycleError::ApprovalRequired {
                        name: name.to_string(),
                        target: request.target,
                        why: "workspace and global promotion need explicit user approval",
                    })
                }
            }
            Target::Public => {
                if request.reviewer().is_none() {
                    return Err(LifecycleError::ReviewerRequired {
                        name: name.to_string(),
                    });
                }
                let missing = export.missing();
                if missing.is_empty() {
                    Ok(())
                } else {
                    Err(LifecycleError::ExportCheckFailed {
                        name: name.to_string(),
                        missing,
                    })
                }
            }
        }
    }

    /// Parse a name and require it to have a record.
    fn known(&self, name: &str) -> Result<SkillName, LifecycleError> {
        let name = parse_name(name)?;
        if self.histories.contains_key(&name) {
            Ok(name)
        } else {
            Err(LifecycleError::NoRecord {
                name: name.to_string(),
            })
        }
    }

    /// The stage of a name that [`Lifecycle::known`] already required.
    fn stage_of(&self, name: &SkillName) -> Result<Stage, LifecycleError> {
        self.histories
            .get(name)
            .map(|history| history.stage)
            .ok_or_else(|| LifecycleError::NoRecord {
                name: name.to_string(),
            })
    }

    /// The version and digest of the most recent transition.
    fn current_facts(&self, name: &SkillName) -> Facts {
        self.histories.get(name).map_or_else(
            || Facts {
                version: String::new(),
                digest: String::new(),
            },
            |history| Facts {
                version: history.version.clone(),
                digest: history.digest.clone(),
            },
        )
    }

    /// The trust material a transition needs, or [`LifecycleError::NoMaterial`].
    fn required_material(&self, name: &SkillName) -> Result<TrustMaterial, LifecycleError> {
        self.material(name.as_str())?
            .ok_or_else(|| LifecycleError::NoMaterial {
                name: name.to_string(),
            })
    }

    /// Write the trust material for one name.
    fn write_material(
        &self,
        name: &SkillName,
        material: &TrustMaterial,
    ) -> Result<(), LifecycleError> {
        let path = self.trust_path(name);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|source| LifecycleError::Write {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        material.write(&path)
    }

    /// Append one transition, after checking the table and before applying it.
    fn append(
        &mut self,
        name: &SkillName,
        to: Stage,
        at: Timestamp,
        actor: Actor,
        facts: Facts,
        cause: Cause,
    ) -> Result<(), LifecycleError> {
        let from = self.histories.get(name).map(History::stage);
        match from {
            None if to != Stage::Observed => {
                return Err(LifecycleError::NoRecord {
                    name: name.to_string(),
                });
            }
            Some(stage) if !stage.may_move_to(to) => {
                return Err(LifecycleError::NotAdjacent {
                    name: name.to_string(),
                    from: stage,
                    to,
                });
            }
            None | Some(_) => {}
        }
        let transition = Transition {
            at,
            name: name.clone(),
            from,
            to,
            actor,
            version: facts.version,
            digest: facts.digest,
            cause,
        };
        self.write_row(&transition)?;
        self.apply(transition);
        Ok(())
    }

    /// Append one row to the journal and flush it.
    fn write_row(&self, transition: &Transition) -> Result<(), LifecycleError> {
        let path = self.journal_path();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|source| LifecycleError::Write {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(|source| LifecycleError::Write {
                path: path.clone(),
                source,
            })?;
        let mut line = row_json(transition).to_text();
        line.push('\n');
        file.write_all(line.as_bytes())
            .map_err(|source| LifecycleError::Write {
                path: path.clone(),
                source,
            })?;
        file.sync_all()
            .map_err(|source| LifecycleError::Write { path, source })
    }

    /// Apply a transition that has already been written.
    fn apply(&mut self, transition: Transition) {
        let name = transition.name.clone();
        let stage = transition.to;
        let version = transition.version.clone();
        let digest = transition.digest.clone();
        match self.histories.get_mut(&name) {
            Some(history) => {
                history.stage = stage;
                history.version = version;
                history.digest = digest;
                history.transitions.push(transition);
            }
            None => {
                self.histories.insert(
                    name,
                    History {
                        stage,
                        version,
                        digest,
                        transitions: vec![transition],
                    },
                );
            }
        }
    }

    /// Replay the journal into `histories`.
    fn replay(&mut self) -> Result<(), LifecycleError> {
        let path = self.journal_path();
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(source) => return Err(LifecycleError::Read { path, source }),
        };
        for (index, line) in text.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            let row = Json::parse(line).map_err(|error| LifecycleError::Corrupt {
                path: path.clone(),
                line: index + 1,
                message: error.to_string(),
            })?;
            let Some(transition) = transition_from(&row) else {
                return Err(LifecycleError::Corrupt {
                    path,
                    line: index + 1,
                    message: String::from("the row is not a lifecycle transition"),
                });
            };
            let current = self.histories.get(&transition.name).map(History::stage);
            if transition.from != current {
                let before = transition
                    .from
                    .map_or_else(|| String::from("nothing"), |stage| stage.to_string());
                let actual =
                    current.map_or_else(|| String::from("nothing"), |stage| stage.to_string());
                return Err(LifecycleError::Corrupt {
                    path,
                    line: index + 1,
                    message: format!(
                        "`{}` moves from {before} but the journal is at {actual}",
                        transition.name
                    ),
                });
            }
            match current {
                None if transition.to != Stage::Observed => {
                    return Err(LifecycleError::Corrupt {
                        path,
                        line: index + 1,
                        message: String::from("the first row is not an observation"),
                    });
                }
                Some(stage) if !stage.may_move_to(transition.to) => {
                    return Err(LifecycleError::Corrupt {
                        path,
                        line: index + 1,
                        message: format!(
                            "`{}` moves from `{stage}` to `{}`, which the table forbids",
                            transition.name, transition.to
                        ),
                    });
                }
                None | Some(_) => {}
            }
            self.apply(transition);
        }
        Ok(())
    }
}

/// The version and digest a transition records.
struct Facts {
    version: String,
    digest: String,
}

/// Parse a skill name.
fn parse_name(name: &str) -> Result<SkillName, LifecycleError> {
    SkillName::parse(name).map_err(|reason| LifecycleError::Name {
        text: name.to_owned(),
        reason,
    })
}

/// What a state with its own function needs.
const fn evidence_for(stage: Stage) -> &'static str {
    match stage {
        Stage::Observed => "`observe`, which hashes the skill",
        Stage::Tested => "`record_test`, with a passing clean-room result",
        Stage::Reviewed => "`review`, with a reviewer's approval",
        Stage::Active => "`promote`, with the target's approval",
        Stage::Rejected => "`reject`, with a durable reason",
        Stage::Quarantined => "`quarantine`, with a reason",
        Stage::Deprecated => "`deprecate_unused`, `supersede` or `remove`",
        Stage::Candidate | Stage::Distilling | Stage::Draft => "`advance`",
    }
}

/// Encode one transition as a journal row.
fn row_json(transition: &Transition) -> Json {
    Json::object([
        ("actor", Json::text(transition.actor.as_wire())),
        ("at", Json::int(transition.at.millis())),
        ("cause", cause_json(&transition.cause)),
        ("digest", Json::text(transition.digest.as_str())),
        (
            "from",
            transition
                .from
                .map_or(Json::Null, |stage| Json::text(stage.as_str())),
        ),
        ("format", Json::text(JOURNAL_FORMAT)),
        ("name", Json::text(transition.name.as_str())),
        ("to", Json::text(transition.to.as_str())),
        ("version", Json::text(transition.version.as_str())),
    ])
}

/// Encode a cause.
fn cause_json(cause: &Cause) -> Json {
    match cause {
        Cause::Step => Json::object([("kind", Json::text("step"))]),
        Cause::Observed { source } => Json::object([
            ("kind", Json::text("observed")),
            ("source", Json::text(source.as_str())),
        ]),
        Cause::Tested { clean_room } => Json::object([
            ("clean_room", clean_room_json(clean_room)),
            ("kind", Json::text("tested")),
        ]),
        Cause::Reviewed { reviewer } => Json::object([
            ("kind", Json::text("reviewed")),
            ("reviewer", Json::text(reviewer.as_wire())),
        ]),
        Cause::Promoted {
            target,
            approval,
            patch,
        } => Json::object([
            (
                "approval",
                approval
                    .as_ref()
                    .map_or(Json::Null, |approval| Json::text(approval.as_wire())),
            ),
            ("kind", Json::text("promoted")),
            ("patch", Json::from(*patch)),
            ("target", Json::text(target.as_str())),
        ]),
        Cause::Rejected { reason } => Json::object([
            ("kind", Json::text("rejected")),
            ("reason", Json::text(reason.as_str())),
        ]),
        Cause::Quarantined { reason } => Json::object([
            ("kind", Json::text("quarantined")),
            ("reason", Json::text(reason.as_str())),
        ]),
        Cause::Deprecated { why } => Json::object([
            ("kind", Json::text("deprecated")),
            ("reason", deprecation_json(why)),
        ]),
    }
}

/// Encode a clean-room result.
fn clean_room_json(clean_room: &CleanRoom) -> Json {
    Json::object([
        ("status", Json::text(clean_room.as_str())),
        (
            "refusal",
            clean_room.refusal().map_or(Json::Null, Json::text),
        ),
    ])
}

/// Encode a deprecation reason.
fn deprecation_json(why: &Deprecation) -> Json {
    match why {
        Deprecation::Unused {
            days,
            last_used,
            now,
        } => Json::object([
            ("days", Json::int(*days)),
            ("kind", Json::text("unused")),
            ("last_used", Json::int(last_used.millis())),
            ("now", Json::int(now.millis())),
        ]),
        Deprecation::Superseded { by } => Json::object([
            ("by", Json::text(by.as_str())),
            ("kind", Json::text("superseded")),
        ]),
        Deprecation::Removed => Json::object([("kind", Json::text("removed"))]),
    }
}

/// Decode one journal row.
fn transition_from(row: &Json) -> Option<Transition> {
    if row.get("format")?.as_text()? != JOURNAL_FORMAT {
        return None;
    }
    let name = SkillName::parse(row.get("name")?.as_text()?).ok()?;
    let at = i64::try_from(row.get("at")?.as_int()?).ok()?;
    let actor = Actor::parse(row.get("actor")?.as_text()?).ok()?;
    let to = Stage::parse(row.get("to")?.as_text()?)?;
    let from = match row.get("from")? {
        Json::Null => None,
        value => Some(Stage::parse(value.as_text()?)?),
    };
    let version = row.get("version")?.as_text()?.to_owned();
    let digest = row.get("digest")?.as_text()?.to_owned();
    let cause = cause_from(row.get("cause")?)?;
    Some(Transition {
        at: Timestamp::from_millis(at),
        name,
        from,
        to,
        actor,
        version,
        digest,
        cause,
    })
}

/// Decode a cause.
fn cause_from(value: &Json) -> Option<Cause> {
    match value.get("kind")?.as_text()? {
        "step" => Some(Cause::Step),
        "observed" => Some(Cause::Observed {
            source: value.get("source")?.as_text()?.to_owned(),
        }),
        "tested" => Some(Cause::Tested {
            clean_room: clean_room_from(value.get("clean_room")?)?,
        }),
        "reviewed" => Some(Cause::Reviewed {
            reviewer: Approval::parse(value.get("reviewer")?.as_text()?)?,
        }),
        "promoted" => Some(Cause::Promoted {
            target: Target::parse(value.get("target")?.as_text()?)?,
            approval: match value.get("approval")? {
                Json::Null => None,
                approval => Some(Approval::parse(approval.as_text()?)?),
            },
            patch: value.get("patch")?.as_bool()?,
        }),
        "rejected" => Some(Cause::Rejected {
            reason: value.get("reason")?.as_text()?.to_owned(),
        }),
        "quarantined" => Some(Cause::Quarantined {
            reason: value.get("reason")?.as_text()?.to_owned(),
        }),
        "deprecated" => Some(Cause::Deprecated {
            why: deprecation_from(value.get("reason")?)?,
        }),
        _ => None,
    }
}

/// Decode a clean-room result.
fn clean_room_from(value: &Json) -> Option<CleanRoom> {
    match value.get("status")?.as_text()? {
        "not-run" => Some(CleanRoom::NotRun),
        "passed" => Some(CleanRoom::Passed),
        "failed" => Some(CleanRoom::Failed {
            refusal: value
                .get("refusal")
                .and_then(Json::as_text)
                .unwrap_or("the room failed")
                .to_owned(),
        }),
        _ => None,
    }
}

/// Decode a deprecation reason.
fn deprecation_from(value: &Json) -> Option<Deprecation> {
    match value.get("kind")?.as_text()? {
        "unused" => Some(Deprecation::Unused {
            days: u64::try_from(value.get("days")?.as_int()?).ok()?,
            last_used: Timestamp::from_millis(
                i64::try_from(value.get("last_used")?.as_int()?).ok()?,
            ),
            now: Timestamp::from_millis(i64::try_from(value.get("now")?.as_int()?).ok()?),
        }),
        "superseded" => Some(Deprecation::Superseded {
            by: SkillName::parse(value.get("by")?.as_text()?).ok()?,
        }),
        "removed" => Some(Deprecation::Removed),
        _ => None,
    }
}

/// A refusal from the lifecycle.
#[derive(Debug)]
pub enum LifecycleError {
    /// A name is not a slug.
    Name {
        /// The text offered.
        text: String,
        /// Why it is not a slug.
        reason: SkillNameError,
    },
    /// A file could not be read.
    Read {
        /// The path.
        path: PathBuf,
        /// The operating system's reason.
        source: io::Error,
    },
    /// A file could not be written.
    Write {
        /// The path.
        path: PathBuf,
        /// The operating system's reason.
        source: io::Error,
    },
    /// A journal line is not a transition this build can replay.
    Corrupt {
        /// The journal.
        path: PathBuf,
        /// The 1-based line.
        line: usize,
        /// What is wrong with it.
        message: String,
    },
    /// A trust-material file is malformed.
    Material {
        /// The file.
        path: PathBuf,
        /// What is wrong with it.
        message: String,
    },
    /// The bytes on disk are not the bytes the record describes.
    MaterialStale {
        /// The skill.
        name: String,
        /// The first difference.
        detail: String,
    },
    /// A transition needs trust material and the record has none.
    NoMaterial {
        /// The skill.
        name: String,
    },
    /// The lifecycle has not observed the name.
    NoRecord {
        /// The skill.
        name: String,
    },
    /// The transition table has no such edge.
    NotAdjacent {
        /// The skill.
        name: String,
        /// The state it is in.
        from: Stage,
        /// The state it was asked to move to.
        to: Stage,
    },
    /// The state carries evidence and has its own function.
    NeedsEvidence {
        /// The skill.
        name: String,
        /// The state asked for.
        to: Stage,
        /// The function that asks the question.
        what: &'static str,
    },
    /// Only an active skill can be redrafted or deprecated.
    NotActive {
        /// The skill.
        name: String,
        /// The state it is in.
        stage: Stage,
    },
    /// Only a reviewed skill can be promoted.
    NotReviewed {
        /// The skill.
        name: String,
        /// The state it is in.
        stage: Stage,
    },
    /// A rejected name was offered again.
    Rejected {
        /// The skill.
        name: String,
        /// The stored reason.
        reason: String,
    },
    /// A transition or rejection was asked for without a reason.
    EmptyReason,
    /// A signature part was empty.
    EmptySignature {
        /// The part.
        field: &'static str,
    },
    /// A deprecation period of zero days.
    EmptyPeriod,
    /// A deprecation period that does not fit in milliseconds.
    PeriodOverflow,
    /// The last use is after the current time.
    ClockWentBackwards {
        /// The skill.
        name: String,
        /// The recorded last use.
        last_used: i64,
        /// The time offered as now.
        now: i64,
    },
    /// The gap between the last use and the current time does not fit.
    ElapsedOverflow {
        /// The skill.
        name: String,
        /// The recorded last use.
        last_used: i64,
        /// The time offered as now.
        now: i64,
    },
    /// The clean room did not pass.
    TestsNotPassed {
        /// The skill.
        name: String,
        /// The result.
        status: String,
    },
    /// A review was offered without a reviewer.
    ReviewerRequired {
        /// The skill.
        name: String,
    },
    /// The target needs an approval that was not given.
    ApprovalRequired {
        /// The skill.
        name: String,
        /// The target.
        target: Target,
        /// Why this target needs it.
        why: &'static str,
    },
    /// A patch update under policy needs a passing suite.
    TestsRequired {
        /// The skill.
        name: String,
    },
    /// A public export failed a check.
    ExportCheckFailed {
        /// The skill.
        name: String,
        /// The checks that did not pass.
        missing: Vec<&'static str>,
    },
    /// A patch update did not move the version.
    VersionUnchanged {
        /// The skill.
        name: String,
        /// The version that did not move.
        version: String,
    },
    /// A skill cannot supersede itself.
    SupersededByItself {
        /// The skill.
        name: String,
    },
    /// A skill directory holds a symbolic link.
    Symlink {
        /// The link.
        path: PathBuf,
    },
    /// A path in a skill directory is not UTF-8.
    Utf8 {
        /// The path.
        path: PathBuf,
    },
}

impl LifecycleError {
    /// The stable, machine-readable code, from the set in `docs/errors.md`.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Name { .. }
            | Self::Corrupt { .. }
            | Self::Material { .. }
            | Self::EmptyReason
            | Self::EmptySignature { .. }
            | Self::EmptyPeriod
            | Self::PeriodOverflow
            | Self::ClockWentBackwards { .. }
            | Self::ElapsedOverflow { .. }
            | Self::Symlink { .. }
            | Self::Utf8 { .. } => "schema.invalid",
            Self::Read { .. } | Self::Write { .. } => "internal.unexpected",
            Self::NotAdjacent { .. }
            | Self::NeedsEvidence { .. }
            | Self::NoRecord { .. }
            | Self::NotActive { .. }
            | Self::NotReviewed { .. }
            | Self::Rejected { .. }
            | Self::SupersededByItself { .. } => "state.invalid_transition",
            Self::MaterialStale { .. }
            | Self::NoMaterial { .. }
            | Self::TestsNotPassed { .. }
            | Self::ReviewerRequired { .. }
            | Self::ApprovalRequired { .. }
            | Self::TestsRequired { .. }
            | Self::ExportCheckFailed { .. }
            | Self::VersionUnchanged { .. } => "trust.not_accepted",
        }
    }

    /// The error class, as `docs/errors.md` defines it.
    #[must_use]
    pub const fn class(&self) -> &'static str {
        match self {
            Self::MaterialStale { .. }
            | Self::NoMaterial { .. }
            | Self::TestsNotPassed { .. }
            | Self::ReviewerRequired { .. }
            | Self::ApprovalRequired { .. }
            | Self::TestsRequired { .. }
            | Self::ExportCheckFailed { .. }
            | Self::VersionUnchanged { .. }
            | Self::Read { .. }
            | Self::Write { .. } => "needs-human",
            _ => "terminal",
        }
    }
}

impl fmt::Display for LifecycleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Name { text, reason } => write!(f, "`{text}` is not a skill name: {reason}"),
            Self::Read { path, source } => {
                write!(f, "{} could not be read: {source}", path.display())
            }
            Self::Write { path, source } => {
                write!(f, "{} could not be written: {source}", path.display())
            }
            Self::Corrupt {
                path,
                line,
                message,
            } => write_corrupt(f, path, *line, message),
            Self::Material { path, message } => {
                write!(f, "{} is not a trust record: {message}", path.display())
            }
            Self::MaterialStale { name, detail } => {
                write!(
                    f,
                    "skill `{name}` no longer matches its trust record: {detail}"
                )
            }
            Self::NoMaterial { name } => {
                write!(f, "skill `{name}` has no trust record")
            }
            Self::NoRecord { name } => {
                write!(f, "skill `{name}` has no lifecycle record")
            }
            Self::NotAdjacent { name, from, to } => write!(
                f,
                "skill `{name}` cannot move from `{from}` to `{to}`; the lifecycle has no such edge"
            ),
            Self::NeedsEvidence { name, to, what } => write!(
                f,
                "skill `{name}` cannot enter `{to}` through `advance`; use {what}"
            ),
            Self::NotActive { name, stage } => {
                write!(f, "skill `{name}` is `{stage}`, not `active`")
            }
            Self::NotReviewed { name, stage } => {
                write!(f, "skill `{name}` is `{stage}`, not `reviewed`")
            }
            Self::Rejected { name, reason } => write!(
                f,
                "skill `{name}` was rejected and is not resurfaced: {reason}"
            ),
            Self::EmptyReason => f.write_str("a reason is required"),
            Self::EmptySignature { field } => write!(f, "a signature's `{field}` is empty"),
            Self::EmptyPeriod => f.write_str("an unused period is at least one day"),
            Self::PeriodOverflow => f.write_str("the unused period is too long to represent"),
            Self::ClockWentBackwards {
                name,
                last_used,
                now,
            } => write!(
                f,
                "skill `{name}` was last used at {last_used}ms, after the current time {now}ms"
            ),
            Self::ElapsedOverflow {
                name,
                last_used,
                now,
            } => write_gap(f, name, *last_used, *now),
            Self::TestsNotPassed { name, status } => {
                write!(
                    f,
                    "skill `{name}` is not tested: the clean room is {status}"
                )
            }
            Self::ReviewerRequired { name } => {
                write!(f, "skill `{name}` needs a reviewer, not a user approval")
            }
            Self::ApprovalRequired { name, target, why } => {
                write!(f, "skill `{name}` cannot be promoted to {target}: {why}")
            }
            Self::TestsRequired { name } => {
                write!(
                    f,
                    "skill `{name}` needs a passing suite for this patch update"
                )
            }
            Self::ExportCheckFailed { name, missing } => write_export(f, name, missing),
            Self::VersionUnchanged { name, version } => write!(
                f,
                "skill `{name}` changed but its version is still `{version}`; bump it before promoting"
            ),
            Self::SupersededByItself { name } => {
                write!(f, "skill `{name}` cannot supersede itself")
            }
            Self::Symlink { path } => write!(
                f,
                "{} is a symbolic link; a skill ships vendored files, not links",
                path.display()
            ),
            Self::Utf8 { path } => {
                write!(f, "{} is not a UTF-8 path", path.display())
            }
        }
    }
}

/// The corruption refusal, kept out of the `Display` match so the match fits
/// the workspace's line budget.
fn write_corrupt(
    f: &mut fmt::Formatter<'_>,
    path: &Path,
    line: usize,
    message: &str,
) -> fmt::Result {
    write!(
        f,
        "{} line {line} is not a lifecycle transition: {message}",
        path.display()
    )
}

/// The export refusal, kept out of the `Display` match for the same reason.
fn write_export(f: &mut fmt::Formatter<'_>, name: &str, missing: &[&str]) -> fmt::Result {
    write!(
        f,
        "skill `{name}` is not exportable: {}",
        missing.join("; ")
    )
}

/// The unrepresentable-gap refusal, kept out of the `Display` match for the
/// same reason.
fn write_gap(f: &mut fmt::Formatter<'_>, name: &str, last_used: i64, now: i64) -> fmt::Result {
    write!(
        f,
        "skill `{name}` has an unrepresentable gap between its last use at {last_used}ms and the \
         current time {now}ms"
    )
}

impl std::error::Error for LifecycleError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Read { source, .. } | Self::Write { source, .. } => Some(source),
            Self::Name { reason, .. } => Some(reason),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use crate::replen_events::{Actor, Timestamp};
    use crate::replen_testkit::TempDir;

    use super::{
        Approval, Cause, CleanRoom, Deprecation, JOURNAL_FORMAT, Lifecycle, LifecycleError,
        PatchUpdate, PromotionPolicy, PromotionRequest, Stage, Target, Untrusted, UnusedFor,
        Verdict,
    };
    use crate::replen_skills::catalog::{Catalog, Layers, skills_dir};
    use crate::replen_skills::manifest::MANIFEST;
    use crate::replen_skills::schema::{Access, Skill, SkillName};
    use crate::replen_skills::trust::Signature;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const AT: Timestamp = Timestamp::from_millis(1_700_000_000_000);
    const DESCRIPTION: &str = "Use when a build fails, so the log is triaged before it is read.";
    const DAY: i64 = 86_400_000;

    fn temp_dir(name: &str) -> TempDir {
        match TempDir::new(name) {
            Ok(directory) => directory,
            Err(error) => panic!("the fixture directory must be creatable: {error}"),
        }
    }

    fn layers(root: &Path) -> Layers {
        Layers::new().with_workspace(root.join(skills_dir()))
    }

    fn reviewer() -> Actor {
        Actor::Model {
            model: String::from("reviewer"),
        }
    }

    fn write_skill(root: &Path, name: &str, version: &str, visibility: &str) -> TestResult {
        let directory = root.join(skills_dir()).join(name);
        fs::create_dir_all(directory.join("docs"))?;
        let manifest = format!(
            "[skill]\n\
             name = \"{name}\"\n\
             version = \"{version}\"\n\
             description = \"{DESCRIPTION}\"\n\
             category = \"build\"\n\
             visibility = \"{visibility}\"\n\
             activation = \"manual\"\n\
             instructions = \"\"\"\n\
             Report the first actionable error.\n\
             \"\"\"\n\
             \n\
             [permissions]\n\
             filesystem = [\"read:docs\"]\n\
             \n\
             [python]\n\
             module = \"tool\"\n\
             pure = false\n"
        );
        fs::write(directory.join(MANIFEST), manifest)?;
        fs::write(
            directory.join("tool.py"),
            "def run(arguments):\n    return arguments\n",
        )?;
        fs::write(directory.join("docs").join("note.txt"), "note\n")?;
        Ok(())
    }

    fn installed(
        root: &Path,
        name: &str,
        version: &str,
        visibility: &str,
    ) -> Result<Skill, Box<dyn std::error::Error>> {
        write_skill(root, name, version, visibility)?;
        let catalog = Catalog::load(&layers(root))?;
        if let Some(skill) = catalog.show(name) {
            return Ok(skill.clone());
        }
        let rejected: Vec<String> = catalog.rejected().iter().map(ToString::to_string).collect();
        Err(format!("`{name}` must be installed; refused: {rejected:?}").into())
    }

    fn reload(root: &Path, name: &str) -> Result<Skill, Box<dyn std::error::Error>> {
        let catalog = Catalog::load(&layers(root))?;
        catalog
            .show(name)
            .cloned()
            .ok_or_else(|| format!("`{name}` must still be installed").into())
    }

    fn reviewed(root: &Path) -> Result<(Lifecycle, Skill), Box<dyn std::error::Error>> {
        let (mut life, skill) = tested(root)?;
        life.review(
            "triage",
            Approval::reviewer(reviewer()),
            None,
            AT,
            Actor::System,
        )?;
        Ok((life, skill))
    }

    fn tested(root: &Path) -> Result<(Lifecycle, Skill), Box<dyn std::error::Error>> {
        let skill = installed(root, "triage", "0.1.0", "internal")?;
        let mut life = Lifecycle::open(root)?;
        life.observe(&skill, AT, Actor::System)?;
        life.advance("triage", Stage::Candidate, AT, Actor::System)?;
        life.advance("triage", Stage::Distilling, AT, Actor::System)?;
        life.advance("triage", Stage::Draft, AT, Actor::System)?;
        life.record_test("triage", CleanRoom::Passed, AT, Actor::System)?;
        Ok((life, skill))
    }

    fn activated(
        root: &Path,
        policy: PromotionPolicy,
    ) -> Result<(Lifecycle, Skill), Box<dyn std::error::Error>> {
        let (mut life, skill) = reviewed(root)?;
        let request = PromotionRequest::new(Target::Project).approved(Approval::User);
        life.promote(&skill, &request, AT, Actor::System)?;
        Ok((life.with_policy(policy), skill))
    }

    fn patch_ready(
        root: &Path,
        policy: PromotionPolicy,
    ) -> Result<(Lifecycle, Skill), Box<dyn std::error::Error>> {
        let (mut life, _) = activated(root, policy)?;
        let path = root.join(skills_dir()).join("triage").join(MANIFEST);
        let text = fs::read_to_string(&path)?;
        assert!(
            text.contains("version = \"0.1.0\""),
            "the fixture must be at 0.1.0"
        );
        fs::write(
            &path,
            text.replace("version = \"0.1.0\"", "version = \"0.2.0\""),
        )?;
        let skill = reload(root, "triage")?;
        life.redraft(&skill, AT, Actor::System)?;
        life.record_test("triage", CleanRoom::Passed, AT, Actor::System)?;
        life.review(
            "triage",
            Approval::reviewer(reviewer()),
            None,
            AT,
            Actor::System,
        )?;
        Ok((life, skill))
    }

    /// A journal row this build can parse, with `from` and `to` chosen by the
    /// caller, so a test can hand the replay a row the appender would never
    /// write.
    fn forged_row(from: Option<&str>, to: &str) -> String {
        let from = from.map_or_else(|| String::from("null"), |stage| format!("\"{stage}\""));
        format!(
            "{{\"actor\":\"system\",\"at\":{at},\"cause\":{{\"kind\":\"step\"}},\
             \"digest\":\"{digest}\",\"from\":{from},\"format\":\"{marker}\",\
             \"name\":\"triage\",\"to\":\"{to}\",\"version\":\"0.1.0\"}}\n",
            at = AT.millis(),
            digest = "0000000000000000000000000000000000000000000000000000000000000000",
            marker = JOURNAL_FORMAT,
        )
    }

    #[test]
    fn lifecycle_states_round_trip_their_wire_form() -> TestResult {
        for stage in Stage::ALL {
            assert_eq!(Stage::parse(stage.as_str()), Some(stage), "{stage}");
        }
        assert_eq!(Stage::parse("promoted"), None);
        assert!(Stage::Active.is_active());
        for stage in Stage::ALL {
            assert_eq!(stage.is_active(), stage == Stage::Active, "{stage}");
        }
        Ok(())
    }

    #[test]
    fn lifecycle_transition_table_has_no_shortcut_to_active() -> TestResult {
        assert!(!Stage::Observed.may_move_to(Stage::Active));
        assert!(!Stage::Draft.may_move_to(Stage::Active));
        assert!(!Stage::Tested.may_move_to(Stage::Active));
        assert!(Stage::Reviewed.may_move_to(Stage::Active));
        assert!(!Stage::Active.may_move_to(Stage::Reviewed));
        assert!(Stage::Active.may_move_to(Stage::Draft));
        assert!(Stage::Active.may_move_to(Stage::Quarantined));
        assert!(Stage::Active.may_move_to(Stage::Deprecated));
        assert!(Stage::Quarantined.may_move_to(Stage::Rejected));
        assert!(!Stage::Quarantined.may_move_to(Stage::Deprecated));
        assert!(Stage::Deprecated.may_move_to(Stage::Observed));
        for next in Stage::ALL {
            if next != Stage::Observed {
                assert!(
                    !Stage::Deprecated.may_move_to(next),
                    "deprecated -> {next} must only be reachable by a new observation"
                );
            }
        }
        assert!(
            !Stage::Deprecated.is_terminal(),
            "a removed name can be observed again"
        );
        assert!(Stage::Rejected.is_terminal());
        for next in Stage::ALL {
            assert!(!Stage::Rejected.may_move_to(next), "rejected -> {next}");
        }
        Ok(())
    }

    #[test]
    fn lifecycle_only_active_skills_appear_in_the_catalog() -> TestResult {
        let fixture = temp_dir("lifecycle-catalog");
        write_skill(fixture.path(), "notes", "0.1.0", "internal")?;
        let (_life, _skill) = activated(fixture.path(), PromotionPolicy::default())?;
        let catalog = Catalog::load(&layers(fixture.path()))?;
        let life = Lifecycle::open(fixture.path())?;
        let visible: Vec<&str> = life
            .catalog(&catalog)
            .into_iter()
            .map(|skill| skill.name().as_str())
            .collect();
        assert_eq!(visible, ["triage"]);
        assert!(catalog.show("notes").is_some());
        assert_eq!(life.stage("notes")?, None);
        Ok(())
    }

    #[test]
    fn lifecycle_first_activation_needs_user_approval() -> TestResult {
        let fixture = temp_dir("lifecycle-first");
        let (mut life, skill) = reviewed(fixture.path())?;
        let refused = PromotionRequest::new(Target::Project)
            .approved(Approval::reviewer(reviewer()))
            .tests_passed();
        let Err(error) = life.promote(&skill, &refused, AT, Actor::System) else {
            return Err("a reviewer cannot make the first activation alone".into());
        };
        assert!(
            matches!(
                error,
                LifecycleError::ApprovalRequired {
                    target: Target::Project,
                    ..
                }
            ),
            "{error}"
        );
        assert_eq!(life.stage("triage")?, Some(Stage::Reviewed));
        let request = PromotionRequest::new(Target::Project).approved(Approval::User);
        assert_eq!(
            life.promote(&skill, &request, AT, Actor::System)?,
            Stage::Active
        );
        let history = life
            .history("triage")?
            .ok_or("triage must have a history")?;
        let last = history
            .transitions()
            .last()
            .ok_or("there must be a promotion row")?;
        assert!(matches!(
            last.cause(),
            Cause::Promoted {
                target: Target::Project,
                approval: Some(Approval::User),
                patch: false,
            }
        ));
        Ok(())
    }

    #[test]
    fn lifecycle_patch_update_outside_policy_needs_user_approval() -> TestResult {
        let fixture = temp_dir("lifecycle-patch-default");
        let (mut life, skill) = patch_ready(fixture.path(), PromotionPolicy::default())?;
        let request = PromotionRequest::new(Target::Project)
            .approved(Approval::reviewer(reviewer()))
            .tests_passed();
        let Err(error) = life.promote(&skill, &request, AT, Actor::System) else {
            return Err("the default policy delegates nothing".into());
        };
        assert!(
            matches!(error, LifecycleError::ApprovalRequired { .. }),
            "{error}"
        );
        assert_eq!(life.stage("triage")?, Some(Stage::Reviewed));
        Ok(())
    }

    #[test]
    fn lifecycle_patch_update_under_policy_needs_tests_and_a_reviewer() -> TestResult {
        let fixture = temp_dir("lifecycle-patch-policy");
        let (mut life, skill) =
            patch_ready(fixture.path(), PromotionPolicy::new(PatchUpdate::Allowed))?;
        let no_reviewer = PromotionRequest::new(Target::Project).tests_passed();
        let Err(error) = life.promote(&skill, &no_reviewer, AT, Actor::System) else {
            return Err("a tested patch still needs a reviewer".into());
        };
        assert!(
            matches!(error, LifecycleError::ReviewerRequired { .. }),
            "{error}"
        );
        let no_tests =
            PromotionRequest::new(Target::Project).approved(Approval::reviewer(reviewer()));
        let Err(error) = life.promote(&skill, &no_tests, AT, Actor::System) else {
            return Err("a reviewed patch still needs a passing suite".into());
        };
        assert!(
            matches!(error, LifecycleError::TestsRequired { .. }),
            "{error}"
        );
        let both = PromotionRequest::new(Target::Project)
            .approved(Approval::reviewer(reviewer()))
            .tests_passed();
        assert_eq!(
            life.promote(&skill, &both, AT, Actor::System)?,
            Stage::Active
        );
        let history = life
            .history("triage")?
            .ok_or("triage must have a history")?;
        assert!(matches!(
            history.transitions().last().map(super::Transition::cause),
            Some(Cause::Promoted { patch: true, .. })
        ));
        Ok(())
    }

    #[test]
    fn lifecycle_active_cannot_be_step_back_to_draft() -> TestResult {
        let fixture = temp_dir("lifecycle-redraft-guard");
        let (mut life, _) = activated(fixture.path(), PromotionPolicy::default())?;
        let Err(error) = life.advance("triage", Stage::Draft, AT, Actor::System) else {
            return Err("an active skill is redrafted, not stepped back".into());
        };
        assert!(
            matches!(error, LifecycleError::NeedsEvidence { .. }),
            "{error}"
        );
        assert_eq!(life.stage("triage")?, Some(Stage::Active));
        Ok(())
    }

    /// A lifecycle whose `triage` is in `stage`, built through the function
    /// that owns each transition, so every state the table names is reachable.
    fn fixture_at(
        root: &Path,
        stage: Stage,
    ) -> Result<(Lifecycle, Skill), Box<dyn std::error::Error>> {
        let skill = installed(root, "triage", "0.1.0", "internal")?;
        let mut life = Lifecycle::open(root)?;
        life.observe(&skill, AT, Actor::System)?;
        if stage == Stage::Observed {
            return Ok((life, skill));
        }
        for next in [Stage::Candidate, Stage::Distilling, Stage::Draft] {
            life.advance("triage", next, AT, Actor::System)?;
            if stage == next {
                return Ok((life, skill));
            }
        }
        if stage == Stage::Rejected {
            life.reject("triage", "the wrapper is two lines", AT, Actor::System)?;
            return Ok((life, skill));
        }
        life.record_test("triage", CleanRoom::Passed, AT, Actor::System)?;
        if stage == Stage::Tested {
            return Ok((life, skill));
        }
        life.review(
            "triage",
            Approval::reviewer(reviewer()),
            None,
            AT,
            Actor::System,
        )?;
        if stage == Stage::Reviewed {
            return Ok((life, skill));
        }
        let request = PromotionRequest::new(Target::Project).approved(Approval::User);
        life.promote(&skill, &request, AT, Actor::System)?;
        if stage == Stage::Active {
            return Ok((life, skill));
        }
        match stage {
            Stage::Quarantined => {
                life.quarantine("triage", "the content changed", AT, Actor::System)?;
            }
            Stage::Deprecated => {
                let successor = SkillName::parse("triage-two")?;
                life.supersede("triage", &successor, AT, Actor::System)?;
            }
            other => return Err(format!("the fixture cannot build `{other}`").into()),
        }
        Ok((life, skill))
    }

    fn refuses_step(life: &mut Lifecycle, from: Stage, to: Stage, what: &str) -> TestResult {
        let Err(error) = life.advance("triage", to, AT, Actor::System) else {
            return Err(format!("`advance` must not reach `{to}` from `{from}`").into());
        };
        let LifecycleError::NeedsEvidence {
            to: refused,
            what: named,
            ..
        } = &error
        else {
            return Err(format!("{from} -> {to} must need evidence, got {error}").into());
        };
        assert_eq!(*refused, to, "{from} -> {to}");
        assert!(
            named.contains(what),
            "{from} -> {to}: `{named}` must name `{what}`"
        );
        assert_eq!(life.stage("triage")?, Some(from), "{from} -> {to}");
        Ok(())
    }

    #[test]
    fn lifecycle_advance_refuses_every_state_that_carries_evidence() -> TestResult {
        let evidence = [
            (Stage::Tested, "`record_test`"),
            (Stage::Reviewed, "`review`"),
            (Stage::Active, "`promote`"),
            (Stage::Rejected, "`reject`"),
            (Stage::Quarantined, "`quarantine`"),
            (Stage::Deprecated, "`deprecate_unused`"),
        ];
        for from in Stage::ALL {
            let fixture = temp_dir(&format!("lifecycle-advance-{from}"));
            let (mut life, _) = fixture_at(fixture.path(), from)?;
            for (to, what) in evidence {
                if from.may_move_to(to) {
                    refuses_step(&mut life, from, to, what)?;
                }
            }
        }
        // `observed` is not an edge from any state, but asking for it is still
        // asking for the evidence `observe` records: the guard answers before
        // the table is consulted.
        let fixture = temp_dir("lifecycle-advance-observed");
        let (mut life, _) = fixture_at(fixture.path(), Stage::Draft)?;
        refuses_step(&mut life, Stage::Draft, Stage::Observed, "`observe`")?;
        Ok(())
    }

    #[test]
    fn lifecycle_redraft_withdraws_the_old_version_from_the_catalog() -> TestResult {
        let fixture = temp_dir("lifecycle-redraft-withdraws");
        let (mut life, skill) = activated(fixture.path(), PromotionPolicy::default())?;
        let catalog = Catalog::load(&layers(fixture.path()))?;
        let docs = skill.directory().join("docs").join("note.txt");
        assert_eq!(
            life.catalog(&catalog).len(),
            1,
            "the active skill is catalogued"
        );
        assert!(life.permits(&skill, &docs, Access::Read));
        let manifest = skill.directory().join(MANIFEST);
        let text = fs::read_to_string(&manifest)?;
        assert!(
            text.contains("version = \"0.1.0\""),
            "the fixture must be at 0.1.0"
        );
        fs::write(
            &manifest,
            text.replace("version = \"0.1.0\"", "version = \"0.2.0\""),
        )?;
        let next = reload(fixture.path(), "triage")?;
        assert_eq!(
            life.redraft(&next, AT, Actor::System)?,
            Stage::Draft,
            "redraft starts the next version"
        );
        let verdict = life.verdict(&next);
        assert!(
            matches!(verdict, Verdict::Untrusted(Untrusted::Stage(Stage::Draft))),
            "{verdict:?}"
        );
        assert!(
            !life.permits(&next, &docs, Access::Read),
            "a draft holds no grant"
        );
        assert!(
            life.catalog(&catalog).is_empty(),
            "only active skills are in the catalog"
        );
        let material = life
            .material("triage")?
            .ok_or("the new version must be hashed")?;
        assert_eq!(material.version(), "0.2.0");
        life = life.with_policy(PromotionPolicy::new(PatchUpdate::Allowed));
        life.record_test("triage", CleanRoom::Passed, AT, Actor::System)?;
        life.review(
            "triage",
            Approval::reviewer(reviewer()),
            None,
            AT,
            Actor::System,
        )?;
        let request = PromotionRequest::new(Target::Project)
            .approved(Approval::reviewer(reviewer()))
            .tests_passed();
        assert_eq!(
            life.promote(&next, &request, AT, Actor::System)?,
            Stage::Active,
            "the new version is a patch update"
        );
        assert_eq!(
            life.catalog(&catalog).len(),
            1,
            "the promoted patch is catalogued again"
        );
        assert!(
            life.permits(&next, &docs, Access::Read),
            "the promoted patch holds its grant again"
        );
        assert!(life.verdict(&next).is_trusted(), "the patch is trusted");
        Ok(())
    }

    #[test]
    fn lifecycle_workspace_and_global_promotion_need_user_approval() -> TestResult {
        for (target, fixture_name) in [
            (Target::Workspace, "lifecycle-workspace-promotion"),
            (Target::Global, "lifecycle-global-promotion"),
        ] {
            let fixture = temp_dir(fixture_name);
            let skill = installed(fixture.path(), "triage", "0.1.0", "internal")?;
            let mut life = Lifecycle::open(fixture.path())?;
            let signature = Signature::new("ed25519", "fluffy-den", "c2lnbmF0dXJl")?;
            observe_to_reviewed(&mut life, &skill, Some(signature))?;
            let by_reviewer =
                PromotionRequest::new(target).approved(Approval::reviewer(reviewer()));
            let Err(error) = life.promote(&skill, &by_reviewer, AT, Actor::System) else {
                return Err(format!("a reviewer alone cannot promote to {target}").into());
            };
            assert!(
                matches!(
                    error,
                    LifecycleError::ApprovalRequired {
                        target: refused, ..
                    } if refused == target
                ),
                "{target}: {error}"
            );
            assert_eq!(life.stage("triage")?, Some(Stage::Reviewed), "{target}");
            let by_user = PromotionRequest::new(target).approved(Approval::User);
            assert_eq!(
                life.promote(&skill, &by_user, AT, Actor::System)?,
                Stage::Active,
                "{target}"
            );
            let history = life
                .history("triage")?
                .ok_or("triage must have a history")?;
            assert!(
                matches!(
                    history.transitions().last().map(super::Transition::cause),
                    Some(Cause::Promoted {
                        target: promoted,
                        ..
                    }) if *promoted == target
                ),
                "{target}"
            );
        }
        Ok(())
    }

    #[test]
    fn lifecycle_public_promotion_without_a_reviewer_is_refused() -> TestResult {
        let fixture = temp_dir("lifecycle-public-no-reviewer");
        let skill = installed(fixture.path(), "triage", "0.1.0", "public")?;
        let mut life = Lifecycle::open(fixture.path())?;
        let signature = Signature::new("ed25519", "fluffy-den", "c2lnbmF0dXJl")?;
        observe_to_reviewed(&mut life, &skill, Some(signature))?;
        for request in [
            PromotionRequest::new(Target::Public),
            PromotionRequest::new(Target::Public).approved(Approval::User),
        ] {
            let Err(error) = life.promote(&skill, &request, AT, Actor::System) else {
                return Err("a public export needs a reviewer, not a user".into());
            };
            assert!(
                matches!(error, LifecycleError::ReviewerRequired { .. }),
                "{error}"
            );
            assert_eq!(life.stage("triage")?, Some(Stage::Reviewed));
        }
        Ok(())
    }

    #[test]
    fn lifecycle_public_promotion_needs_a_reviewer_and_export_checks() -> TestResult {
        let unsigned = temp_dir("lifecycle-public-unsigned");
        let skill = installed(unsigned.path(), "triage", "0.1.0", "public")?;
        let mut life = Lifecycle::open(unsigned.path())?;
        observe_to_reviewed(&mut life, &skill, None)?;
        let request =
            PromotionRequest::new(Target::Public).approved(Approval::reviewer(reviewer()));
        let Err(error) = life.promote(&skill, &request, AT, Actor::System) else {
            return Err("an unsigned export must be refused".into());
        };
        assert!(
            matches!(error, LifecycleError::ExportCheckFailed { .. }),
            "{error}"
        );

        let signed = temp_dir("lifecycle-public-signed");
        let skill = installed(signed.path(), "triage", "0.1.0", "public")?;
        let mut life = Lifecycle::open(signed.path())?;
        let signature = Signature::new("ed25519", "fluffy-den", "c2lnbmF0dXJl")?;
        observe_to_reviewed(&mut life, &skill, Some(signature))?;
        assert_eq!(
            life.promote(&skill, &request, AT, Actor::System)?,
            Stage::Active
        );
        Ok(())
    }

    fn observe_to_reviewed(
        life: &mut Lifecycle,
        skill: &Skill,
        signature: Option<Signature>,
    ) -> TestResult {
        life.observe(skill, AT, Actor::System)?;
        life.advance("triage", Stage::Candidate, AT, Actor::System)?;
        life.advance("triage", Stage::Distilling, AT, Actor::System)?;
        life.advance("triage", Stage::Draft, AT, Actor::System)?;
        life.record_test("triage", CleanRoom::Passed, AT, Actor::System)?;
        life.review(
            "triage",
            Approval::reviewer(reviewer()),
            signature,
            AT,
            Actor::System,
        )?;
        Ok(())
    }

    #[test]
    fn lifecycle_a_rejection_is_durable_and_not_resurfaced() -> TestResult {
        let fixture = temp_dir("lifecycle-rejected");
        let skill = installed(fixture.path(), "triage", "0.1.0", "internal")?;
        let catalog = Catalog::load(&layers(fixture.path()))?;
        let mut life = Lifecycle::open(fixture.path())?;
        life.observe(&skill, AT, Actor::System)?;
        life.reject("triage", "it is a two-line wrapper", AT, Actor::System)?;
        drop(life);

        let mut life = Lifecycle::open(fixture.path())?;
        assert_eq!(life.stage("triage")?, Some(Stage::Rejected));
        let Err(error) = life.observe(&skill, AT, Actor::System) else {
            return Err("a rejected name must not be observed again".into());
        };
        match error {
            LifecycleError::Rejected { reason, .. } => {
                assert!(reason.contains("two-line"), "{reason}");
            }
            other => return Err(format!("expected a rejection, got {other}").into()),
        }
        assert_eq!(life.stage("triage")?, Some(Stage::Rejected));
        assert!(life.catalog(&catalog).is_empty());
        let history = life
            .history("triage")?
            .ok_or("triage must have a history")?;
        assert_eq!(history.rejection(), Some("it is a two-line wrapper"));
        Ok(())
    }

    #[test]
    fn lifecycle_a_changed_file_quarantines_an_active_skill() -> TestResult {
        let fixture = temp_dir("lifecycle-quarantine");
        let (mut life, skill) = activated(fixture.path(), PromotionPolicy::default())?;
        let catalog = Catalog::load(&layers(fixture.path()))?;
        fs::write(
            skill.directory().join("tool.py"),
            "def run(arguments):\n    return 2\n",
        )?;
        let verdict = life.recheck(&skill, AT, Actor::System)?;
        assert!(
            matches!(
                verdict,
                Verdict::Untrusted(Untrusted::Stage(Stage::Quarantined))
            ),
            "{verdict:?}"
        );
        assert_eq!(life.stage("triage")?, Some(Stage::Quarantined));
        assert!(life.catalog(&catalog).is_empty());
        assert!(!life.permits(
            &skill,
            &skill.directory().join("docs").join("note.txt"),
            Access::Read
        ));
        let history = life
            .history("triage")?
            .ok_or("triage must have a history")?;
        assert!(matches!(
            history.transitions().last().map(super::Transition::cause),
            Some(Cause::Quarantined { reason }) if reason.contains("no longer matches")
        ));
        Ok(())
    }

    #[test]
    fn lifecycle_deprecates_a_skill_unused_for_the_period() -> TestResult {
        let fixture = temp_dir("lifecycle-unused");
        let (mut life, _) = activated(fixture.path(), PromotionPolicy::default())?;
        let catalog = Catalog::load(&layers(fixture.path()))?;
        let unused = UnusedFor::days(30)?;
        let short = Timestamp::from_millis(AT.millis() + 29 * DAY);
        assert_eq!(
            life.deprecate_unused("triage", AT, short, unused, Actor::System)?,
            Stage::Active
        );
        let before = life
            .history("triage")?
            .map_or(0, |history| history.transitions().len());
        let due = Timestamp::from_millis(AT.millis() + 30 * DAY);
        assert_eq!(
            life.deprecate_unused("triage", AT, due, unused, Actor::System)?,
            Stage::Deprecated
        );
        let history = life
            .history("triage")?
            .ok_or("triage must have a history")?;
        assert_eq!(history.transitions().len(), before + 1);
        assert!(matches!(
            history.transitions().last().map(super::Transition::cause),
            Some(Cause::Deprecated {
                why: Deprecation::Unused { days: 30, .. }
            })
        ));
        assert!(life.catalog(&catalog).is_empty());
        Ok(())
    }

    #[test]
    fn lifecycle_an_elapsed_period_that_overflows_is_refused() -> TestResult {
        let fixture = temp_dir("lifecycle-elapsed-overflow");
        let (mut life, _) = activated(fixture.path(), PromotionPolicy::default())?;
        let unused = UnusedFor::days(1)?;
        let now = Timestamp::from_millis(i64::MAX);
        let last_used = Timestamp::from_millis(i64::MIN);
        let Err(error) = life.deprecate_unused("triage", last_used, now, unused, Actor::System)
        else {
            return Err("an unrepresentable elapsed time must be refused".into());
        };
        assert!(
            matches!(error, LifecycleError::ElapsedOverflow { .. }),
            "{error}"
        );
        assert_eq!(life.stage("triage")?, Some(Stage::Active));
        Ok(())
    }

    #[test]
    fn lifecycle_supersession_deprecates_and_keeps_history() -> TestResult {
        let fixture = temp_dir("lifecycle-superseded");
        let (mut life, _) = activated(fixture.path(), PromotionPolicy::default())?;
        let successor = SkillName::parse("triage-two")?;
        life.supersede("triage", &successor, AT, Actor::System)?;
        assert_eq!(life.stage("triage")?, Some(Stage::Deprecated));
        let history = life
            .history("triage")?
            .ok_or("triage must have a history")?;
        assert_eq!(history.transitions().len(), 8);
        assert!(matches!(
            history.transitions().last().map(super::Transition::cause),
            Some(Cause::Deprecated {
                why: Deprecation::Superseded { by }
            }) if by.as_str() == "triage-two"
        ));
        let Err(error) = life.supersede("triage", &successor, AT, Actor::System) else {
            return Err("a deprecated skill is not superseded twice".into());
        };
        assert!(matches!(error, LifecycleError::NotActive { .. }), "{error}");
        Ok(())
    }

    #[test]
    fn lifecycle_removal_is_a_deprecation_with_its_cause_recorded() -> TestResult {
        let fixture = temp_dir("lifecycle-removed");
        let (mut life, _) = activated(fixture.path(), PromotionPolicy::default())?;
        let before = life
            .history("triage")?
            .map_or(0, |history| history.transitions().len());
        assert_eq!(life.remove("triage", AT, Actor::User)?, Stage::Deprecated);
        assert_eq!(life.stage("triage")?, Some(Stage::Deprecated));
        let catalog = Catalog::load(&layers(fixture.path()))?;
        assert!(
            life.catalog(&catalog).is_empty(),
            "a deprecated skill leaves the catalog"
        );
        let history = life
            .history("triage")?
            .ok_or("triage must have a history")?;
        assert_eq!(
            history.transitions().len(),
            before + 1,
            "removal adds one line and keeps every earlier one"
        );
        assert!(matches!(
            history.transitions().last().map(super::Transition::cause),
            Some(Cause::Deprecated {
                why: Deprecation::Removed
            })
        ));

        // The cause round-trips through the journal: a reopen reads the same
        // cause, not an approximation of it.
        drop(life);
        let life = Lifecycle::open(fixture.path())?;
        assert_eq!(life.stage("triage")?, Some(Stage::Deprecated));
        let history = life
            .history("triage")?
            .ok_or("triage must have a history")?;
        assert!(matches!(
            history.transitions().last().map(super::Transition::cause),
            Some(Cause::Deprecated {
                why: Deprecation::Removed
            })
        ));
        Ok(())
    }

    #[test]
    fn lifecycle_a_removed_skill_can_be_observed_again() -> TestResult {
        let fixture = temp_dir("lifecycle-revived");
        let (mut life, skill) = activated(fixture.path(), PromotionPolicy::default())?;
        life.remove("triage", AT, Actor::User)?;
        let removed = life
            .history("triage")?
            .map_or(0, |history| history.transitions().len());

        // The same bytes and the same version: a removal frees the name, and the
        // new observation starts a second life rather than reviving the old one.
        assert_eq!(life.observe(&skill, AT, Actor::User)?, Stage::Observed);
        assert_eq!(
            life.history("triage")?
                .map_or(0, |history| history.transitions().len()),
            removed + 1,
            "the old lines stay and the observation is appended"
        );
        life.advance("triage", Stage::Candidate, AT, Actor::User)?;
        life.advance("triage", Stage::Distilling, AT, Actor::User)?;
        life.advance("triage", Stage::Draft, AT, Actor::User)?;
        life.record_test("triage", CleanRoom::Passed, AT, Actor::User)?;
        life.review(
            "triage",
            Approval::reviewer(reviewer()),
            None,
            AT,
            Actor::User,
        )?;
        let request = PromotionRequest::new(Target::Project).approved(Approval::User);
        assert_eq!(
            life.promote(&skill, &request, AT, Actor::User)?,
            Stage::Active,
            "the same version is a first activation in the new life, not a patch"
        );
        let history = life
            .history("triage")?
            .ok_or("triage must have a history")?;
        assert!(matches!(
            history.last_promotion().map(super::Transition::cause),
            Some(Cause::Promoted { patch: false, .. })
        ));
        Ok(())
    }

    #[test]
    fn lifecycle_removal_refuses_a_skill_that_is_not_active() -> TestResult {
        let fixture = temp_dir("lifecycle-remove-not-active");
        let (mut life, _) = tested(fixture.path())?;
        let Err(error) = life.remove("triage", AT, Actor::User) else {
            return Err("a tested skill is not removable".into());
        };
        assert!(matches!(error, LifecycleError::NotActive { .. }), "{error}");

        let unobserved = temp_dir("lifecycle-remove-unknown");
        let mut life = Lifecycle::open(unobserved.path())?;
        let Err(error) = life.remove("triage", AT, Actor::User) else {
            return Err("an unobserved name is not removable".into());
        };
        assert!(matches!(error, LifecycleError::NoRecord { .. }), "{error}");
        Ok(())
    }

    #[test]
    fn lifecycle_journal_round_trips_and_every_transition_is_audited() -> TestResult {
        let fixture = temp_dir("lifecycle-journal");
        let (life, _) = activated(fixture.path(), PromotionPolicy::default())?;
        let count = life
            .history("triage")?
            .map_or(0, |history| history.transitions().len());
        assert_eq!(count, 7);
        let journal = life.journal_path();
        let rows = fs::read_to_string(&journal)?.lines().count();
        assert_eq!(rows, count);
        drop(life);

        let life = Lifecycle::open(fixture.path())?;
        assert_eq!(life.stage("triage")?, Some(Stage::Active));
        let history = life
            .history("triage")?
            .ok_or("triage must have a history")?;
        assert_eq!(history.transitions().len(), count);
        for transition in history.transitions() {
            assert_eq!(transition.at(), AT);
            assert_eq!(transition.actor(), &Actor::System);
            assert_eq!(transition.name().as_str(), "triage");
            assert_eq!(transition.version(), "0.1.0");
        }
        assert!(matches!(
            history.last_promotion().map(super::Transition::cause),
            Some(Cause::Promoted {
                target: Target::Project,
                patch: false,
                ..
            })
        ));
        Ok(())
    }

    #[test]
    fn lifecycle_observe_is_idempotent_for_a_known_name() -> TestResult {
        let fixture = temp_dir("lifecycle-observe-idempotent");
        let skill = installed(fixture.path(), "triage", "0.1.0", "internal")?;
        let mut life = Lifecycle::open(fixture.path())?;
        assert_eq!(
            life.observe(&skill, AT, Actor::System)?,
            Stage::Observed,
            "the first observe records the skill"
        );
        life.advance("triage", Stage::Candidate, AT, Actor::System)?;
        let journal = life.journal_path();
        let before = fs::read_to_string(&journal)?.lines().count();
        assert_eq!(
            life.observe(&skill, AT, Actor::System)?,
            Stage::Candidate,
            "a second observe returns the stage it already knows"
        );
        assert_eq!(
            fs::read_to_string(&journal)?.lines().count(),
            before,
            "a second observe writes no line"
        );
        Ok(())
    }

    #[test]
    fn lifecycle_a_corrupt_journal_is_refused_not_ignored() -> TestResult {
        let fixture = temp_dir("lifecycle-corrupt");
        let skill = installed(fixture.path(), "triage", "0.1.0", "internal")?;
        let mut life = Lifecycle::open(fixture.path())?;
        life.observe(&skill, AT, Actor::System)?;
        let journal = life.journal_path();
        let mut text = fs::read_to_string(&journal)?;
        text.push_str("not a transition\n");
        fs::write(&journal, text)?;
        let Err(error) = Lifecycle::open(fixture.path()) else {
            return Err("a corrupt journal must be refused".into());
        };
        assert!(
            matches!(error, LifecycleError::Corrupt { line: 2, .. }),
            "{error}"
        );
        Ok(())
    }

    #[test]
    fn lifecycle_replay_refuses_a_row_that_does_not_continue_the_state() -> TestResult {
        // A row whose `from` is not the state the journal is at, but whose move
        // the table allows from that state: only the continuity check can
        // refuse it.
        let skipped = temp_dir("lifecycle-replay-continuity");
        let skill = installed(skipped.path(), "triage", "0.1.0", "internal")?;
        let mut life = Lifecycle::open(skipped.path())?;
        life.observe(&skill, AT, Actor::System)?;
        life.advance("triage", Stage::Candidate, AT, Actor::System)?;
        life.advance("triage", Stage::Distilling, AT, Actor::System)?;
        life.advance("triage", Stage::Draft, AT, Actor::System)?;
        life.record_test("triage", CleanRoom::Passed, AT, Actor::System)?;
        let journal = life.journal_path();
        let mut text = fs::read_to_string(&journal)?;
        text.push_str(&forged_row(Some("reviewed"), "reviewed"));
        fs::write(&journal, text)?;
        let Err(error) = Lifecycle::open(skipped.path()) else {
            return Err("a row that claims the wrong predecessor must be refused".into());
        };
        assert!(
            matches!(error, LifecycleError::Corrupt { line: 6, .. }),
            "{error}"
        );

        // A row that continues the state correctly but whose move the table
        // forbids: only the table check can refuse it.
        let forbidden = temp_dir("lifecycle-replay-forbidden");
        let skill = installed(forbidden.path(), "triage", "0.1.0", "internal")?;
        let mut life = Lifecycle::open(forbidden.path())?;
        life.observe(&skill, AT, Actor::System)?;
        let journal = life.journal_path();
        let mut text = fs::read_to_string(&journal)?;
        text.push_str(&forged_row(Some("observed"), "draft"));
        fs::write(&journal, text)?;
        let Err(error) = Lifecycle::open(forbidden.path()) else {
            return Err("a row the table forbids must be refused".into());
        };
        assert!(
            matches!(error, LifecycleError::Corrupt { line: 2, .. }),
            "{error}"
        );

        // The first row must be the observation, not a step into the middle.
        let unobserved = temp_dir("lifecycle-replay-first-row");
        let life = Lifecycle::open(unobserved.path())?;
        let journal = life.journal_path();
        if let Some(parent) = journal.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&journal, forged_row(None, "candidate"))?;
        let Err(error) = Lifecycle::open(unobserved.path()) else {
            return Err("a journal whose first row is not an observation must be refused".into());
        };
        assert!(
            matches!(error, LifecycleError::Corrupt { line: 1, .. }),
            "{error}"
        );
        Ok(())
    }

    #[test]
    fn lifecycle_testing_requires_a_passing_clean_room() -> TestResult {
        let fixture = temp_dir("lifecycle-tested");
        let skill = installed(fixture.path(), "triage", "0.1.0", "internal")?;
        let mut life = Lifecycle::open(fixture.path())?;
        life.observe(&skill, AT, Actor::System)?;
        life.advance("triage", Stage::Candidate, AT, Actor::System)?;
        life.advance("triage", Stage::Distilling, AT, Actor::System)?;
        life.advance("triage", Stage::Draft, AT, Actor::System)?;
        let Err(error) = life.record_test("triage", CleanRoom::NotRun, AT, Actor::System) else {
            return Err("a room that did not run is not a pass".into());
        };
        assert!(
            matches!(error, LifecycleError::TestsNotPassed { .. }),
            "{error}"
        );
        let failed = CleanRoom::Failed {
            refusal: String::from("tool.py: boom"),
        };
        let Err(error) = life.record_test("triage", failed, AT, Actor::System) else {
            return Err("a failed room is not a pass".into());
        };
        assert!(
            matches!(error, LifecycleError::TestsNotPassed { .. }),
            "{error}"
        );
        assert_eq!(life.stage("triage")?, Some(Stage::Draft));
        assert_eq!(
            life.record_test("triage", CleanRoom::Passed, AT, Actor::System)?,
            Stage::Tested
        );
        assert_eq!(
            life.material("triage")?
                .map(|material| material.clean_room().is_passed()),
            Some(true)
        );
        Ok(())
    }

    #[test]
    fn lifecycle_review_requires_a_reviewer() -> TestResult {
        let fixture = temp_dir("lifecycle-reviewed");
        let (mut life, _) = tested(fixture.path())?;
        let Err(error) = life.review("triage", Approval::User, None, AT, Actor::System) else {
            return Err("a user approval is not a review".into());
        };
        assert!(
            matches!(error, LifecycleError::ReviewerRequired { .. }),
            "{error}"
        );
        assert_eq!(life.stage("triage")?, Some(Stage::Tested));
        assert_eq!(
            life.review(
                "triage",
                Approval::reviewer(reviewer()),
                None,
                AT,
                Actor::System
            )?,
            Stage::Reviewed
        );
        Ok(())
    }

    #[test]
    fn lifecycle_promotion_of_a_stale_skill_is_refused() -> TestResult {
        let fixture = temp_dir("lifecycle-stale");
        let (mut life, skill) = reviewed(fixture.path())?;
        fs::write(
            skill.directory().join("tool.py"),
            "def run(arguments):\n    return 3\n",
        )?;
        let request = PromotionRequest::new(Target::Project).approved(Approval::User);
        let Err(error) = life.promote(&skill, &request, AT, Actor::System) else {
            return Err("changed bytes must not promote".into());
        };
        assert!(
            matches!(error, LifecycleError::MaterialStale { .. }),
            "{error}"
        );
        assert_eq!(life.stage("triage")?, Some(Stage::Reviewed));
        Ok(())
    }

    #[test]
    fn untrusted_cannot_read_outside_its_grant() -> TestResult {
        let fixture = temp_dir("lifecycle-untrusted");
        let (mut life, skill) = activated(fixture.path(), PromotionPolicy::default())?;
        let docs = skill.directory().join("docs").join("note.txt");
        assert!(life.permits(&skill, &docs, Access::Read));
        assert!(!life.permits(&skill, &skill.directory().join("tool.py"), Access::Read));
        assert!(!life.permits(&skill, &fixture.path().join("outside.txt"), Access::Read));
        assert!(
            !life.permits(
                &skill,
                &skill
                    .directory()
                    .join("docs")
                    .join("..")
                    .join("..")
                    .join("outside.txt"),
                Access::Read
            )
        );
        assert!(!life.permits(&skill, &docs, Access::Write));
        life.quarantine("triage", "the content changed", AT, Actor::System)?;
        assert!(!life.permits(&skill, &docs, Access::Read));
        Ok(())
    }
}
