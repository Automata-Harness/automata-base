//! Tool hooks: the tool an addon adds, its name, its schema and its handler.
//!
//! A tool addon registers a tool under its own name. The tool's address depends
//! on how the addon is loaded, and the address is the fact the model calls:
//!
//! | addon kind | address | why |
//! |---|---|---|
//! | `wasm` | `ai.<addon>.<tool>` | the addon *is* the namespace function |
//! | anything else | `ai.addons.<addon>.<tool>` | the addon is reached through the one addon namespace |
//!
//! # A namespace is not up for grabs
//!
//! A `wasm` addon's tools live in the namespace its id names, so its id must not
//! be one the harness already declares. `fs`, `git`, `search` and the rest are
//! the bridge's; an addon named `fs` would either shadow `fs.read` or be
//! shadowed by it, and neither is a tool that works. The collision is refused at
//! registration, naming the addon, the name and the namespace that holds it -
//! never merged, never ordered by load time.
//!
//! The set of native namespaces is the caller's, not a table here: the bridge
//! that declares them is `replen-bridge`, and a namespace added there after this
//! crate was written is still refused when the caller passes it (the same rule
//! `replen-skills`'s `ReservedNamespaces` follows). [`ROUTES`] are the two names
//! this crate reserves on its own.
//!
//! # The handler is the component
//!
//! A hook holds no code and no closure. Its handler is the addon's `tool` export
//! in `tool-addon` (`wit/tool.wit`), run by the one host behind [`HookHost`];
//! [`Tools::invoke`] builds the [`Call::Tool`] and records what happened. The
//! registry therefore cannot run an addon that the host refused, and it holds no
//! grant that could be bypassed.

use std::collections::{BTreeMap, BTreeSet};

use crate::replen_addons::capability::Capability;
use crate::replen_addons::manifest::{AddonName, Kind, Manifest};
use crate::replen_addons::{Audit, AuditOutcome, Call, Denial, HookHost};

/// The names this crate keeps for itself: the root of the model's surface and
/// the namespace every non-`wasm` addon is reached through.
pub const ROUTES: [&str; 2] = ["ai", "addons"];

/// One tool an addon adds.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ToolHook {
    addon: AddonName,
    tool: String,
    schema: String,
    summary: String,
    exposed: String,
}

impl ToolHook {
    /// A tool called `tool`, with the JSON schema the model sees and a one-line
    /// summary for the catalog.
    ///
    /// The schema is opaque here: it is the text the model is shown, and this
    /// crate neither parses nor rewrites it. It may not be empty, because a tool
    /// the model cannot describe is a tool the model cannot call.
    ///
    /// # Errors
    ///
    /// Returns [`Denial::Invalid`] when `tool` is not a lowercase identifier -
    /// the member half of a `namespace.member` capability name - or when
    /// `schema` is empty.
    pub fn new(addon: &AddonName, tool: &str, schema: &str, summary: &str) -> Result<Self, Denial> {
        if !is_member(tool) {
            return Err(Denial::Invalid {
                name: tool.to_owned(),
                reason: String::from(
                    "is not a tool name; a tool name is lowercase ASCII letters, digits and `_`, \
                     and starts with a letter",
                ),
            });
        }
        if schema.trim().is_empty() {
            return Err(Denial::Invalid {
                name: tool.to_owned(),
                reason: String::from("has no schema; the model needs the arguments it takes"),
            });
        }
        Ok(Self {
            addon: addon.clone(),
            tool: tool.to_owned(),
            schema: schema.to_owned(),
            summary: summary.to_owned(),
            // Filled in by `Tools::register`, which is the only place that
            // knows the manifest's kind and the names already taken.
            exposed: String::new(),
        })
    }

    /// The addon that owns the tool.
    #[must_use]
    pub const fn addon(&self) -> &AddonName {
        &self.addon
    }

    /// The tool's own name, before the namespace.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.tool
    }

    /// The address the model calls it by, as `ai.<namespace>.<tool>`.
    ///
    /// Empty until the hook has been registered, because the address depends on
    /// the manifest's kind.
    #[must_use]
    pub fn exposed(&self) -> &str {
        &self.exposed
    }

    /// The JSON schema the model is shown.
    #[must_use]
    pub fn schema(&self) -> &str {
        &self.schema
    }

    /// One sentence for the catalog.
    #[must_use]
    pub fn summary(&self) -> &str {
        &self.summary
    }
}

/// Every tool hook the active addons registered, and the audit of each call.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Tools {
    native: BTreeSet<String>,
    hooks: BTreeMap<String, ToolHook>,
    audit: Vec<Audit>,
}

impl Tools {
    /// An empty table that treats `native` as the namespaces the harness
    /// declares.
    ///
    /// The argument is required rather than defaulted: a table with no native
    /// namespaces refuses no collision, and that is the state an operator should
    /// have to write down, not the state they get by forgetting.
    pub fn new(native: impl IntoIterator<Item = impl Into<String>>) -> Self {
        let mut tools = Self {
            native: BTreeSet::new(),
            hooks: BTreeMap::new(),
            audit: Vec::new(),
        };
        for namespace in ROUTES {
            tools.native.insert(namespace.to_owned());
        }
        for namespace in native {
            tools.native.insert(namespace.into());
        }
        tools
    }

    /// Add one native namespace the harness declares.
    #[must_use]
    pub fn with_native(mut self, namespace: impl Into<String>) -> Self {
        self.native.insert(namespace.into());
        self
    }

    /// Whether `namespace` is one the harness keeps.
    #[must_use]
    pub fn is_native(&self, namespace: &str) -> bool {
        self.native.contains(namespace)
    }

    /// How many tools are registered.
    #[must_use]
    pub fn len(&self) -> usize {
        self.hooks.len()
    }

    /// Whether no tool is registered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.hooks.is_empty()
    }

    /// The tool at `exposed`, as `ai.<namespace>.<tool>`.
    #[must_use]
    pub fn get(&self, exposed: &str) -> Option<&ToolHook> {
        self.hooks.get(exposed)
    }

    /// Every registered tool, in address order.
    pub fn hooks(&self) -> impl Iterator<Item = &ToolHook> {
        self.hooks.values()
    }

    /// The audit lines, in the order the calls happened.
    #[must_use]
    pub fn audit(&self) -> &[Audit] {
        &self.audit
    }

    /// Register `hook` for the addon `manifest` declares.
    ///
    /// Three things are checked before the hook is callable: the manifest holds
    /// `tool:register`; a `wasm` addon's id is not a native namespace; and the
    /// address is not already taken. Returns the address the model calls.
    ///
    /// # Errors
    ///
    /// Returns [`Denial::Denied`] when the manifest does not declare
    /// `tool:register`; [`Denial::Collision`] when a `wasm` addon's id is a
    /// native namespace or when the address is already registered; and
    /// [`Denial::Invalid`] when the hook's addon is not the manifest's, which is
    /// a caller defect rather than an addon's.
    pub fn register(&mut self, manifest: &Manifest, mut hook: ToolHook) -> Result<String, Denial> {
        if hook.addon != *manifest.id() {
            return Err(self.refuse(
                manifest,
                &hook.tool,
                Denial::Invalid {
                    name: hook.tool.clone(),
                    reason: format!(
                        "belongs to addon `{}` but was registered for `{}`",
                        hook.addon,
                        manifest.id()
                    ),
                },
            ));
        }
        if !manifest.grants(Capability::ToolRegister) {
            return Err(self.refuse(
                manifest,
                &hook.tool,
                Denial::denied(manifest.id().as_str(), Capability::ToolRegister.tag()),
            ));
        }
        let exposed = if manifest.kind() == Kind::Wasm {
            // The addon is the namespace function, so its id is the namespace
            // and the native names are not its to take.
            if self.native.contains(manifest.id().as_str()) {
                return Err(self.refuse(
                    manifest,
                    &hook.tool,
                    Denial::Collision {
                        addon: manifest.id().to_string(),
                        name: hook.tool.clone(),
                        holder: format!(
                            "the native `{}` namespace, which the harness declares",
                            manifest.id()
                        ),
                    },
                ));
            }
            format!("ai.{}.{}", manifest.id(), hook.tool)
        } else {
            format!("ai.addons.{}.{}", manifest.id(), hook.tool)
        };
        if let Some(existing) = self.hooks.get(&exposed) {
            return Err(self.refuse(
                manifest,
                &exposed,
                Denial::Collision {
                    addon: manifest.id().to_string(),
                    name: exposed.clone(),
                    holder: format!("addon `{}`", existing.addon),
                },
            ));
        }
        hook.exposed.clone_from(&exposed);
        self.audit.push(Audit {
            addon: manifest.id().to_string(),
            capability: Capability::ToolRegister.tag().to_owned(),
            world: crate::replen_addons::World::Tool,
            name: exposed.clone(),
            outcome: AuditOutcome::Registered,
        });
        self.hooks.insert(exposed.clone(), hook);
        Ok(exposed)
    }

    /// Run the tool at `exposed` with `arguments`, through the one host.
    ///
    /// The model is the only caller a tool has, so there is no caller check
    /// here: the tool's existence is the registration, and the registration was
    /// gated.
    ///
    /// # Errors
    ///
    /// Returns [`Denial::Unknown`] when no tool carries the address, and the
    /// host's own denial otherwise.
    pub fn invoke(
        &mut self,
        exposed: &str,
        arguments: &str,
        host: &mut dyn HookHost,
    ) -> Result<String, Denial> {
        let Some(hook) = self.hooks.get(exposed) else {
            return Err(Denial::Unknown {
                name: exposed.to_owned(),
            });
        };
        let call = Call::Tool {
            addon: hook.addon.clone(),
            arguments: arguments.to_owned(),
        };
        let audit = Audit {
            addon: call.addon().to_string(),
            capability: call.capability().to_owned(),
            world: call.world(),
            name: exposed.to_owned(),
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
            capability: Capability::ToolRegister.tag().to_owned(),
            world: crate::replen_addons::World::Tool,
            name: name.to_owned(),
            outcome: AuditOutcome::Refused(denial.to_string()),
        });
        denial
    }
}

/// Whether `text` is the member half of a `namespace.member` name.
///
/// Lowercase ASCII letters, digits and `_`, starting with a letter: the shape a
/// Python attribute has, because the model reaches the tool as one.
pub(crate) fn is_member(text: &str) -> bool {
    let mut bytes = text.bytes();
    bytes.next().is_some_and(|byte| byte.is_ascii_lowercase())
        && bytes.all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::{ToolHook, Tools};
    use crate::replen_addons::manifest::{AddonName, Manifest};
    use crate::replen_addons::{AuditOutcome, Call, Denial, HookHost, World};
    use crate::replen_testkit::TempDir;

    /// A manifest on disk for an addon called `id`, loaded and then dropped
    /// with its directory: the digest is computed when it is parsed.
    fn manifest(
        label: &str,
        id: &str,
        kind: &str,
        capabilities: &str,
    ) -> Result<Manifest, Box<dyn std::error::Error>> {
        let root = TempDir::new(label)?;
        let directory = root.path().join(id);
        fs::create_dir_all(&directory)?;
        fs::write(
            directory.join("addon.toml"),
            format!(
                "id = \"{id}\"\nversion = \"0.1.0\"\napi = \"1.0\"\nkind = \"{kind}\"\n\
                 entry = \"component.wasm\"\ncapabilities = {capabilities}\n"
            ),
        )?;
        fs::write(directory.join("component.wasm"), b"wasm bytes")?;
        Ok(Manifest::load(&directory.join("addon.toml"))?)
    }

    /// A host that answers every call and remembers which world it was asked.
    #[derive(Default)]
    struct Recording {
        calls: Vec<Call>,
        refusal: Option<Denial>,
    }

    impl HookHost for Recording {
        fn call(&mut self, call: Call) -> Result<String, Denial> {
            self.calls.push(call);
            self.refusal
                .as_ref()
                .map_or_else(|| Ok(String::from("done")), |denial| Err(denial.clone()))
        }
    }

    fn addon(id: &str) -> Result<AddonName, Box<dyn std::error::Error>> {
        Ok(AddonName::parse(id)?)
    }

    #[test]
    fn an_addon_tool_reaches_the_tool_world() -> Result<(), Box<dyn std::error::Error>> {
        let manifest = manifest("addons-tool", "triage", "wasm", "[\"tool:register\"]")?;
        let mut tools = Tools::new(["fs", "git"]);
        let exposed = tools.register(
            &manifest,
            ToolHook::new(
                manifest.id(),
                "classify",
                "{\"type\":\"object\"}",
                "sort a build log",
            )?,
        )?;
        assert_eq!(exposed, "ai.triage.classify");
        assert_eq!(tools.len(), 1);

        let mut host = Recording::default();
        let answer = tools.invoke("ai.triage.classify", "{\"line\":\"error\"}", &mut host)?;
        assert_eq!(answer, "done");
        assert_eq!(host.calls.len(), 1);
        assert_eq!(
            host.calls[0],
            Call::Tool {
                addon: addon("triage")?,
                arguments: String::from("{\"line\":\"error\"}"),
            }
        );
        assert_eq!(host.calls[0].world(), World::Tool);
        assert_eq!(host.calls[0].capability(), "tool:register");

        let outcomes: Vec<&AuditOutcome> = tools.audit().iter().map(|line| &line.outcome).collect();
        assert_eq!(
            outcomes,
            [&AuditOutcome::Registered, &AuditOutcome::Answered]
        );
        assert_eq!(tools.audit()[1].addon, "triage");
        assert_eq!(tools.audit()[1].world, World::Tool);
        Ok(())
    }

    #[test]
    fn a_tool_of_another_kind_is_reached_through_the_addons_namespace()
    -> Result<(), Box<dyn std::error::Error>> {
        let manifest = manifest("addons-tool-mcp", "notes", "mcp", "[\"tool:register\"]")?;
        let mut tools = Tools::new(["fs"]);
        let exposed = tools.register(
            &manifest,
            ToolHook::new(manifest.id(), "search", "{}", "search the notes")?,
        )?;
        assert_eq!(exposed, "ai.addons.notes.search");
        Ok(())
    }

    #[test]
    fn an_addon_tool_that_collides_with_a_native_namespace_is_refused()
    -> Result<(), Box<dyn std::error::Error>> {
        let manifest = manifest("addons-tool-collide", "fs", "wasm", "[\"tool:register\"]")?;
        let mut tools = Tools::new(["fs", "git"]);
        let error = tools.register(
            &manifest,
            ToolHook::new(manifest.id(), "read", "{}", "read a file")?,
        );
        let Err(denial) = error else {
            panic!("a tool was registered over the native namespace");
        };
        assert!(matches!(denial, Denial::Collision { .. }), "{denial:?}");
        let message = denial.to_string();
        assert!(message.contains("addon `fs`"), "{message}");
        assert!(message.contains("`read`"), "{message}");
        assert!(message.contains("native `fs` namespace"), "{message}");
        // Refused, not shadowed: nothing was registered and the refusal is
        // audited.
        assert!(tools.is_empty());
        assert_eq!(tools.audit().len(), 1);
        assert!(matches!(tools.audit()[0].outcome, AuditOutcome::Refused(_)));
        Ok(())
    }

    #[test]
    fn an_addon_tool_without_tool_register_is_denied_by_addon_and_capability()
    -> Result<(), Box<dyn std::error::Error>> {
        let manifest = manifest("addons-tool-gate", "triage", "wasm", "[\"plan:read\"]")?;
        let mut tools = Tools::new(["fs"]);
        let error = tools.register(
            &manifest,
            ToolHook::new(manifest.id(), "classify", "{}", "sort a build log")?,
        );
        let Err(denial) = error else {
            panic!("a tool was registered without `tool:register`");
        };
        assert_eq!(
            denial,
            Denial::denied("triage", "tool:register"),
            "the denial names the addon and the capability"
        );
        assert!(denial.to_string().contains("addon `triage`"));
        assert!(denial.to_string().contains("`tool:register`"));
        assert!(tools.is_empty());
        Ok(())
    }

    #[test]
    fn a_second_tool_at_the_same_address_is_refused() -> Result<(), Box<dyn std::error::Error>> {
        let manifest = manifest("addons-tool-dup", "triage", "wasm", "[\"tool:register\"]")?;
        let mut tools = Tools::new(["fs"]);
        tools.register(
            &manifest,
            ToolHook::new(manifest.id(), "classify", "{}", "first")?,
        )?;
        let error = tools.register(
            &manifest,
            ToolHook::new(manifest.id(), "classify", "{}", "second")?,
        );
        let Err(denial) = error else {
            panic!("a second tool at one address was registered");
        };
        assert!(matches!(denial, Denial::Collision { .. }), "{denial:?}");
        assert_eq!(tools.len(), 1);
        assert_eq!(
            tools.get("ai.triage.classify").map(ToolHook::summary),
            Some("first"),
            "the first tool is not replaced"
        );
        Ok(())
    }

    #[test]
    fn a_tool_the_host_refuses_is_audited_and_not_answered()
    -> Result<(), Box<dyn std::error::Error>> {
        let manifest = manifest(
            "addons-tool-refused",
            "triage",
            "wasm",
            "[\"tool:register\"]",
        )?;
        let mut tools = Tools::new(["fs"]);
        tools.register(
            &manifest,
            ToolHook::new(manifest.id(), "classify", "{}", "sort a build log")?,
        )?;
        let mut host = Recording {
            calls: Vec::new(),
            refusal: Some(Denial::denied("triage", "tool:call")),
        };
        let error = tools.invoke("ai.triage.classify", "{}", &mut host);
        assert_eq!(error, Err(Denial::denied("triage", "tool:call")));
        let Some(last) = tools.audit().last() else {
            panic!("the refusal was not audited");
        };
        assert!(
            matches!(&last.outcome, AuditOutcome::Refused(reason) if reason.contains("tool:call")),
            "{last:?}"
        );
        Ok(())
    }

    #[test]
    fn an_unknown_address_is_refused_by_name() -> Result<(), Box<dyn std::error::Error>> {
        let mut tools = Tools::new(["fs"]);
        let mut host = Recording::default();
        let error = tools.invoke("ai.triage.classify", "{}", &mut host);
        assert_eq!(
            error,
            Err(Denial::Unknown {
                name: String::from("ai.triage.classify"),
            })
        );
        assert_eq!(host.calls.len(), 0, "the host was asked for nothing");
        Ok(())
    }
}
