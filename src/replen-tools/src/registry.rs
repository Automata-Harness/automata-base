//! The registry: the one place a capability becomes a backend.
//!
//! Every capability goes through [`Registry::backend`]. Nothing else in the
//! harness names a concrete backend type, which is what makes "switching a
//! backend is a config change" true rather than aspirational: the code path is
//! the same one whatever the file says, so there is nothing to rebuild.
//!
//! Three properties are the reason this type exists, and the tests in
//! `tests/registry.rs` are about them:
//!
//! - **Resolution is by name, and the answer is explainable.** [`explain`]
//!   reports the backend in force, whether the file chose it or the defaults
//!   did, and the alternatives - the same shape as `replen-config`'s `explain`, so
//!   that "why is this on" is a lookup in both places.
//! - **A name the build does not know is a refusal, never a silent default.**
//!   [`ToolError::UnknownBackend`] carries the configuration key, the name that
//!   was asked for, the names that exist, and the fallback the registry would
//!   have used. One edit fixes the file.
//! - **One bad capability does not hide the rest.** A file that names a backend
//!   for `search` that does not exist still resolves `diff`, `ast`, `markdown`
//!   and `graph-layout`, so a `doctor` report is a table with one bad row
//!   rather than a single error.
//!
//! [`explain`]: Registry::explain
//! [`ToolError::UnknownBackend`]: crate::replen_tools::ToolError::UnknownBackend

use std::path::Path;

use core::fmt;

use serde::Serialize;

use crate::replen_tools::backend::{Backend, Health, builtin};
use crate::replen_tools::capability::Capability;
use crate::replen_tools::config::Backends;
use crate::replen_tools::error::ToolError;

/// Where a capability's backend came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// The compiled-in default, because `tools.toml` under the marker named nothing.
    Default,
    /// `tools.toml` under the marker named it.
    Config,
}

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Default => f.write_str("default"),
            Self::Config => f.write_str("config"),
        }
    }
}

/// What a capability resolved to, and why.
///
/// This is the payload `doctor --tools` prints and the event log records, which
/// is why it is serialisable: the two consumers must not have to re-derive it
/// and disagree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Explanation {
    /// The capability that was asked about.
    pub capability: Capability,
    /// The configuration key that selects it.
    pub key: String,
    /// The backend in force.
    pub backend: String,
    /// Whether the file chose it or the defaults did.
    pub source: Source,
    /// The other backends this build knows for the capability.
    pub alternatives: Vec<String>,
    /// What the chosen backend reports about itself here.
    pub health: Health,
}

impl fmt::Display for Explanation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}: {} (source: {}; health: {})",
            self.capability, self.backend, self.source, self.health
        )?;
        if self.alternatives.is_empty() {
            f.write_str("; no alternative")
        } else {
            write!(f, "; alternatives: {}", self.alternatives.join(", "))
        }
    }
}

/// The backends this build can offer, and the configuration in force.
pub struct Registry {
    backends: Vec<Box<dyn Backend>>,
    configured: Backends,
}

/// Debug lists the catalogue by name, because a trait object cannot be printed
/// and "which backends does this registry hold" is the only question a reader
/// has of it.
impl core::fmt::Debug for Registry {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let names: Vec<String> = self
            .backends
            .iter()
            .map(|backend| format!("{}/{}", backend.capability(), backend.name()))
            .collect();
        f.debug_struct("Registry")
            .field("backends", &names)
            .field("configured", &self.configured)
            .finish()
    }
}

impl Registry {
    /// Build a registry over an explicit catalogue.
    ///
    /// This is the seam for tests and for fixtures: a caller that wants a
    /// backend the build does not declare - a recorded double, a fake that
    /// reports itself healthy - supplies it here. The compiled-in catalogue is
    /// [`Registry::builtin`].
    #[must_use]
    pub fn new(backends: Vec<Box<dyn Backend>>) -> Self {
        Self {
            backends,
            configured: Backends::new(),
        }
    }

    /// A registry over the compiled-in catalogue, with every default resolved.
    ///
    /// Fails when a compiled-in default names a backend the catalogue does not
    /// declare, which is a defect in this crate rather than in anyone's
    /// configuration. It is a refusal and not an assertion because a refusal
    /// can be printed and a panic cannot.
    ///
    /// # Errors
    ///
    /// [`ToolError::UnknownBackend`] when the compiled-in catalogue holds no
    /// backend for a capability's default name. The refusal names the
    /// capability, the name and the alternatives the catalogue does hold.
    pub fn builtin() -> Result<Self, ToolError> {
        let registry = Self::new(builtin());
        for capability in Capability::ALL {
            registry.backend(capability)?;
        }
        Ok(registry)
    }

    /// A registry over the compiled-in catalogue and a workspace's
    /// `tools.toml` under the marker.
    ///
    /// A workspace with no such file gets the defaults. A file that exists and
    /// does not parse is refused: reading it as absent would make a typo in the
    /// configuration look like a default that works.
    ///
    /// # Errors
    ///
    /// The error [`Registry::builtin`] returns for a broken catalogue, and
    /// [`ToolError::Config`] when `tools.toml` under the marker exists and does not parse:
    /// see [`Backends::load`].
    pub fn load(root: &Path) -> Result<Self, ToolError> {
        Ok(Self::builtin()?.with_config(Backends::load(root)?))
    }

    /// Put a configuration in force.
    ///
    /// The names are not checked here, on purpose: a registry is a description
    /// of what the workspace asked for, and asking must not fail wholesale
    /// because one row is wrong. The refusal is per capability, from
    /// [`Registry::backend`] and [`Registry::explain`].
    #[must_use]
    pub fn with_config(mut self, configured: Backends) -> Self {
        self.configured = configured;
        self
    }

    /// The backend a capability resolves to.
    ///
    /// This is the only way a capability obtains a backend, and it is why no
    /// caller can hardcode one.
    ///
    /// # Errors
    ///
    /// [`ToolError::UnknownBackend`] when the name in force - from the file or
    /// the compiled-in default - is not in the catalogue for `capability`. The
    /// refusal carries the key, the name, the alternatives and the fallback.
    pub fn backend(&self, capability: Capability) -> Result<&dyn Backend, ToolError> {
        let (requested, source) = self.requested(capability);
        self.find(capability, &requested)
            .map_or_else(|| Err(self.unknown(capability, &requested, source)), Ok)
    }

    /// The backend in force, where it came from, the alternatives, and its
    /// health.
    ///
    /// # Errors
    ///
    /// [`ToolError::UnknownBackend`] when [`Registry::backend`] refuses the
    /// capability's name.
    pub fn explain(&self, capability: Capability) -> Result<Explanation, ToolError> {
        let backend = self.backend(capability)?;
        let (_, source) = self.requested(capability);
        Ok(Explanation {
            capability,
            key: capability.key(),
            backend: backend.name().to_owned(),
            source,
            alternatives: self.names_except(capability, backend.name()),
            health: backend.health(),
        })
    }

    /// Every capability, in `doctor`'s order, with its refusal where it has one.
    ///
    /// The list is per capability rather than all-or-nothing so that one bad
    /// row in the file is one bad row in the report.
    #[must_use]
    pub fn explain_all(&self) -> Vec<Result<Explanation, ToolError>> {
        Capability::ALL
            .into_iter()
            .map(|capability| self.explain(capability))
            .collect()
    }

    /// The name the configuration asks for, and which layer asked.
    fn requested(&self, capability: Capability) -> (String, Source) {
        self.configured.get(capability).map_or_else(
            || (capability.default_backend().to_owned(), Source::Default),
            |name| (name.to_owned(), Source::Config),
        )
    }

    /// Look a backend up by capability and name.
    fn find(&self, capability: Capability, name: &str) -> Option<&dyn Backend> {
        self.backends
            .iter()
            .find(|backend| backend.capability() == capability && backend.name() == name)
            .map(|backend| &**backend)
    }

    /// The names this build knows for a capability, in catalogue order.
    fn names(&self, capability: Capability) -> Vec<String> {
        let mut names: Vec<String> = Vec::new();
        for backend in &self.backends {
            if backend.capability() != capability {
                continue;
            }
            let name = backend.name().to_owned();
            if !names.contains(&name) {
                names.push(name);
            }
        }
        names
    }

    /// The names this build knows for a capability, except one.
    fn names_except(&self, capability: Capability, excluded: &str) -> Vec<String> {
        self.names(capability)
            .into_iter()
            .filter(|name| name != excluded)
            .collect()
    }

    /// Build the refusal for a name the catalogue does not hold.
    ///
    /// The fallback is reported only when the file overrode the default: when
    /// the default itself is the missing name there is nothing to fall back to,
    /// and saying so is more useful than naming the same name twice.
    fn unknown(&self, capability: Capability, requested: &str, source: Source) -> ToolError {
        let default = capability.default_backend();
        let fallback = match source {
            Source::Config if default != requested => Some(default.to_owned()),
            _ => None,
        };
        ToolError::UnknownBackend {
            capability,
            key: capability.key(),
            requested: requested.to_owned(),
            alternatives: self.names_except(capability, requested),
            fallback,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_source_renders_as_the_word_the_report_uses() {
        assert_eq!(Source::Default.to_string(), "default");
        assert_eq!(Source::Config.to_string(), "config");
    }

    #[test]
    fn an_explanation_renders_the_backend_the_source_and_the_alternatives() {
        let explanation = Explanation {
            capability: Capability::Search,
            key: "tools.backends.search".to_owned(),
            backend: "ripgrep".to_owned(),
            source: Source::Default,
            alternatives: vec!["ugrep".to_owned()],
            health: Health::Ready,
        };
        let rendered = explanation.to_string();
        assert!(rendered.contains("search: ripgrep"), "{rendered}");
        assert!(rendered.contains("source: default"), "{rendered}");
        assert!(rendered.contains("alternatives: ugrep"), "{rendered}");
    }

    #[test]
    fn an_explanation_with_no_alternative_says_so() {
        let explanation = Explanation {
            capability: Capability::Ast,
            key: "tools.backends.ast".to_owned(),
            backend: "ast-grep".to_owned(),
            source: Source::Config,
            alternatives: Vec::new(),
            health: Health::Ready,
        };
        assert!(explanation.to_string().contains("no alternative"));
    }
}
