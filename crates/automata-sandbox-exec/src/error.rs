//! Why the launcher refused to hand control over.
//!
//! Two codes, the two `docs/errors.md` declares for this layer, and both are
//! terminal. A refusal is not a warning and not a degraded mode: the process is
//! not started, the exit code is 2, and the caller turns that into a kernel that
//! did not come up. That is the item's hardest requirement, and it is why this
//! type has no `Warning` variant and no `Default`.

use std::fmt;

/// The code for a ruleset that could not be built or applied.
pub const LANDLOCK_FAILED: &str = "sandbox.landlock_failed";

/// The code for a profile that is not there, or is not this format.
pub const PROFILE_MISSING: &str = "sandbox.profile_missing";

/// The code for a host whose sandbox backend cannot enforce the profile.
#[cfg_attr(target_os = "linux", allow(dead_code))]
pub const BACKEND_UNAVAILABLE: &str = "sandbox.backend_unavailable";

/// A refusal, with the sentence the operator reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    code: &'static str,
    message: String,
}

impl Refusal {
    /// The profile is not there, or is not the format this launcher reads.
    #[must_use]
    pub fn profile(message: impl Into<String>) -> Self {
        Self {
            code: PROFILE_MISSING,
            message: message.into(),
        }
    }

    /// The ruleset cannot be what the profile says.
    #[must_use]
    pub fn landlock(message: impl Into<String>) -> Self {
        Self {
            code: LANDLOCK_FAILED,
            message: message.into(),
        }
    }

    /// No sandbox backend on this host can enforce the profile.
    #[cfg_attr(target_os = "linux", allow(dead_code))]
    #[must_use]
    pub fn backend(message: impl Into<String>) -> Self {
        Self {
            code: BACKEND_UNAVAILABLE,
            message: message.into(),
        }
    }

    /// The stable code a tool result carries.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        self.code
    }

    /// The sentence.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for Refusal {}
