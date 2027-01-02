//! Render hooks: the block kind an addon claims, and the renderer it replaces.
//!
//! A block the client draws has a *kind* - `diff`, `chart`, `triage` - and the
//! client has a default renderer for a block it does not recognise. An addon can
//! claim one kind and draw it itself. Claiming is gated on `ui:pane`, a kind is
//! refused rather than shadowed, and every draw is audited.
//!
//! # The default renderer always wins a tie
//!
//! A render hook is an enhancement, never a dependency. [`Renders::render`]
//! falls back to [`default_render`] when no hook claims the kind, when the
//! claiming addon has been disabled, and when the addon refuses or fails. The
//! block is never hidden behind a missing addon: a client that cannot draw a
//! block is worse than a client that draws it plainly.
//!
//! Disabling is the host's news, not this crate's guess. The component host
//! marks an addon failed and reports it; the caller passes that to
//! [`Renders::disable`], and from then on the kind falls back. There is no
//! second notion of "disabled" here.
//!
//! The handler is the addon's `render` export in `render-addon`
//! (`wit/render.wit`), reached through [`HookHost`].

use std::collections::{BTreeMap, BTreeSet};

use crate::replen_addons::capability::Capability;
use crate::replen_addons::manifest::{AddonName, Manifest};
use crate::replen_addons::{Audit, AuditOutcome, Call, Denial, HookHost};

/// The renderer a client uses when no addon draws the block.
///
/// A claimed kind the harness has no hook for is shown as it arrived, in a
/// fenced block labelled with the kind, so the reader sees both the content and
/// what it was meant to be. This is the fallback the item means by "the default
/// renderer applies": the block is never dropped.
#[must_use]
pub fn default_render(kind: &str, block: &str) -> String {
    format!("```{kind}\n{block}\n```\n")
}

/// One block kind an addon claims and renders.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct RenderHook {
    addon: AddonName,
    kind: String,
}

impl RenderHook {
    /// A hook claiming the block kind `kind`.
    ///
    /// The kind is the tag the client puts on a block - a slug, because it is
    /// written in a fence and in a document.
    ///
    /// # Errors
    ///
    /// Returns [`Denial::Invalid`] when `kind` is not a lowercase slug.
    pub fn new(addon: &AddonName, kind: &str) -> Result<Self, Denial> {
        let well_formed = !kind.is_empty()
            && kind
                .bytes()
                .next()
                .is_some_and(|byte| byte.is_ascii_lowercase())
            && kind.bytes().all(|byte| {
                byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-' || byte == b'_'
            });
        if !well_formed {
            return Err(Denial::Invalid {
                name: kind.to_owned(),
                reason: String::from(
                    "is not a block kind; a block kind is lowercase ASCII letters, digits, `-` \
                     and `_`, and starts with a letter",
                ),
            });
        }
        Ok(Self {
            addon: addon.clone(),
            kind: kind.to_owned(),
        })
    }

    /// The addon that draws the block.
    #[must_use]
    pub const fn addon(&self) -> &AddonName {
        &self.addon
    }

    /// The block kind it claims.
    #[must_use]
    pub fn kind(&self) -> &str {
        &self.kind
    }
}

/// A drawn block, and the addon that drew it when one did.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Rendered {
    /// The text the client shows.
    pub text: String,
    /// The addon that drew it, or `None` when the default renderer did.
    pub hook: Option<AddonName>,
}

/// Every render hook the active addons registered, and the audit of each draw.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Renders {
    hooks: BTreeMap<String, RenderHook>,
    disabled: BTreeSet<AddonName>,
    audit: Vec<Audit>,
}

impl Renders {
    /// An empty table, with every addon enabled.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            hooks: BTreeMap::new(),
            disabled: BTreeSet::new(),
            audit: Vec::new(),
        }
    }

    /// How many kinds are claimed.
    #[must_use]
    pub fn len(&self) -> usize {
        self.hooks.len()
    }

    /// Whether no kind is claimed.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.hooks.is_empty()
    }

    /// The hook claiming `kind`.
    #[must_use]
    pub fn get(&self, kind: &str) -> Option<&RenderHook> {
        self.hooks.get(kind)
    }

    /// Every claimed kind, in kind order.
    pub fn hooks(&self) -> impl Iterator<Item = &RenderHook> {
        self.hooks.values()
    }

    /// The audit lines, in the order the draws happened.
    #[must_use]
    pub fn audit(&self) -> &[Audit] {
        &self.audit
    }

    /// Register `hook` for the addon `manifest` declares.
    ///
    /// # Errors
    ///
    /// Returns [`Denial::Denied`] when the manifest does not declare `ui:pane`,
    /// [`Denial::Collision`] when the kind is already claimed, and
    /// [`Denial::Invalid`] when the hook's addon is not the manifest's.
    pub fn register(&mut self, manifest: &Manifest, hook: RenderHook) -> Result<(), Denial> {
        if hook.addon != *manifest.id() {
            return Err(self.refuse(
                manifest,
                &hook.kind,
                Denial::Invalid {
                    name: hook.kind.clone(),
                    reason: format!(
                        "belongs to addon `{}` but was registered for `{}`",
                        hook.addon,
                        manifest.id()
                    ),
                },
            ));
        }
        if !manifest.grants(Capability::UiPane) {
            return Err(self.refuse(
                manifest,
                &hook.kind,
                Denial::denied(manifest.id().as_str(), Capability::UiPane.tag()),
            ));
        }
        if let Some(existing) = self.hooks.get(&hook.kind) {
            return Err(self.refuse(
                manifest,
                &hook.kind,
                Denial::Collision {
                    addon: manifest.id().to_string(),
                    name: hook.kind.clone(),
                    holder: format!("addon `{}`", existing.addon),
                },
            ));
        }
        self.audit.push(Audit {
            addon: manifest.id().to_string(),
            capability: Capability::UiPane.tag().to_owned(),
            world: crate::replen_addons::World::Render,
            name: hook.kind.clone(),
            outcome: AuditOutcome::Registered,
        });
        self.hooks.insert(hook.kind.clone(), hook);
        Ok(())
    }

    /// Mark `addon` disabled, so the kinds it claims fall back to the default
    /// renderer.
    ///
    /// The host disables an addon that trapped or hit a limit; this is the
    /// registry's copy of that fact. A disabled addon keeps its claims, so
    /// re-enabling it does not need a reload; only the draw falls back.
    pub fn disable(&mut self, addon: &AddonName) {
        self.disabled.insert(addon.clone());
    }

    /// Whether `addon` is disabled.
    #[must_use]
    pub fn is_disabled(&self, addon: &AddonName) -> bool {
        self.disabled.contains(addon)
    }

    /// Draw a `kind` block, through the claiming addon when there is one.
    ///
    /// Never fails: a missing hook, a disabled addon and a refused call all
    /// return the default renderer, with `hook: None` saying which one drew it.
    pub fn render(&mut self, kind: &str, block: &str, host: &mut dyn HookHost) -> Rendered {
        let Some(hook) = self.hooks.get(kind) else {
            self.audit.push(Audit {
                addon: String::from("<none>"),
                capability: Capability::UiPane.tag().to_owned(),
                world: crate::replen_addons::World::Render,
                name: kind.to_owned(),
                outcome: AuditOutcome::FellBack,
            });
            return Rendered {
                text: default_render(kind, block),
                hook: None,
            };
        };
        let addon = hook.addon.clone();
        if self.disabled.contains(&addon) {
            self.audit.push(Audit {
                addon: addon.to_string(),
                capability: Capability::UiPane.tag().to_owned(),
                world: crate::replen_addons::World::Render,
                name: kind.to_owned(),
                outcome: AuditOutcome::FellBack,
            });
            return Rendered {
                text: default_render(kind, block),
                hook: None,
            };
        }
        let call = Call::Render {
            addon: addon.clone(),
            block: block.to_owned(),
        };
        let audit = Audit {
            addon: addon.to_string(),
            capability: call.capability().to_owned(),
            world: call.world(),
            name: kind.to_owned(),
            outcome: AuditOutcome::Answered,
        };
        match host.call(call) {
            Ok(text) => {
                self.audit.push(audit);
                Rendered {
                    text,
                    hook: Some(addon),
                }
            }
            Err(denial) => {
                // A refusal never hides the block: the client draws it plainly
                // and the audit says why the hook did not.
                self.audit.push(Audit {
                    outcome: AuditOutcome::Refused(denial.to_string()),
                    ..audit
                });
                Rendered {
                    text: default_render(kind, block),
                    hook: None,
                }
            }
        }
    }

    /// Audit a refused registration and hand the denial back.
    fn refuse(&mut self, manifest: &Manifest, name: &str, denial: Denial) -> Denial {
        self.audit.push(Audit {
            addon: manifest.id().to_string(),
            capability: Capability::UiPane.tag().to_owned(),
            world: crate::replen_addons::World::Render,
            name: name.to_owned(),
            outcome: AuditOutcome::Refused(denial.to_string()),
        });
        denial
    }
}

impl Default for Renders {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::{RenderHook, Renders, default_render};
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
        refusal: Option<Denial>,
    }

    impl HookHost for Recording {
        fn call(&mut self, call: Call) -> Result<String, Denial> {
            self.calls.push(call);
            self.refusal.as_ref().map_or_else(
                || Ok(String::from("| a | b |\n|---|---|\n")),
                |denial| Err(denial.clone()),
            )
        }
    }

    fn addon(id: &str) -> Result<AddonName, Box<dyn std::error::Error>> {
        Ok(AddonName::parse(id)?)
    }

    #[test]
    fn a_render_hook_draws_the_kind_it_claims() -> Result<(), Box<dyn std::error::Error>> {
        let manifest = manifest("addons-render", "triage", "[\"ui:pane\"]")?;
        let mut renders = Renders::new();
        renders.register(&manifest, RenderHook::new(manifest.id(), "triage")?)?;
        let mut host = Recording::default();
        let drawn = renders.render("triage", "error: boom", &mut host);
        assert_eq!(drawn.text, "| a | b |\n|---|---|\n");
        assert_eq!(drawn.hook, Some(addon("triage")?));
        assert_eq!(host.calls.len(), 1);
        assert_eq!(
            host.calls[0],
            Call::Render {
                addon: addon("triage")?,
                block: String::from("error: boom"),
            }
        );
        assert_eq!(host.calls[0].world(), World::Render);
        assert_eq!(host.calls[0].capability(), "ui:pane");
        let outcomes: Vec<&AuditOutcome> =
            renders.audit().iter().map(|line| &line.outcome).collect();
        assert_eq!(
            outcomes,
            [&AuditOutcome::Registered, &AuditOutcome::Answered]
        );
        Ok(())
    }

    #[test]
    fn a_render_hook_falls_back_when_the_addon_is_disabled()
    -> Result<(), Box<dyn std::error::Error>> {
        let manifest = manifest("addons-render-disabled", "triage", "[\"ui:pane\"]")?;
        let mut renders = Renders::new();
        renders.register(&manifest, RenderHook::new(manifest.id(), "triage")?)?;
        renders.disable(&addon("triage")?);
        let mut host = Recording::default();
        let drawn = renders.render("triage", "error: boom", &mut host);
        assert_eq!(drawn.text, default_render("triage", "error: boom"));
        assert_eq!(drawn.hook, None);
        assert_eq!(host.calls.len(), 0, "a disabled addon was asked to draw");
        let Some(last) = renders.audit().last() else {
            panic!("the fallback was not audited");
        };
        assert_eq!(last.outcome, AuditOutcome::FellBack);
        assert_eq!(last.addon, "triage");
        Ok(())
    }

    #[test]
    fn a_block_no_hook_claims_uses_the_default_renderer() {
        let mut renders = Renders::new();
        let mut host = Recording::default();
        let drawn = renders.render("chart", "1,2,3", &mut host);
        assert_eq!(drawn.text, "```chart\n1,2,3\n```\n");
        assert_eq!(drawn.hook, None);
        assert_eq!(host.calls.len(), 0);
        assert_eq!(renders.audit()[0].outcome, AuditOutcome::FellBack);
    }

    #[test]
    fn a_render_hook_that_refuses_still_draws_the_block() -> Result<(), Box<dyn std::error::Error>>
    {
        let manifest = manifest("addons-render-refused", "triage", "[\"ui:pane\"]")?;
        let mut renders = Renders::new();
        renders.register(&manifest, RenderHook::new(manifest.id(), "triage")?)?;
        let mut host = Recording {
            calls: Vec::new(),
            refusal: Some(Denial::denied("triage", "ui:pane")),
        };
        let drawn = renders.render("triage", "error: boom", &mut host);
        assert_eq!(drawn.text, default_render("triage", "error: boom"));
        assert_eq!(drawn.hook, None);
        let Some(last) = renders.audit().last() else {
            panic!("the refusal was not audited");
        };
        assert!(
            matches!(&last.outcome, AuditOutcome::Refused(reason) if reason.contains("ui:pane")),
            "{last:?}"
        );
        Ok(())
    }

    #[test]
    fn a_render_hook_without_ui_pane_is_denied() -> Result<(), Box<dyn std::error::Error>> {
        let manifest = manifest("addons-render-gate", "triage", "[\"plan:read\"]")?;
        let mut renders = Renders::new();
        let error = renders.register(&manifest, RenderHook::new(manifest.id(), "triage")?);
        assert_eq!(error, Err(Denial::denied("triage", "ui:pane")));
        assert!(renders.is_empty());
        Ok(())
    }

    #[test]
    fn a_kind_claimed_twice_is_refused() -> Result<(), Box<dyn std::error::Error>> {
        let manifest = manifest("addons-render-dup", "triage", "[\"ui:pane\"]")?;
        let mut renders = Renders::new();
        renders.register(&manifest, RenderHook::new(manifest.id(), "diff")?)?;
        let error = renders.register(&manifest, RenderHook::new(manifest.id(), "diff")?);
        let Err(denial) = error else {
            panic!("a second hook claimed one kind");
        };
        assert!(matches!(denial, Denial::Collision { .. }), "{denial:?}");
        assert_eq!(renders.len(), 1);
        Ok(())
    }
}
