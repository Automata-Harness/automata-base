//! The host's own failures: the setup calls that are not an addon's fault.
//!
//! An addon that traps, runs out of fuel or exceeds a limit is not an error of
//! this crate; it is a [`RunStatus::Disabled`](crate::replen_wasm::RunStatus::Disabled) with
//! a report the caller records. [`WasmError`] is for the calls that say the
//! host itself could not be configured - a workspace that does not resolve, an
//! engine that will not start, a linker that will not accept the interface. A
//! caller can retry none of these by changing the addon, and a daemon that
//! treated them as an addon failure would hide its own defect behind a disabled
//! extension.

use core::fmt;
use std::path::PathBuf;

use crate::replen_addons::AddonName;

/// Why the host could not be configured or could not link a run.
#[derive(Debug)]
pub enum WasmError {
    /// The wasmtime engine could not be built with the host's configuration.
    Engine(wasmtime::Error),
    /// The workspace root cannot be resolved to an absolute, existing path.
    Workspace {
        /// The path that was offered.
        path: PathBuf,
        /// The operating system's reason.
        source: std::io::Error,
    },
    /// A grant names a read root that cannot be resolved.
    ReadRoot {
        /// The path that was offered.
        path: PathBuf,
        /// The operating system's reason.
        source: std::io::Error,
    },
    /// The store could not be configured with fuel or a limiter.
    Store(wasmtime::Error),
    /// The linker could not accept the host interface.
    Link(wasmtime::Error),
    /// The grant was built for a different addon than the run.
    GrantMismatch {
        /// The addon the run names.
        addon: AddonName,
        /// The addon the grant names.
        grant: AddonName,
    },
}

impl fmt::Display for WasmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Engine(error) => write!(f, "the wasm engine could not start: {error}"),
            Self::Workspace { path, source } => {
                write!(
                    f,
                    "workspace `{}` cannot be resolved: {source}",
                    path.display()
                )
            }
            Self::ReadRoot { path, source } => {
                write!(
                    f,
                    "read root `{}` cannot be resolved: {source}",
                    path.display()
                )
            }
            Self::Store(error) => write!(f, "the store could not be configured: {error}"),
            Self::Link(error) => write!(f, "the host interface could not be linked: {error}"),
            Self::GrantMismatch { addon, grant } => write!(
                f,
                "addon `{addon}` was run with a grant for `{grant}`; a grant names one addon"
            ),
        }
    }
}

impl std::error::Error for WasmError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            // `wasmtime::Error` is wasmtime's own error type and, with the
            // `anyhow` feature off, does not implement `std::error::Error`.
            // Its `Display` is what the report carries; the chain ends here.
            Self::Engine(_) | Self::Store(_) | Self::Link(_) | Self::GrantMismatch { .. } => None,
            Self::Workspace { source, .. } | Self::ReadRoot { source, .. } => Some(source),
        }
    }
}
