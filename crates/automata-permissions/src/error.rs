//! The typed refusals this crate produces.
//!
//! A refusal is not a decision. [`Decision::Deny`](crate::Decision) is an
//! answer about an action; a [`PermissionError`] is a statement that the
//! question itself was malformed - an action that is not in the closed set, a
//! resource of the wrong kind, a path with a `..` in it, a path that resolves
//! outside its root, a network or MCP target that does not parse.
//!
//! The distinction matters for callers: a denial is returned as an
//! [`Explanation`](crate::Explanation) and is a normal outcome, while a
//! malformed request is a bug in the caller and carries a code from
//! `docs/errors.md` so a tool wrapper can branch on it. The broker itself never
//! propagates a malformed *resource*: [`Broker::check`](crate::Broker::check)
//! turns one into a denial, because a tool that asked the wrong question must
//! not run.

use core::fmt;
use std::path::PathBuf;

use crate::action::Action;
use crate::scope::Scope;

/// Why a permission question could not be answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PermissionError {
    /// The action name is not in the closed set.
    UnknownAction {
        /// The name that was asked for.
        action: String,
    },
    /// An answer choice is not one of `once`, `session`, `workspace`, `deny`.
    UnknownAnswer {
        /// The choice that was asked for.
        answer: String,
    },
    /// The resource was the empty string. A request without a resource is
    /// invalid, never "all resources".
    EmptyResource,
    /// The resource contains a NUL byte. It is refused rather than truncated:
    /// a NUL is how a path is smuggled past a prefix check.
    NulByte,
    /// A path component is `..`. It is refused rather than resolved, because a
    /// path that needs to climb is either a bug or an escape attempt.
    ParentEscape {
        /// The path as it was written.
        path: String,
    },
    /// A path resolves outside the root, after symlinks were resolved.
    EscapesRoot {
        /// The path as it was written.
        path: PathBuf,
        /// The root it was resolved against.
        root: PathBuf,
    },
    /// The resource is not of the kind the action requires.
    WrongResourceKind {
        /// The action.
        action: Action,
        /// The kind the action requires.
        expected: &'static str,
        /// The kind that was supplied.
        actual: &'static str,
    },
    /// A network target does not parse.
    MalformedNetwork {
        /// The target as it was written.
        spec: String,
        /// What is wrong with it.
        message: &'static str,
    },
    /// An MCP target does not parse.
    MalformedMcp {
        /// The target as it was written.
        spec: String,
        /// What is wrong with it.
        message: &'static str,
    },
    /// A resource name is empty, or carries a NUL or a control character.
    MalformedName {
        /// The name as it was written.
        spec: String,
        /// What is wrong with it.
        message: &'static str,
    },
    /// A path could not be resolved: a symlink cycle, or a symlink whose target
    /// cannot be read. It is refused rather than resolved lexically, because a
    /// path that cannot be resolved cannot be shown to be contained.
    Unresolvable {
        /// The path that could not be resolved.
        path: PathBuf,
        /// What is wrong with it.
        message: String,
    },
    /// The path names a regular file whose inode has more than one directory
    /// entry.
    ///
    /// A hardlink is a second name for the same bytes, and no path resolver can
    /// see the other name: the resolved path is the name it was given. A rule
    /// therefore decides one name while the read reaches an inode the other
    /// name may be denied under, so the resource is refused rather than
    /// checked. This is a fact about the name, not a decision about the action,
    /// which is why no rule can release it.
    Hardlinked {
        /// The path as it resolved, absolute.
        path: PathBuf,
        /// How many directory entries name the inode.
        links: u64,
    },
    /// The workspace root is not an absolute path.
    ///
    /// A relative root would be resolved against the process's working
    /// directory, and resolving it at all is the point: a root of `.` becomes
    /// whatever directory the daemon happened to start in, and a root of the
    /// empty string becomes `/`, which makes every path on the machine
    /// "inside the workspace". The root is configuration, so it is refused
    /// rather than guessed.
    RelativeRoot {
        /// The root as it was given.
        root: PathBuf,
    },
    /// The workspace root does not exist, or is not a directory.
    ///
    /// A root is canonicalized once, at construction, so that every later check
    /// compares against the same resolved value. A root that does not exist
    /// cannot be canonicalized, and storing it as written would let a symlink
    /// take its place afterwards - which is how a read of `/etc/passwd` was once
    /// allowed by a broker whose root named a directory under `/tmp`.
    MissingRoot {
        /// The root that was searched.
        path: PathBuf,
    },
    /// A glob pattern is empty or carries a NUL.
    MalformedGlob {
        /// The pattern as it was written.
        pattern: String,
        /// What is wrong with it.
        message: &'static str,
    },
    /// A `[permissions]` entry is not `<action>:<pattern>`.
    ///
    /// A rule file entry is a setting, and a setting the broker cannot read is
    /// refused rather than skipped: a rule that matches nothing is a permission
    /// the operator believed they granted or refused.
    MalformedRule {
        /// The entry as it was written.
        entry: String,
        /// What is wrong with it.
        message: &'static str,
    },
    /// A rule was added to a policy of a different scope. A policy answers for
    /// one scope, and a rule that answers for another would be attributed to
    /// the wrong layer by `explain`.
    ScopeMismatch {
        /// The scope on the rule.
        rule: Scope,
        /// The scope of the policy it was added to.
        policy: Scope,
    },
}

impl PermissionError {
    /// The stable code from `docs/errors.md`.
    ///
    /// The set is closed: every variant maps to a code that already exists
    /// there, and none of them is invented here.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            PermissionError::EscapesRoot { .. } => "path.outside_workspace",
            PermissionError::MissingRoot { .. } => "path.not_found",
            PermissionError::EmptyResource
            | PermissionError::NulByte
            | PermissionError::ParentEscape { .. }
            | PermissionError::Unresolvable { .. }
            | PermissionError::Hardlinked { .. }
            | PermissionError::RelativeRoot { .. }
            | PermissionError::MalformedName { .. }
            | PermissionError::MalformedGlob { .. } => "path.invalid",
            PermissionError::UnknownAction { .. }
            | PermissionError::UnknownAnswer { .. }
            | PermissionError::WrongResourceKind { .. }
            | PermissionError::MalformedNetwork { .. }
            | PermissionError::MalformedMcp { .. }
            | PermissionError::MalformedRule { .. } => "tool.invalid_argument",
            PermissionError::ScopeMismatch { .. } => "internal.unexpected",
        }
    }

    /// Whether the same call with the same input could succeed later. Always
    /// false: a malformed question is terminal until the caller changes it.
    #[must_use]
    pub fn retryable(&self) -> bool {
        false
    }
}

impl fmt::Display for PermissionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PermissionError::UnknownAction { action } => write!(
                f,
                "`{action}` is not an action; run `permissions actions` for the closed set"
            ),
            PermissionError::UnknownAnswer { answer } => write!(
                f,
                "`{answer}` is not an answer; the choices are once, session, workspace, deny"
            ),
            PermissionError::EmptyResource => write!(
                f,
                "the request has no resource; a request without one is invalid, not a wildcard"
            ),
            PermissionError::NulByte => write!(
                f,
                "the resource contains a NUL byte; refuse it, do not normalise it"
            ),
            PermissionError::ParentEscape { path } => write!(
                f,
                "the path `{path}` contains `..`; use a path relative to the workspace root"
            ),
            PermissionError::EscapesRoot { path, root } => write!(
                f,
                "the path {} resolves outside the workspace root {}; write inside the workspace \
                 or request a grant",
                path.display(),
                root.display()
            ),
            PermissionError::Unresolvable { path, message } => write!(
                f,
                "the path {} cannot be resolved ({message}); it is refused rather than resolved \
                 as written",
                path.display()
            ),
            PermissionError::Hardlinked { path, links } => write!(
                f,
                "the path {} has {links} names (a hardlink is a second name for the same bytes); \
                 a rule matches one name and cannot see the others, so the resource is refused; \
                 remove the extra link or make a single-named copy",
                path.display()
            ),
            PermissionError::RelativeRoot { root } => write!(
                f,
                "the workspace root {} is not absolute; a relative root resolves against the \
                 process working directory, and an empty one becomes /",
                root.display()
            ),
            PermissionError::MissingRoot { path } => write!(
                f,
                "the workspace root {} does not exist or is not a directory; it must exist when \
                 the broker is built, because it is resolved once and compared thereafter",
                path.display()
            ),
            PermissionError::WrongResourceKind {
                action,
                expected,
                actual,
            } => write!(
                f,
                "`{}` takes a {expected} resource, not a {actual} one",
                action.as_str()
            ),
            PermissionError::MalformedNetwork { spec, message } => {
                write!(f, "`{spec}` is not a network target: {message}")
            }
            PermissionError::MalformedMcp { spec, message } => {
                write!(f, "`{spec}` is not an MCP target: {message}")
            }
            PermissionError::MalformedName { spec, message } => {
                write!(f, "`{spec}` is not a name: {message}")
            }
            PermissionError::MalformedGlob { pattern, message } => {
                write!(f, "`{pattern}` is not a pattern: {message}")
            }
            PermissionError::MalformedRule { entry, message } => {
                write!(f, "`{entry}` is not a permission rule: {message}")
            }
            PermissionError::ScopeMismatch { rule, policy } => write!(
                f,
                "a rule of scope `{}` cannot be added to the `{}` policy",
                rule.as_str(),
                policy.as_str()
            ),
        }
    }
}

impl std::error::Error for PermissionError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_code_is_one_the_document_declares() {
        let cases = [
            PermissionError::UnknownAction {
                action: "fs.chmod".to_owned(),
            },
            PermissionError::EmptyResource,
            PermissionError::NulByte,
            PermissionError::ParentEscape {
                path: "../x".to_owned(),
            },
            PermissionError::EscapesRoot {
                path: PathBuf::from("/etc/hosts"),
                root: PathBuf::from("/workspace"),
            },
            PermissionError::Unresolvable {
                path: PathBuf::from("/workspace/link"),
                message: "a symlink cycle".to_owned(),
            },
            PermissionError::Hardlinked {
                path: PathBuf::from("/workspace/public/hard.md"),
                links: 2,
            },
            PermissionError::RelativeRoot {
                root: PathBuf::from("."),
            },
            PermissionError::MissingRoot {
                path: PathBuf::from("/workspace/gone"),
            },
            PermissionError::WrongResourceKind {
                action: Action::McpCall,
                expected: "mcp",
                actual: "path",
            },
            PermissionError::MalformedGlob {
                pattern: String::new(),
                message: "it is empty",
            },
            PermissionError::MalformedRule {
                entry: "fs.write".to_owned(),
                message: "it is not `<action>:<pattern>`",
            },
        ];
        let known = [
            "path.outside_workspace",
            "path.not_found",
            "path.invalid",
            "tool.invalid_argument",
            "internal.unexpected",
        ];
        for case in cases {
            assert!(
                known.contains(&case.code()),
                "{} is not a documented code",
                case.code()
            );
            assert_ne!(case.to_string(), "");
            assert!(!case.retryable());
        }
    }

    #[test]
    fn an_escape_names_the_path_and_the_root() {
        let error = PermissionError::EscapesRoot {
            path: PathBuf::from("/workspace/link/secret"),
            root: PathBuf::from("/workspace"),
        };
        let rendered = error.to_string();
        assert!(rendered.contains("/workspace/link/secret"), "{rendered}");
        assert!(rendered.contains("workspace root"), "{rendered}");
    }

    #[test]
    fn an_unknown_action_names_the_name() {
        let error = PermissionError::UnknownAction {
            action: "fs.chmod".to_owned(),
        };
        assert!(error.to_string().contains("fs.chmod"));
    }
}
