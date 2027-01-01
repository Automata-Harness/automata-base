//! Why a profile could not be built, read back or honoured.
//!
//! Two codes, and they are the two `docs/errors.md` already declares for this
//! layer. A third code would be a change to that document first, and that
//! document is not this item's to edit; the two are enough because the
//! distinction that matters is "the profile is not there" against "the ruleset
//! cannot be what the profile says".
//!
//! Both are terminal, and both mean the same thing at the call site: the kernel
//! does not start. `docs/errors.md` says so in the runtime-action column -
//! "refuse to run the kernel; no fallback to unconfined" - and that sentence is
//! the whole point of the item.

use std::path::PathBuf;

use crate::replen_sandbox::network::NetworkMode;

/// The code for a ruleset that could not be built or applied.
pub const LANDLOCK_FAILED: &str = "sandbox.landlock_failed";

/// The code for a profile that is not there, or is not the format this crate
/// writes.
pub const PROFILE_MISSING: &str = "sandbox.profile_missing";

/// The code for a platform whose sandbox backend cannot enforce the profile.
pub const BACKEND_UNAVAILABLE: &str = "sandbox.backend_unavailable";

/// Why a grant cannot become a landlock rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrantRefusal {
    /// The path is not absolute.
    NotAbsolute,
    /// The path does not exist, so there is no inode to write a rule for.
    NotFound,
    /// The path climbs with a `..` component.
    ParentComponent,
    /// The path is `/`, which as a grant is the whole filesystem.
    FilesystemRoot,
}

impl GrantRefusal {
    /// The reason, as one clause a sentence can carry.
    #[must_use]
    pub const fn sentence(self) -> &'static str {
        match self {
            Self::NotAbsolute => "it is not an absolute path",
            Self::NotFound => "it does not exist, so there is no inode to write a rule for",
            Self::ParentComponent => {
                "it climbs with a `..` component; resolve it before writing it down"
            }
            Self::FilesystemRoot => "a grant on `/` is the whole filesystem, not a sandbox",
        }
    }
}

/// Why a network mode cannot be honoured.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetworkRefusal {
    /// The mode name is not one of the three.
    UnknownMode {
        /// What was written.
        text: String,
    },
    /// The endpoint is not `host:port`.
    BadEndpoint {
        /// What was written.
        text: String,
        /// What is wrong with it.
        detail: String,
    },
    /// A proxy endpoint that is not loopback.
    NotLoopback {
        /// The host that was written.
        host: String,
        /// The port that was written.
        port: u16,
    },
}

impl std::fmt::Display for NetworkRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownMode { text } => write!(
                f,
                "`{text}` is not a network mode; the three are `off`, `on` and \
                 `proxy:HOST:PORT`"
            ),
            Self::BadEndpoint { text, detail } => {
                write!(f, "`{text}` is not a `HOST:PORT` endpoint: {detail}")
            }
            Self::NotLoopback { host, port } => write!(
                f,
                "the proxy endpoint {host}:{port} is not loopback; `proxy` mode reaches \
                 the local proxy and nothing else, and a remote one is reached through it"
            ),
        }
    }
}

/// Why a profile was refused.
#[derive(Debug)]
pub enum SandboxError {
    /// A path the profile names is not there.
    Missing {
        /// What was being resolved, as a noun a sentence can use.
        what: &'static str,
        /// The path.
        path: PathBuf,
    },
    /// A grant cannot be expressed as a rule.
    GrantRefused {
        /// The path as the caller wrote it.
        path: PathBuf,
        /// Why.
        reason: GrantRefusal,
    },
    /// A network mode cannot be honoured.
    NetworkRefused {
        /// The mode.
        mode: NetworkMode,
        /// Why.
        reason: NetworkRefusal,
    },
    /// The session state claims to be inside the workspace but resolves out.
    ///
    /// The state directory is granted `rw`, and it is built from a path inside
    /// the workspace a cell can write. A symlink at one of its components
    /// would otherwise make the next run grant `rw` on the link's target,
    /// outside the workspace the profile also grants.
    StateEscaped {
        /// The state path as the caller wrote it.
        state: PathBuf,
        /// Where that path resolved.
        resolved: PathBuf,
        /// The workspace it claims to be inside.
        workspace: PathBuf,
    },
    /// This kernel cannot confine a process the way the profile asks.
    Unsupported {
        /// One sentence: what is missing and what it would have confined.
        detail: String,
    },
    /// No sandbox backend on this platform can enforce the profile.
    BackendUnavailable {
        /// Platform name.
        platform: &'static str,
        /// Backend kind name.
        backend: &'static str,
        /// Actionable refusal sentence.
        detail: String,
    },
    /// The argv or the description is not the format this crate writes.
    Wire {
        /// One sentence naming the element that did not parse.
        detail: String,
    },
}

impl SandboxError {
    /// The stable code a tool result carries.
    ///
    /// Both codes are terminal, and both mean the kernel does not start.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Missing { .. } | Self::Wire { .. } | Self::StateEscaped { .. } => PROFILE_MISSING,
            Self::GrantRefused { .. } | Self::NetworkRefused { .. } | Self::Unsupported { .. } => {
                LANDLOCK_FAILED
            }
            Self::BackendUnavailable { .. } => BACKEND_UNAVAILABLE,
        }
    }
}

impl std::fmt::Display for SandboxError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Missing { what, path } => {
                write!(f, "no {what} at {}; the profile names it", path.display())
            }
            Self::GrantRefused { path, reason } => write!(
                f,
                "cannot grant {}: {}; the ruleset would be smaller than the profile says",
                path.display(),
                reason.sentence()
            ),
            Self::NetworkRefused { mode, reason } => {
                write!(f, "network mode `{}` refused: {reason}", mode.wire())
            }
            Self::StateEscaped {
                state,
                resolved,
                workspace,
            } => write!(
                f,
                "the session state {} resolves to {}, which is outside the workspace {}: \
                 a link planted in the workspace would grant rw outside it, so the profile \
                 is refused",
                state.display(),
                resolved.display(),
                workspace.display()
            ),
            Self::Unsupported { detail } | Self::Wire { detail } => f.write_str(detail),
            Self::BackendUnavailable {
                platform,
                backend,
                detail,
            } => write!(
                f,
                "platform {platform} backend {backend} refused the sandbox profile: {detail}; \
                 a process that cannot be confined does not run"
            ),
        }
    }
}

impl std::error::Error for SandboxError {}
