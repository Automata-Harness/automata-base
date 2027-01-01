//! Command hooks: the slash command an addon adds, its arguments and its help.
//!
//! A slash command is the operator's door, not the model's. It is declared with
//! a name, an argument list and a help sentence, and it runs only when a user
//! types it: [`Commands::invoke`] takes the caller as an argument, and a
//! [`Caller::Model`] is refused with [`Denial::Model`] before the host is
//! touched. A model that could invoke a slash command would have a second,
//! ungated tool surface, which is the one thing a command must not be.
//!
//! Registration is gated on `command:register`, a name is refused rather than
//! shadowed, and every invocation is audited - including the refusal a model
//! gets, because "the model tried" is a fact an operator wants.
//!
//! The handler is the addon's `command` export in `command-addon`
//! (`wit/command.wit`), reached through [`HookHost`]; nothing here holds code or
//! a grant.

use std::collections::BTreeMap;

use crate::replen_addons::capability::Capability;
use crate::replen_addons::manifest::{AddonName, Manifest};
use crate::replen_addons::{Audit, AuditOutcome, Call, Denial, HookHost};

/// Who asked for a command to run.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum Caller {
    /// The operator typed the command. This is the only caller a command has.
    User,
    /// The model asked. A command is not a tool and this is refused.
    Model,
}

impl Caller {
    /// The tag a refusal prints.
    #[must_use]
    pub const fn tag(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Model => "model",
        }
    }
}

/// One argument a command takes.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Argument {
    name: String,
    required: bool,
    help: String,
}

impl Argument {
    /// A required argument called `name`.
    #[must_use]
    pub fn required(name: &str, help: &str) -> Self {
        Self {
            name: name.to_owned(),
            required: true,
            help: help.to_owned(),
        }
    }

    /// An optional argument called `name`.
    #[must_use]
    pub fn optional(name: &str, help: &str) -> Self {
        Self {
            name: name.to_owned(),
            required: false,
            help: help.to_owned(),
        }
    }

    /// The argument's name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Whether the caller must supply it.
    #[must_use]
    pub const fn is_required(&self) -> bool {
        self.required
    }

    /// One sentence for the help text.
    #[must_use]
    pub fn help(&self) -> &str {
        &self.help
    }
}

/// One slash command an addon adds.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct CommandHook {
    addon: AddonName,
    name: String,
    arguments: Vec<Argument>,
    help: String,
}

impl CommandHook {
    /// A command called `name`, taking `arguments` in order, with `help` as the
    /// sentence the client shows.
    ///
    /// # Errors
    ///
    /// Returns [`Denial::Invalid`] when `name` is not a lowercase identifier or
    /// `help` is empty - a command an operator cannot look up is a command
    /// nobody runs.
    pub fn new(
        addon: &AddonName,
        name: &str,
        arguments: Vec<Argument>,
        help: &str,
    ) -> Result<Self, Denial> {
        if !is_command(name) {
            return Err(Denial::Invalid {
                name: name.to_owned(),
                reason: String::from(
                    "is not a command name; a command name is lowercase ASCII letters, digits, \
                     `_` and `-`, and starts with a letter",
                ),
            });
        }
        if help.trim().is_empty() {
            return Err(Denial::Invalid {
                name: name.to_owned(),
                reason: String::from("has no help text; the client has nothing to show"),
            });
        }
        Ok(Self {
            addon: addon.clone(),
            name: name.to_owned(),
            arguments,
            help: help.to_owned(),
        })
    }

    /// The addon that owns the command.
    #[must_use]
    pub const fn addon(&self) -> &AddonName {
        &self.addon
    }

    /// The command's name, without the leading slash.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// How the operator types it.
    #[must_use]
    pub fn slash(&self) -> String {
        format!("/{}", self.name)
    }

    /// The arguments, in the order they are given.
    #[must_use]
    pub fn arguments(&self) -> &[Argument] {
        &self.arguments
    }

    /// The sentence the client shows.
    #[must_use]
    pub fn help(&self) -> &str {
        &self.help
    }

    /// The usage line: the command, then its arguments.
    #[must_use]
    pub fn usage(&self) -> String {
        let mut usage = self.slash();
        for argument in &self.arguments {
            usage.push(' ');
            if argument.required {
                usage.push('<');
                usage.push_str(&argument.name);
                usage.push('>');
            } else {
                usage.push('[');
                usage.push_str(&argument.name);
                usage.push(']');
            }
        }
        usage
    }

    /// The help block: the sentence, the usage and one line per argument.
    #[must_use]
    pub fn help_text(&self) -> String {
        use core::fmt::Write as _;

        let mut text = format!("{}\n\n{}\n", self.help, self.usage());
        for argument in &self.arguments {
            let required = if argument.required {
                "required"
            } else {
                "optional"
            };
            // Writing to a `String` cannot fail; the result is dropped rather
            // than unwrapped so the house rule against `unwrap` holds here too.
            let _ = writeln!(text, "  {} ({required}) {}", argument.name, argument.help);
        }
        text
    }
}

/// Whether `text` is a command name: lowercase, and `-` is allowed because a
/// slash command reads as a word.
fn is_command(text: &str) -> bool {
    let mut bytes = text.bytes();
    bytes.next().is_some_and(|byte| byte.is_ascii_lowercase())
        && bytes.all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_' || byte == b'-'
        })
}

/// Every command hook the active addons registered, and the audit of each call.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Commands {
    hooks: BTreeMap<String, CommandHook>,
    audit: Vec<Audit>,
}

impl Commands {
    /// An empty table.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            hooks: BTreeMap::new(),
            audit: Vec::new(),
        }
    }

    /// How many commands are registered.
    #[must_use]
    pub fn len(&self) -> usize {
        self.hooks.len()
    }

    /// Whether no command is registered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.hooks.is_empty()
    }

    /// The command called `name`, without the leading slash.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&CommandHook> {
        self.hooks.get(name)
    }

    /// Every registered command, in name order.
    pub fn hooks(&self) -> impl Iterator<Item = &CommandHook> {
        self.hooks.values()
    }

    /// The audit lines, in the order the calls happened.
    #[must_use]
    pub fn audit(&self) -> &[Audit] {
        &self.audit
    }

    /// Register `hook` for the addon `manifest` declares.
    ///
    /// # Errors
    ///
    /// Returns [`Denial::Denied`] when the manifest does not declare
    /// `command:register`, [`Denial::Collision`] when the name is already taken,
    /// and [`Denial::Invalid`] when the hook's addon is not the manifest's.
    pub fn register(&mut self, manifest: &Manifest, hook: CommandHook) -> Result<(), Denial> {
        if hook.addon != *manifest.id() {
            return Err(self.refuse(
                manifest,
                &hook.name,
                Denial::Invalid {
                    name: hook.name.clone(),
                    reason: format!(
                        "belongs to addon `{}` but was registered for `{}`",
                        hook.addon,
                        manifest.id()
                    ),
                },
            ));
        }
        if !manifest.grants(Capability::CommandRegister) {
            return Err(self.refuse(
                manifest,
                &hook.name,
                Denial::denied(manifest.id().as_str(), Capability::CommandRegister.tag()),
            ));
        }
        if let Some(existing) = self.hooks.get(&hook.name) {
            return Err(self.refuse(
                manifest,
                &hook.name,
                Denial::Collision {
                    addon: manifest.id().to_string(),
                    name: hook.slash(),
                    holder: format!("addon `{}`", existing.addon),
                },
            ));
        }
        self.audit.push(Audit {
            addon: manifest.id().to_string(),
            capability: Capability::CommandRegister.tag().to_owned(),
            world: crate::replen_addons::World::Command,
            name: hook.slash(),
            outcome: AuditOutcome::Registered,
        });
        self.hooks.insert(hook.name.clone(), hook);
        Ok(())
    }

    /// Run the command called `name` with the words after it.
    ///
    /// A [`Caller::Model`] is refused before the host is asked, and the refusal
    /// is audited like any other: a command surface the model can reach is the
    /// bug this check exists to make impossible.
    ///
    /// # Errors
    ///
    /// Returns [`Denial::Unknown`] when no command carries the name,
    /// [`Denial::Model`] when the model asked, [`Denial::Invalid`] when the
    /// words do not fit the declared arguments, and the host's own denial
    /// otherwise.
    pub fn invoke(
        &mut self,
        name: &str,
        words: &[String],
        caller: Caller,
        host: &mut dyn HookHost,
    ) -> Result<String, Denial> {
        let Some(hook) = self.hooks.get(name) else {
            return Err(Denial::Unknown {
                name: name.to_owned(),
            });
        };
        let addon = hook.addon.clone();
        if caller == Caller::Model {
            let denial = Denial::Model {
                addon: addon.to_string(),
                command: name.to_owned(),
            };
            self.audit.push(Audit {
                addon: addon.to_string(),
                capability: Capability::CommandRegister.tag().to_owned(),
                world: crate::replen_addons::World::Command,
                name: hook.slash(),
                outcome: AuditOutcome::Refused(denial.to_string()),
            });
            return Err(denial);
        }
        let required = hook.arguments.iter().filter(|a| a.required).count();
        if words.len() < required || words.len() > hook.arguments.len() {
            let denial = Denial::Invalid {
                name: hook.slash(),
                reason: format!(
                    "takes {} argument(s) and {} were given; usage: {}",
                    hook.arguments.len(),
                    words.len(),
                    hook.usage()
                ),
            };
            self.audit.push(Audit {
                addon: addon.to_string(),
                capability: Capability::CommandRegister.tag().to_owned(),
                world: crate::replen_addons::World::Command,
                name: hook.slash(),
                outcome: AuditOutcome::Refused(denial.to_string()),
            });
            return Err(denial);
        }
        let slash = hook.slash();
        let call = Call::Command {
            addon: addon.clone(),
            arguments: words.to_vec(),
        };
        let audit = Audit {
            addon: addon.to_string(),
            capability: call.capability().to_owned(),
            world: call.world(),
            name: slash,
            outcome: AuditOutcome::Answered,
        };
        match host.call(call) {
            Ok(answer) => {
                self.audit.push(audit);
                Ok(answer)
            }
            Err(denial) => {
                self.audit.push(Audit {
                    outcome: AuditOutcome::Refused(denial.to_string()),
                    ..audit
                });
                Err(denial)
            }
        }
    }

    /// Audit a refused registration and hand the denial back.
    fn refuse(&mut self, manifest: &Manifest, name: &str, denial: Denial) -> Denial {
        self.audit.push(Audit {
            addon: manifest.id().to_string(),
            capability: Capability::CommandRegister.tag().to_owned(),
            world: crate::replen_addons::World::Command,
            name: name.to_owned(),
            outcome: AuditOutcome::Refused(denial.to_string()),
        });
        denial
    }
}

impl Default for Commands {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::{Argument, Caller, CommandHook, Commands};
    use crate::replen_addons::manifest::{AddonName, Manifest};
    use crate::replen_addons::{AuditOutcome, Call, Denial, HookHost, World};
    use crate::replen_testkit::TempDir;

    fn manifest(
        label: &str,
        id: &str,
        capabilities: &str,
    ) -> Result<Manifest, Box<dyn std::error::Error>> {
        let root = TempDir::new(label)?;
        let directory = root.path().join(id);
        fs::create_dir_all(&directory)?;
        fs::write(
            directory.join("addon.toml"),
            format!(
                "id = \"{id}\"\nversion = \"0.1.0\"\napi = \"1.0\"\nkind = \"wasm\"\n\
                 entry = \"component.wasm\"\ncapabilities = {capabilities}\n"
            ),
        )?;
        fs::write(directory.join("component.wasm"), b"wasm bytes")?;
        Ok(Manifest::load(&directory.join("addon.toml"))?)
    }

    #[derive(Default)]
    struct Recording {
        calls: Vec<Call>,
    }

    impl HookHost for Recording {
        fn call(&mut self, call: Call) -> Result<String, Denial> {
            self.calls.push(call);
            Ok(String::from("sorted"))
        }
    }

    fn addon(id: &str) -> Result<AddonName, Box<dyn std::error::Error>> {
        Ok(AddonName::parse(id)?)
    }

    fn words(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    #[test]
    fn a_slash_command_runs_for_the_user_in_the_command_world()
    -> Result<(), Box<dyn std::error::Error>> {
        let manifest = manifest("addons-command", "triage", "[\"command:register\"]")?;
        let mut commands = Commands::new();
        commands.register(
            &manifest,
            CommandHook::new(
                manifest.id(),
                "triage",
                vec![Argument::required("log", "the build log to sort")],
                "Sort a build log into failures and noise.",
            )?,
        )?;
        let Some(hook) = commands.get("triage") else {
            panic!("the command was not registered");
        };
        assert_eq!(hook.slash(), "/triage");
        assert_eq!(hook.usage(), "/triage <log>");
        assert!(hook.help_text().contains("Sort a build log"));
        assert!(hook.help_text().contains("required"));

        let mut host = Recording::default();
        let answer = commands.invoke("triage", &words(&["build.log"]), Caller::User, &mut host)?;
        assert_eq!(answer, "sorted");
        assert_eq!(host.calls.len(), 1);
        assert_eq!(
            host.calls[0],
            Call::Command {
                addon: addon("triage")?,
                arguments: words(&["build.log"]),
            }
        );
        assert_eq!(host.calls[0].world(), World::Command);
        assert_eq!(host.calls[0].capability(), "command:register");
        let outcomes: Vec<&AuditOutcome> =
            commands.audit().iter().map(|line| &line.outcome).collect();
        assert_eq!(
            outcomes,
            [&AuditOutcome::Registered, &AuditOutcome::Answered]
        );
        assert_eq!(commands.audit()[1].name, "/triage");
        Ok(())
    }

    #[test]
    fn a_slash_command_is_refused_for_the_model() -> Result<(), Box<dyn std::error::Error>> {
        let manifest = manifest("addons-command-model", "triage", "[\"command:register\"]")?;
        let mut commands = Commands::new();
        commands.register(
            &manifest,
            CommandHook::new(manifest.id(), "triage", Vec::new(), "Sort a build log.")?,
        )?;
        let mut host = Recording::default();
        let error = commands.invoke("triage", &[], Caller::Model, &mut host);
        let Err(denial) = error else {
            panic!("the model ran a slash command");
        };
        assert_eq!(
            denial,
            Denial::Model {
                addon: String::from("triage"),
                command: String::from("triage"),
            }
        );
        assert!(
            denial
                .to_string()
                .contains("runs on user invocation, not on the model's"),
            "{denial}"
        );
        assert!(host.calls.is_empty(), "the host was asked for nothing");
        let Some(last) = commands.audit().last() else {
            panic!("the refusal was not audited");
        };
        assert!(
            matches!(&last.outcome, AuditOutcome::Refused(reason) if reason.contains("user invocation")),
            "{last:?}"
        );
        Ok(())
    }

    #[test]
    fn a_slash_command_without_command_register_is_denied_by_addon_and_capability()
    -> Result<(), Box<dyn std::error::Error>> {
        let manifest = manifest("addons-command-gate", "triage", "[\"plan:read\"]")?;
        let mut commands = Commands::new();
        let error = commands.register(
            &manifest,
            CommandHook::new(manifest.id(), "triage", Vec::new(), "Sort a build log.")?,
        );
        assert_eq!(error, Err(Denial::denied("triage", "command:register")));
        assert!(commands.is_empty());
        Ok(())
    }

    #[test]
    fn a_command_name_taken_twice_is_refused() -> Result<(), Box<dyn std::error::Error>> {
        let manifest = manifest("addons-command-dup", "triage", "[\"command:register\"]")?;
        let mut commands = Commands::new();
        commands.register(
            &manifest,
            CommandHook::new(manifest.id(), "triage", Vec::new(), "first")?,
        )?;
        let error = commands.register(
            &manifest,
            CommandHook::new(manifest.id(), "triage", Vec::new(), "second")?,
        );
        let Err(denial) = error else {
            panic!("a second command took one name");
        };
        assert!(matches!(denial, Denial::Collision { .. }), "{denial:?}");
        assert_eq!(commands.get("triage").map(CommandHook::help), Some("first"));
        Ok(())
    }

    #[test]
    fn a_command_checks_the_arguments_it_declared() -> Result<(), Box<dyn std::error::Error>> {
        let manifest = manifest("addons-command-arity", "triage", "[\"command:register\"]")?;
        let mut commands = Commands::new();
        commands.register(
            &manifest,
            CommandHook::new(
                manifest.id(),
                "triage",
                vec![
                    Argument::required("log", "the build log"),
                    Argument::optional("limit", "how many lines"),
                ],
                "Sort a build log.",
            )?,
        )?;
        let mut host = Recording::default();
        let error = commands.invoke("triage", &[], Caller::User, &mut host);
        let Err(denial) = error else {
            panic!("a command with no argument ran");
        };
        assert!(matches!(denial, Denial::Invalid { .. }), "{denial:?}");
        assert!(
            denial.to_string().contains("/triage <log> [limit]"),
            "{denial}"
        );
        assert_eq!(host.calls.len(), 0);
        Ok(())
    }
}
