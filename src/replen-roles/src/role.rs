//! The roles, and the authority each one runs under.
//!
//! # Authority is a function of the role id, not a field
//!
//! [`Role::of`] takes a [`RoleId`] and nothing else. What a role may reach is
//! decided by one `match` in `authority_of`, which is a closed table in this
//! file: there is no configuration key, no role file and no field on [`Role`]
//! that a caller can set to widen it. That is the answer to "no role can
//! escalate its own allowlist" - there is no allowlist to edit, only a function
//! to change, and changing it is a diff a reviewer reads.
//!
//! | Role | invocation | writes | asks the user | reads | runs |
//! |---|---|---|---|---|---|
//! | Plan | `Main` | `plan.write` | yes | files, knowledge, vault, plan, research | nothing |
//! | Orchestrator | `Subagent` | `plan.transition`, `item.transition` | yes | knowledge, plan, budget | spawn, cancel, budget request |
//! | Implementer | `Both` | files and git, own worktree | no | files, git, knowledge, plan, budget | processes, gates, skills |
//! | Reviewer | `Both` | **nothing** | no | files, git, knowledge, plan | processes, gates |
//! | Mentor | `Both` | **nothing** | yes | files, git, knowledge, vault, budget | nothing |
//!
//! # Invocation is a third dimension of the declaration
//!
//! Beside what a role may reach (`authority_of`) and what it is told
//! ([`Prompt`]) sits where it may be *invoked* (`invocation_of`): as the
//! session's own agent, as a subagent another agent spawned, or either. It is a
//! closed table for the same reason the authority is one, and a caller reads it
//! from the role ([`Role::invocation`]) rather than matching on the role's name.
//!
//! It is not a preference. A plan agent spawned as a subagent authors a board
//! nobody is reading and has no one to report the plan to, and an orchestrator
//! driven by hand is a person running the CLI. [`Role::as_main_agent`] and
//! [`Role::as_subagent`] refuse both by name, with the reason and the roles that
//! can, and the refusal is the same kind of load failure as a malformed prompt:
//! the harness cannot start that way, so it does not start.
//!
//! # `plan.write` and `item.transition` are proposals, and the broker says so
//!
//! `docs/permissions.md` makes `plan.write`, `plan.transition` and
//! `item.transition` human-only: a model may *compose* one and may never
//! *perform* one, and the broker refuses them for every non-human principal
//! before it reads a rule. A role's grant is the dispatcher's ceiling, so a plan
//! agent holding `plan.write` means "this run may compose a plan edit". Applying
//! it is a human's, and that refusal is the broker's, not this crate's. The two
//! gates are in series, and neither can widen the other.
//!
//! # The reviewer's grant has no write set
//!
//! `authority_of` gives the reviewer an [`Authority::ReadOnly`], which holds a
//! `ReadOnlyGrant`. That type has no write field and no
//! write door, so "the reviewer never writes" is not a rule the reviewer is
//! asked to keep: it is a capability the run does not have. [`Role::admit`]
//! still refuses a write *by name*, because a model asks by name and deserves
//! to be told what it did; that refusal is the explanation, and the absent type
//! is the boundary.

use core::fmt;

use serde::Serialize;
use serde_json::Value;

use crate::replen_roles::capability::{Capability, ReadCapability, RunCapability, WriteCapability};
use crate::replen_roles::error::RoleError;
use crate::replen_roles::grant::{Admitted, Authority, Grant, Refusal, WriteScope};
use crate::replen_roles::prompt::Prompt;
use crate::replen_roles::schema::{OutputSchema, Validated};

/// One of the roles a run can be built for.
///
/// Closed: a sixth is a change to this enum and to every table that matches on
/// it, which is the point. `SPEC.md` section 10 names four of the five, and
/// `A6.18` adds the mentor beside them. It also names the coordinator and the
/// human, and neither is a role a run is built for: the coordinator is the
/// session that dispatches these roles, and a human is the principal the broker
/// answers to.
#[derive(
    Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, serde::Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum RoleId {
    /// Decomposes a milestone into work items and researches.
    Plan,
    /// Implements changes with full tools.
    Implementer,
}

impl RoleId {
    /// Every role, in declaration order: the four `SPEC.md` section 10 roles,
    /// then the mentor `A6.18` adds.
    pub const ALL: [Self; 2] = [Self::Plan, Self::Implementer];

    /// The name a run record and a refusal use.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Plan => "plan",
            Self::Implementer => "implementer",
        }
    }

    /// Read a role id from its name.
    ///
    /// # Errors
    ///
    /// [`RoleError::UnknownRole`] when no role carries that name.
    pub fn parse(name: &str) -> Result<Self, RoleError> {
        match name {
            "plan" => Ok(Self::Plan),
            "implementer" => Ok(Self::Implementer),
            other => Err(RoleError::UnknownRole {
                found: other.to_owned(),
            }),
        }
    }

    /// The roles that may be invoked at `site`, in `SPEC.md` order.
    ///
    /// This is what a refusal names: a caller that asked for the wrong kind of
    /// role is told which ones are the right kind, rather than being left to
    /// read the table.
    #[must_use]
    pub fn eligible(site: Invocation) -> Vec<Self> {
        Self::ALL
            .into_iter()
            .filter(|id| invocation_of(*id).allows(site))
            .collect()
    }
}

impl fmt::Display for RoleId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Where a role may be invoked.
///
/// A type rather than a flag, because the two sites are not interchangeable and
/// neither is a default: a role declared [`Invocation::Subagent`] has nobody to
/// talk to when it is made the session, and a role declared [`Invocation::Main`]
/// has nobody to report to when it is spawned as a delegate.
///
/// | Role | `Invocation` | Why |
/// |---|---|---|
/// | Implementer | `Both` | A person may say "implement this" directly, or a coordinator may dispatch one against an item. Both are real. |
/// | Reviewer | `Both` | A person may ask "review what you just did"; a coordinator dispatches one against a frozen commit. |
/// | Mentor | `Both` | A person may say "explain this crate"; a coordinator may dispatch one to explain a diff. Both are a conversation. |
/// | Plan | `Main` | Its job is to author a board. A subagent authoring a board nobody reads is a waste, and a plan agent cannot report to a coordinator because its output is the plan itself. |
/// | Orchestrator | `Subagent` | It decides transitions against a board. A person driving it by hand is just running the CLI. |
/// | Coordinator | `Main`, and not a [`RoleId`] | It merges and schedules: it *is* the session, so its invocation is `Main` by construction and there is no run built for it to declare one on. |
///
/// The plan row is the one the item this table comes from exists for: **the
/// plan agent is one way to start, not the way.** A session whose main agent is
/// the implementer never loads the plan prompt and never has a work item, and
/// [`Session::of`](crate::replen_roles::Session::of) is how that session is built.
#[derive(
    Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, serde::Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum Invocation {
    /// The session's own agent: a person talks to it.
    Main,
    /// Only ever spawned by another agent, with a brief.
    Subagent,
    /// Either.
    Both,
}

impl Invocation {
    /// Every mode, in the order the enum declares them.
    pub const ALL: [Self; 3] = [Self::Main, Self::Subagent, Self::Both];

    /// The word a run record and a refusal use.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Main => "main",
            Self::Subagent => "subagent",
            Self::Both => "both",
        }
    }

    /// Whether a role declaring `self` may be invoked at `site`.
    ///
    /// `site` is a site and never `Both`: a caller asks "may this role be the
    /// session's agent", not "may it be both", so `Main.allows(Both)` is
    /// `false`. A [`Invocation::Both`] role allows either site.
    #[must_use]
    pub const fn allows(self, site: Self) -> bool {
        match self {
            Self::Both => true,
            Self::Main => matches!(site, Self::Main),
            Self::Subagent => matches!(site, Self::Subagent),
        }
    }

    /// How a refusal names the site that was asked for.
    #[must_use]
    pub const fn site(self) -> &'static str {
        match self {
            Self::Main => "the session's agent",
            Self::Subagent => "a subagent",
            Self::Both => "either site",
        }
    }

    /// How a refusal names the mode the role declares.
    #[must_use]
    pub const fn mode(self) -> &'static str {
        match self {
            Self::Main => "main-agent-only",
            Self::Subagent => "subagent-only",
            Self::Both => "both",
        }
    }

    /// Why the mode exists, in the refusal's words.
    #[must_use]
    pub const fn reason(self) -> &'static str {
        match self {
            Self::Main => "it is the session a person talks to and has nobody to report to",
            Self::Subagent => {
                "it is spawned by another agent with a brief and has nobody to talk to"
            }
            Self::Both => "either site is real for it",
        }
    }
}

impl fmt::Display for Invocation {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// One role: its prompt, its grant, its output contract, where it may be
/// invoked, and whether it may ask.
///
/// Built by [`Role::of`], which takes only a [`RoleId`]: there is no setter and
/// no public field, so a built role cannot be widened after the fact - and it
/// cannot change its own invocation either, for the same reason it cannot widen
/// its own allowlist.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Role {
    id: RoleId,
    prompt: Prompt,
    authority: Authority,
    output: OutputSchema,
    invocation: Invocation,
    asks_user: bool,
}

impl Role {
    /// Build the role `id` runs under.
    ///
    /// # Errors
    ///
    /// [`RoleError`] when the role's prompt file is malformed or its output
    /// schema uses a keyword this crate does not implement. Both are defects in
    /// this crate's own definitions, which is why they are load failures rather
    /// than something a run works around.
    pub fn of(id: RoleId) -> Result<Self, RoleError> {
        let (authority, asks_user) = authority_of(id);
        Ok(Self {
            id,
            prompt: Prompt::of(id)?,
            authority,
            output: OutputSchema::parse(id, output_schema(id))?,
            invocation: invocation_of(id),
            asks_user,
        })
    }

    /// Every role, built.
    ///
    /// # Errors
    ///
    /// The first [`RoleError`] from [`Role::of`].
    pub fn all() -> Result<Vec<Self>, RoleError> {
        RoleId::ALL.iter().copied().map(Self::of).collect()
    }

    /// Which role this is.
    #[must_use]
    pub const fn id(&self) -> RoleId {
        self.id
    }

    /// The prompt the run is given, with the version and fingerprint a run
    /// record keeps.
    #[must_use]
    pub const fn prompt(&self) -> &Prompt {
        &self.prompt
    }

    /// What the run may reach.
    #[must_use]
    pub const fn authority(&self) -> &Authority {
        &self.authority
    }

    /// Whether the role may put a question to the user as a worker.
    ///
    /// An implementer and a reviewer may not: they report, and the coordinator
    /// decides what becomes a question. A role that could ask would be a run
    /// that can block on a person who is not watching.
    #[must_use]
    pub const fn asks_user(&self) -> bool {
        self.asks_user
    }

    /// Whether the role may put a blocking question to the user at `site`.
    ///
    /// The session's own agent talks to a person, so both role kinds may ask
    /// there; a subagent has nobody to talk to and may not. This is kept apart
    /// from [`Role::asks_user`] because the worker report contract still pins
    /// the implementer to reporting questions rather than blocking on them.
    #[must_use]
    pub const fn asks_user_at(&self, site: Invocation) -> bool {
        matches!(site, Invocation::Main)
    }

    /// Where this role may be invoked.
    ///
    /// Read from the declaration, never matched on the role's name: a dispatcher
    /// asks the role and is told, so adding a role is one table entry and no
    /// caller learns its name.
    #[must_use]
    pub const fn invocation(&self) -> Invocation {
        self.invocation
    }

    /// This role as the session's own agent.
    ///
    /// The returned [`MainAgent`] is the proof that the question was asked and
    /// answered; it is the only way to obtain one, so a session cannot be built
    /// around a role whose declaration says it is only ever spawned.
    ///
    /// # Errors
    ///
    /// [`RoleError::WrongInvocation`] when the role is [`Invocation::Subagent`]
    /// only. The refusal names the role, why it cannot be a session, and the
    /// roles that can.
    pub fn as_main_agent(self) -> Result<MainAgent, RoleError> {
        self.check_invocation(Invocation::Main)?;
        Ok(MainAgent { role: self })
    }

    /// This role as a subagent another agent spawned.
    ///
    /// The reverse gate of [`Role::as_main_agent`], and it exists for the same
    /// reason: a plan agent inside a delegate has no one to talk to.
    ///
    /// # Errors
    ///
    /// [`RoleError::WrongInvocation`] when the role is [`Invocation::Main`] only.
    pub fn as_subagent(self) -> Result<Subagent, RoleError> {
        self.check_invocation(Invocation::Subagent)?;
        Ok(Subagent { role: self })
    }

    /// Whether the declaration allows this role at `site`, and the refusal when
    /// it does not.
    ///
    /// The one place the question is answered. It reads the field and the table
    /// and never the id, so a role's name is not a dispatch key anywhere.
    fn check_invocation(&self, site: Invocation) -> Result<(), RoleError> {
        if self.invocation.allows(site) {
            return Ok(());
        }
        Err(RoleError::WrongInvocation {
            role: self.id,
            declared: self.invocation,
            wanted: site,
            eligible: RoleId::eligible(site),
        })
    }

    /// The role's output schema, as data.
    ///
    /// This is the contract a report is checked against, not the door a report
    /// is admitted through. [`OutputSchema::validate`] walks the schema and
    /// mints a [`Validated`] from what the schema can state; the mentor's
    /// schema states shape only, and admits an empty `claims` array and a
    /// blank cannot-tell note. [`Role::validate_output`](Self::validate_output)
    /// runs the typed reader after that walk and is the whole door for a
    /// mentor answer. A consumer admitting a report calls `validate_output`;
    /// this accessor is for a run record, a test, or a reader of the contract.
    #[must_use]
    pub const fn output(&self) -> &OutputSchema {
        &self.output
    }

    /// The one door a call comes through: a name in, a proof out.
    ///
    /// # Errors
    ///
    /// [`Refusal`] for a name no capability carries, for a capability this role
    /// was not granted, and - the reviewer's case - for any write at all.
    pub fn admit(&self, name: &str) -> Result<Admitted, Refusal> {
        match Capability::parse(name)? {
            Capability::Read(capability) => {
                self.authority
                    .reads()
                    .read(&capability)
                    .ok_or(Refusal::NotGranted {
                        capability: Capability::Read(capability),
                    })
            }
            Capability::Run(capability) => {
                self.authority
                    .reads()
                    .run(&capability)
                    .ok_or(Refusal::NotGranted {
                        capability: Capability::Run(capability),
                    })
            }
            Capability::Write(capability) => match &self.authority {
                Authority::ReadOnly(_) => Err(Refusal::ReadOnly { capability }),
                Authority::Writing(grant) => grant.write(&capability),
            },
        }
    }

    /// Check a report against this role's whole output contract.
    ///
    /// This is the door a report is admitted through. [`Role::output`] exposes
    /// the schema as data, and [`OutputSchema::validate`] walks its shape; for
    /// the mentor that walk is shape only, because the JSON subset cannot
    /// state that a claims answer carries at least one claim or that a
    /// cannot-tell note is not blank. The mentor's answer is checked twice, and
    /// the two checks are one contract: the walk checks the shape, and
    /// `crate::replen_roles::mentor::Explanation::from_json` checks what the schema cannot
    /// state. The typed reader is the only copy of those rules; running it here
    /// keeps the role door and the wire reader refusing the same values.
    ///
    /// A consumer that applies a report takes the [`Validated`] from this
    /// method, not from the schema walk alone: for the mentor the walk accepts
    /// an empty answer the reader refuses.
    ///
    /// # Errors
    ///
    /// [`crate::replen_roles::SchemaError`] naming the path of the first value that does not
    /// match.
    pub fn validate_output(
        &self,
        report: &Value,
    ) -> Result<Validated, crate::replen_roles::SchemaError> {
        self.output.validate(report)
    }

    /// What a run records about the role it ran under.
    ///
    /// `SPEC.md` section 10 and `ADR-0003` rule 2 ask for the prompt version and
    /// its hash in every run, so a replay can say which prompt produced the
    /// answer and a diff can say whether the prompt changed.
    #[must_use]
    pub fn record(&self) -> RoleRecord {
        RoleRecord {
            role: self.id,
            prompt_file: self.prompt.file(),
            prompt_version: self.prompt.version(),
            prompt_hash: self.prompt.hash(),
            invocation: self.invocation,
            write_scope: self.authority.write_scope(),
            can_ask_user: self.asks_user,
        }
    }
}

/// What a run records about the role it ran under.
#[derive(Clone, PartialEq, Eq, Debug, Serialize)]
pub struct RoleRecord {
    /// Which role.
    pub role: RoleId,
    /// The prompt file, relative to the repository root.
    pub prompt_file: &'static str,
    /// The version the prompt file declares.
    pub prompt_version: u32,
    /// The fingerprint of the prompt's bytes.
    pub prompt_hash: String,
    /// Where the role may be invoked, which is what a replay needs to know to
    /// rebuild the same run.
    pub invocation: Invocation,
    /// How far the role's writes reach, or `None` when it may not write.
    pub write_scope: Option<WriteScope>,
    /// Whether the role may put a question to the user.
    pub can_ask_user: bool,
}

/// A role checked for the session's own agent.
///
/// Minted by [`Role::as_main_agent`] and nowhere else: the field is private and
/// there is no constructor, so a caller holding one has a role whose declaration
/// allows a person to talk to it. [`Session::of`](crate::replen_roles::Session::of) is the
/// consumer.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct MainAgent {
    role: Role,
}

impl MainAgent {
    /// The role, with its authority and prompt unchanged.
    #[must_use]
    pub const fn role(&self) -> &Role {
        &self.role
    }

    /// What this session may reach, which is the role's authority unchanged.
    ///
    /// # Errors
    ///
    /// [`Refusal`] exactly as [`Role::admit`] returns it.
    pub fn admit(&self, name: &str) -> Result<Admitted, Refusal> {
        self.role.admit(name)
    }
}

/// A role checked for a subagent slot.
///
/// Minted by [`Role::as_subagent`] and nowhere else. The delegate runtime
/// (`A6.5`) is the consumer: it takes one of these instead of a [`RoleId`], so
/// "the plan agent was spawned as a delegate" is not a mistake it can make.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Subagent {
    role: Role,
}

impl Subagent {
    /// The role, with its authority and prompt unchanged.
    #[must_use]
    pub const fn role(&self) -> &Role {
        &self.role
    }
}

/// The one table that decides where a role may be invoked.
///
/// Closed, and it takes only the id, exactly like [`authority_of`]. It sits
/// beside the authority and the prompt because it is the third thing a role
/// declares, and a sixth role cannot be added without deciding all three.
///
/// The plan row is the user's ask made structural: the plan agent is one way to
/// start a session, not the way.
const fn invocation_of(id: RoleId) -> Invocation {
    match id {
        RoleId::Plan => Invocation::Main,
        RoleId::Implementer => Invocation::Both,
    }
}

/// The one table that decides what a role may reach.
///
/// Closed, and it takes only the id. A role that is not in this match does not
/// exist, so a sixth role cannot be added without deciding its authority here.
fn authority_of(id: RoleId) -> (Authority, bool) {
    match id {
        RoleId::Plan => (
            Authority::Writing(Grant::new(
                WriteScope::PlanContent,
                [
                    ReadCapability::FsRead,
                    ReadCapability::FsList,
                    ReadCapability::GitRead,
                    ReadCapability::KnowledgeRead,
                    ReadCapability::VaultRead,
                    ReadCapability::PlanRead,
                    ReadCapability::Research,
                ],
                [],
                [WriteCapability::PlanWrite],
            )),
            true,
        ),
        // The implementer works in its own worktree and nowhere else.
        RoleId::Implementer => (
            Authority::Writing(Grant::new(
                WriteScope::OwnWorktree,
                [
                    ReadCapability::FsRead,
                    ReadCapability::FsList,
                    ReadCapability::GitRead,
                    ReadCapability::KnowledgeRead,
                    ReadCapability::PlanRead,
                    ReadCapability::BudgetRead,
                ],
                [
                    RunCapability::ProcExec,
                    RunCapability::GateRun,
                    RunCapability::SkillCall,
                    RunCapability::AgentSpawn,
                ],
                [
                    WriteCapability::FsWrite,
                    WriteCapability::FsEdit,
                    WriteCapability::FsDelete,
                    WriteCapability::FsMove,
                    WriteCapability::GitWrite,
                ],
            )),
            false,
        ),
    }
}

/// The kinds a plan step may declare, which are the board's own kinds.
///
/// A step that omits `kind` is an `implement`. The plan's schema and its
/// validator read this one list, so a kind added to one cannot drift from the
/// other. `epic` is the only kind that may carry weight above 1; its children
/// carry the slices, and a child always weighs 1.
pub const PLAN_KINDS: [&str; 8] = [
    "implement",
    "fix",
    "test",
    "docs",
    "audit",
    "conflict",
    "migrate",
    "epic",
];

/// The output contract of each role, as JSON Schema.
///
/// The subset this crate enforces is stated in [`crate::replen_roles::schema`]; every keyword
/// used here is in it, and a keyword added here that is not is a load failure
/// with the keyword named.
fn output_schema(id: RoleId) -> Value {
    match id {
        RoleId::Plan => plan_schema(),
        RoleId::Implementer => implementer_schema(),
    }
}

fn plan_schema() -> Value {
    serde_json::json!({
        "type": "object",
        "properties": {
            "steps": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "title": {
                            "type": "string",
                            "description": "the step's identity; a child's `parent` names this title"
                        },
                        "weight": { "type": "integer", "minimum": 1 },
                        "kind": {
                            "enum": PLAN_KINDS,
                            "description": "one of the board's kinds; omitted means `implement`"
                        },
                        "parent": {
                            "type": "string",
                            "description": "the title of the epic step this step is a child of"
                        },
                        "deps": { "type": "array", "items": { "type": "string" } }
                    },
                    "required": ["title", "weight"],
                    "additionalProperties": false
                }
            },
            "notes": { "type": "string" },
            "research": crate::replen_roles::research::schema()
        },
        "required": ["steps", "notes", "research"],
        "additionalProperties": false
    })
}

fn implementer_schema() -> Value {
    serde_json::json!({
        "type": "object",
        "properties": {
            "outcome": { "enum": ["in-review", "blocked"] },
            "commit": { "type": "string" },
            "summary": { "type": "string" },
            "files": { "type": "array", "items": { "type": "string" } },
            "evidence": {
                "type": "array",
                "items": {
                    "anyOf": [
                        {
                            "type": "object",
                            "properties": {
                                "cmd": { "type": "string" },
                                "exit": { "type": "integer" }
                            },
                            "required": ["cmd", "exit"],
                            "additionalProperties": false
                        },
                        {
                            "type": "object",
                            "properties": { "artifact": { "type": "string" } },
                            "required": ["artifact"],
                            "additionalProperties": false
                        }
                    ]
                }
            },
            "deviations": { "type": "array", "items": { "type": "string" } },
            "suggestions": { "type": "array", "items": { "type": "string" } },
            "questions": { "type": "array", "items": { "type": "string" } }
        },
        "required": [
            "outcome", "commit", "summary", "files", "evidence",
            "deviations", "suggestions", "questions"
        ],
        "additionalProperties": false
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{Invocation, Role, RoleId};
    use crate::replen_roles::capability::{Capability, WriteCapability};
    use crate::replen_roles::grant::WriteScope;

    type Fallible = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn only_plan_and_build_are_roles() -> Fallible {
        let ids: Vec<RoleId> = Role::all()?.iter().map(Role::id).collect();
        assert_eq!(ids, vec![RoleId::Plan, RoleId::Implementer]);
        for name in ["orchestrator", "reviewer", "mentor"] {
            assert!(RoleId::parse(name).is_err(), "{name} was accepted");
        }
        Ok(())
    }

    #[test]
    fn a_plan_agent_cannot_edit_code() -> Fallible {
        let plan = Role::of(RoleId::Plan)?;
        for name in [
            "fs.write",
            "fs.edit",
            "git.write",
            "proc.exec",
            "gate.run",
            "skill.call",
            "agent.spawn",
        ] {
            assert!(
                plan.admit(name).is_err(),
                "the plan agent accepted `{name}`"
            );
        }
        for name in [
            "fs.read",
            "fs.list",
            "git.read",
            "plan.write",
            "knowledge.read",
            "vault.read",
            "plan.read",
            "research.read",
        ] {
            assert!(plan.admit(name).is_ok(), "the plan agent refused `{name}`");
        }
        Ok(())
    }

    #[test]
    fn the_session_agent_may_ask_and_a_subagent_may_not() -> Fallible {
        let build = Role::of(RoleId::Implementer)?;
        assert!(
            !build.asks_user(),
            "the worker contract keeps the implementer silent"
        );
        assert!(build.asks_user_at(Invocation::Main));
        assert!(!build.asks_user_at(Invocation::Subagent));
        let plan = Role::of(RoleId::Plan)?;
        assert!(plan.asks_user());
        assert!(plan.asks_user_at(Invocation::Main));
        assert!(!plan.asks_user_at(Invocation::Subagent));
        Ok(())
    }

    #[test]
    fn build_writes_only_in_its_worktree() -> Fallible {
        let build = Role::of(RoleId::Implementer)?;
        assert_eq!(
            build.authority().write_scope(),
            Some(WriteScope::OwnWorktree)
        );
        assert!(build.admit(WriteCapability::FsWrite.name()).is_ok());
        assert!(build.admit("fs.chmod").is_err());
        Ok(())
    }

    #[test]
    fn every_role_allowlists_exactly_what_it_was_granted() -> Fallible {
        for role in Role::all()? {
            let reads = role.authority().reads();
            let mut granted: Vec<Capability> = Vec::new();
            granted.extend(reads.reads().iter().map(|c| Capability::Read(*c)));
            granted.extend(reads.runs().iter().map(|c| Capability::Run(*c)));
            if let crate::replen_roles::grant::Authority::Writing(grant) = role.authority() {
                granted.extend(grant.writes().iter().map(|c| Capability::Write(*c)));
            }
            for capability in Capability::all() {
                assert_eq!(
                    role.admit(capability.name()).is_ok(),
                    granted.contains(&capability),
                    "{} on {}",
                    role.id(),
                    capability
                );
            }
        }
        Ok(())
    }

    #[test]
    fn schemas_reject_empty_and_accept_valid_reports() -> Fallible {
        let plan = json!({"steps": [{"title": "a", "weight": 1}], "notes": "n", "research": {"searches": [], "findings": [], "gaps": [], "skipped": "no time"}});
        Role::of(RoleId::Plan)?.validate_output(&plan)?;
        let build = json!({
            "outcome": "in-review", "commit": "abc", "summary": "s", "files": [],
            "evidence": [{"cmd": "true", "exit": 0}], "deviations": [], "suggestions": [], "questions": []
        });
        Role::of(RoleId::Implementer)?.validate_output(&build)?;
        assert!(Role::of(RoleId::Plan)?.validate_output(&json!({})).is_err());
        assert!(
            Role::of(RoleId::Implementer)?
                .validate_output(&json!({}))
                .is_err()
        );
        Ok(())
    }
}
