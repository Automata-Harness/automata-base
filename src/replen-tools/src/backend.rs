//! Backends, and the catalogue this build declares.
//!
//! A backend is deliberately thin here. The trait answers three questions -
//! what it is called, which capability it serves, and whether it can be used on
//! this machine - and nothing else, because the methods that do the work belong
//! to the items that build the implementations (R2.5 and R2.6 own the native
//! ones). What this item owns is the seam: a capability asks the registry for a
//! backend by name, and no caller names a concrete backend type.
//!
//! Two rules make that seam hold:
//!
//! - **Selection is by name, never by health.** A capability whose backend
//!   reports [`Health::Missing`] still resolves. The operator asked for it, and
//!   `doctor` prints why it cannot run. Substituting a healthy backend instead
//!   would make configuration a suggestion, and SPEC.md section 5 says an
//!   unknown key is an error rather than a silently ignored default.
//! - **The catalogue is a table, and only the registry hands it out.** The
//!   declared table below is crate-private, so the names the registry offers
//!   and the names the operator may write cannot drift apart, and no caller can
//!   reach a backend without going through [`crate::replen_tools::Registry`]. That is the
//!   item's first review line, made structural rather than promised.
//!
//! Every backend in the compiled-in catalogue reports itself missing, and says
//! so: the implementations are not written yet. That is the honest state of the
//! tree, and a test asserts it, so the day one lands the test fails and the
//! catalogue is updated rather than quietly disagreeing with itself.

use core::fmt;

use serde::Serialize;

use crate::replen_tools::capability::Capability;

/// What a backend reports about itself on this machine.
///
/// Health is diagnostic. It is printed, recorded and asserted on, but it never
/// changes which backend a capability resolves to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Health {
    /// Usable now.
    Ready,
    /// Usable, with something reduced.
    Degraded {
        /// What is reduced, in one clause.
        reason: String,
    },
    /// Not usable; `reason` says why.
    Missing {
        /// Why it cannot be used, in one clause.
        reason: String,
    },
}

impl Health {
    /// Whether a capability may use this backend.
    #[must_use]
    pub const fn is_available(&self) -> bool {
        !matches!(self, Self::Missing { .. })
    }
}

impl fmt::Display for Health {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ready => f.write_str("ready"),
            Self::Degraded { reason } => write!(f, "degraded: {reason}"),
            Self::Missing { reason } => write!(f, "missing: {reason}"),
        }
    }
}

/// One implementation of one capability.
///
/// The bound on `Sync` is what lets a registry live in the daemon and be read
/// from several sessions at once; a backend that needed interior mutation would
/// have to synchronise it itself rather than hide it here.
pub trait Backend: Sync {
    /// The name this backend carries in `tools.backends.<capability>`.
    fn name(&self) -> &'static str;

    /// Which capability this backend serves.
    fn capability(&self) -> Capability;

    /// Whether it can be used here, and why not when it cannot.
    fn health(&self) -> Health;

    /// Whether a capability may use this backend.
    ///
    /// The default is derived from [`Backend::health`] so that the two can never
    /// disagree.
    fn available(&self) -> bool {
        self.health().is_available()
    }
}

/// Why every declared backend reports itself missing.
///
/// One sentence, shared, because the reason is the same for all of them: the
/// seam is built and the implementations are not.
const NOT_BUILT: &str = "declared by F0.9; no implementation is compiled in yet";

/// The backends this build declares, as capability-and-name pairs.
///
/// The order matters: the first entry for a capability is the one
/// [`Capability::default_backend`] names, and the rest are the alternatives a
/// refusal and `doctor` report. The table is crate-private on purpose: a
/// capability reaches a backend through the registry and nowhere else.
const DECLARED: &[(Capability, &str)] = &[
    (Capability::Search, "ripgrep"),
    (Capability::Search, "ugrep"),
    (Capability::Diff, "imara"),
    (Capability::Diff, "similar"),
    (Capability::Ast, "ast-grep"),
    (Capability::Markdown, "pulldown-cmark"),
    (Capability::Markdown, "comrak"),
    (Capability::GraphLayout, "sugiyama"),
    (Capability::GraphLayout, "force"),
    (Capability::GraphLayout, "none"),
];

/// A backend that is declared and not implemented.
///
/// The type is private because it is a placeholder: R2.5 and R2.6 replace each
/// entry with the backend it declares, and nothing outside this module should
/// be able to depend on the placeholder existing.
#[derive(Debug, Clone, Copy)]
struct Declared {
    name: &'static str,
    capability: Capability,
}

impl Backend for Declared {
    fn name(&self) -> &'static str {
        self.name
    }

    fn capability(&self) -> Capability {
        self.capability
    }

    fn health(&self) -> Health {
        Health::Missing {
            reason: NOT_BUILT.to_owned(),
        }
    }
}

/// The compiled-in catalogue, as the registry holds it.
///
/// Crate-private: [`crate::replen_tools::Registry::builtin`] is the public way to obtain one.
#[must_use]
pub(crate) fn builtin() -> Vec<Box<dyn Backend>> {
    DECLARED
        .iter()
        .map(|(capability, name)| {
            Box::new(Declared {
                name,
                capability: *capability,
            }) as Box<dyn Backend>
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_catalogue_declares_at_least_one_backend_per_capability() {
        for capability in Capability::ALL {
            assert!(
                DECLARED.iter().any(|(declared, _)| *declared == capability),
                "{capability} has no backend"
            );
        }
    }

    #[test]
    fn the_first_declared_backend_is_the_default() {
        for capability in Capability::ALL {
            let first = DECLARED
                .iter()
                .find(|(declared, _)| *declared == capability)
                .map(|(_, name)| *name);
            assert_eq!(
                first,
                Some(capability.default_backend()),
                "{capability} declares a default the catalogue does not offer first"
            );
        }
    }

    #[test]
    fn no_backend_is_declared_twice_for_one_capability() {
        for (index, (capability, name)) in DECLARED.iter().enumerate() {
            let earlier = DECLARED[..index]
                .iter()
                .filter(|(other, other_name)| other == capability && other_name == name)
                .count();
            assert_eq!(earlier, 0, "{capability}/{name} is declared twice");
        }
    }

    #[test]
    fn every_declared_backend_is_missing_and_says_why() {
        for backend in builtin() {
            assert!(
                !backend.available(),
                "{} reports itself usable, so the catalogue is out of date",
                backend.name()
            );
            let Health::Missing { reason } = backend.health() else {
                panic!("{} does not report Missing", backend.name());
            };
            assert_eq!(reason, NOT_BUILT);
        }
    }

    #[test]
    fn health_renders_and_classifies_itself() {
        assert!(Health::Ready.is_available());
        assert!(
            Health::Degraded {
                reason: "no colour".to_owned()
            }
            .is_available()
        );
        assert!(
            !Health::Missing {
                reason: "gone".to_owned()
            }
            .is_available()
        );
        assert_eq!(Health::Ready.to_string(), "ready");
        assert_eq!(
            Health::Missing {
                reason: "gone".to_owned()
            }
            .to_string(),
            "missing: gone"
        );
    }
}
