// SPDX-License-Identifier: MIT OR Apache-2.0
//! Remote-access authentication, scopes and session authorization.
//!
//! Loopback Unix-socket clients are identified by the peer-UID check on the
//! socket and speak the protocol without a token. An explicitly enabled remote
//! listener requires a bearer token in the handshake. A token resolves to a
//! [Principal] with a closed scope set (`read`, `write`, `admin`); every
//! method is classified once here, and session-bearing calls are additionally
//! checked against session ownership in the hub.

use std::collections::BTreeSet;

use crate::error::Refusal;
use crate::method::Method;

/// Scope for read-only methods and event streams.
pub const SCOPE_READ: &str = "read";
/// Scope for mutating session and workflow methods.
pub const SCOPE_WRITE: &str = "write";
/// Scope for administrative methods (configuration, credentials, trust).
pub const SCOPE_ADMIN: &str = "admin";

/// The authenticated identity behind one connection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Principal {
    /// Stable token or pairing identity, safe to write to audit logs.
    pub id: String,
    /// Scopes granted to this token.
    pub scopes: BTreeSet<String>,
}

impl Principal {
    /// Build a principal from a name and an iterator of scope names.
    #[must_use]
    pub fn new<I, S>(id: impl Into<String>, scopes: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self {
            id: id.into(),
            scopes: scopes.into_iter().map(Into::into).collect(),
        }
    }

    /// Whether the principal carries a scope; `admin` implies both other scopes.
    #[must_use]
    pub fn has_scope(&self, scope: &str) -> bool {
        self.scopes.contains(scope) || (scope != SCOPE_ADMIN && self.scopes.contains(SCOPE_ADMIN))
    }
}

/// Why authentication or authorization was refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AuthFailure {
    /// No token was supplied in the handshake.
    Missing,
    /// The token is unknown, malformed or already rotated.
    Invalid,
    /// The token or pairing code has expired.
    Expired,
    /// The token was explicitly revoked.
    Revoked,
    /// A one-time pairing code was replayed.
    Replayed,
    /// The token lacks the method's required scope.
    Scope {
        /// Scope the method requires.
        required: &'static str,
    },
    /// The token is not allowed to see the named session.
    Session,
}

impl AuthFailure {
    /// Stable audit reason with no token material.
    #[must_use]
    pub const fn reason(&self) -> &'static str {
        match self {
            AuthFailure::Missing => "missing_token",
            AuthFailure::Invalid => "invalid_token",
            AuthFailure::Expired => "expired_token",
            AuthFailure::Revoked => "revoked_token",
            AuthFailure::Replayed => "replayed_pairing_code",
            AuthFailure::Scope { .. } => "insufficient_scope",
            AuthFailure::Session => "cross_principal_session",
        }
    }

    /// Convert the refusal into the protocol's permission refusal.
    #[must_use]
    pub fn refusal(&self, resource: &str) -> Refusal {
        let reason = match self {
            AuthFailure::Missing => {
                "an authenticated remote listener requires a bearer token in hello.auth".to_owned()
            }
            AuthFailure::Invalid => "the bearer token is not valid for this daemon".to_owned(),
            AuthFailure::Expired => {
                "the bearer token has expired; issue a new token or pair again".to_owned()
            }
            AuthFailure::Revoked => {
                "the bearer token was revoked; issue a new token or pair again".to_owned()
            }
            AuthFailure::Replayed => {
                "the one-time pairing code was already used; pair again".to_owned()
            }
            AuthFailure::Scope { required } => {
                format!("the token lacks the required scope '{required}'")
            }
            AuthFailure::Session => "the session belongs to another principal".to_owned(),
        };
        Refusal::permission_denied("auth", resource, reason)
    }
}

/// Result of authenticating one token.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthGrant {
    /// The authenticated principal.
    pub principal: Principal,
    /// A durable token to return in welcome when a pairing code was exchanged.
    pub issued_token: Option<String>,
}

impl AuthGrant {
    /// Build a grant for an existing durable token.
    #[must_use]
    pub fn new(principal: Principal) -> Self {
        Self {
            principal,
            issued_token: None,
        }
    }
}

/// One audit record; fields are deliberately token-free.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AuthAudit<'a> {
    /// Operation: `handshake`, `request`, `authorize`, or `reauth`.
    pub action: &'a str,
    /// Principal id, when authentication succeeded.
    pub principal: Option<&'a str>,
    /// `ok` or `denied`.
    pub outcome: &'a str,
    /// Stable reason; never a token or header value.
    pub reason: &'a str,
}

/// The daemon-side token verifier.
pub trait Authenticator: Send + Sync {
    /// Verify a presented bearer token or one-time pairing code.
    ///
    /// # Errors
    ///
    /// Returns the typed failure when the credential is missing, invalid,
    /// expired, revoked or replayed.
    fn authenticate(&self, token: &str) -> Result<AuthGrant, AuthFailure>;

    /// Record an audit event. Implementations must never log the token.
    fn audit(&self, _event: AuthAudit<'_>) {}
}

/// The scope a method requires.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RequiredScope {
    /// Read-only.
    Read,
    /// Mutating.
    Write,
    /// Administrative.
    Admin,
}

impl RequiredScope {
    /// The scope name required.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            RequiredScope::Read => SCOPE_READ,
            RequiredScope::Write => SCOPE_WRITE,
            RequiredScope::Admin => SCOPE_ADMIN,
        }
    }
}

/// Classify one method's minimum scope.
///
/// The list of read-only and administrative methods is closed: everything not
/// named is a write, so a new mutating method fails closed.
#[must_use]
pub const fn required_scope(method: Method) -> RequiredScope {
    match method {
        Method::SessionList
        | Method::SessionResume
        | Method::PlanGet
        | Method::BoardStatus
        | Method::RunList
        | Method::RunGet
        | Method::BudgetGet
        | Method::AgentCard
        | Method::WorkflowGraph
        | Method::GraphOverview
        | Method::GraphView
        | Method::GraphNode
        | Method::Tests
        | Method::Symbols
        | Method::KernelStatus
        | Method::ConfigExplain
        | Method::ConfigCheck
        | Method::DiagnosticsDoctor
        | Method::DiagnosticsRecords
        | Method::ModelsExplain
        | Method::CredentialList
        | Method::SkillsValidate
        | Method::AddonsList
        | Method::AddonsDoctor
        | Method::PermissionsExplain
        | Method::AppList
        | Method::AppDescribe
        | Method::AppInspect
        | Method::AppObserve
        | Method::AppWaitFor
        | Method::Subscribe
        | Method::Hello => RequiredScope::Read,
        Method::ConfigSet
        | Method::CredentialSet
        | Method::CredentialRemove
        | Method::PermissionsAnswer
        | Method::WorkspaceTrustRequest
        | Method::SkillsInstall
        | Method::SkillsRemove
        | Method::AddonsInstall
        | Method::AddonsRemove => RequiredScope::Admin,
        _ => RequiredScope::Write,
    }
}

/// Check one method's scope for a principal.
///
/// # Errors
///
/// Returns [`AuthFailure::Scope`] when the principal does not carry the
/// required scope.
pub fn authorize(principal: &Principal, method: Method) -> Result<(), AuthFailure> {
    let required = required_scope(method);
    if principal.has_scope(required.name()) {
        Ok(())
    } else {
        Err(AuthFailure::Scope {
            required: required.name(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn admin_implies_read_and_write_but_not_the_reverse() {
        let admin = Principal::new("admin-token", [SCOPE_ADMIN]);
        assert!(admin.has_scope(SCOPE_READ));
        assert!(admin.has_scope(SCOPE_WRITE));
        let read = Principal::new("read-token", [SCOPE_READ]);
        assert!(read.has_scope(SCOPE_READ));
        assert!(!read.has_scope(SCOPE_WRITE));
        assert!(!read.has_scope(SCOPE_ADMIN));
    }

    #[test]
    fn read_scope_cannot_mutate_and_write_scope_cannot_administer() {
        let read = Principal::new("r", [SCOPE_READ]);
        assert!(authorize(&read, Method::SessionList).is_ok());
        let err = authorize(&read, Method::SessionPrompt).expect_err("write must be refused");
        assert_eq!(
            err,
            AuthFailure::Scope {
                required: SCOPE_WRITE
            }
        );
        let write = Principal::new("w", [SCOPE_WRITE]);
        assert!(authorize(&write, Method::SessionPrompt).is_ok());
        let err = authorize(&write, Method::ConfigSet).expect_err("admin must be refused");
        assert_eq!(
            err,
            AuthFailure::Scope {
                required: SCOPE_ADMIN
            }
        );
    }
}
