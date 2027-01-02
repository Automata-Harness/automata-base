//! Why a role could not be built.
//!
//! These are the failures of *loading* a role, not of a call inside one. A call
//! the role was not granted is [`Refusal`](crate::replen_roles::Refusal) and a report that
//! does not match a schema is [`SchemaError`](crate::replen_roles::SchemaError); both are
//! things the model is told and can act on, and neither is a reason the harness
//! could not start. What is here is the other kind: a prompt file that does not
//! carry its header, a schema that uses a keyword this crate does not
//! implement, a role id outside the four.

use core::fmt;

use crate::replen_roles::role::{Invocation, RoleId};

/// A role definition that cannot be used.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum RoleError {
    /// A prompt file is missing its header, or its header is malformed.
    Prompt {
        /// The file, relative to the repository root.
        file: &'static str,
        /// What is wrong with it.
        reason: String,
    },
    /// A prompt file names a different role than the one that read it.
    PromptRole {
        /// The file that was read.
        file: &'static str,
        /// The role that asked for it.
        expected: RoleId,
        /// The role the file declares.
        found: RoleId,
    },
    /// A role id that is not one of the four.
    UnknownRole {
        /// The text that was not a role id.
        found: String,
    },
    /// A role asked to run at a site its declaration does not allow.
    ///
    /// A subagent-only role as the session's agent, or a main-agent-only role as
    /// a subagent. Refused rather than downgraded or allowed with a warning: the
    /// run would be one nobody can talk to, or one with nobody to report to.
    WrongInvocation {
        /// The role that was asked for.
        role: RoleId,
        /// The mode its declaration carries.
        declared: Invocation,
        /// The site that was asked for.
        wanted: Invocation,
        /// The roles that may be invoked there, in `SPEC.md` order.
        eligible: Vec<RoleId>,
    },
    /// A report for one role was offered where another role's answer was needed.
    WrongReport {
        /// The role whose answer was needed.
        expected: RoleId,
        /// The role whose report was offered.
        found: RoleId,
    },
    /// A schema uses a keyword this crate does not implement.
    ///
    /// Refused rather than ignored: a keyword the checker skips is a constraint
    /// the schema states and the harness does not enforce, and an output schema
    /// that is enforced in part is not an output contract.
    UnsupportedKeyword {
        /// Where in the schema the keyword is.
        path: String,
        /// The keyword.
        keyword: String,
    },
    /// A schema keyword whose value has the wrong shape.
    SchemaShape {
        /// Where in the schema the value is.
        path: String,
        /// What is wrong with it.
        detail: String,
    },
}

impl RoleError {
    /// The dotted name a caller branches on.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Prompt { .. } => "role.prompt",
            Self::PromptRole { .. } => "role.prompt_role",
            Self::UnknownRole { .. } => "role.unknown",
            Self::WrongInvocation { .. } => "role.wrong_invocation",
            Self::WrongReport { .. } => "role.wrong_report",
            Self::UnsupportedKeyword { .. } => "role.schema_keyword",
            Self::SchemaShape { .. } => "role.schema_shape",
        }
    }
}

impl fmt::Display for RoleError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Prompt { file, reason } => write!(formatter, "`{file}`: {reason}"),
            Self::PromptRole {
                file,
                expected,
                found,
            } => write!(
                formatter,
                "`{file}` is the {found} prompt, not the {expected} one"
            ),
            Self::UnknownRole { found } => {
                let names: Vec<&str> = RoleId::ALL.iter().map(|id| id.as_str()).collect();
                write!(
                    formatter,
                    "`{found}` is not a role; the roles are {}",
                    names.join(", ")
                )
            }
            Self::WrongInvocation {
                role,
                declared,
                wanted,
                eligible,
            } => {
                let names: Vec<&str> = eligible.iter().map(|id| id.as_str()).collect();
                write!(
                    formatter,
                    "`{role}` is {} and cannot be {}: {}. {} must be one of: {}",
                    declared.mode(),
                    wanted.site(),
                    declared.reason(),
                    wanted.site(),
                    names.join(", ")
                )
            }
            Self::WrongReport { expected, found } => write!(
                formatter,
                "a {found} report was offered where a {expected} answer was needed"
            ),
            Self::UnsupportedKeyword { path, keyword } => write!(
                formatter,
                "`{path}` uses `{keyword}`, which this crate does not implement; an output schema \
                 is enforced whole or not at all"
            ),
            Self::SchemaShape { path, detail } => write!(formatter, "`{path}`: {detail}"),
        }
    }
}

impl std::error::Error for RoleError {}

#[cfg(test)]
mod tests {
    use super::RoleError;
    use crate::replen_roles::role::RoleId;

    #[test]
    fn every_error_carries_a_code_and_a_message() {
        let errors = [
            RoleError::Prompt {
                file: "prompts/plan.md",
                reason: String::from("no header"),
            },
            RoleError::PromptRole {
                file: "prompts/plan.md",
                expected: RoleId::Plan,
                found: RoleId::Implementer,
            },
            RoleError::UnknownRole {
                found: String::from("manager"),
            },
            RoleError::WrongInvocation {
                role: RoleId::Plan,
                declared: crate::replen_roles::role::Invocation::Main,
                wanted: crate::replen_roles::role::Invocation::Subagent,
                eligible: vec![RoleId::Implementer, RoleId::Plan],
            },
            RoleError::WrongReport {
                expected: RoleId::Plan,
                found: RoleId::Implementer,
            },
            RoleError::UnsupportedKeyword {
                path: String::from("$"),
                keyword: String::from("$ref"),
            },
            RoleError::SchemaShape {
                path: String::from("$.type"),
                detail: String::from("`type` is a string or an array of strings"),
            },
        ];
        for error in errors {
            assert!(error.code().starts_with("role."));
            assert_ne!(error.to_string(), "");
        }
    }
}
