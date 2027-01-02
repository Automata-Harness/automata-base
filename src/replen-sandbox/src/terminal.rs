// SPDX-License-Identifier: MIT OR Apache-2.0
//! Python terminal sandbox launch profile and fail-closed capability lock.
//!
//! A Python terminal gets no workspace mount, no host network route and no
//! process-creation capability. The kernel boundary is Landlock (filesystem and
//! unix socket allowlist plus network namespace) and seccomp (deny
//! fork/vfork/clone/clone3/execve/execveat). A host that cannot enforce every
//! required primitive refuses terminal creation with `terminal.unavailable`;
//! there is no fallback to an unconfined launch.

use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};

use crate::replen_sandbox::error::SandboxError;
use crate::replen_sandbox::grant::Access;
use crate::replen_sandbox::network::NetworkMode;
use crate::replen_sandbox::profile::Profile;

/// Stable refusal code when a required terminal sandbox primitive is absent.
pub const TERMINAL_UNAVAILABLE: &str = "terminal.unavailable";
/// Stable refusal code for forbidden shell/process capability.
pub const SHELL_FORBIDDEN: &str = "replen.policy.shell_forbidden";
const TERMINAL_SYSTEM_READ: &[&str] =
    &["/usr", "/etc", "/bin", "/sbin", "/lib", "/lib32", "/lib64"];
const TERMINAL_SYSTEM_EXECUTE: &[&str] = &[
    "/usr/bin",
    "/usr/sbin",
    "/usr/lib",
    "/usr/lib64",
    "/usr/local",
    "/bin",
    "/sbin",
    "/lib",
    "/lib64",
];
const TERMINAL_DEVICES: &[&str] = &["/dev/null", "/dev/zero", "/dev/urandom", "/dev/random"];

/// Syscalls denied by the terminal seccomp filter.
pub const DENIED_PROCESS_SYSCALLS: &[&str] = &[
    "fork",
    "vfork",
    "clone",
    "clone3",
    "execve",
    "execveat",
    "pidfd_getfd",
];
/// Shell/interpreter binaries that a terminal must never execute.
pub const SHELL_BINARIES: &[&str] = &["sh", "bash", "dash", "zsh", "busybox", "pwsh", "cmd.exe"];

/// Host primitives required before a Python terminal may start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalHostCapabilities {
    /// Landlock filesystem/network ruleset is enforceable.
    pub landlock: bool,
    /// The process-level locks the worker installs before serving.
    pub process: TerminalProcessControls,
    /// A network namespace with no route out is enforceable.
    pub network_namespace: bool,
}

/// The process-level locks a terminal worker installs before serving.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalProcessControls {
    /// Seccomp filter and `no_new_privs` are enforceable.
    pub seccomp: bool,
    /// Per-terminal cgroup limits are enforceable.
    pub cgroup: bool,
}

impl TerminalProcessControls {
    /// Both process locks are enforceable.
    pub const COMPLETE: Self = Self {
        seccomp: true,
        cgroup: true,
    };
}

impl TerminalHostCapabilities {
    /// Explicit all-capable host used by tests after the host probes succeed.
    #[must_use]
    pub const fn complete() -> Self {
        Self {
            landlock: true,
            process: TerminalProcessControls::COMPLETE,
            network_namespace: true,
        }
    }

    /// Probe host files for the required primitives.
    #[must_use]
    pub fn probe() -> Self {
        let process = TerminalProcessControls {
            seccomp: Path::new("/proc/sys/kernel/seccomp/actions_avail").is_file(),
            cgroup: Path::new("/sys/fs/cgroup/cgroup.controllers").is_file(),
        };
        let landlock = std::fs::read_to_string("/sys/kernel/security/lsm")
            .is_ok_and(|text| text.contains("landlock"));
        let network_namespace = Path::new("/proc/self/ns/net").exists();
        Self {
            landlock,
            process,
            network_namespace,
        }
    }

    /// Names of missing required primitives in deterministic order.
    #[must_use]
    pub fn missing(&self) -> Vec<&'static str> {
        let mut missing = Vec::new();
        if !self.landlock {
            missing.push("landlock");
        }
        if !self.process.seccomp {
            missing.push("seccomp");
        }
        if !self.process.cgroup {
            missing.push("cgroup");
        }
        if !self.network_namespace {
            missing.push("network_namespace");
        }
        missing
    }
}

/// Resource ceilings enforced by the terminal cgroup supervisor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalResourceLimits {
    /// Memory ceiling in bytes.
    pub memory_bytes: u64,
    /// CPU quota in microseconds per 100ms period.
    pub cpu_quota_micros: u64,
    /// Maximum tasks in the terminal cgroup.
    pub pids_max: u32,
}

impl Default for TerminalResourceLimits {
    fn default() -> Self {
        Self {
            memory_bytes: 256 * 1024 * 1024,
            cpu_quota_micros: 50_000,
            pids_max: 1,
        }
    }
}

impl TerminalResourceLimits {
    fn validate(&self) -> Result<(), TerminalSandboxError> {
        if self.memory_bytes == 0 || self.cpu_quota_micros == 0 || self.pids_max == 0 {
            return Err(TerminalSandboxError::InvalidProfile(String::from(
                "terminal resource limits must be non-zero",
            )));
        }
        Ok(())
    }
}

/// Terminal sandbox refusal.
#[derive(Debug)]
pub enum TerminalSandboxError {
    /// A required host primitive is absent; terminal creation is refused.
    Unavailable {
        /// Missing primitive names.
        missing: Vec<&'static str>,
        /// One-line operator explanation.
        detail: String,
    },
    /// Profile inputs/limits are invalid.
    InvalidProfile(String),
    /// The underlying profile could not be constructed or validated.
    Profile(SandboxError),
}

impl TerminalSandboxError {
    /// Stable error code.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Unavailable { .. } => TERMINAL_UNAVAILABLE,
            Self::InvalidProfile(_) => "terminal.invalid_argument",
            Self::Profile(error) => error.code(),
        }
    }
}

impl fmt::Display for TerminalSandboxError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable { missing, detail } => write!(
                formatter,
                "{TERMINAL_UNAVAILABLE}: missing {}; {detail}",
                missing.join(", ")
            ),
            Self::InvalidProfile(detail) => {
                write!(formatter, "terminal.invalid_argument: {detail}")
            }
            Self::Profile(error) => write!(formatter, "{error}"),
        }
    }
}

impl std::error::Error for TerminalSandboxError {}

impl From<SandboxError> for TerminalSandboxError {
    fn from(error: SandboxError) -> Self {
        Self::Profile(error)
    }
}

/// Validated no-shell terminal sandbox plan.
#[derive(Debug, Clone)]
pub struct TerminalSandboxProfile {
    profile: Profile,
    limits: TerminalResourceLimits,
    capabilities: TerminalHostCapabilities,
    runtime_root: PathBuf,
    scratch: PathBuf,
    rpc_socket: PathBuf,
}

/// The filesystem roots and RPC socket one terminal profile may grant.
struct TerminalPaths<'a> {
    runtime_root: &'a Path,
    read_roots: &'a [&'a Path],
    rw_roots: &'a [&'a Path],
    scratch: &'a Path,
    rpc_socket: &'a Path,
}

impl TerminalSandboxProfile {
    /// Build the fail-closed Python terminal profile.
    ///
    /// The profile grants only the Python runtime root read-only, a private
    /// scratch directory read-write, the scoped RPC socket read-write, system
    /// runtime libraries/read-execute paths and four safe devices. It never
    /// grants the workspace, sets network `off`, and records the seccomp and
    /// cgroup requirements that the launcher/bootstrap must enforce.
    ///
    /// # Errors
    ///
    /// Refuses with `terminal.unavailable` when Landlock, seccomp, cgroup or
    /// network namespace isolation is missing; refuses invalid limits and
    /// missing/invalid paths without falling back to an unconfined launch.
    pub fn build(
        runtime_root: &Path,
        scratch: &Path,
        rpc_socket: &Path,
        capabilities: TerminalHostCapabilities,
        limits: TerminalResourceLimits,
    ) -> Result<Self, TerminalSandboxError> {
        Self::build_inner(
            &TerminalPaths {
                runtime_root,
                read_roots: &[],
                rw_roots: &[],
                scratch,
                rpc_socket,
            },
            capabilities,
            limits,
            NetworkMode::Off,
        )
    }

    /// Build a terminal profile launched inside a parent process that already
    /// runs in an isolated network namespace.
    ///
    /// A nested user namespace cannot be created under the kernel's Landlock
    /// ruleset (writing `/proc/self/setgroups` is outside its grants), so a
    /// child terminal inherits the parent's network namespace and applies only
    /// the stricter filesystem rules. The seccomp process lock is installed by
    /// the worker itself before serving.
    ///
    /// # Errors
    ///
    /// The same refusals as [`TerminalSandboxProfile::build`].
    pub fn build_child(
        runtime_root: &Path,
        scratch: &Path,
        rpc_socket: &Path,
        capabilities: TerminalHostCapabilities,
        limits: TerminalResourceLimits,
    ) -> Result<Self, TerminalSandboxError> {
        Self::build_inner(
            &TerminalPaths {
                runtime_root,
                read_roots: &[],
                rw_roots: &[],
                scratch,
                rpc_socket,
            },
            capabilities,
            limits,
            NetworkMode::On,
        )
    }

    /// Build a child terminal profile with extra read-only and read-write roots.
    ///
    /// Skills and the audit sink live outside the runtime root, so a terminal
    /// that runs the session's cells needs explicit grants for them and nothing
    /// else. The workspace itself is never granted.
    ///
    /// # Errors
    ///
    /// The same refusals as [`TerminalSandboxProfile::build`].
    pub fn build_child_with_roots(
        runtime_root: &Path,
        read_roots: &[&Path],
        rw_roots: &[&Path],
        scratch: &Path,
        rpc_socket: &Path,
        capabilities: TerminalHostCapabilities,
        limits: TerminalResourceLimits,
    ) -> Result<Self, TerminalSandboxError> {
        Self::build_inner(
            &TerminalPaths {
                runtime_root,
                read_roots,
                rw_roots,
                scratch,
                rpc_socket,
            },
            capabilities,
            limits,
            NetworkMode::On,
        )
    }

    fn build_inner(
        paths: &TerminalPaths<'_>,
        capabilities: TerminalHostCapabilities,
        limits: TerminalResourceLimits,
        network: NetworkMode,
    ) -> Result<Self, TerminalSandboxError> {
        let TerminalPaths {
            runtime_root,
            read_roots,
            rw_roots,
            scratch,
            rpc_socket,
        } = paths;
        let missing = capabilities.missing();
        if !missing.is_empty() {
            return Err(TerminalSandboxError::Unavailable {
                missing,
                detail: String::from(
                    "refusing to create a Python terminal without every kernel boundary",
                ),
            });
        }
        limits.validate()?;
        let mut profile = Profile::new("terminal", scratch)?;
        profile = profile.grant(runtime_root, Access::Read)?;
        for root in *read_roots {
            profile = profile.grant_if_present(root, Access::Read)?;
        }
        profile = profile.grant(scratch, Access::ReadWrite)?;
        for root in *rw_roots {
            profile = profile.grant_if_present(root, Access::ReadWrite)?;
        }
        profile = profile.grant(rpc_socket, Access::ReadWrite)?;
        for path in TERMINAL_SYSTEM_READ {
            profile = profile.grant_if_present(path, Access::Read)?;
        }
        for path in TERMINAL_SYSTEM_EXECUTE {
            profile = profile.grant_if_present(path, Access::ReadExecute)?;
        }
        for device in TERMINAL_DEVICES {
            profile = profile.grant_if_present(device, Access::ReadWrite)?;
        }
        profile = profile.network(network);
        profile.validate()?;
        Ok(Self {
            profile,
            limits,
            capabilities,
            runtime_root: runtime_root.to_path_buf(),
            scratch: scratch.to_path_buf(),
            rpc_socket: rpc_socket.to_path_buf(),
        })
    }

    /// The underlying Landlock/network profile.
    #[must_use]
    pub const fn profile(&self) -> &Profile {
        &self.profile
    }

    /// Launcher argv prefix ending in `--`.
    #[must_use]
    pub fn launcher_args(&self) -> Vec<OsString> {
        self.profile.launcher_args()
    }

    /// Resource ceilings for the terminal cgroup.
    #[must_use]
    pub const fn limits(&self) -> TerminalResourceLimits {
        self.limits
    }

    /// Host capabilities validated at build time.
    #[must_use]
    pub const fn capabilities(&self) -> TerminalHostCapabilities {
        self.capabilities
    }

    /// Granted runtime root (read-only).
    #[must_use]
    pub fn runtime_root(&self) -> &Path {
        &self.runtime_root
    }

    /// Private scratch directory (read-write).
    #[must_use]
    pub fn scratch(&self) -> &Path {
        &self.scratch
    }

    /// Scoped terminal RPC socket path (read-write).
    #[must_use]
    pub fn rpc_socket(&self) -> &Path {
        &self.rpc_socket
    }

    /// Syscalls the Python bootstrap seccomp filter must deny.
    #[must_use]
    pub const fn denied_syscalls(&self) -> &'static [&'static str] {
        DENIED_PROCESS_SYSCALLS
    }

    /// Shell binaries the terminal must never execute successfully.
    #[must_use]
    pub const fn shell_binaries(&self) -> &'static [&'static str] {
        SHELL_BINARIES
    }

    /// Human-readable plan summary for doctor/audit output.
    #[must_use]
    pub fn describe(&self) -> String {
        format!(
            "{}\nseccomp denies: {}\nshell binaries refused: {}\nlimits: memory={} cpu_quota_micros={} pids_max={}",
            self.profile.describe(),
            DENIED_PROCESS_SYSCALLS.join(", "),
            SHELL_BINARIES.join(", "),
            self.limits.memory_bytes,
            self.limits.cpu_quota_micros,
            self.limits.pids_max
        )
    }
}
