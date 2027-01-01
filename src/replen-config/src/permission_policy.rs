//! The `[permissions]` table as the broker consumes it.
//!
//! `replen-config` parses the TOML and `replen-permissions` owns the rule grammar;
//! this module is the wire between the two, and it is the only place that
//! decides which layer a permission setting came from. It produces [`Policy`]
//! values, not decisions: the decision is [`crate::replen_permissions::Broker`]'s, and a
//! daemon that re-derived precedence here would be the second resolver this
//! item exists to prevent.
//!
//! # One policy per layer, met and never replaced
//!
//! Every layer that wrote a `[permissions]` table becomes its own policy: its
//! `allow` and `deny` entries, and for `mode` one `any` rule per action. The
//! broker meets the policies, so a narrower layer can only restrict. That is
//! why the typed per-layer table exists: the effective config value is the
//! highest layer's (arrays replace, as everywhere in the config), and a broker
//! fed that value would let `workspace mode = allow` lift
//! `global mode = deny`, and `workspace deny = []` lift a global deny list. A
//! higher layer widening a lower one is what `ADR-0003` rule 1 forbids.
//!
//! The built-in `mode = "ask"` is the value a write would set, not a rule: the
//! built-in layer is not a person's statement, and until a layer writes
//! `[permissions]` the class defaults in `docs/permissions.md` answer. A test
//! pins that, because "the default configuration means every read asks" would
//! be a silent reversal of the class table.
//!
//! # Scope
//!
//! A layer's policy is attributed to the scope of its origin, so `explain` can
//! name the layer: a global `permissions.toml` is the global scope, one under
//! `<workspace>/<marker>` is the workspace scope, and a project layer is the project
//! scope. A `--set` flag is the session scope, and the built-in defaults are the
//! global scope but contribute no rule at all.

use std::error::Error;
use std::fmt;

use crate::replen_config::{Layers, Origin, PermissionMode, Resolved, child_permission_layers};
use crate::replen_permissions::{Action, Decision, Pattern, PermissionError, Policy, Rule, Scope};

/// A `[permissions]` table the broker cannot accept.
///
/// It is typed rather than a string because the daemon has two callers with
/// different refusal vocabularies: `permissions.explain` turns it into a
/// protocol refusal, and the kernel launcher into a `LaunchError`. Both name
/// the setting, so an operator reading either learns which line to fix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingsError {
    /// One entry of `allow` or `deny` is not a rule the broker can read.
    Entry {
        /// The dotted key the entry came from.
        key: &'static str,
        /// The entry as it was written.
        entry: String,
        /// Why the broker refused it.
        source: PermissionError,
    },
    /// The rules of one layer could not become a policy.
    Policy {
        /// Why the broker refused the policy.
        source: PermissionError,
    },
    /// A child file used an action outside the filesystem vocabulary.
    ChildAction {
        /// The dotted key the entry came from.
        key: &'static str,
        /// The entry as it was written.
        entry: String,
    },
    /// A child permissions file could not be discovered or parsed.
    ChildConfig {
        /// Why the child tree could not be read.
        message: String,
    },
}

impl SettingsError {
    /// The dotted key the refusal is about.
    #[must_use]
    pub const fn key(&self) -> &'static str {
        match self {
            Self::Entry { key, .. } | Self::ChildAction { key, .. } => key,
            Self::Policy { .. } | Self::ChildConfig { .. } => "permissions",
        }
    }
}

impl fmt::Display for SettingsError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Entry { entry, source, .. } => {
                write!(formatter, "`{}` entry `{entry}`: {source}", self.key())
            }
            Self::Policy { source } => {
                write!(
                    formatter,
                    "the permission policies cannot be built: {source}"
                )
            }
            Self::ChildAction { key, entry } => write!(
                formatter,
                "`{key}` entry `{entry}`: child permissions may only use fs.read, fs.list, fs.write, fs.edit, fs.delete and fs.move"
            ),
            Self::ChildConfig { message } => {
                write!(formatter, "a child permissions layer is invalid: {message}")
            }
        }
    }
}

impl Error for SettingsError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Entry { source, .. } | Self::Policy { source } => Some(source),
            Self::ChildConfig { .. } | Self::ChildAction { .. } => None,
        }
    }
}

/// One policy for each layer that wrote a `[permissions]` table.
///
/// The effective table is not consulted: `Resolved::permission_layers` carries
/// each layer's own typed values, and the broker meets the policies. A layer
/// that wrote only an empty list contributes no rule, not an empty opinion that
/// could lift something below it.
///
/// # Errors
///
/// Returns [`SettingsError`] when a rule entry cannot be parsed or the child
/// permission tree cannot be read.
pub fn policies(resolved: &Resolved, layers: &Layers) -> Result<Vec<Policy>, SettingsError> {
    let mut policies = Vec::new();
    for layer in resolved.permission_layers() {
        // The built-in table is the value a write would set, not a policy.
        if layer.origin == Origin::Builtin {
            continue;
        }
        let scope = scope_of(&layer.origin, layers);
        let mut rules = Vec::new();
        if let Some(entries) = &layer.permissions.allow {
            for entry in entries {
                let rule = Rule::from_setting(entry, Decision::Allow, scope).map_err(|source| {
                    SettingsError::Entry {
                        key: "permissions.allow",
                        entry: entry.clone(),
                        source,
                    }
                })?;
                rules.push(rule);
            }
        }
        if let Some(entries) = &layer.permissions.deny {
            for entry in entries {
                let rule = Rule::from_setting(entry, Decision::Deny, scope).map_err(|source| {
                    SettingsError::Entry {
                        key: "permissions.deny",
                        entry: entry.clone(),
                        source,
                    }
                })?;
                rules.push(rule);
            }
        }
        if let Some(mode) = layer.permissions.mode {
            let decision = decision_of(mode);
            for action in Action::ALL {
                rules.push(Rule::new(action, Pattern::any(), decision, scope));
            }
        }
        if rules.is_empty() {
            continue;
        }
        policies
            .push(Policy::build(scope, rules).map_err(|source| SettingsError::Policy { source })?);
    }
    if let Some(root) = layers.workspace_dir().and_then(std::path::Path::parent) {
        let children =
            child_permission_layers(root).map_err(|source| SettingsError::ChildConfig {
                message: source.to_string(),
            })?;
        for layer in children {
            let note = format!("child permissions: {}", layer.origin);
            let mut rules = Vec::new();
            for (entries, key, decision) in [
                (
                    &layer.permissions.allow,
                    "permissions.allow",
                    Decision::Allow,
                ),
                (&layer.permissions.deny, "permissions.deny", Decision::Deny),
            ] {
                if let Some(entries) = entries {
                    for entry in entries {
                        let rule = child_rule(entry, key, decision, &layer.directory, &note)?;
                        rules.push(rule);
                    }
                }
            }
            if let Some(mode) = layer.permissions.mode {
                let decision = decision_of(mode);
                for action in Action::ALL
                    .into_iter()
                    .filter(|action| is_file_action(*action))
                {
                    rules.push(
                        Rule::prefix(action, &layer.directory, decision, Scope::Child)
                            .with_note(note.clone()),
                    );
                }
            }
            if rules.is_empty() {
                continue;
            }
            policies.push(
                Policy::build(Scope::Child, rules)
                    .map_err(|source| SettingsError::Policy { source })?,
            );
        }
    }
    Ok(policies)
}

/// Whether `action` is one of the filesystem actions a child layer may narrow.
const fn is_file_action(action: Action) -> bool {
    matches!(
        action,
        Action::FsRead
            | Action::FsList
            | Action::FsWrite
            | Action::FsEdit
            | Action::FsDelete
            | Action::FsMove
    )
}

/// Build a child layer's rule, scoped to the child directory and its subtree.
fn child_rule(
    entry: &str,
    key: &'static str,
    decision: Decision,
    directory: &str,
    note: &str,
) -> Result<Rule, SettingsError> {
    let original = Rule::from_setting(entry, decision, Scope::Child).map_err(|source| {
        SettingsError::Entry {
            key,
            entry: entry.to_owned(),
            source,
        }
    })?;
    if !is_file_action(original.action()) {
        return Err(SettingsError::ChildAction {
            key,
            entry: entry.to_owned(),
        });
    }
    let Some((action, pattern)) = entry.split_once(':') else {
        return Err(SettingsError::ChildAction {
            key,
            entry: entry.to_owned(),
        });
    };
    if pattern == "**" {
        return Ok(
            Rule::prefix(original.action(), directory, decision, Scope::Child)
                .with_note(note.to_owned()),
        );
    }
    let combined = if pattern == "*" {
        format!("{directory}/*")
    } else {
        format!("{directory}/{pattern}")
    };
    let scoped = format!("{action}:{combined}");
    Rule::from_setting(&scoped, decision, Scope::Child)
        .map(|rule| rule.with_note(note.to_owned()))
        .map_err(|source| SettingsError::Entry {
            key,
            entry: scoped,
            source,
        })
}

/// The broker scope of a layer.
///
/// The project directory is checked before the workspace directory because it
/// lives under it: a project layer is `<workspace>/<marker>/projects/<name>`, so
/// the broader test would answer `workspace` for it.
fn scope_of(origin: &Origin, layers: &Layers) -> Scope {
    match origin {
        Origin::Builtin | Origin::Managed(_) => Scope::Global,
        Origin::SessionFlag { .. } => Scope::Session,
        Origin::File(path) => {
            if layers
                .project_dir()
                .is_some_and(|project| path.starts_with(project))
            {
                Scope::Project
            } else if layers
                .workspace_dir()
                .is_some_and(|workspace| path.starts_with(workspace))
            {
                Scope::Workspace
            } else {
                Scope::Global
            }
        }
    }
}

/// The decision a `permissions.mode` value names.
const fn decision_of(mode: PermissionMode) -> Decision {
    match mode {
        PermissionMode::Allow => Decision::Allow,
        PermissionMode::Deny => Decision::Deny,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::fs;
    use std::path::Path;

    use crate::replen_config::resolve;
    use crate::replen_core::WORKSPACE_MARKER;
    use crate::replen_testkit::TempDir;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// Write one layer file in `directory`.
    fn settings(directory: &Path, name: &str, text: &str) -> Result<(), std::io::Error> {
        fs::create_dir_all(directory)?;
        fs::write(directory.join(name), text)
    }

    /// The policies a workspace layer produces.
    fn workspace_policies(
        workspace: &TempDir,
        text: &str,
    ) -> Result<Vec<Policy>, Box<dyn std::error::Error>> {
        let directory = workspace.path().join(WORKSPACE_MARKER);
        settings(&directory, "permissions.toml", text)?;
        let layers = Layers::new().with_workspace(&directory);
        let resolved = resolve(&layers)?;
        Ok(policies(&resolved, &layers)?)
    }

    #[test]
    fn the_builtin_permissions_table_produces_no_rule() -> TestResult {
        // `defaults.toml` says `mode = "ask"`. That is the value a write
        // would set, not a rule: a stock workspace keeps the class table, and
        // a read is allowed without a rule. If this ever reddens, every
        // default read became `ask` and `docs/permissions.md`'s class table
        // stopped describing the tree.
        let layers = Layers::new();
        let resolved = resolve(&layers)?;
        assert!(
            policies(&resolved, &layers)?.is_empty(),
            "the built-in layer must contribute no permission rule"
        );
        Ok(())
    }

    #[test]
    fn a_written_permissions_mode_is_one_any_rule_per_action() -> TestResult {
        let workspace = TempDir::new("permissions-mode")?;
        let policies = workspace_policies(&workspace, "[permissions]\nmode = \"deny\"\n")?;
        assert_eq!(policies.len(), 1, "one layer, one policy");
        let policy = &policies[0];
        assert_eq!(policy.scope(), Scope::Workspace);
        assert_eq!(
            policy.len(),
            Action::ALL.len(),
            "every action gets the mode's rule, or an action would fall through to its class default"
        );
        for rule in policy.rules() {
            assert_eq!(
                rule.pattern().shape(),
                crate::replen_permissions::Shape::Any
            );
            assert_eq!(rule.decision(), Decision::Deny);
            assert_eq!(rule.scope(), Scope::Workspace);
        }
        Ok(())
    }

    #[test]
    fn a_permissions_entry_the_broker_cannot_read_names_the_key() -> TestResult {
        let workspace = TempDir::new("permissions-bad-entry")?;
        let directory = workspace.path().join(WORKSPACE_MARKER);
        settings(
            &directory,
            "permissions.toml",
            "[permissions]\nallow = [\"fs.chmod:src/**\"]\n",
        )?;
        let layers = Layers::new().with_workspace(&directory);
        let resolved = resolve(&layers)?;
        let error = policies(&resolved, &layers).err().ok_or("no refusal")?;
        assert_eq!(error.key(), "permissions.allow");
        let rendered = error.to_string();
        assert!(rendered.contains("permissions.allow"), "{rendered}");
        assert!(rendered.contains("fs.chmod"), "{rendered}");
        assert!(
            rendered.contains("not an action"),
            "the refusal names why: {rendered}"
        );
        Ok(())
    }

    #[test]
    fn a_permissions_rule_follows_the_scope_of_its_layer() -> TestResult {
        let workspace = TempDir::new("permissions-scope")?;
        let global = workspace.path().join("global");
        settings(
            &global,
            "permissions.toml",
            "[permissions]\ndeny = [\"fs.write:secret/**\"]\n",
        )?;
        let project = workspace
            .path()
            .join("workspace")
            .join(WORKSPACE_MARKER)
            .join("projects");
        settings(
            &project.join("demo"),
            "permissions.toml",
            "[permissions]\nallow = [\"fs.write:src/**\"]\n",
        )?;
        let layers = Layers::new()
            .with_global(&global)
            .with_workspace(workspace.path().join("workspace").join(WORKSPACE_MARKER))
            .with_project(project.join("demo"));
        let resolved = resolve(&layers)?;
        let policies = policies(&resolved, &layers)?;
        assert_eq!(
            policies.iter().map(Policy::scope).collect::<Vec<Scope>>(),
            vec![Scope::Global, Scope::Project],
            "each list is attributed to the layer that set it, widest first"
        );
        Ok(())
    }

    fn workspace_with_children(
        name: &str,
        workspace_text: &str,
        children: &[(&str, &str)],
    ) -> Result<(TempDir, Vec<Policy>), Box<dyn std::error::Error>> {
        let workspace = TempDir::new(name)?;
        let marker = workspace.path().join(WORKSPACE_MARKER);
        settings(&marker, "permissions.toml", workspace_text)?;
        for (child, text) in children {
            let dir = workspace.path().join(child).join(WORKSPACE_MARKER);
            settings(&dir, "permissions.toml", text)?;
        }
        let layers = Layers::new().with_workspace(&marker);
        let resolved = resolve(&layers)?;
        let policies = policies(&resolved, &layers)?;
        Ok((workspace, policies))
    }

    #[test]
    fn a_child_permission_layer_narrows_only_its_subtree() -> TestResult {
        use crate::replen_permissions::Broker;
        let (workspace, policies) = workspace_with_children(
            "permissions-child-narrow",
            "[permissions]\nallow = [\"fs.write:**\"]\n",
            &[("pkg", "[permissions]\ndeny = [\"fs.write:**\"]\n")],
        )?;
        let broker = policies
            .into_iter()
            .fold(Broker::new(workspace.path())?, |broker, policy| {
                broker.with_policy(policy)
            });
        let write = |path: &str| {
            let request = broker
                .request("fs.write", path)
                .unwrap_or_else(|error| panic!("{}: {error:?}", "request"));
            broker.decide(&request).decision()
        };
        assert_eq!(write("root.txt"), Decision::Allow);
        assert_eq!(write("pkg/file.txt"), Decision::Deny);
        assert_eq!(write("pkg/sub/file.txt"), Decision::Deny);
        assert_eq!(write("pkg-other/file.txt"), Decision::Allow);
        Ok(())
    }

    #[test]
    fn a_child_allow_cannot_lift_a_workspace_deny() -> TestResult {
        use crate::replen_permissions::Broker;
        let (workspace, policies) = workspace_with_children(
            "permissions-child-no-widen",
            "[permissions]\ndeny = [\"fs.write:**\"]\n",
            &[("pkg", "[permissions]\nallow = [\"fs.write:**\"]\n")],
        )?;
        let broker = policies
            .into_iter()
            .fold(Broker::new(workspace.path())?, |broker, policy| {
                broker.with_policy(policy)
            });
        let request = broker.request("fs.write", "pkg/file.txt")?;
        assert_eq!(broker.decide(&request).decision(), Decision::Deny);
        Ok(())
    }

    #[test]
    fn a_child_mode_restricts_only_file_actions_in_its_subtree() -> TestResult {
        let (_workspace, policies) = workspace_with_children(
            "permissions-child-mode",
            "[permissions]\nallow = [\"fs.write:**\"]\n",
            &[("pkg", "[permissions]\nmode = \"deny\"\n")],
        )?;
        let child = policies
            .iter()
            .find(|policy| policy.scope() == Scope::Child)
            .ok_or("no child policy")?;
        assert_eq!(child.len(), 6, "one rule per filesystem action");
        assert!(
            child
                .rules()
                .iter()
                .all(|rule| is_file_action(rule.action()))
        );
        assert!(
            child
                .rules()
                .iter()
                .all(|rule| rule.pattern().matches("pkg/file.txt")),
            "child rules are scoped to the child subtree"
        );
        assert!(
            !child
                .rules()
                .iter()
                .any(|rule| rule.pattern().matches("pkg-other/file.txt")),
            "a sibling is unaffected"
        );
        Ok(())
    }

    #[test]
    fn nested_child_layers_stack_and_name_their_file() -> TestResult {
        use crate::replen_permissions::Broker;
        let (workspace, policies) = workspace_with_children(
            "permissions-child-nested",
            "[permissions]\nallow = [\"fs.write:**\"]\n",
            &[
                ("pkg", "[permissions]\nallow = [\"fs.write:**\"]\n"),
                ("pkg/sub", "[permissions]\ndeny = [\"fs.write:**\"]\n"),
            ],
        )?;
        let broker = policies
            .into_iter()
            .fold(Broker::new(workspace.path())?, |broker, policy| {
                broker.with_policy(policy)
            });
        let write = |path: &str| {
            let request = broker
                .request("fs.write", path)
                .unwrap_or_else(|error| panic!("{}: {error:?}", "request"));
            broker.decide(&request).decision()
        };
        assert_eq!(write("pkg/a.txt"), Decision::Allow);
        assert_eq!(write("pkg/sub/a.txt"), Decision::Deny);
        assert_eq!(write("pkg/sub/deep/a.txt"), Decision::Deny);

        let child = broker
            .policies()
            .iter()
            .find(|policy| policy.scope() == Scope::Child)
            .ok_or("no child policy")?;
        let note = child
            .rules()
            .iter()
            .find_map(|rule| rule.note())
            .ok_or("child rules carry their file")?;
        assert!(note.contains("permissions.toml"), "{note}");
        assert!(note.contains("pkg"), "{note}");
        Ok(())
    }

    #[test]
    fn a_nested_workspace_is_not_a_child_permissions_layer() -> TestResult {
        // A repository checked out inside the workspace (a submodule, a
        // sibling repo under the umbrella) carries its own .replen with a
        // workspace permissions.toml and full actions such as vault.write.
        // That is the nested workspace's own policy, not a child layer of the
        // outer workspace, so the outer workspace must not refuse it.
        let workspace = TempDir::new("permissions-nested-workspace")?;
        let marker = workspace.path().join(WORKSPACE_MARKER);
        settings(
            &marker,
            "permissions.toml",
            "[permissions]\nallow = [\"fs.write:**\"]\n",
        )?;
        let nested = workspace.path().join("other").join(WORKSPACE_MARKER);
        settings(&nested, "config.toml", "schema_version = 1\n")?;
        settings(
            &nested,
            "projects.toml",
            "version = \"1.0\"\n\n[[project]]\nid = \"other\"\nname = \"other\"\nroot = \".\"\nlanguages = [\"text\"]\n",
        )?;
        settings(
            &nested,
            "permissions.toml",
            "[permissions]\nallow = [\"vault.write:internal/notes.md\"]\n",
        )?;
        let layers = Layers::new().with_workspace(&marker);
        let resolved = resolve(&layers)?;
        let policies = policies(&resolved, &layers)?;
        assert!(
            policies.iter().all(|policy| policy.scope() != Scope::Child),
            "a nested workspace must not become a child policy"
        );
        Ok(())
    }

    #[test]
    fn a_child_file_refuses_a_non_filesystem_rule() -> TestResult {
        let workspace = TempDir::new("permissions-child-action")?;
        let marker = workspace.path().join(WORKSPACE_MARKER);
        settings(&marker, "permissions.toml", "[permissions]\nallow = []\n")?;
        let child = workspace.path().join("pkg").join(WORKSPACE_MARKER);
        settings(
            &child,
            "permissions.toml",
            "[permissions]\nallow = [\"net.http:example.com/**\"]\n",
        )?;
        let layers = Layers::new().with_workspace(&marker);
        let resolved = resolve(&layers)?;
        let error = policies(&resolved, &layers).err().ok_or("no refusal")?;
        assert!(matches!(error, SettingsError::ChildAction { .. }));
        assert!(error.to_string().contains("child permissions"));
        Ok(())
    }
    #[test]
    fn no_sequence_of_higher_layers_widens_a_global_deny() -> TestResult {
        use crate::replen_permissions::Broker;
        let workspace = TempDir::new("permissions-non-widening-matrix")?;
        let global = workspace.path().join("global");
        settings(
            &global,
            "permissions.toml",
            "[permissions]\ndeny = [\"fs.write:secret/**\", \"net.http:https://example.test:443/**\"]\n",
        )?;
        // Every combination of a higher layer's allow/mode and project-level
        // allow over the same resources must keep the global deny/ask as the
        // meet: a wider layer's mode or allow list can never lift them.
        let allow_sets = [
            "allow = [\"fs.write:**\"]",
            "allow = [\"fs.write:secret/**\", \"net.http:https://example.test:443/**\"]",
            "mode = \"allow\"",
            "mode = \"allow\"\nallow = [\"fs.write:**\", \"net.http:**\"]",
            "deny = []",
            "allow = [\"fs.write:secret/**\"]\nmode = \"allow\"",
        ];
        let project_allow_sets = [
            "",
            "[permissions]\nallow = [\"fs.write:secret/**\"]\n",
            "[permissions]\nmode = \"allow\"\nallow = [\"net.http:**\"]\n",
        ];
        for workspace_allow in allow_sets {
            for project in project_allow_sets {
                let root = TempDir::new("permissions-non-widening-case")?;
                let global_dir = root.path().join("global");
                settings(
                    &global_dir,
                    "permissions.toml",
                    "[permissions]\ndeny = [\"fs.write:secret/**\", \"net.http:https://example.test:443/**\"]\n",
                )?;
                let workspace_dir = root.path().join("workspace").join(WORKSPACE_MARKER);
                settings(
                    &workspace_dir,
                    "permissions.toml",
                    &format!("[permissions]\n{workspace_allow}\n"),
                )?;
                let project_dir = workspace_dir.join("projects/demo");
                if !project.is_empty() {
                    settings(&project_dir, "permissions.toml", project)?;
                }
                let layers = Layers::new()
                    .with_global(&global_dir)
                    .with_workspace(&workspace_dir)
                    .with_project(&project_dir);
                let resolved = resolve(&layers)?;
                let policies = policies(&resolved, &layers)?;
                let broker = policies
                    .into_iter()
                    .fold(Broker::new(root.path())?, |broker, policy| {
                        broker.with_policy(policy)
                    });
                let write = broker.request("fs.write", "secret/key.txt")?;
                assert_eq!(
                    broker.decide(&write).decision(),
                    Decision::Deny,
                    "higher allow/mode widened a global deny: workspace={workspace_allow:?} project={project:?}"
                );
                let net = broker.request("net.http", "https://example.test/api")?;
                assert_eq!(
                    broker.decide(&net).decision(),
                    Decision::Deny,
                    "higher allow/mode widened a global deny: workspace={workspace_allow:?} project={project:?}"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn manifest_need_omission_cannot_grant_a_permission() -> TestResult {
        use crate::replen_permissions::Broker;
        // A manifest with no declaration contributes no rule; the class
        // default or global deny still answers the request.
        let workspace = TempDir::new("permissions-manifest-omission")?;
        let marker = workspace.path().join(WORKSPACE_MARKER);
        let child = workspace.path().join("pkg").join(WORKSPACE_MARKER);
        settings(
            &marker,
            "permissions.toml",
            "[permissions]\ndeny = [\"fs.write:secret/**\"]\n",
        )?;
        settings(&child, "permissions.toml", "[permissions]\nallow = []\n")?;
        let layers = Layers::new().with_workspace(&marker);
        let resolved = resolve(&layers)?;
        let policies = policies(&resolved, &layers)?;
        let broker = policies
            .into_iter()
            .fold(Broker::new(workspace.path())?, |broker, policy| {
                broker.with_policy(policy)
            });
        let request = broker.request("fs.write", "secret/key.txt")?;
        assert_eq!(broker.decide(&request).decision(), Decision::Deny);
        Ok(())
    }

    #[test]
    fn provider_tool_rules_are_distinct_from_mcp_and_core_tools() -> TestResult {
        use crate::replen_permissions::Broker;
        let workspace = TempDir::new("permissions-provider-tool")?;
        let marker = workspace.path().join(WORKSPACE_MARKER);
        settings(
            &marker,
            "permissions.toml",
            "[permissions]\n\
             allow = [\"provider.tool:allowed\", \"mcp.call:server/search\"]\n\
             deny = [\"provider.tool:shell\"]\n",
        )?;
        let layers = Layers::new().with_workspace(&marker);
        let resolved = resolve(&layers)?;
        let policies = policies(&resolved, &layers)?;
        let broker = policies
            .into_iter()
            .fold(Broker::new(workspace.path())?, |broker, policy| {
                broker.with_policy(policy)
            });
        let decision =
            |action: &str, resource: &str| -> Result<Decision, Box<dyn std::error::Error>> {
                let request = broker.request(action, resource)?;
                Ok(broker.decide(&request).decision())
            };
        assert_eq!(decision("provider.tool", "allowed")?, Decision::Allow);
        assert_eq!(decision("provider.tool", "web_search")?, Decision::Deny);
        assert_eq!(decision("provider.tool", "shell")?, Decision::Deny);
        // The same name under mcp.call is not the provider rule, and an
        // unruled provider tool stays denied by its spend class.
        assert_eq!(decision("mcp.call", "server/search")?, Decision::Allow);
        assert_eq!(decision("mcp.call", "server/web_search")?, Decision::Deny);
        assert_eq!(decision("provider.tool", "search")?, Decision::Deny);
        Ok(())
    }
    #[test]
    fn managed_permission_deny_cannot_be_widened_by_workspace_or_session() -> TestResult {
        use crate::replen_permissions::{Broker, Decision};

        let workspace = TempDir::new("permissions-managed")?;
        let marker = workspace.path().join(WORKSPACE_MARKER);
        settings(
            &marker,
            "permissions.toml",
            "[permissions]\nallow = [\"fs.write:**\", \"model.call:*\"]\n",
        )?;
        let managed = TempDir::new("permissions-managed-policy")?;
        fs::write(
            managed.path().join("permissions.toml"),
            "[permissions]\ndeny = [\"fs.write:secrets/**\", \"model.call:*\"]\n",
        )?;
        let mut layers = Layers::new()
            .with_workspace(&marker)
            .with_managed(managed.path());
        layers.set("permissions.allow", r#"["model.call:*"]"#);
        let resolved = resolve(&layers)?;
        let policies = policies(&resolved, &layers)?;
        assert!(
            resolved
                .permission_layers()
                .iter()
                .any(|layer| matches!(layer.origin, Origin::Managed(_))),
            "the managed permissions table is its own policy layer"
        );
        let broker = policies
            .into_iter()
            .fold(Broker::new(workspace.path())?, |broker, policy| {
                broker.with_policy(policy)
            });
        let write = broker.request("fs.write", "secrets/key.txt")?;
        assert_eq!(
            broker.decide(&write).decision(),
            Decision::Deny,
            "workspace allow cannot widen a managed deny"
        );
        let model = broker.request("model.call", "m1")?;
        assert_eq!(broker.decide(&model).decision(), Decision::Deny);
        let normal = broker.request("fs.write", "src/lib.rs")?;
        assert_eq!(
            broker.decide(&normal).decision(),
            Decision::Allow,
            "managed deny is scoped to its pattern"
        );
        Ok(())
    }
}
