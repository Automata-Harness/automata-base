//! What one addon may ask the host to do, and over which resources.
//!
//! A grant is the host's half of a capability check. It is built by the caller
//! that already knows the addon's manifest and the operator's answer, and it
//! is intersected, never widened: an addon that declares `event:emit` in its
//! manifest still gets nothing from this type unless the grant carries
//! [`HostCapability::EmitEvent`].
//!
//! # Two tags have no manifest spelling
//!
//! [`HostCapability::CallTool`] (`tool:call`) and
//! [`HostCapability::ReadFile`] (`fs:read`) do not exist in
//! [`crate::replen_addons::Capability::ALL`]. That is deliberate: ADR-0003 rule 1 says an
//! addon may not ask for ambient filesystem or tool access in its manifest, and
//! X7.1's closed vocabulary keeps those words out. A grant is the other half -
//! the operator naming one tool or one root - so the two capabilities exist
//! only here, only after a human or a policy supplied the resource. A refusal
//! still names the tag, because the operator who reads it needs the same word
//! the grant used.
//!
//! # A grant names one addon
//!
//! The addon field is not decoration. The runner refuses a run whose grant
//! names another addon, so a grant cannot be copied from one component to the
//! next by accident.

use core::fmt;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use crate::replen_addons::{AddonName, Capability};

use crate::replen_wasm::error::WasmError;

/// One thing a component may ask the host for.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum HostCapability {
    /// Call a tool the grant also names.
    CallTool,
    /// Read a file under a root the grant also names.
    ReadFile,
    /// Publish an event into the session log.
    EmitEvent,
    /// Emit a render block for the client.
    RenderBlock,
}

impl HostCapability {
    /// Every capability this host knows, in declaration order.
    pub const ALL: &'static [Self] = &[
        Self::CallTool,
        Self::ReadFile,
        Self::EmitEvent,
        Self::RenderBlock,
    ];

    /// The tag the refusal prints.
    ///
    /// `event:emit` and `ui:pane` are also the manifest tags in
    /// [`crate::replen_addons::Capability`]; `tool:call` and `fs:read` are host-only, as
    /// the module documentation explains.
    #[must_use]
    pub const fn tag(self) -> &'static str {
        match self {
            Self::CallTool => "tool:call",
            Self::ReadFile => "fs:read",
            Self::EmitEvent => "event:emit",
            Self::RenderBlock => "ui:pane",
        }
    }
}

impl fmt::Display for HostCapability {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.tag())
    }
}

/// What one addon may do, and over which resources.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Grant {
    addon: AddonName,
    capabilities: BTreeSet<HostCapability>,
    tools: BTreeSet<String>,
    read_roots: Vec<PathBuf>,
}

impl Grant {
    /// An empty grant: no capability, no tool and no readable root.
    #[must_use]
    pub const fn new(addon: AddonName) -> Self {
        Self {
            addon,
            capabilities: BTreeSet::new(),
            tools: BTreeSet::new(),
            read_roots: Vec::new(),
        }
    }

    /// The addon this grant is for.
    #[must_use]
    pub const fn addon(&self) -> &AddonName {
        &self.addon
    }

    /// Add one capability.
    #[must_use]
    pub fn with_capability(mut self, capability: HostCapability) -> Self {
        self.capabilities.insert(capability);
        self
    }

    /// Name one callable tool. Naming a tool also grants
    /// [`HostCapability::CallTool`], because a tool allowlist with no
    /// capability is a grant nobody can use.
    #[must_use]
    pub fn with_tool(mut self, tool: impl Into<String>) -> Self {
        self.capabilities.insert(HostCapability::CallTool);
        self.tools.insert(tool.into());
        self
    }

    /// Name one directory under which files may be read. Naming a root also
    /// grants [`HostCapability::ReadFile`].
    ///
    /// The root is canonicalized here, once, so the check at read time compares
    /// two resolved paths. A symlink that pointed out of the root when the grant
    /// was built resolves to its target now, and the grant is the target the
    /// operator saw.
    ///
    /// # Errors
    ///
    /// Returns [`WasmError::ReadRoot`] when `root` cannot be canonicalized - it
    /// does not exist, or a component of it is not readable.
    pub fn with_read_root(mut self, root: impl AsRef<Path>) -> Result<Self, WasmError> {
        let path = root.as_ref();
        let resolved = std::fs::canonicalize(path).map_err(|source| WasmError::ReadRoot {
            path: path.to_path_buf(),
            source,
        })?;
        self.capabilities.insert(HostCapability::ReadFile);
        if !self.read_roots.contains(&resolved) {
            self.read_roots.push(resolved);
        }
        Ok(self)
    }

    /// Add the manifest capabilities that name a host call.
    ///
    /// `event:emit` and `ui:pane` are the only two tags the manifest and the
    /// host share. `tool:call` and `fs:read` have no manifest spelling (X7.1's
    /// closed set refuses them), so a manifest can never enable them; only
    /// [`Grant::with_tool`] and [`Grant::with_read_root`] can, and each names
    /// the resource. This method maps the registry's vocabulary onto the host's;
    /// the caller still decides whether the addon's declaration is consulted,
    /// and the resource remains the grant's to name.
    #[must_use]
    pub fn with_manifest_capabilities(
        mut self,
        capabilities: impl IntoIterator<Item = Capability>,
    ) -> Self {
        for capability in capabilities {
            match capability {
                Capability::EventEmit => {
                    self.capabilities.insert(HostCapability::EmitEvent);
                }
                Capability::UiPane => {
                    self.capabilities.insert(HostCapability::RenderBlock);
                }
                // Everything else is a registration right (`tool:register`,
                // `command:register`), a plan or vault right, or a subscription
                // (`event:subscribe`); none of them is one of this host's calls.
                _ => {}
            }
        }
        self
    }

    /// Whether the grant carries `capability`.
    #[must_use]
    pub fn allows(&self, capability: HostCapability) -> bool {
        self.capabilities.contains(&capability)
    }

    /// Whether the grant names `tool` and carries the call capability.
    #[must_use]
    pub fn allows_tool(&self, tool: &str) -> bool {
        self.capabilities.contains(&HostCapability::CallTool) && self.tools.contains(tool)
    }

    /// Whether a **resolved** path lies under one of the granted roots.
    ///
    /// The caller resolves first; this function does not touch the filesystem,
    /// so the path it checks is the path the caller is about to read. Passing a
    /// path that is not resolved is a caller defect, not a grant that can be
    /// widened by spelling.
    #[must_use]
    pub fn allows_resolved(&self, path: &Path) -> bool {
        self.capabilities.contains(&HostCapability::ReadFile)
            && self.read_roots.iter().any(|root| path.starts_with(root))
    }

    /// The roots this grant names, for an audit line.
    #[must_use]
    pub fn read_roots(&self) -> &[PathBuf] {
        &self.read_roots
    }

    /// The tools this grant names, for an audit line.
    pub fn tools(&self) -> impl Iterator<Item = &str> {
        self.tools.iter().map(String::as_str)
    }
}

#[cfg(test)]
mod tests {
    use super::{Grant, HostCapability};
    use crate::replen_addons::{AddonName, Capability};
    use crate::replen_testkit::TempDir;

    fn addon() -> Result<AddonName, String> {
        AddonName::parse("triage")
    }

    #[test]
    fn a_manifest_capability_cannot_widen_a_grant() -> Result<(), Box<dyn std::error::Error>> {
        let grant = Grant::new(addon()?).with_manifest_capabilities([
            Capability::EventEmit,
            Capability::UiPane,
            Capability::ToolRegister,
            Capability::PlanRead,
            Capability::EventSubscribe,
        ]);
        assert!(grant.allows(HostCapability::EmitEvent));
        assert!(grant.allows(HostCapability::RenderBlock));
        // The two host-only tags have no manifest spelling, so no manifest set
        // can reach them; only a grant that names the tool or the root can.
        assert!(!grant.allows(HostCapability::CallTool));
        assert!(!grant.allows(HostCapability::ReadFile));
        assert!(!grant.allows_tool("echo"));
        Ok(())
    }

    #[test]
    fn a_tool_grant_names_one_tool() -> Result<(), Box<dyn std::error::Error>> {
        let grant = Grant::new(addon()?).with_tool("echo");
        assert!(grant.allows(HostCapability::CallTool));
        assert!(grant.allows_tool("echo"));
        assert!(!grant.allows_tool("write-file"));
        assert!(!grant.allows(HostCapability::ReadFile));
        Ok(())
    }

    #[test]
    fn a_read_root_is_canonical_and_bounded() -> Result<(), Box<dyn std::error::Error>> {
        let root = TempDir::new("wasm-grant-root")?;
        let inside = root.join("inside.txt");
        std::fs::write(&inside, b"inside")?;
        let grant = Grant::new(addon()?).with_read_root(root.path())?;
        assert!(grant.allows(HostCapability::ReadFile));
        assert!(grant.allows_resolved(&std::fs::canonicalize(&inside)?));
        assert!(!grant.allows_resolved(std::path::Path::new("/etc/passwd")));
        Ok(())
    }

    #[test]
    fn a_read_root_must_exist() -> Result<(), Box<dyn std::error::Error>> {
        let root = TempDir::new("wasm-grant-missing")?;
        let grant = Grant::new(addon()?);
        let missing = root.join("absent");
        assert!(grant.with_read_root(&missing).is_err());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_out_of_the_root_is_not_contained() -> Result<(), Box<dyn std::error::Error>> {
        let root = TempDir::new("wasm-grant-symlink")?;
        let link = root.join("escape");
        std::os::unix::fs::symlink("/etc/passwd", &link)?;
        let grant = Grant::new(addon()?).with_read_root(root.path())?;
        let resolved = std::fs::canonicalize(&link)?;
        assert_eq!(resolved, std::path::Path::new("/etc/passwd"));
        assert!(!grant.allows_resolved(&resolved));
        Ok(())
    }
}
