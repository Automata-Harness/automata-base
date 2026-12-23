//! The keyring, as a seam rather than a dependency.
//!
//! A real backend - Secret Service, the macOS Keychain, the Windows Credential
//! Manager - needs a `keyring` dependency, and adding an external dependency is
//! a plan amendment in this repository, not an implementer's decision. What is
//! implemented here is the *seam*: the trait a backend implements, the typed
//! outcome resolution branches on, and a default implementation that reports
//! itself unavailable.
//!
//! The distinction the outcome carries is the one resolution needs:
//!
//! - [`KeyringOutcome::Found`] is a match, and resolution stops.
//! - [`KeyringOutcome::Absent`] means the store answered and does not have this
//!   credential, so resolution moves on.
//! - [`KeyringOutcome::Unavailable`] means the store could not be asked at all.
//!   It is *not* an error: a headless container with no session bus is a
//!   normal place to run, and the credentials file is the documented fallback.
//!   The reason is carried so `secret.missing` can say why the first source was
//!   skipped.

use crate::secret::Secret;

/// What a keyring backend answers.
#[derive(Debug)]
pub enum KeyringOutcome {
    /// The store has the credential.
    Found(Secret),
    /// The store answered and does not have it.
    Absent,
    /// The store could not be asked.
    Unavailable {
        /// Why, in one clause: no backend, no session bus, locked.
        reason: String,
    },
}

/// A source of credentials in the operating system's secret store.
///
/// Object-safe on purpose: [`crate::Broker`] holds a `Box<dyn Keyring>`, so a
/// caller never learns which backend is compiled in.
pub trait Keyring: Send + Sync {
    /// Ask the store for one credential.
    fn get(&self, service: &str, account: &str) -> KeyringOutcome;
}

/// The backend that is compiled in today: none.
///
/// Every lookup answers [`KeyringOutcome::Unavailable`] with the same reason,
/// so resolution falls through to the credentials file and `secret.missing`
/// can explain the first source honestly.
#[derive(Debug, Clone, Copy, Default)]
pub struct UnavailableKeyring;

impl Keyring for UnavailableKeyring {
    fn get(&self, _service: &str, _account: &str) -> KeyringOutcome {
        KeyringOutcome::Unavailable {
            reason: "no keyring backend is compiled in".to_owned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_backend_reports_itself_unavailable() {
        let outcome = UnavailableKeyring.get("automata", "openai");
        match outcome {
            KeyringOutcome::Unavailable { reason } => {
                assert!(reason.contains("no keyring backend"), "{reason}");
            }
            other => panic!("expected Unavailable, got {other:?}"),
        }
    }
}
