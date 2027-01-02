//! The addon registry: manifests, capabilities, pins and load order.
//!
//! An addon is a directory under the marker's `addons/` holding an `addon.toml`
//! and the entry that file names. It declares its name, its version, the addon
//! API it targets, how it is loaded, what must load before it, and what it may
//! ask the
//! harness for. The registry file pins every installed addon by version and by
//! content, so the `addon.toml` in the tree and the one file it names as its
//! entry are the bytes that were reviewed. Nothing else in the directory is
//! covered: `install` copies those two files and no others, and a third file
//! dropped beside them is neither copied nor refused.
//!
//! ```no_run
//! use replen_base::replen_addons::Registry;
//!
//! let registry = Registry::load(std::path::Path::new("."))?;
//! for addon in registry.activation_order() {
//!     println!("{} {} {}", addon.order().unwrap_or(0), addon.id(), addon.version());
//! }
//! # Ok::<(), replen_base::replen_addons::AddonError>(())
//! ```
//!
//! # The four properties this crate is built around
//!
//! 1. **An undeclared capability is refused at load.** [`Capability`] is a
//!    closed set, and a manifest naming one outside it fails
//!    [`Registry::load`], naming the addon and the string. Not at first use: an
//!    addon that runs until it needs something is an addon that half-works, and
//!    the half that fails does so in the middle of the operator's task.
//! 2. **The lockfile is reproducible.** [`Lockfile::render`] writes the pins in
//!    id order and writes no derived value, so rendering the same pins twice is
//!    byte-identical, and a changed version or a changed byte shows up in the
//!    pin for that addon - both the `version` and the `digest` line, because the
//!    digest is a hash of the manifest the version lives in.
//! 3. **A malformed manifest is refused by file and key.** [`AddonError::Invalid`]
//!    carries the path and the key as the author spelled it -
//!    `capabilities[2]`, `addon.triage.digest` - the way `replen-workspace` and
//!    `replen-skills` refuse theirs.
//! 4. **The registry file is not settings.** `replen-config` names it in
//!    `FOREIGN` and skips it, so its keys are never read as configuration and
//!    this crate can refuse an unknown key at its top level. One file, one
//!    reader, one meaning.
//!
//! # What an addon cannot ask for
//!
//! There is no capability for ambient filesystem, network, secrets or process
//! access, and there is no key in either file that names a remote. ADR-0003
//! puts both of those outside what layer 4 may change, and the way they are
//! kept out is structural rather than a check: no spelling of them is a
//! capability, and no field can carry a URL. An addon is vendored in git and
//! pinned; nothing is fetched at run time.
//!
//! # The three hooks
//!
//! An addon can add a tool, a slash command and a way to render a block. Each
//! kind has a registry here - [`tools::Tools`], [`commands::Commands`],
//! [`render::Renders`] - and each registration is gated on the capability the
//! manifest declares (`tool:register`, `command:register`, `ui:pane`), refuses
//! a name that is already taken instead of shadowing it, and leaves an
//! [`Audit`] line behind.
//!
//! A hook carries no code. It is a name, the addon it belongs to and the world
//! it runs in; the call it produces is a [`Call`], whose variant is the world
//! `wit/` defines for that kind - `tool-addon`, `command-addon`,
//! `render-addon`, `event-addon`. The caller hands that call to the one host,
//! `crate::replen_wasm::WasmHost::run`, through [`HookHost`]. Nothing here compiles,
//! loads, grants or runs anything, so a hook cannot reach the harness except
//! through the component host and the grant that host was given.
//!
//! # What is not here
//!
//! The component host. Loading a `wasm` addon's code, and giving it the host
//! functions its capabilities name, is `X7.3`; this crate decides what may be
//! loaded and in which order, and refuses everything it cannot vouch for before
//! any code runs.
//!
//! There is no clock and no database here either: every function is a pure
//! reading of files plus a write of one file, so a registry loaded twice is the
//! same registry.

#![deny(missing_docs)]

pub mod capability;
pub mod commands;
pub mod error;
pub mod lockfile;
pub mod manifest;
pub mod registry;
pub mod render;
pub mod sha256;
pub mod tools;

pub use capability::Capability;
pub use commands::{Argument, Caller, CommandHook, Commands};
pub use error::AddonError;
pub use lockfile::{FORMAT_VERSION, Lockfile, Pin, State, registry_file, registry_path};
pub use manifest::{API, AddonName, Kind, MANIFEST, MAX_NAME, Manifest};
pub use registry::{Installed, Registry, addons_dir};
pub use render::{RenderHook, Rendered, Renders, default_render};
pub use sha256::Digest;
pub use tools::{ToolHook, Tools};

use core::fmt;

/// The four worlds `wit/` defines for a component addon.
///
/// This is the closed set of ways an addon's code can be entered. Each variant
/// names one `world` declaration in `wit/`, and [`World::tag`] is that
/// declaration's name verbatim, so a fifth world cannot appear here without a
/// `wit/` change and a red test (`the_worlds_are_the_ones_wit_defines`).
///
/// A hook chooses one of these and never invents one: a tool runs in
/// [`World::Tool`], a slash command in [`World::Command`], a render hook in
/// [`World::Render`], and an event reaction - the fourth world, registered by
/// the item that owns it - in [`World::Event`].
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum World {
    /// `tool-addon`: the component exports `replen:addon/tool`.
    Tool,
    /// `command-addon`: the component exports `replen:addon/command`.
    Command,
    /// `render-addon`: the component exports `replen:addon/render`.
    Render,
    /// `event-addon`: the component exports `replen:addon/event`.
    Event,
}

impl World {
    /// Every world, in the order `wit/` declares them.
    pub const ALL: &'static [Self] = &[Self::Tool, Self::Command, Self::Render, Self::Event];

    /// The `world` declaration's name in `wit/`.
    #[must_use]
    pub const fn tag(self) -> &'static str {
        match self {
            Self::Tool => "tool-addon",
            Self::Command => "command-addon",
            Self::Render => "render-addon",
            Self::Event => "event-addon",
        }
    }

    /// The interface the world exports.
    #[must_use]
    pub const fn interface(self) -> &'static str {
        match self {
            Self::Tool => "tool",
            Self::Command => "command",
            Self::Render => "render",
            Self::Event => "event",
        }
    }
}

impl fmt::Display for World {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.tag())
    }
}

/// One call to an addon's code, in the world that carries it.
///
/// The variant is the world: [`Call::Tool`] is `tool-addon`, [`Call::Command`]
/// is `command-addon` and [`Call::Render`] is `render-addon`. The caller turns
/// it into the `crate::replen_wasm::AddonCall` variant of the same name and hands it to
/// the host, which is the only place a component is instantiated.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Call {
    /// A tool handler, with the arguments the model supplied.
    Tool {
        /// The addon whose `tool` export runs.
        addon: AddonName,
        /// The arguments, exactly as the model supplied them.
        arguments: String,
    },
    /// A slash-command handler, with the words the user typed after the name.
    Command {
        /// The addon whose `command` export runs.
        addon: AddonName,
        /// The words, without the command name.
        arguments: Vec<String>,
    },
    /// A render hook, with the block the client asked the addon to render.
    Render {
        /// The addon whose `render` export runs.
        addon: AddonName,
        /// The block's content.
        block: String,
    },
}

impl Call {
    /// The world this call runs in.
    #[must_use]
    pub const fn world(&self) -> World {
        match self {
            Self::Tool { .. } => World::Tool,
            Self::Command { .. } => World::Command,
            Self::Render { .. } => World::Render,
        }
    }

    /// The addon the call runs.
    #[must_use]
    pub const fn addon(&self) -> &AddonName {
        match self {
            Self::Tool { addon, .. } | Self::Command { addon, .. } | Self::Render { addon, .. } => {
                addon
            }
        }
    }

    /// The capability that put the hook in place, which is the capability the
    /// audit line names.
    #[must_use]
    pub const fn capability(&self) -> &'static str {
        match self {
            Self::Tool { .. } => "tool:register",
            Self::Command { .. } => "command:register",
            Self::Render { .. } => "ui:pane",
        }
    }
}

/// A typed refusal from a hook registry or from the host behind it.
///
/// The shape is the component host's (`X7.3`): a capability denial always names
/// the addon and the capability, so a refusal teaches the operator which half
/// to change instead of saying only "denied". The remaining variants are the
/// registry's own refusals - a name already taken, a name nobody registered, a
/// command asked to run for the model - and the host's failure carried through
/// unchanged.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Denial {
    /// The addon does not hold `capability`, so the hook is not registered or
    /// the call does not run.
    Denied {
        /// The addon's id.
        addon: String,
        /// The capability tag that was not granted.
        capability: String,
    },
    /// The name is already taken. A collision is refused, never shadowed: a
    /// second hook under the same name would silently replace the first.
    Collision {
        /// The addon that asked for the name.
        addon: String,
        /// The name it asked for.
        name: String,
        /// Who holds the name today.
        holder: String,
    },
    /// No hook is registered under this name.
    Unknown {
        /// The name that was called.
        name: String,
    },
    /// A slash command was invoked by the model. A command runs on user
    /// invocation only.
    Model {
        /// The addon that declares the command.
        addon: String,
        /// The command's name.
        command: String,
    },
    /// A hook cannot be registered as written, or was called with the wrong
    /// arguments.
    Invalid {
        /// The name the refusal is about.
        name: String,
        /// What is wrong, in one clause.
        reason: String,
    },
    /// The host refused or failed the call for its own reason.
    Failed {
        /// The machine-readable tag, from `docs/errors.md`.
        code: String,
        /// The sentence a human reads.
        message: String,
    },
}

impl Denial {
    /// The denial for an addon that does not hold `capability`.
    #[must_use]
    pub fn denied(addon: impl Into<String>, capability: impl Into<String>) -> Self {
        Self::Denied {
            addon: addon.into(),
            capability: capability.into(),
        }
    }
}

impl fmt::Display for Denial {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Denied { addon, capability } => {
                write!(f, "addon `{addon}` was not granted `{capability}`")
            }
            Self::Collision {
                addon,
                name,
                holder,
            } => write!(
                f,
                "addon `{addon}` may not register `{name}`: the name is held by {holder}"
            ),
            Self::Unknown { name } => write!(f, "no addon hook is registered as `{name}`"),
            Self::Model { addon, command } => write!(
                f,
                "`/{command}` (addon `{addon}`) runs on user invocation, not on the model's"
            ),
            Self::Invalid { name, reason } => write!(f, "`{name}` {reason}"),
            Self::Failed { code, message } => write!(f, "`{code}`: {message}"),
        }
    }
}

impl std::error::Error for Denial {}

/// What happened on one audit line.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum AuditOutcome {
    /// The hook was registered and is callable.
    Registered,
    /// The call reached the host and the addon answered.
    Answered,
    /// The call was refused; the denial is the reason.
    Refused(String),
    /// The default renderer drew the block because no hook was active.
    FellBack,
}

/// One line of the addon audit: who was called, in which world, and what
/// happened.
///
/// Every registration and every call appends one. The registry is a value, not
/// a log sink, so the lines are read by the caller that owns the audit store
/// (`replen-events`) rather than written from here.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Audit {
    /// The addon the line is about.
    pub addon: String,
    /// The capability that authorized the hook: `tool:register`,
    /// `command:register` or `ui:pane`.
    pub capability: String,
    /// The world the hook runs in.
    pub world: World,
    /// The hook's name as registered.
    pub name: String,
    /// What happened.
    pub outcome: AuditOutcome,
}

/// The seam between a hook registry and the one component host.
///
/// There is exactly one implementation in the tree: an adapter over
/// `crate::replen_wasm::WasmHost::run`, holding the component bytes, the grant and the
/// session. The trait exists so the registries never hold any of those, and so
/// a test can watch which world a hook chose. An implementation that ran an
/// addon without the component host would be a bypass of the grant, and the
/// type cannot do that: it is handed a [`Call`] and nothing else.
pub trait HookHost {
    /// Run `call` in its world and return the addon's answer.
    ///
    /// # Errors
    ///
    /// Returns [`Denial::Denied`] when the host's grant refuses the capability,
    /// [`Denial::Failed`] when the addon failed or a limit stopped it, and any
    /// other [`Denial`] the adapter maps a typed refusal onto.
    fn call(&mut self, call: Call) -> Result<String, Denial>;
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::World;

    #[test]
    fn the_worlds_are_the_ones_wit_defines() {
        assert_eq!(World::ALL.len(), 4, "the set of worlds is closed");
        for world in World::ALL {
            let path =
                std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-addons"))
                    .join("tests/fixtures/wit")
                    .join(format!("{}.wit", world.interface()));
            let text = fs::read_to_string(&path)
                .unwrap_or_else(|error| panic!("{} cannot be read: {error}", path.display()));
            assert!(
                text.contains(&format!("world {}", world.tag())),
                "{} declares no `world {}`",
                path.display(),
                world.tag()
            );
            assert!(
                text.contains(&format!("export {};", world.interface())),
                "{} does not export `{}`",
                path.display(),
                world.interface()
            );
        }
    }
}
