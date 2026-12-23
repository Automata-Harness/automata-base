//! The interactive permission asker seam.
//!
//! A capability whose broker decision is `ask` calls an implemented
//! [`PermissionAsker`] when its host has a connected client. The host decides
//! whether to wait for a human answer, a scripted policy, or a timeout; this
//! crate owns only the shape so every capability crate asks through one type.

use crate::request::Request;

/// What the host's permission asker decided for one capability request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionOutcome {
    /// Allow this one call only.
    Once,
    /// Allow this request for the rest of the session.
    Session,
    /// The operator refused the request.
    Deny,
    /// Nobody answered before the permission ask's deadline.
    Timeout,
}

/// The host-side asker a capability calls when its broker decides `ask`.
///
/// Implementations may block on the connected operator's answer. The request
/// carries the parsed action and resource so a host can grant or remember the
/// exact call rather than a pattern.
pub trait PermissionAsker: Send + Sync {
    /// Put one `ask` decision to the operator and return the answer.
    fn ask(&self, action: &str, resource: &str, request: &Request) -> PermissionOutcome;
}

impl std::fmt::Debug for dyn PermissionAsker {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("PermissionAsker")
    }
}
