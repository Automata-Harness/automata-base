//! # One vocabulary, and the document that states it
//!
//! `docs/permissions.md` lists the action table, and this enum is that table.
//! The item asked for a closed set; the document had named a different one, so
//! the document was rewritten to the names this enum parses, and both sides are
//! checked by a test that every action round-trips through its own name.
//!
//! The migration from the earlier draft is audited row by row in the document,
//! because two of those rows would widen a permission if copied. Only the two
//! that matter to this module are repeated here:
//!
//! | Documented then | Here now | Why it is not a plain rename |
//! |---|---|---|
//! | `kernel.exec` | **no successor** | it evaluated a REPL cell; `proc.exec` runs any binary |
//! | `git.commit` | `git.write` | `git.write` also covers branch, reset and checkout |
//!
//! The other renames carry the same authority and are safe to follow:
//! `proc.signal` is [`Action::ProcKill`], `skill.invoke` is
//! [`Action::SkillCall`], `secret.use` is [`Action::SecretsRead`], and
//! `plan.mutate` split into [`Action::PlanWrite`] and [`Action::PlanTransition`].
//!
//! # Authority that no rule and no grant can hand to an agent
//!
//! Two flags on an action carry the document's two hardest sentences:
//!
//! - [`Action::human_only`]: a model may propose it and may never perform it,
//!   so the broker refuses it for every non-human principal whatever the rules
//!   say. `plan.write`, `plan.transition` and `item.transition` are the three.
//! - [`Action::needs_human_grant`]: denied unless a human has answered for
//!   exactly that resource. `git.push` is the one, and a rule that denies it
//!   still outranks the grant.
//!
//! Both are properties of the action rather than of a caller, so a new tool
//! cannot acquire either authority by forgetting to ask.

use core::fmt;
use core::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::replen_permissions::decision::Decision;
use crate::replen_permissions::error::PermissionError;
use crate::replen_permissions::resource::ResourceKind;

/// One action in the closed vocabulary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Action {
    /// Read a file.
    FsRead,
    /// List a directory.
    FsList,
    /// Write, append, rename onto, or truncate a file.
    FsWrite,
    /// Replace a region of a file.
    FsEdit,
    /// Unlink or rmdir.
    FsDelete,
    /// Move or rename a file.
    FsMove,
    /// Run a process to completion.
    ProcExec,
    /// Start a long-running process.
    ProcSpawn,
    /// Interrupt or kill a process the harness started.
    ProcKill,
    /// An outbound HTTP request.
    NetHttp,
    /// An outbound request that is not HTTP.
    NetRaw,
    /// Status, log, diff, show.
    GitRead,
    /// Commit, branch, reset or checkout.
    GitWrite,
    /// Push to a remote. Denied unless a human answered for that remote.
    GitPush,
    /// Call an external MCP tool.
    McpCall,
    /// Activate or call a skill.
    SkillCall,
    /// Read the knowledge index.
    KnowledgeRead,
    /// Write the knowledge index.
    KnowledgeWrite,
    /// Ask a keyless paper source, over the network.
    ///
    /// Separate from [`Action::KnowledgeRead`], and the class is the point: the
    /// knowledge index is local, while a research query leaves the machine. It
    /// is [`ActionClass::Network`] rather than [`ActionClass::Read`] so a
    /// workspace opts in, and a refused query degrades the plan instead of
    /// blocking it (`A6.19`).
    ResearchRead,
    /// Read a vault note.
    VaultRead,
    /// Write a vault note.
    VaultWrite,
    /// Read the plan.
    PlanRead,
    /// Propose or apply a plan edit.
    PlanWrite,
    /// Move a plan step between its states.
    PlanTransition,
    /// Spawn a subagent.
    AgentSpawn,
    /// Cancel a running subagent.
    AgentCancel,
    /// Read the budget.
    BudgetRead,
    /// Ask for more budget.
    BudgetRequest,
    /// Resolve a credential.
    SecretsRead,
    /// Restart a kernel.
    KernelRestart,
    /// Run a project gate.
    GateRun,
    /// Call a model provider.
    ModelCall,
    /// Call an addon's tool or render hook.
    AddonInvoke,
    /// Move a work item between its four states.
    ItemTransition,
    /// Invoke a REPL-Tool callable.
    ToolCall,
    /// Invoke a Go plugin capability.
    PluginCall,
    /// Invoke a provider-hosted tool.
    ProviderTool,
}

/// What an action may change, and therefore what it defaults to.
///
/// The default is never "allow because nothing said otherwise". It is a
/// property of the class, so a new action of an existing class inherits a
/// default somebody reasoned about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ActionClass {
    /// Read a resource the harness already owns: `allow`.
    Read,
    /// Change state inside the workspace: `allow`, bounded by containment.
    Mutate,
    /// Reach the network: `deny`.
    Network,
    /// Spend money or resolve a secret: `deny`.
    Spend,
    /// Change state outside this workspace's ownership: `deny`.
    Remote,
    /// Give authority back - cancel work, stop a process: `allow`.
    Release,
}

impl ActionClass {
    /// The decision when no rule matched.
    #[must_use]
    pub const fn default_decision(self) -> Decision {
        match self {
            Self::Read | Self::Release | Self::Mutate => Decision::Allow,
            Self::Network | Self::Spend | Self::Remote => Decision::Deny,
        }
    }

    /// The word an explanation uses.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Mutate => "mutate",
            Self::Network => "network",
            Self::Spend => "spend",
            Self::Remote => "remote",
            Self::Release => "release",
        }
    }
}

impl Action {
    /// Every action, in the order the document's table lists them.
    pub const ALL: [Self; 37] = [
        Self::FsRead,
        Self::FsList,
        Self::FsWrite,
        Self::FsEdit,
        Self::FsDelete,
        Self::FsMove,
        Self::ProcExec,
        Self::ProcSpawn,
        Self::ProcKill,
        Self::NetHttp,
        Self::NetRaw,
        Self::GitRead,
        Self::GitWrite,
        Self::GitPush,
        Self::McpCall,
        Self::SkillCall,
        Self::KnowledgeRead,
        Self::KnowledgeWrite,
        Self::ResearchRead,
        Self::VaultRead,
        Self::VaultWrite,
        Self::PlanRead,
        Self::PlanWrite,
        Self::PlanTransition,
        Self::AgentSpawn,
        Self::AgentCancel,
        Self::BudgetRead,
        Self::BudgetRequest,
        Self::SecretsRead,
        Self::KernelRestart,
        Self::GateRun,
        Self::ModelCall,
        Self::AddonInvoke,
        Self::ItemTransition,
        Self::ToolCall,
        Self::PluginCall,
        Self::ProviderTool,
    ];

    /// The name a rule file, an event and a log line use.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FsRead => "fs.read",
            Self::FsList => "fs.list",
            Self::FsWrite => "fs.write",
            Self::FsEdit => "fs.edit",
            Self::FsDelete => "fs.delete",
            Self::FsMove => "fs.move",
            Self::ProcExec => "proc.exec",
            Self::ProcSpawn => "proc.spawn",
            Self::ProcKill => "proc.kill",
            Self::NetHttp => "net.http",
            Self::NetRaw => "net.raw",
            Self::GitRead => "git.read",
            Self::GitWrite => "git.write",
            Self::GitPush => "git.push",
            Self::McpCall => "mcp.call",
            Self::SkillCall => "skill.call",
            Self::KnowledgeRead => "knowledge.read",
            Self::KnowledgeWrite => "knowledge.write",
            Self::ResearchRead => "research.read",
            Self::VaultRead => "vault.read",
            Self::VaultWrite => "vault.write",
            Self::PlanRead => "plan.read",
            Self::PlanWrite => "plan.write",
            Self::PlanTransition => "plan.transition",
            Self::AgentSpawn => "agent.spawn",
            Self::AgentCancel => "agent.cancel",
            Self::BudgetRead => "budget.read",
            Self::BudgetRequest => "budget.request",
            Self::SecretsRead => "secrets.read",
            Self::KernelRestart => "kernel.restart",
            Self::GateRun => "gate.run",
            Self::ModelCall => "model.call",
            Self::AddonInvoke => "addon.invoke",
            Self::ItemTransition => "item.transition",
            Self::ToolCall => "tool.call",
            Self::PluginCall => "plugin.call",
            Self::ProviderTool => "provider.tool",
        }
    }

    /// Parse one of the thirty-seven names. A name outside the set is a typed
    /// refusal, never a guess.
    ///
    /// # Errors
    ///
    /// Returns [`PermissionError::UnknownAction`] naming `name` when it is not
    /// one of the thirty-seven.
    pub fn parse(name: &str) -> Result<Self, PermissionError> {
        let action = match name {
            "fs.read" => Self::FsRead,
            "fs.list" => Self::FsList,
            "fs.write" => Self::FsWrite,
            "fs.edit" => Self::FsEdit,
            "fs.delete" => Self::FsDelete,
            "fs.move" => Self::FsMove,
            "proc.exec" => Self::ProcExec,
            "proc.spawn" => Self::ProcSpawn,
            "proc.kill" => Self::ProcKill,
            "net.http" => Self::NetHttp,
            "net.raw" => Self::NetRaw,
            "git.read" => Self::GitRead,
            "git.write" => Self::GitWrite,
            "git.push" => Self::GitPush,
            "mcp.call" => Self::McpCall,
            "skill.call" => Self::SkillCall,
            "knowledge.read" => Self::KnowledgeRead,
            "knowledge.write" => Self::KnowledgeWrite,
            "research.read" => Self::ResearchRead,
            "vault.read" => Self::VaultRead,
            "vault.write" => Self::VaultWrite,
            "plan.read" => Self::PlanRead,
            "plan.write" => Self::PlanWrite,
            "plan.transition" => Self::PlanTransition,
            "agent.spawn" => Self::AgentSpawn,
            "agent.cancel" => Self::AgentCancel,
            "budget.read" => Self::BudgetRead,
            "budget.request" => Self::BudgetRequest,
            "secrets.read" => Self::SecretsRead,
            "kernel.restart" => Self::KernelRestart,
            "gate.run" => Self::GateRun,
            "model.call" => Self::ModelCall,
            "addon.invoke" => Self::AddonInvoke,
            "item.transition" => Self::ItemTransition,
            "tool.call" => Self::ToolCall,
            "plugin.call" => Self::PluginCall,
            "provider.tool" => Self::ProviderTool,
            other => {
                return Err(PermissionError::UnknownAction {
                    action: other.to_owned(),
                });
            }
        };
        Ok(action)
    }

    /// What kind of resource this action is checked with.
    #[must_use]
    pub const fn kind(self) -> ResourceKind {
        match self {
            Self::FsRead
            | Self::FsList
            | Self::FsWrite
            | Self::FsEdit
            | Self::FsDelete
            | Self::FsMove
            | Self::GitRead
            | Self::GitWrite => ResourceKind::Path,
            Self::ProcExec | Self::ProcSpawn => ResourceKind::Command,
            Self::NetHttp | Self::NetRaw => ResourceKind::Network,
            Self::McpCall => ResourceKind::Mcp,
            Self::ProcKill
            | Self::GitPush
            | Self::SkillCall
            | Self::KnowledgeRead
            | Self::KnowledgeWrite
            | Self::ResearchRead
            | Self::VaultRead
            | Self::VaultWrite
            | Self::PlanRead
            | Self::PlanWrite
            | Self::PlanTransition
            | Self::AgentSpawn
            | Self::AgentCancel
            | Self::BudgetRead
            | Self::BudgetRequest
            | Self::SecretsRead
            | Self::KernelRestart
            | Self::GateRun
            | Self::ModelCall
            | Self::AddonInvoke
            | Self::ItemTransition
            | Self::ToolCall
            | Self::PluginCall
            | Self::ProviderTool => ResourceKind::Name,
        }
    }

    /// What this action may change, and therefore its default.
    #[must_use]
    pub const fn class(self) -> ActionClass {
        match self {
            Self::FsRead
            | Self::FsList
            | Self::GitRead
            | Self::KnowledgeRead
            | Self::VaultRead
            | Self::PlanRead
            | Self::BudgetRead => ActionClass::Read,
            Self::FsWrite
            | Self::FsEdit
            | Self::FsDelete
            | Self::FsMove
            | Self::ProcExec
            | Self::ProcSpawn
            | Self::ProcKill
            | Self::GitWrite
            | Self::SkillCall
            | Self::KnowledgeWrite
            | Self::VaultWrite
            | Self::AgentSpawn
            | Self::KernelRestart
            | Self::GateRun
            | Self::ToolCall
            | Self::PluginCall => ActionClass::Mutate,
            Self::NetHttp | Self::NetRaw | Self::ResearchRead => ActionClass::Network,
            Self::BudgetRequest | Self::SecretsRead | Self::ModelCall | Self::ProviderTool => {
                ActionClass::Spend
            }
            Self::McpCall
            | Self::GitPush
            | Self::AddonInvoke
            | Self::PlanWrite
            | Self::PlanTransition
            | Self::ItemTransition => ActionClass::Remote,
            Self::AgentCancel => ActionClass::Release,
        }
    }

    /// The decision when no rule matched.
    #[must_use]
    pub const fn default_decision(self) -> Decision {
        self.class().default_decision()
    }

    /// Whether only a human may perform this action.
    ///
    /// `docs/permissions.md`: a model may *propose* a plan edit or an item
    /// transition and may never *perform* one (`ADR-0002`). The broker refuses
    /// these for every non-human principal before it looks at a single rule, so
    /// no policy and no grant can hand the authority over.
    #[must_use]
    pub const fn human_only(self) -> bool {
        matches!(
            self,
            Self::PlanWrite | Self::PlanTransition | Self::ItemTransition
        )
    }

    /// Whether this action is denied until a human answers for that resource.
    ///
    /// `git.push` is the one: "never allowed without an explicit human grant".
    /// The grant replaces the class default; a rule that denies the push still
    /// wins, so a human cannot be talked past a prohibition somebody wrote.
    #[must_use]
    pub fn needs_human_grant(self) -> bool {
        self == Self::GitPush
    }
}

impl fmt::Display for Action {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Action {
    type Err = PermissionError;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        Self::parse(name)
    }
}

impl Serialize for Action {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for Action {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let name = String::deserialize(deserializer)?;
        Self::parse(&name).map_err(<D::Error as serde::de::Error>::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_action_round_trips_through_its_name() {
        assert_eq!(Action::ALL.len(), 37);
        for action in Action::ALL {
            assert_eq!(Action::parse(action.as_str()), Ok(action));
            assert_eq!(action.as_str(), action.as_str().to_ascii_lowercase());
            assert!(action.as_str().contains('.'));
        }
    }

    #[test]
    fn the_documented_authority_flags_are_on_the_documented_actions() {
        let human_only: Vec<&str> = Action::ALL
            .iter()
            .filter(|action| action.human_only())
            .map(|action| action.as_str())
            .collect();
        assert_eq!(
            human_only,
            vec!["plan.write", "plan.transition", "item.transition"]
        );
        let gated: Vec<&str> = Action::ALL
            .iter()
            .filter(|action| action.needs_human_grant())
            .map(|action| action.as_str())
            .collect();
        assert_eq!(gated, vec!["git.push"]);
    }

    #[test]
    fn remote_state_is_denied_by_default() {
        for name in [
            "git.push",
            "item.transition",
            "addon.invoke",
            "plan.write",
            "plan.transition",
            "model.call",
        ] {
            let action = match Action::parse(name) {
                Ok(action) => action,
                Err(error) => panic!("{name} must parse: {error}"),
            };
            assert_eq!(
                action.default_decision(),
                Decision::Deny,
                "{name} must be denied when no rule matched"
            );
        }
        assert_eq!(
            Action::GateRun.default_decision(),
            Decision::Allow,
            "a gate mutates the tree, so it is asked"
        );
        assert_eq!(Action::GitWrite.default_decision(), Decision::Allow);
        assert_eq!(Action::GitRead.default_decision(), Decision::Allow);
    }

    #[test]
    fn the_old_names_the_migration_cannot_safely_map_are_not_aliases() {
        // `kernel.exec` evaluated a sandboxed REPL cell; `proc.exec` runs any
        // binary. If this ever becomes an alias, a migrated policy silently
        // gains process execution, so the absence is asserted rather than
        // assumed.
        assert!(Action::parse("kernel.exec").is_err());
        assert!(Action::parse("git.commit").is_err());
        assert!(Action::parse("proc.signal").is_err());
        assert!(Action::parse("skill.invoke").is_err());
        assert!(Action::parse("secret.use").is_err());
        assert!(Action::parse("plan.mutate").is_err());

        // The renames that do carry the same authority are present.
        assert_eq!(Action::parse("proc.kill"), Ok(Action::ProcKill));
        assert_eq!(Action::parse("skill.call"), Ok(Action::SkillCall));
        assert_eq!(Action::parse("secrets.read"), Ok(Action::SecretsRead));
        assert_eq!(Action::parse("plan.write"), Ok(Action::PlanWrite));
        assert_eq!(Action::parse("plan.transition"), Ok(Action::PlanTransition));
    }

    #[test]
    fn typed_tool_plugin_and_provider_actions_are_present() {
        assert_eq!(Action::parse("tool.call"), Ok(Action::ToolCall));
        assert_eq!(Action::parse("plugin.call"), Ok(Action::PluginCall));
        assert_eq!(Action::parse("provider.tool"), Ok(Action::ProviderTool));
        assert_eq!(Action::ToolCall.as_str(), "tool.call");
        assert_eq!(Action::PluginCall.default_decision(), Decision::Allow);
        assert_eq!(Action::ProviderTool.default_decision(), Decision::Deny);
    }

    #[test]
    fn the_set_is_closed() {
        let error = Action::parse("fs.chmod");
        assert!(matches!(error, Err(PermissionError::UnknownAction { .. })));
        let error = Action::parse("");
        assert!(matches!(error, Err(PermissionError::UnknownAction { .. })));
        assert!(Action::parse("FS.READ").is_err());
    }

    #[test]
    fn no_two_actions_share_a_name() {
        let mut names: Vec<&str> = Action::ALL.iter().map(|action| action.as_str()).collect();
        names.sort_unstable();
        let before = names.len();
        names.dedup();
        assert_eq!(names.len(), before);
    }

    #[test]
    fn the_default_is_safe_for_the_class() {
        for action in Action::ALL {
            let default = action.default_decision();
            match action.class() {
                ActionClass::Read | ActionClass::Release | ActionClass::Mutate => {
                    assert_eq!(default, Decision::Allow);
                }
                ActionClass::Network | ActionClass::Spend | ActionClass::Remote => {
                    assert_eq!(default, Decision::Deny);
                }
            }
        }
    }

    #[test]
    fn spend_network_and_remote_are_denied_by_default() {
        assert_eq!(
            Action::SecretsRead.default_decision(),
            Decision::Deny,
            "a credential is never resolved by default"
        );
        assert_eq!(Action::NetHttp.default_decision(), Decision::Deny);
        assert_eq!(
            Action::ResearchRead.default_decision(),
            Decision::Deny,
            "a research query leaves the machine, so it is network, not read: \
             the workspace opts in and a refusal degrades the plan"
        );
        assert_eq!(Action::McpCall.default_decision(), Decision::Deny);
        assert_eq!(Action::BudgetRequest.default_decision(), Decision::Deny);
    }

    #[test]
    fn an_action_parses_from_its_own_str_impl() {
        let parsed: Result<Action, _> = "plan.transition".parse();
        assert_eq!(parsed, Ok(Action::PlanTransition));
    }
}
