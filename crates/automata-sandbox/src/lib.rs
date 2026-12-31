//! Sandbox profiles: landlock, grants, network modes.
//!
//! A profile is the answer to one question, in data: **what may the process
//! touch once it is running?** [`Profile`] holds a working directory, an ordered
//! list of [`Grant`]s and a [`NetworkMode`]; the launcher crate turns that data
//! into a landlock ruleset and applies it before it hands control over. This
//! crate never makes a syscall, so it stays inside the workspace's
//! `unsafe_code = "forbid"`; the one crate that does is `automata-sandbox-exec`, and
//! it declares its own `deny`.
//!
//! # Containment is the ruleset, and the ruleset is not this crate
//!
//! `SPEC.md` section 13 lists "import restrictions are guardrails, not a
//! boundary" as an open risk with one mitigation: landlock and the permission
//! broker are the boundary. Nothing here claims otherwise, and the wording is
//! deliberate in both directions:
//!
//! - A [`Profile`] is a *description*. A profile that nobody applies confines
//!   nothing, exactly as a broker nobody calls confines nothing.
//! - [`Profile::decide`] is a **prediction**, used to put a path in a sentence.
//!   Landlock's own refusal is `EPERM` with no detail, so the harness has to
//!   name the path itself; that is what `decide` is for. It is not the check
//!   that holds at run time. Landlock resolves every symlink and every `..`
//!   itself, and the two disagree on purpose: `decide` is a lexical reading of
//!   the profile, the ruleset is the enforcement.
//! - `docs/permissions.md` says the same thing at length, and the last section
//!   of it is the one to read before trusting any of this.
//!
//! # The three things a profile fixes
//!
//! 1. **Grants.** A grant is a path and an [`Access`], and there are exactly
//!    three accesses: read, read and execute, read and write. There is no
//!    "read, write and execute", because a directory a process may write to and
//!    execute from is a directory it can write a program into and run: the
//!    workspace is `rw` and never `rx`, and that is a containment decision, not
//!    an oversight.
//! 2. **A working directory** inside a grant. A process that starts in a
//!    directory it cannot read cannot run at all, and the failure looks like a
//!    broken interpreter rather than a broken profile.
//! 3. **A network mode**, three-valued: [`NetworkMode::Off`] (a network
//!    namespace with no route out of it), [`NetworkMode::Proxy`] (TCP to one
//!    loopback port), or [`NetworkMode::On`] (unrestricted). There is no
//!    boolean, because `false` that silently means "everything" when the
//!    restriction cannot be applied is the failure this whole item exists to
//!    prevent.
//!
//! # A grant that cannot be applied is a refusal
//!
//! Every builder method returns a [`SandboxError`] rather than dropping what it
//! cannot express. A grant on a path that does not exist, a grant spelled with
//! a `..` component, a grant on `/`, a proxy endpoint that is not loopback: each
//! is refused, and the refusal names the path. The alternative, skipping the
//! grant, silently narrows a ruleset that the caller then believes is what it
//! wrote down.
//!
//! # The launcher's argv is the wire format
//!
//! `automata-sandbox-exec` has no runtime dependencies: it is the process that applies
//! the ruleset, and a launcher that linked a library to decide what to confine
//! would be trusting that library with the boundary. So the profile crosses to
//! it as argv, and [`Profile::launcher_args`] writes exactly the format
//! `Profile::from_launcher_args` reads back:
//!
//! ```text
//! --cwd PATH --net MODE [--ro PATH]... [--rx PATH]... [--rw PATH]... --
//! ```
//!
//! The trailing `--` is the launcher's own separator: the program it execs is
//! the tail of its argv, and a launcher that has to guess where its flags stop
//! is a launcher that will one day exec a flag.

#![forbid(clippy::print_stdout, clippy::print_stderr)]

pub mod backend;
mod error;
mod grant;
pub mod launcher;
mod network;
mod profile;
pub mod terminal;

pub use error::{
    BACKEND_UNAVAILABLE, GrantRefusal, LANDLOCK_FAILED, NetworkRefusal, PROFILE_MISSING,
    SandboxError,
};

/// The workspace marker's name, re-exported so a crate that already depends on
/// this one can build a workspace path without depending on `automata-core`.
pub use automata_core::WORKSPACE_MARKER;
pub use backend::{
    BackendCapabilities, BackendKind, BackendPlan, HostCheck, Platform, capabilities,
    capability_matrix, current_platform, negotiate, negotiate_for, seatbelt_profile,
    wsl_host_check,
};
pub use grant::{Access, Grant, Need};
pub use launcher::{LAUNCHER, Launcher, path as launcher_path};
pub use network::{Endpoint, NetworkMode};
pub use profile::{Absorbed, Profile, Verdict};
pub use terminal::{
    DENIED_PROCESS_SYSCALLS, SHELL_BINARIES, SHELL_FORBIDDEN, TERMINAL_UNAVAILABLE,
    TerminalHostCapabilities, TerminalProcessControls, TerminalResourceLimits,
    TerminalSandboxError, TerminalSandboxProfile,
};
