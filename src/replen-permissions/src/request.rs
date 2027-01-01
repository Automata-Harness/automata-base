//! A request: one action and one resource, already normalized.

use core::fmt;
use std::path::Path;

use crate::replen_permissions::action::Action;
use crate::replen_permissions::error::PermissionError;
use crate::replen_permissions::resource::Resource;

/// What a tool asserts before it acts.
///
/// A request cannot exist without both halves, and the resource must be of the
/// kind the action takes. That is the type-level part of "every tool asserts
/// its action and resource before acting": the other part is that the tool
/// holds the [`Broker`](crate::replen_permissions::Broker), and a tool that holds no broker cannot
/// ask and must not act.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    action: Action,
    resource: Resource,
}

impl Request {
    /// Build a request, checking that the resource is of the action's kind.
    ///
    /// # Errors
    ///
    /// Returns [`PermissionError::WrongResourceKind`] when `resource`'s kind is
    /// not [`Action::kind`]'s, naming both.
    pub fn new(action: Action, resource: Resource) -> Result<Self, PermissionError> {
        let expected = action.kind();
        let actual = resource.kind();
        if expected != actual {
            return Err(PermissionError::WrongResourceKind {
                action,
                expected: expected.as_str(),
                actual: actual.as_str(),
            });
        }
        Ok(Self { action, resource })
    }

    /// Parse an action name and a resource text against `root`.
    ///
    /// # Errors
    ///
    /// Returns [`PermissionError::UnknownAction`] for an action name outside the
    /// set, then [`Request::parse_for`]'s refusals for the resource.
    pub fn parse(action: &str, spec: &str, root: &Path) -> Result<Self, PermissionError> {
        let action = Action::parse(action)?;
        Self::parse_for(action, spec, root)
    }

    /// Parse a resource text for an action that is already known.
    ///
    /// # Errors
    ///
    /// Returns the refusals of [`Resource::parse`] for the action's kind. The
    /// kind check [`Request::new`] performs cannot fail on this path, because
    /// `Resource::parse` builds the resource for `action.kind()`.
    pub fn parse_for(action: Action, spec: &str, root: &Path) -> Result<Self, PermissionError> {
        let resource = Resource::parse(action, spec, root)?;
        Self::new(action, resource)
    }

    /// The action.
    #[must_use]
    pub const fn action(&self) -> Action {
        self.action
    }

    /// The resource.
    #[must_use]
    pub const fn resource(&self) -> &Resource {
        &self.resource
    }

    /// The text a pattern is matched against.
    #[must_use]
    pub fn match_text(&self) -> String {
        self.resource.match_text()
    }
}

impl fmt::Display for Request {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.action, self.resource)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replen_permissions::resource::McpTarget;

    const ROOT: &str = "/replen-test-root-that-does-not-exist";

    #[test]
    fn a_request_needs_an_action_and_a_resource() -> Result<(), Box<dyn std::error::Error>> {
        let request = Request::parse("fs.write", ".git/config", Path::new(ROOT))?;
        assert_eq!(request.action(), Action::FsWrite);
        assert_eq!(request.match_text(), ".git/config");
        assert_eq!(request.to_string(), "fs.write .git/config");
        Ok(())
    }

    #[test]
    fn a_resource_of_the_wrong_kind_is_refused() -> Result<(), Box<dyn std::error::Error>> {
        let resource = Resource::Mcp(McpTarget::parse("knowledge/recall")?);
        let error = Request::new(Action::FsRead, resource);
        assert!(matches!(
            error,
            Err(PermissionError::WrongResourceKind { .. })
        ));
        Ok(())
    }

    #[test]
    fn an_unknown_action_is_refused_before_the_resource_is_read() {
        let error = Request::parse("fs.chmod", "a", Path::new(ROOT));
        assert!(matches!(error, Err(PermissionError::UnknownAction { .. })));
    }

    #[test]
    fn an_empty_resource_is_refused() {
        let error = Request::parse("fs.read", "", Path::new(ROOT));
        assert!(matches!(error, Err(PermissionError::EmptyResource)));
    }
}
