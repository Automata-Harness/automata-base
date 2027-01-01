//! One work item, and the small types its fields are made of.
//!
//! [`WorkItem`] is the whole of what the board knows about one piece of work:
//! what it is, what it depends on, what it may touch, how big it is, how risky
//! it is, who does it, which model criteria it needs, what it may cost, and
//! where it currently is. Every field is public, because this type is *data*:
//! it is what a plan export contains, and a plan export is a file a human may
//! hand-edit.
//!
//! # Data, not a gate
//!
//! That is the reason the fields are public and the invariants are not on the
//! setters. A file can say anything, so a type that could only be built
//! coherently would just push the incoherence one step later, to the `toml`
//! parser. Instead:
//!
//! - the *shapes* are types: a [`CommitSha`] is hexadecimal, a [`Glob`] cannot
//!   climb out of the workspace, a [`ModelCriterion`] is one of six names, so a
//!   malformed value is refused while the document is read;
//! - the *coherence* is [`crate::replen_plan::validate()`]'s: whether an `open` item may name
//!   a worktree is a question about the whole item, not about one field, and it
//!   is asked of every write and of every load.
//!
//! Nothing here can be made incoherent by the store, because the store does not
//! write these fields directly: every mutation is a [`crate::replen_plan::Command`] applied
//! by [`crate::replen_plan::Plan::apply`], which validates the result before it keeps it.

use core::fmt;
use core::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::replen_core::{ItemId, PlanId};

use crate::replen_plan::state::{
    Creator, Effort, ItemState, Kind, Outcome, Role, Size, Verdict, vocabulary,
};

/// Why a value does not have the shape its field requires.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ShapeError {
    /// What the value was supposed to be, such as `commit sha`.
    pub kind: &'static str,
    /// The text that was offered.
    pub text: String,
    /// Why it was refused, as a clause: "it is not hexadecimal".
    pub reason: &'static str,
}

impl fmt::Display for ShapeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "`{}` is not a {}: {}", self.text, self.kind, self.reason)
    }
}

impl std::error::Error for ShapeError {}

/// Declare a string newtype that validates its text on the way in.
///
/// Both `parse` and `Deserialize` run `$check`, so a hand-edited plan export is
/// refused at the same place a constructed value is. The point of the type is
/// that a malformed value cannot reach a [`WorkItem`] at all.
macro_rules! text_newtype {
    (
        $(#[$meta:meta])*
        $name:ident,
        kind = $kind:literal,
        check = $check:expr
    ) => {
        $(#[$meta])*
        #[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
        pub struct $name(String);

        impl $name {
            /// Validate and keep the text.
            ///
            /// # Errors
            ///
            /// Returns [`ShapeError`] when the text does not have the shape
            /// this type accepts; the error names the kind and the reason.
            pub fn parse(text: impl Into<String>) -> Result<Self, ShapeError> {
                let text = text.into();
                ($check)(&text).map_err(|reason| ShapeError {
                    kind: $kind,
                    text: text.clone(),
                    reason,
                })?;
                Ok(Self(text))
            }

            /// The text, as it was given.
            #[must_use]
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl FromStr for $name {
            type Err = ShapeError;

            fn from_str(text: &str) -> Result<Self, Self::Err> {
                Self::parse(text)
            }
        }

        impl Serialize for $name {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.collect_str(self)
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(
                deserializer: D,
            ) -> Result<Self, D::Error> {
                let text = String::deserialize(deserializer)?;
                Self::parse(text).map_err(serde::de::Error::custom)
            }
        }
    };
}

/// A relative path with no component that climbs or is empty.
///
/// `wildcards` says whether `*`, `?` and `[` are part of the vocabulary. A
/// scope glob has them; a worktree path does not, because a lane is a
/// directory that exists rather than a pattern that matches.
#[derive(Clone, Copy)]
enum PathVocabulary {
    Glob,
    Plain,
}

fn check_relative_path(text: &str, vocabulary: PathVocabulary) -> Result<(), &'static str> {
    if text.is_empty() {
        return Err("it is empty");
    }
    if text.starts_with('/') {
        return Err("it is absolute");
    }
    if text.contains('\\') {
        return Err("it uses a backslash separator");
    }
    if matches!(vocabulary, PathVocabulary::Plain) && text.contains(['*', '?', '[']) {
        return Err("it names a wildcard");
    }
    for component in text.split('/') {
        if component.is_empty() {
            return Err("it has an empty component");
        }
        if component == "." {
            return Err("it has a `.` component");
        }
        if component == ".." {
            return Err("it climbs out of the workspace");
        }
    }
    Ok(())
}

/// A lower-case slug: letters, digits, and single hyphens between them.
fn check_slug(text: &str) -> Result<(), &'static str> {
    if text.is_empty() {
        return Err("it is empty");
    }
    let mut previous_hyphen = true;
    for byte in text.bytes() {
        match byte {
            b'a'..=b'z' | b'0'..=b'9' => previous_hyphen = false,
            b'-' if previous_hyphen => return Err("it starts with or repeats a hyphen"),
            b'-' => previous_hyphen = true,
            _ => return Err("it uses a character outside [a-z0-9-]"),
        }
    }
    if previous_hyphen {
        return Err("it ends with a hyphen");
    }
    Ok(())
}

text_newtype!(
    /// The glob or prefix an item declares it will touch.
    ///
    /// Relative, `/`-separated, and unable to climb: a scope that names
    /// `crates/../etc` is refused while the plan is read, which is before any
    /// scheduler compares two scopes and long before any tool opens a path.
    /// Whether two scopes collide is the scheduler's question (A6.8); this type
    /// only guarantees that each one is a path inside the workspace.
    Glob,
    kind = "scope glob",
    check = |text: &str| check_relative_path(text, PathVocabulary::Glob)
);

text_newtype!(
    /// A key at most one item in a wave may hold.
    ///
    /// `Cargo.toml` and `Cargo.lock` are the usual pair: two items in the same
    /// wave that both edit the workspace manifest will conflict, and no scope
    /// comparison catches it, because the two scopes are disjoint everywhere
    /// else. A key is a name, not a glob, and it is unique per wave rather than
    /// per plan - two items in different waves may both hold it.
    ExclusiveKey,
    kind = "exclusive key",
    check = |text: &str| {
        if text.is_empty() {
            return Err("it is empty");
        }
        if text.starts_with('/') {
            return Err("it is absolute");
        }
        if text.contains(char::is_whitespace) {
            return Err("it contains whitespace");
        }
        if text.split('/').any(|component| component == "..") {
            return Err("it climbs out of the workspace");
        }
        Ok(())
    }
);

text_newtype!(
    /// A skill, by the name its `SKILL.toml` declares.
    ///
    /// The name, not a [`crate::replen_core::SkillId`]: the on-disk identity of a skill is
    /// `[skill] name`, and the board's own files name skills that way. Whether
    /// the name resolves is the catalog's answer (S5.1), asked through
    /// [`crate::replen_plan::SkillCatalog`]; this type only guarantees the spelling is the
    /// kebab-case one a manifest may carry.
    SkillRef,
    kind = "skill name",
    check = check_slug
);

text_newtype!(
    /// The name a plan exports to: `plans/<name>.toml` under the marker.
    ///
    /// A slug, so the name cannot become a path. `../../etc/passwd` as a plan
    /// name would otherwise be a write outside the workspace dressed as an
    /// export.
    PlanName,
    kind = "plan name",
    check = check_slug
);

text_newtype!(
    /// A git branch a lane runs on.
    BranchName,
    kind = "branch name",
    check = |text: &str| {
        if text.is_empty() {
            return Err("it is empty");
        }
        if text.starts_with('-') {
            return Err("it starts with a hyphen");
        }
        if text.starts_with('/') || text.ends_with('/') {
            return Err("it starts or ends with a slash");
        }
        // git refuses the literal `.lock` suffix; a ref is not a filename, so
        // the rule is case-sensitive and the comparison is on the bytes.
        if text.ends_with('.') || text.as_bytes().ends_with(b".lock") {
            return Err("it ends with a dot or with .lock");
        }
        if text.contains("..") || text.contains("//") || text.contains("@{") {
            return Err("it contains `..`, `//` or `@{`");
        }
        if text.contains(char::is_whitespace) || text.contains(char::is_control) {
            return Err("it contains whitespace or a control character");
        }
        if text.contains(['~', '^', ':', '?', '*', '[', '\\']) {
            return Err("it contains a character git refuses in a ref");
        }
        Ok(())
    }
);

text_newtype!(
    /// The directory a lane holds, relative to the workspace root.
    ///
    /// No wildcard and no climbing, so the value a coordinator hands to
    /// `git worktree remove` names a directory inside the workspace and nothing
    /// else.
    WorktreePath,
    kind = "worktree path",
    check = |text: &str| check_relative_path(text, PathVocabulary::Plain)
);

/// A commit, as the reviewer attested it.
///
/// Seven to forty hexadecimal characters, the range git itself accepts, stored
/// lower-case so two spellings of one commit compare equal. Whether the commit
/// exists, and whether it is a parent of a merge, are questions for the
/// repository (A6.9); this type only guarantees the shape a sha has.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct CommitSha(String);

impl CommitSha {
    /// Validate and keep the sha, lower-cased.
    ///
    /// # Errors
    ///
    /// Returns [`ShapeError`] when the text is shorter than seven characters,
    /// longer than forty, or not entirely hexadecimal.
    pub fn parse(text: impl Into<String>) -> Result<Self, ShapeError> {
        let text = text.into();
        let check = |reason: &'static str| ShapeError {
            kind: "commit sha",
            text: text.clone(),
            reason,
        };
        if text.len() < 7 {
            return Err(check("it is shorter than 7 characters"));
        }
        if text.len() > 40 {
            return Err(check("it is longer than 40 characters"));
        }
        if !text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(check("it is not hexadecimal"));
        }
        Ok(Self(text.to_ascii_lowercase()))
    }

    /// The sha, lower-case.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for CommitSha {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for CommitSha {
    type Err = ShapeError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::parse(text)
    }
}

impl Serialize for CommitSha {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for CommitSha {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::parse(text).map_err(serde::de::Error::custom)
    }
}

vocabulary!(
    /// What an item needs from the model that runs it.
    ///
    /// This is the *shape* of a routing request, not a route. `P1.3` owns the
    /// catalog and the ordered routes per criterion, and it is the crate that
    /// answers "which model, and why"; the plan only declares which criteria
    /// the item cares about, so that a later resolver has something to resolve.
    /// Validating that the list is non-empty and drawn from this vocabulary is
    /// therefore the whole of "model criteria routable" here.
    ModelCriterion,
    kind = "model criterion",
    expected = "role, size, language, context-length, vision or cost-tier",
    {
        /// The role the model plays: implementer or reviewer.
        Role = "role",
        /// The item's size, which bounds the model's context and stamina.
        Size = "size",
        /// The language the item's scope is written in.
        Language = "language",
        /// How much context the item needs in one window.
        ContextLength = "context-length",
        /// Whether the item needs to read images.
        Vision = "vision",
        /// How much a token may cost.
        CostTier = "cost-tier",
    }
);

/// One thing a reviewer asked for.
///
/// A finding is either blocking, which returns the item to `in-progress`, or
/// advisory, which does not. The distinction is a field rather than two types
/// because both travel together in one verdict, and the reviewer that produced
/// them is A6.7.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Finding {
    /// Whether this finding reopens the item.
    pub blocking: bool,
    /// What is wrong, and what would fix it.
    pub text: String,
}

impl Finding {
    /// A finding that must be fixed before the item can close.
    ///
    /// # Errors
    ///
    /// Returns [`ShapeError`] when the text is blank.
    pub fn blocking(text: impl Into<String>) -> Result<Self, ShapeError> {
        Self::validate(Self {
            blocking: true,
            text: text.into(),
        })
    }

    /// A finding that does not block the merge.
    ///
    /// # Errors
    ///
    /// Returns [`ShapeError`] when the text is blank.
    pub fn advisory(text: impl Into<String>) -> Result<Self, ShapeError> {
        Self::validate(Self {
            blocking: false,
            text: text.into(),
        })
    }

    fn validate(finding: Self) -> Result<Self, ShapeError> {
        if finding.text.trim().is_empty() {
            return Err(ShapeError {
                kind: "finding",
                text: finding.text,
                reason: "it is blank",
            });
        }
        Ok(finding)
    }

    /// Whether any finding in a list blocks.
    #[must_use]
    pub fn any_blocking(findings: &[Self]) -> bool {
        findings.iter().any(|finding| finding.blocking)
    }
}

/// The number of attempts an item gets before the orchestrator escalates.
///
/// `pub(crate)` because the tool surface's [`crate::replen_plan::tools::Revision`] states the
/// same default for a draft, and two places saying `3` is two places to forget.
pub(crate) const fn default_max_attempts() -> u32 {
    3
}

/// The kind an item is when the document does not say.
///
/// `implement`, because that is what every item on this board was before the
/// field existed. A required field would have made every lane unvalidatable
/// between the schema change and the migration, and a default that guessed per
/// item would be worse than one that states its own history.
pub(crate) const fn default_kind() -> Kind {
    Kind::Implement
}

/// The roles an item is scheduled for when the document does not say.
///
/// The same pair [`WorkItem::new`] sets, so a hand-written `[[item]]` block and
/// a constructed item mean the same thing. Without this, a document that omitted
/// `roles` would describe an item nobody implements, and the scope and routing
/// checks would silently not apply to it.
pub(crate) fn default_roles() -> Vec<Role> {
    vec![Role::Implementer, Role::Reviewer]
}

/// One work item: what to do, what it touches, and where it currently is.
///
/// The fields fall into three groups, and the split is what the transitions and
/// the validator work from:
///
/// - **Content** - everything the Plan agent owns: title, description,
///   acceptance, dependencies, scope, exclusive keys, size, effort, kind,
///   roles, model criteria, skills, budget reserve, attempt ceiling. Only
///   [`crate::replen_plan::Role::Plan`] and the human change these.
/// - **Position** - the fields a transition writes and nothing else does:
///   `state`, `worktree`, `branch`, `blocked_by`, `verdict`, `outcome`,
///   `commit`, `merge_commit`, `findings`, `attempts`, `superseded_by`. Only
///   the Orchestrator, the coordinator and the human move these. `attempts` is
///   here and `max_attempts` is not, because the count is the ledger a start
///   increments while the ceiling is a declaration about how much rework the
///   item is worth.
/// - **Identity** - `id`, `plan` and `creator`, fixed for the item's life.
///   `creator` is here because it is written once, at creation, and read
///   afterwards by the orchestrator's human gates.
///
/// [`crate::replen_plan::validate()`] checks that the second group agrees with `state`, which
/// is the property that makes a stale field a transition bug made visible
/// rather than a fact the board quietly reports.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkItem {
    /// The item's identity, minted once and never reused.
    pub id: ItemId,
    /// The plan this item belongs to.
    pub plan: PlanId,
    /// Who created the item.
    ///
    /// Set at creation and never revised, because the orchestrator's human gates
    /// are defined in terms of it: withdrawing an item the owner created needs
    /// the owner's answer, and withdrawing one the plan wrote does not.
    ///
    /// **There is no default.** A document that omits it parses with [`None`],
    /// and [`crate::replen_plan::validate()`] refuses an item that never says, because a silent
    /// default would be a human gate that opens itself. The tool surface
    /// ([`crate::replen_plan::tools::Draft`]) takes it as a required argument for the same
    /// reason.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub creator: Option<Creator>,
    /// One line: what the item is.
    pub title: String,
    /// The paragraph that tells an implementer what to do.
    #[serde(default)]
    pub description: String,
    /// The commands that decide whether the item is done.
    ///
    /// Empty until somebody writes one, and an empty list is refused by
    /// [`crate::replen_plan::validate()`]: an item with nothing to run is an item nothing
    /// decides the end of.
    #[serde(default)]
    pub acceptance: Vec<String>,
    /// The items that must close as `done` before this one may start.
    #[serde(default)]
    pub deps: Vec<ItemId>,
    /// The globs this item may touch.
    ///
    /// Empty until somebody writes one, and refused for an implementation item
    /// by [`crate::replen_plan::validate()`]: an implementer with no declared scope has no
    /// brief.
    #[serde(default)]
    pub scope: Vec<Glob>,
    /// The keys at most one item per wave may hold.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclusive: Vec<ExclusiveKey>,
    /// The weight the item contributes to a wave.
    pub size: Size,
    /// The risk, which selects the brief and the scrutiny.
    pub effort: Effort,
    /// What kind of work this is, which selects the brief and the evidence.
    ///
    /// A field rather than a second type, because the kind is orthogonal to the
    /// state: a `fix` and an `implement` move through the same four states, and
    /// the store refuses neither for the other's reasons. What it changes is
    /// what the item must *prove* - a `fix` with no mutation in its evidence is
    /// a fix nobody demonstrated - and who may hold its lane, which is
    /// [`Kind::may_write`].
    #[serde(default = "default_kind")]
    pub kind: Kind,
    /// The roles the item is scheduled for. `Implementer` makes it an
    /// implementation item, which is what requires a scope and model criteria.
    #[serde(default = "default_roles")]
    pub roles: Vec<Role>,
    /// What the model that runs it must satisfy.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub model_criteria: Vec<ModelCriterion>,
    /// The skills the item needs, by name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<SkillRef>,
    /// Work credits declared for the item.
    ///
    /// Signed, not unsigned, so a negative declaration is representable and
    /// therefore refusable. Whether the reservation fits at dispatch time is
    /// the scheduler's question (A6.8) and the budget crate's arithmetic
    /// (P1.4); this field is the plan's declaration and nothing else.
    #[serde(default)]
    pub budget_reserve: i64,
    /// How many times the item has been started.
    ///
    /// The ledger, not the policy: a start increments it, and the orchestrator
    /// owns it. The ceiling below is content.
    #[serde(default)]
    pub attempts: u32,
    /// The ceiling on [`WorkItem::attempts`].
    ///
    /// A declaration about how much rework the item is worth, so the Plan agent
    /// may raise it. Lowering it below the recorded count is refused by
    /// validation rather than silently truncating the history.
    #[serde(default = "default_max_attempts")]
    pub max_attempts: u32,
    /// Where the item is.
    pub state: ItemState,
    /// The lane it holds, while it holds one: in progress, and in review
    /// because a failing review sends the same implementer back to it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<WorktreePath>,
    /// The branch of that lane.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<BranchName>,
    /// Why an open item cannot be dispatched, when whoever knows has said so.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_by: Option<String>,
    /// The reviewer's answer, when it has answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verdict: Option<Verdict>,
    /// How the item closed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<Outcome>,
    /// The frozen commit a review is of.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<CommitSha>,
    /// Where the reviewed commit landed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merge_commit: Option<CommitSha>,
    /// What a failing review asked for.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub findings: Vec<Finding>,
    /// The item that replaced this one, when this one was superseded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub superseded_by: Option<ItemId>,
}

impl WorkItem {
    /// A new item, open, with the fields a plan always states.
    ///
    /// The defaults are the board's own: an item is worked by an implementer
    /// and read by a reviewer, it is medium and medium until estimated, it is an
    /// `implement` until the document says otherwise, and it gets three
    /// attempts. Scope, acceptance, dependencies, skills, model
    /// criteria, the budget reserve and the creator start empty, and
    /// [`crate::replen_plan::validate()`] refuses an implementation item that left the first,
    /// second and sixth empty, and any item that left the creator empty. The
    /// creator is empty here rather than defaulted because a default would be a
    /// human gate that opens itself; [`WorkItem::with_creator`] is how it is
    /// filled in.
    #[must_use]
    pub fn new(id: ItemId, plan: PlanId, title: impl Into<String>) -> Self {
        Self {
            id,
            plan,
            creator: None,
            title: title.into(),
            description: String::new(),
            acceptance: Vec::new(),
            deps: Vec::new(),
            scope: Vec::new(),
            exclusive: Vec::new(),
            size: Size::M,
            effort: Effort::Medium,
            kind: default_kind(),
            roles: vec![Role::Implementer, Role::Reviewer],
            model_criteria: Vec::new(),
            skills: Vec::new(),
            budget_reserve: 0,
            attempts: 0,
            max_attempts: default_max_attempts(),
            state: ItemState::Open,
            worktree: None,
            branch: None,
            blocked_by: None,
            verdict: None,
            outcome: None,
            commit: None,
            merge_commit: None,
            findings: Vec::new(),
            superseded_by: None,
        }
    }

    /// Set who created the item.
    ///
    /// There is deliberately no setter for "no creator": an item that loses its
    /// provenance is an item the human gates cannot read, and the only way to
    /// reach that state is a hand-edited document that validation refuses.
    #[must_use]
    pub const fn with_creator(mut self, creator: Creator) -> Self {
        self.creator = Some(creator);
        self
    }

    /// Set the acceptance list.
    #[must_use]
    pub fn with_acceptance(
        mut self,
        acceptance: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        self.acceptance = acceptance.into_iter().map(Into::into).collect();
        self
    }

    /// Set the scope globs.
    #[must_use]
    pub fn with_scope(mut self, scope: impl IntoIterator<Item = Glob>) -> Self {
        self.scope = scope.into_iter().collect();
        self
    }

    /// Set the dependencies.
    #[must_use]
    pub fn with_deps(mut self, deps: impl IntoIterator<Item = ItemId>) -> Self {
        self.deps = deps.into_iter().collect();
        self
    }

    /// Set the exclusive keys.
    #[must_use]
    pub fn with_exclusive(mut self, keys: impl IntoIterator<Item = ExclusiveKey>) -> Self {
        self.exclusive = keys.into_iter().collect();
        self
    }

    /// Set the skills.
    #[must_use]
    pub fn with_skills(mut self, skills: impl IntoIterator<Item = SkillRef>) -> Self {
        self.skills = skills.into_iter().collect();
        self
    }

    /// Set the model criteria.
    #[must_use]
    pub fn with_criteria(mut self, criteria: impl IntoIterator<Item = ModelCriterion>) -> Self {
        self.model_criteria = criteria.into_iter().collect();
        self
    }

    /// Set the roles the item is scheduled for.
    #[must_use]
    pub fn with_roles(mut self, roles: impl IntoIterator<Item = Role>) -> Self {
        self.roles = roles.into_iter().collect();
        self
    }

    /// Set the size, which also moves the effort floor.
    #[must_use]
    pub const fn with_size(mut self, size: Size) -> Self {
        self.size = size;
        self
    }

    /// Set the effort.
    #[must_use]
    pub const fn with_effort(mut self, effort: Effort) -> Self {
        self.effort = effort;
        self
    }

    /// Set what kind of work the item is.
    #[must_use]
    pub const fn with_kind(mut self, kind: Kind) -> Self {
        self.kind = kind;
        self
    }

    /// Set the declared budget reserve.
    #[must_use]
    pub const fn with_reserve(mut self, reserve: i64) -> Self {
        self.budget_reserve = reserve;
        self
    }

    /// Whether an implementer writes code for this item.
    ///
    /// An implementation item is one whose roles include
    /// [`crate::replen_plan::Role::Implementer`]. That is the flag that requires a scope, a
    /// model criterion and a skill catalogue entry, because those are what an
    /// implementer's brief is built from; an item worked by the coordinator or
    /// the Plan agent alone needs none of them.
    #[must_use]
    pub fn is_implementation(&self) -> bool {
        self.roles.contains(&Role::Implementer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::replen_core::WORKSPACE_MARKER;

    fn id(text: &str) -> ItemId {
        // Every literal below is 26 Crockford base32 characters.
        ItemId::parse(text).unwrap_or_else(|error| panic!("{text} should parse: {error}"))
    }

    #[test]
    fn a_scope_glob_cannot_climb_out_of_the_workspace() {
        assert!(Glob::parse("crates/replen-plan/**").is_ok());
        assert!(Glob::parse("crates/../etc").is_err());
        assert!(Glob::parse("/etc/passwd").is_err());
        assert!(Glob::parse("crates//x").is_err());
        assert!(Glob::parse("").is_err());
    }

    #[test]
    fn a_commit_sha_is_hexadecimal_and_normalised() -> Result<(), ShapeError> {
        let sha = CommitSha::parse("ABCDEF0")?;
        assert_eq!(sha.as_str(), "abcdef0");
        assert!(CommitSha::parse("abc").is_err());
        assert!(CommitSha::parse("nothex!").is_err());
        assert!(CommitSha::parse("a".repeat(41)).is_err());
        Ok(())
    }

    #[test]
    fn a_worktree_path_names_no_wildcard() {
        assert!(WorktreePath::parse(format!("{WORKSPACE_MARKER}/worktrees/A6.2")).is_ok());
        assert!(WorktreePath::parse(format!("{WORKSPACE_MARKER}/worktrees/*")).is_err());
        assert!(WorktreePath::parse("../elsewhere").is_err());
    }

    #[test]
    fn a_skill_name_is_a_slug() {
        assert!(SkillRef::parse("plan-schema").is_ok());
        assert!(SkillRef::parse("Plan_Schema").is_err());
        assert!(SkillRef::parse("-leading").is_err());
        assert!(SkillRef::parse("double--hyphen").is_err());
    }

    #[test]
    fn a_branch_name_obeys_the_ref_rules() {
        assert!(BranchName::parse("ai/dev-A6.2").is_ok());
        assert!(BranchName::parse("-bad").is_err());
        assert!(BranchName::parse("has space").is_err());
        assert!(BranchName::parse("a..b").is_err());
        assert!(BranchName::parse("a:b").is_err());
    }

    #[test]
    fn a_plan_name_cannot_become_a_path() {
        assert!(PlanName::parse("m6").is_ok());
        assert!(PlanName::parse("../../etc/passwd").is_err());
        assert!(PlanName::parse("M6").is_err());
    }

    #[test]
    fn a_finding_says_something() -> Result<(), Box<dyn std::error::Error>> {
        assert!(Finding::blocking("the gate was red").is_ok());
        assert!(Finding::advisory("   ").is_err());
        let findings = [Finding::advisory("nit")?, Finding::blocking("real")?];
        assert!(Finding::any_blocking(&findings));
        Ok(())
    }

    #[test]
    fn an_item_starts_open_and_has_no_lane() {
        let item = WorkItem::new(
            id("item_0000000000000000000000000a"),
            PlanId::parse("plan_0000000000000000000000000a")
                .unwrap_or_else(|error| panic!("plan should parse: {error}")),
            "one thing",
        );
        assert_eq!(item.state, ItemState::Open);
        assert!(item.worktree.is_none());
        assert!(item.is_implementation());
        assert_eq!(item.max_attempts, 3);
    }

    #[test]
    fn a_kind_is_a_closed_vocabulary() {
        // Seven, and no eighth. A kind outside the list is refused by name, the
        // way a size or an effort is: an item whose kind the board does not know
        // is an item whose brief nobody can generate.
        assert_eq!(Kind::ALL.len(), 7);
        for kind in Kind::ALL {
            assert_eq!(Kind::parse(kind.as_str()), Ok(*kind));
        }
        assert!(Kind::parse("refactor").is_err());
        assert!(Kind::parse("Implement").is_err());
        let refused = Kind::parse("refactor").err();
        assert!(
            matches!(&refused, Some(error) if error.expected.contains("audit")),
            "the refusal should name the known kinds: {refused:?}"
        );
    }

    #[test]
    fn an_item_kind_defaults_to_implement_and_only_an_audit_writes_nothing() {
        let item = WorkItem::new(
            id("item_0000000000000000000000000a"),
            PlanId::parse("plan_0000000000000000000000000a")
                .unwrap_or_else(|error| panic!("plan should parse: {error}")),
            "one thing",
        );
        // The default is the board's history: every item was an implementation
        // before the field existed.
        assert_eq!(item.kind, Kind::Implement);
        assert_eq!(item.with_kind(Kind::Fix).kind, Kind::Fix);
        assert!(Kind::Fix.may_write());
        assert!(Kind::Docs.may_write());
        assert!(!Kind::Audit.may_write());
    }
}
