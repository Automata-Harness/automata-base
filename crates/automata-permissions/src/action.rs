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

use crate::decision::Decision;
use crate::error::PermissionError;
use crate::resource::ResourceKind;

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
    /// Change state inside the workspace: `ask`.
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
    pub fn default_decision(self) -> Decision {
        match self {
            ActionClass::Read | ActionClass::Release => Decision::Allow,
            ActionClass::Mutate => Decision::Ask,
            ActionClass::Network | ActionClass::Spend | ActionClass::Remote => Decision::Deny,
        }
    }

    /// The word an explanation uses.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            ActionClass::Read => "read",
            ActionClass::Mutate => "mutate",
            ActionClass::Network => "network",
            ActionClass::Spend => "spend",
            ActionClass::Remote => "remote",
            ActionClass::Release => "release",
        }
    }
}

impl Action {
    /// Every action, in the order the document's table lists them.
    pub const ALL: [Action; 37] = [
        Action::FsRead,
        Action::FsList,
        Action::FsWrite,
        Action::FsEdit,
        Action::FsDelete,
        Action::FsMove,
        Action::ProcExec,
        Action::ProcSpawn,
        Action::ProcKill,
        Action::NetHttp,
        Action::NetRaw,
        Action::GitRead,
        Action::GitWrite,
        Action::GitPush,
        Action::McpCall,
        Action::SkillCall,
        Action::KnowledgeRead,
        Action::KnowledgeWrite,
        Action::ResearchRead,
        Action::VaultRead,
        Action::VaultWrite,
        Action::PlanRead,
        Action::PlanWrite,
        Action::PlanTransition,
        Action::AgentSpawn,
        Action::AgentCancel,
        Action::BudgetRead,
        Action::BudgetRequest,
        Action::SecretsRead,
        Action::KernelRestart,
        Action::GateRun,
        Action::ModelCall,
        Action::AddonInvoke,
        Action::ItemTransition,
        Action::ToolCall,
        Action::PluginCall,
        Action::ProviderTool,
    ];

    /// The name a rule file, an event and a log line use.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Action::FsRead => "fs.read",
            Action::FsList => "fs.list",
            Action::FsWrite => "fs.write",
            Action::FsEdit => "fs.edit",
            Action::FsDelete => "fs.delete",
            Action::FsMove => "fs.move",
            Action::ProcExec => "proc.exec",
            Action::ProcSpawn => "proc.spawn",
            Action::ProcKill => "proc.kill",
            Action::NetHttp => "net.http",
            Action::NetRaw => "net.raw",
            Action::GitRead => "git.read",
            Action::GitWrite => "git.write",
            Action::GitPush => "git.push",
            Action::McpCall => "mcp.call",
            Action::SkillCall => "skill.call",
            Action::KnowledgeRead => "knowledge.read",
            Action::KnowledgeWrite => "knowledge.write",
            Action::ResearchRead => "research.read",
            Action::VaultRead => "vault.read",
            Action::VaultWrite => "vault.write",
            Action::PlanRead => "plan.read",
            Action::PlanWrite => "plan.write",
            Action::PlanTransition => "plan.transition",
            Action::AgentSpawn => "agent.spawn",
            Action::AgentCancel => "agent.cancel",
            Action::BudgetRead => "budget.read",
            Action::BudgetRequest => "budget.request",
            Action::SecretsRead => "secrets.read",
            Action::KernelRestart => "kernel.restart",
            Action::GateRun => "gate.run",
            Action::ModelCall => "model.call",
            Action::AddonInvoke => "addon.invoke",
            Action::ItemTransition => "item.transition",
            Action::ToolCall => "tool.call",
            Action::PluginCall => "plugin.call",
            Action::ProviderTool => "provider.tool",
        }
    }

    /// Parse one of the thirty-seven names. A name outside the set is a typed
    /// refusal, never a guess.
    ///
    /// # Errors
    ///
    /// Returns [`PermissionError::UnknownAction`] naming `name` when it is not
    /// one of the thirty-seven.
    pub fn parse(name: &str) -> Result<Action, PermissionError> {
        let action = match name {
            "fs.read" => Action::FsRead,
            "fs.list" => Action::FsList,
            "fs.write" => Action::FsWrite,
            "fs.edit" => Action::FsEdit,
            "fs.delete" => Action::FsDelete,
            "fs.move" => Action::FsMove,
            "proc.exec" => Action::ProcExec,
            "proc.spawn" => Action::ProcSpawn,
            "proc.kill" => Action::ProcKill,
            "net.http" => Action::NetHttp,
            "net.raw" => Action::NetRaw,
            "git.read" => Action::GitRead,
            "git.write" => Action::GitWrite,
            "git.push" => Action::GitPush,
            "mcp.call" => Action::McpCall,
            "skill.call" => Action::SkillCall,
            "knowledge.read" => Action::KnowledgeRead,
            "knowledge.write" => Action::KnowledgeWrite,
            "research.read" => Action::ResearchRead,
            "vault.read" => Action::VaultRead,
            "vault.write" => Action::VaultWrite,
            "plan.read" => Action::PlanRead,
            "plan.write" => Action::PlanWrite,
            "plan.transition" => Action::PlanTransition,
            "agent.spawn" => Action::AgentSpawn,
            "agent.cancel" => Action::AgentCancel,
            "budget.read" => Action::BudgetRead,
            "budget.request" => Action::BudgetRequest,
            "secrets.read" => Action::SecretsRead,
            "kernel.restart" => Action::KernelRestart,
            "gate.run" => Action::GateRun,
            "model.call" => Action::ModelCall,
            "addon.invoke" => Action::AddonInvoke,
            "item.transition" => Action::ItemTransition,
            "tool.call" => Action::ToolCall,
            "plugin.call" => Action::PluginCall,
            "provider.tool" => Action::ProviderTool,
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
    pub fn kind(self) -> ResourceKind {
        match self {
            Action::FsRead
            | Action::FsList
            | Action::FsWrite
            | Action::FsEdit
            | Action::FsDelete
            | Action::FsMove
            | Action::GitRead
            | Action::GitWrite => ResourceKind::Path,
            Action::ProcExec | Action::ProcSpawn => ResourceKind::Command,
            Action::NetHttp | Action::NetRaw => ResourceKind::Network,
            Action::McpCall => ResourceKind::Mcp,
            Action::ProcKill
            | Action::GitPush
            | Action::SkillCall
            | Action::KnowledgeRead
            | Action::KnowledgeWrite
            | Action::ResearchRead
            | Action::VaultRead
            | Action::VaultWrite
            | Action::PlanRead
            | Action::PlanWrite
            | Action::PlanTransition
            | Action::AgentSpawn
            | Action::AgentCancel
            | Action::BudgetRead
            | Action::BudgetRequest
            | Action::SecretsRead
            | Action::KernelRestart
            | Action::GateRun
            | Action::ModelCall
            | Action::AddonInvoke
            | Action::ItemTransition
            | Action::ToolCall
            | Action::PluginCall
            | Action::ProviderTool => ResourceKind::Name,
        }
    }

    /// What this action may change, and therefore its default.
    #[must_use]
    pub fn class(self) -> ActionClass {
        match self {
            Action::FsRead
            | Action::FsList
            | Action::GitRead
            | Action::KnowledgeRead
            | Action::VaultRead
            | Action::PlanRead
            | Action::BudgetRead => ActionClass::Read,
            Action::FsWrite
            | Action::FsEdit
            | Action::FsDelete
            | Action::FsMove
            | Action::ProcExec
            | Action::ProcSpawn
            | Action::ProcKill
            | Action::GitWrite
            | Action::SkillCall
            | Action::KnowledgeWrite
            | Action::VaultWrite
            | Action::AgentSpawn
            | Action::KernelRestart
            | Action::GateRun
            | Action::ToolCall
            | Action::PluginCall => ActionClass::Mutate,
            Action::NetHttp | Action::NetRaw | Action::ResearchRead => ActionClass::Network,
            Action::BudgetRequest
            | Action::SecretsRead
            | Action::ModelCall
            | Action::ProviderTool => ActionClass::Spend,
            Action::McpCall
            | Action::GitPush
            | Action::AddonInvoke
            | Action::PlanWrite
            | Action::PlanTransition
            | Action::ItemTransition => ActionClass::Remote,
            Action::AgentCancel => ActionClass::Release,
        }
    }

    /// The decision when no rule matched.
    #[must_use]
    pub fn default_decision(self) -> Decision {
        self.class().default_decision()
    }

    /// Whether only a human may perform this action.
    ///
    /// `docs/permissions.md`: a model may *propose* a plan edit or an item
    /// transition and may never *perform* one (`ADR-0002`). The broker refuses
    /// these for every non-human principal before it looks at a single rule, so
    /// no policy and no grant can hand the authority over.
    #[must_use]
    pub fn human_only(self) -> bool {
        matches!(
            self,
            Action::PlanWrite | Action::PlanTransition | Action::ItemTransition
        )
    }

    /// Whether this action is denied until a human answers for that resource.
    ///
    /// `git.push` is the one: "never allowed without an explicit human grant".
    /// The grant replaces the class default; a rule that denies the push still
    /// wins, so a human cannot be talked past a prohibition somebody wrote.
    #[must_use]
    pub fn needs_human_grant(self) -> bool {
        self == Action::GitPush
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
        Action::parse(name)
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
        Action::parse(&name).map_err(<D::Error as serde::de::Error>::custom)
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
            Decision::Ask,
            "a gate mutates the tree, so it is asked"
        );
        assert_eq!(Action::GitWrite.default_decision(), Decision::Ask);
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
        assert_eq!(Action::PluginCall.default_decision(), Decision::Ask);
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
                ActionClass::Read | ActionClass::Release => assert_eq!(default, Decision::Allow),
                ActionClass::Mutate => assert_eq!(default, Decision::Ask),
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
