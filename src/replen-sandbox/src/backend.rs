// SPDX-License-Identifier: MIT OR Apache-2.0
//! Cross-platform sandbox backend negotiation and capability matrix.
//!
//! A sandbox profile is a claim about what a kernel may touch. That claim is
//! only meaningful if a host backend can enforce it, so this module names the
//! backend per platform, reports exactly which filesystem and network modes it
//! supports, and refuses explicitly when no backend can honour the requested
//! profile. There is no path from a refusal to an unconfined launch.

use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

use crate::replen_sandbox::error::{BACKEND_UNAVAILABLE, SandboxError};
use crate::replen_sandbox::grant::Access;
use crate::replen_sandbox::network::NetworkMode;
use crate::replen_sandbox::profile::Profile;

/// Host platform family for backend selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Platform {
    /// Linux with Landlock.
    Linux,
    /// Linux kernel under WSL2 with the Windows host check passing.
    Wsl,
    /// macOS with Seatbelt/SBPL.
    Macos,
    /// Native Windows (WSL2 is required; native backend is unavailable).
    Windows,
    /// Any other host platform.
    Other,
}

impl Platform {
    /// Every platform in the capability matrix.
    pub const ALL: [Self; 5] = [
        Self::Linux,
        Self::Wsl,
        Self::Macos,
        Self::Windows,
        Self::Other,
    ];

    /// Stable lowercase platform name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Linux => "linux",
            Self::Wsl => "wsl",
            Self::Macos => "macos",
            Self::Windows => "windows",
            Self::Other => "other",
        }
    }
}

/// The sandbox enforcement backend a platform uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BackendKind {
    /// Linux Landlock unprivileged ruleset.
    Landlock,
    /// WSL2 Linux Landlock after the Windows host check passes.
    WslLandlock,
    /// macOS Seatbelt profile applied by `sandbox-exec`.
    Seatbelt,
    /// Native Windows AppContainer/job backend (not built in this release).
    WindowsAppContainer,
    /// No backend can enforce a profile on this platform.
    Unavailable,
}

impl BackendKind {
    /// Stable lowercase backend name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Landlock => "landlock",
            Self::WslLandlock => "wsl-landlock",
            Self::Seatbelt => "seatbelt",
            Self::WindowsAppContainer => "windows-appcontainer",
            Self::Unavailable => "unavailable",
        }
    }
}

/// Capability matrix row for one platform.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BackendCapabilities {
    /// Platform this row describes.
    pub platform: Platform,
    /// Backend selected for this platform.
    pub backend: BackendKind,
    /// Whether this build can enforce a profile on this platform.
    pub available: bool,
    /// Whether filesystem allowlist grants are enforceable.
    pub filesystem_allowlist: bool,
    /// The network modes this backend enforces.
    pub network: NetworkSupport,
    /// Whether an explicit WSL host check must pass before launch.
    pub requires_host_check: bool,
    /// One-line limitation/refusal sentence for diagnostics and docs.
    pub detail: &'static str,
}

/// Which network modes one backend enforces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NetworkSupport {
    /// Whether network mode `off` is enforceable.
    pub off: bool,
    /// Whether network mode `proxy` is enforceable.
    pub proxy: bool,
    /// Whether network mode `on` is enforceable.
    pub on: bool,
}

impl NetworkSupport {
    /// Every network mode is enforced.
    pub const ALL: Self = Self {
        off: true,
        proxy: true,
        on: true,
    };

    /// No network mode is enforced.
    pub const NONE: Self = Self {
        off: false,
        proxy: false,
        on: false,
    };
}

impl BackendCapabilities {
    /// Whether one network mode is enforceable according to the matrix.
    #[must_use]
    pub const fn supports_network(&self, mode: &NetworkMode) -> bool {
        match mode {
            NetworkMode::Off => self.network.off,
            NetworkMode::Proxy(_) => self.network.proxy,
            NetworkMode::On => self.network.on,
        }
    }
}

/// The capability matrix for one platform.
#[must_use]
pub const fn capabilities(platform: Platform) -> BackendCapabilities {
    match platform {
        Platform::Linux => BackendCapabilities {
            platform,
            backend: BackendKind::Landlock,
            available: true,
            filesystem_allowlist: true,
            network: NetworkSupport::ALL,
            requires_host_check: false,
            detail: "Linux Landlock unprivileged filesystem and TCP ruleset",
        },
        Platform::Wsl => BackendCapabilities {
            platform,
            backend: BackendKind::WslLandlock,
            available: true,
            filesystem_allowlist: true,
            network: NetworkSupport::ALL,
            requires_host_check: true,
            detail: "WSL2 Linux Landlock requires WSL_DISTRO_NAME or a Microsoft kernel release",
        },
        Platform::Macos => BackendCapabilities {
            platform,
            backend: BackendKind::Seatbelt,
            available: true,
            filesystem_allowlist: true,
            network: NetworkSupport::ALL,
            requires_host_check: false,
            detail: "macOS Seatbelt SBPL profile via sandbox-exec; missing tool refuses without fallback",
        },
        Platform::Windows => BackendCapabilities {
            platform,
            backend: BackendKind::WindowsAppContainer,
            available: false,
            filesystem_allowlist: false,
            network: NetworkSupport::NONE,
            requires_host_check: false,
            detail: "native Windows sandbox is unavailable; run inside WSL2 with the WSL host check passing",
        },
        Platform::Other => BackendCapabilities {
            platform,
            backend: BackendKind::Unavailable,
            available: false,
            filesystem_allowlist: false,
            network: NetworkSupport::NONE,
            requires_host_check: false,
            detail: "no sandbox backend is implemented for this platform",
        },
    }
}

/// The complete capability matrix in stable platform order.
#[must_use]
pub fn capability_matrix() -> [BackendCapabilities; 5] {
    Platform::ALL.map(capabilities)
}

/// A selected backend plan for one validated profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackendPlan {
    /// Linux/WSL Landlock launcher path.
    Landlock {
        /// Platform selected.
        platform: Platform,
        /// Whether the WSL host check passed.
        host_check_passed: bool,
    },
    /// macOS Seatbelt SBPL profile.
    Seatbelt {
        /// Generated SBPL script.
        script: String,
    },
}

impl BackendPlan {
    /// Backend kind selected.
    #[must_use]
    pub const fn backend(&self) -> BackendKind {
        match self {
            Self::Landlock { platform, .. } => match platform {
                Platform::Wsl => BackendKind::WslLandlock,
                _ => BackendKind::Landlock,
            },
            Self::Seatbelt { .. } => BackendKind::Seatbelt,
        }
    }

    /// Short description for audit/doctor output.
    #[must_use]
    pub fn describe(&self) -> String {
        match self {
            Self::Landlock { platform, .. } => {
                format!(
                    "backend {} on {}",
                    self.backend().as_str(),
                    platform.as_str()
                )
            }
            Self::Seatbelt { .. } => String::from("backend seatbelt on macos"),
        }
    }
}

/// Pure platform detection from an OS family, kernel release and WSL env.
#[must_use]
pub fn detect_platform(os: &str, osrelease: &str, wsl_distro: Option<&str>) -> Platform {
    match os {
        "linux" => {
            let kernel_wsl = osrelease.to_ascii_lowercase().contains("microsoft");
            let env_wsl = wsl_distro.is_some_and(|name| !name.trim().is_empty());
            if kernel_wsl || env_wsl {
                Platform::Wsl
            } else {
                Platform::Linux
            }
        }
        "macos" => Platform::Macos,
        "windows" => Platform::Windows,
        _ => Platform::Other,
    }
}

/// Detect the current host platform family.
#[must_use]
pub fn current_platform() -> Platform {
    #[cfg(target_os = "linux")]
    {
        let release = std::fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default();
        let env = std::env::var("WSL_DISTRO_NAME").ok();
        detect_platform("linux", &release, env.as_deref())
    }
    #[cfg(target_os = "macos")]
    {
        Platform::Macos
    }
    #[cfg(target_os = "windows")]
    {
        Platform::Windows
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        Platform::Other
    }
}

/// Whether the WSL host check passes for the current host.
#[must_use]
pub fn wsl_host_check() -> bool {
    if current_platform() != Platform::Wsl {
        return false;
    }
    #[cfg(target_os = "linux")]
    {
        let release = std::fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default();
        let env = std::env::var("WSL_DISTRO_NAME").ok();
        wsl_host_check_from(&release, env.as_deref())
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

/// Pure WSL host check used by tests and the capability planner.
#[must_use]
pub fn wsl_host_check_from(osrelease: &str, wsl_distro: Option<&str>) -> bool {
    let kernel_wsl = osrelease.to_ascii_lowercase().contains("microsoft");
    let env_wsl = wsl_distro.is_some_and(|name| !name.trim().is_empty());
    kernel_wsl || env_wsl
}

/// Select a backend for the current host and profile, refusing explicitly when
/// no backend can enforce the requested profile.
///
/// # Errors
///
/// Returns [`SandboxError::BackendUnavailable`] on an unavailable platform,
/// a failed WSL host check, or an unsupported network mode.
pub fn negotiate(profile: &Profile) -> Result<BackendPlan, SandboxError> {
    let platform = current_platform();
    let host_check = if platform != Platform::Wsl || wsl_host_check() {
        HostCheck::Passed
    } else {
        HostCheck::Failed
    };
    negotiate_for(platform, profile, host_check)
}

/// Result of the WSL host check used during backend negotiation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HostCheck {
    /// The host check passed, or the platform does not require one.
    Passed,
    /// The host check failed.
    Failed,
}

/// Pure backend negotiation for one platform; tests drive every platform.
///
/// # Errors
///
/// Returns [`SandboxError::BackendUnavailable`] when the platform/backend is
/// unavailable or cannot enforce the profile's network mode.
pub fn negotiate_for(
    platform: Platform,
    profile: &Profile,
    host_check: HostCheck,
) -> Result<BackendPlan, SandboxError> {
    let host_check_passed = matches!(host_check, HostCheck::Passed);
    profile.validate()?;
    let caps = capabilities(platform);
    if !caps.available {
        return Err(SandboxError::BackendUnavailable {
            platform: platform.as_str(),
            backend: caps.backend.as_str(),
            detail: caps.detail.to_owned(),
        });
    }
    if caps.requires_host_check && !host_check_passed {
        return Err(SandboxError::BackendUnavailable {
            platform: platform.as_str(),
            backend: caps.backend.as_str(),
            detail: String::from(
                "WSL2 host check failed: WSL_DISTRO_NAME or a Microsoft kernel release is required",
            ),
        });
    }
    if !caps.supports_network(profile.network_mode()) {
        return Err(SandboxError::BackendUnavailable {
            platform: platform.as_str(),
            backend: caps.backend.as_str(),
            detail: format!(
                "backend {} on {} cannot enforce network mode {}",
                caps.backend.as_str(),
                platform.as_str(),
                profile.network_mode().wire()
            ),
        });
    }
    match caps.backend {
        BackendKind::Landlock | BackendKind::WslLandlock => Ok(BackendPlan::Landlock {
            platform,
            host_check_passed: caps.requires_host_check && host_check_passed,
        }),
        BackendKind::Seatbelt => Ok(BackendPlan::Seatbelt {
            script: seatbelt_profile(profile)?,
        }),
        BackendKind::WindowsAppContainer | BackendKind::Unavailable => {
            Err(SandboxError::BackendUnavailable {
                platform: platform.as_str(),
                backend: BACKEND_UNAVAILABLE,
                detail: caps.detail.to_owned(),
            })
        }
    }
}

/// Generate a deterministic macOS Seatbelt SBPL profile for one profile.
///
/// The generated script denies by default, allows process fork/sysctl/mach
/// lookup needed by the interpreter, emits read/execute/write allow rules for
/// every grant (never execute on a read-write grant), and maps `off`, `proxy`
/// and `on` to explicit network rules. Paths, hosts and ports are escaped so a
/// filename cannot inject SBPL syntax.
///
/// # Errors
///
/// Returns a validation refusal if the profile does not validate or a grant is
/// not reflectable.
pub fn seatbelt_profile(profile: &Profile) -> Result<String, SandboxError> {
    profile.validate()?;
    let mut script = String::from(
        "(version 1)\n(deny default)\n(allow process-fork)\n(allow sysctl-read)\n(allow mach-lookup)\n",
    );
    for grant in profile.grants() {
        let path = sbpl_quote(grant.path().to_string_lossy().as_ref());
        match grant.access() {
            Access::Read => {
                let _ = writeln!(script, "(allow file-read* (subpath {path}))");
            }
            Access::ReadExecute => {
                let _ = writeln!(script, "(allow file-read* (subpath {path}))");
                let _ = writeln!(script, "(allow process-exec (subpath {path}))");
            }
            Access::ReadWrite => {
                let _ = writeln!(script, "(allow file-read* (subpath {path}))");
                let _ = writeln!(script, "(allow file-write* (subpath {path}))");
            }
        }
    }
    match profile.network_mode() {
        NetworkMode::Off => script.push_str("(deny network*)\n"),
        NetworkMode::On => script.push_str("(allow network*)\n"),
        NetworkMode::Proxy(endpoint) => {
            let target = sbpl_quote(&format!(
                "{}:{}",
                endpoint
                    .host()
                    .trim_start_matches('[')
                    .trim_end_matches(']'),
                endpoint.port()
            ));
            let _ = writeln!(script, "(allow network-outbound (remote tcp {target}))");
        }
    }
    Ok(script)
}

fn sbpl_quote(value: &str) -> String {
    let escaped = value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r");
    format!("\"{escaped}\"")
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::replen_sandbox::network::Endpoint;
    use crate::replen_testkit::TempDir;

    fn profile_with_network(mode: NetworkMode) -> Result<Profile, SandboxError> {
        let dir = TempDir::new("sandbox-backend").map_err(|error| SandboxError::Wire {
            detail: error.to_string(),
        })?;
        let workspace = dir.path().join("workspace");
        std::fs::create_dir(&workspace).map_err(|error| SandboxError::Wire {
            detail: error.to_string(),
        })?;
        let cwd = workspace
            .canonicalize()
            .map_err(|error| SandboxError::Wire {
                detail: error.to_string(),
            })?;
        Ok(Profile::new("backend-test", &cwd)?
            .grant(&cwd, Access::ReadWrite)?
            .network(mode))
    }

    #[test]
    fn capability_matrix_names_each_platform_and_refuses_unavailable_backends()
    -> Result<(), SandboxError> {
        let matrix = capability_matrix();
        assert_eq!(matrix.len(), Platform::ALL.len());
        for platform in Platform::ALL {
            let caps = capabilities(platform);
            assert_eq!(caps.platform, platform);
            assert!(!caps.detail.is_empty(), "{}", platform.as_str());
            if matches!(platform, Platform::Windows | Platform::Other) {
                assert!(!caps.available, "{}", platform.as_str());
                assert!(!caps.filesystem_allowlist);
                assert!(!caps.network.off && !caps.network.proxy && !caps.network.on);
            } else {
                assert!(caps.available, "{}", platform.as_str());
                assert!(caps.filesystem_allowlist);
                assert!(caps.network.off && caps.network.proxy && caps.network.on);
            }
        }
        assert_eq!(capabilities(Platform::Linux).backend, BackendKind::Landlock);
        assert_eq!(
            capabilities(Platform::Wsl).backend,
            BackendKind::WslLandlock
        );
        assert_eq!(capabilities(Platform::Macos).backend, BackendKind::Seatbelt);
        assert_eq!(
            capabilities(Platform::Windows).backend,
            BackendKind::WindowsAppContainer
        );
        Ok(())
    }

    #[test]
    fn platform_detection_handles_linux_macos_windows_wsl_and_other() {
        assert_eq!(
            detect_platform("linux", "6.12.0-generic", None),
            Platform::Linux
        );
        assert_eq!(
            detect_platform("linux", "6.6.0-generic", Some("Ubuntu")),
            Platform::Wsl
        );
        assert_eq!(
            detect_platform("linux", "5.15.153.1-microsoft-standard-WSL2", None),
            Platform::Wsl
        );
        assert_eq!(detect_platform("macos", "Darwin", None), Platform::Macos);
        assert_eq!(detect_platform("windows", "10.0", None), Platform::Windows);
        assert_eq!(detect_platform("freebsd", "14", None), Platform::Other);
        assert!(wsl_host_check_from("6.6.0-generic", Some("Ubuntu")));
        assert!(wsl_host_check_from("6.6.0-microsoft-standard", None));
        assert!(!wsl_host_check_from("6.6.0-generic", None));
        assert!(!wsl_host_check_from("6.6.0-generic", Some("  ")));
    }

    #[test]
    fn negotiation_refuses_windows_and_failed_wsl_host_check_typed() -> Result<(), SandboxError> {
        let profile = profile_with_network(NetworkMode::Off)?;
        let plan = negotiate_for(Platform::Linux, &profile, HostCheck::Failed)?;
        assert_eq!(
            plan,
            BackendPlan::Landlock {
                platform: Platform::Linux,
                host_check_passed: false
            }
        );
        let wsl = negotiate_for(Platform::Wsl, &profile, HostCheck::Passed)?;
        assert_eq!(
            wsl.backend(),
            BackendKind::WslLandlock,
            "WSL uses Linux Landlock after host check"
        );
        assert!(wsl.describe().contains("wsl-landlock"));
        let failed = negotiate_for(Platform::Wsl, &profile, HostCheck::Failed)
            .err()
            .unwrap_or_else(|| panic!("{}", "WSL host check must fail closed"));
        assert_eq!(failed.code(), BACKEND_UNAVAILABLE);
        assert!(
            failed.to_string().contains("WSL2 host check failed"),
            "{failed}"
        );
        for platform in [Platform::Windows, Platform::Other] {
            let refused = negotiate_for(platform, &profile, HostCheck::Passed)
                .err()
                .unwrap_or_else(|| panic!("{}", "unavailable platform must refuse before launch"));
            assert_eq!(refused.code(), BACKEND_UNAVAILABLE);
            let message = refused.to_string();
            assert!(
                message.contains(platform.as_str()),
                "refusal names platform: {message}"
            );
            assert!(
                message.contains("WSL2") || message.contains("no sandbox backend"),
                "refusal names missing backend/next step: {message}"
            );
        }
        Ok(())
    }

    #[test]
    fn seatbelt_profile_covers_grants_and_all_three_network_modes() -> Result<(), SandboxError> {
        let dir = TempDir::new("sandbox-seatbelt").map_err(|error| SandboxError::Wire {
            detail: error.to_string(),
        })?;
        let workspace = dir.path().join("workspace\"quoted");
        std::fs::create_dir(&workspace).map_err(|error| SandboxError::Wire {
            detail: error.to_string(),
        })?;
        let outside = dir.path().join("outside");
        std::fs::create_dir(&outside).map_err(|error| SandboxError::Wire {
            detail: error.to_string(),
        })?;
        let read_only = dir.path().join("read-only");
        std::fs::create_dir(&read_only).map_err(|error| SandboxError::Wire {
            detail: error.to_string(),
        })?;
        let profile = Profile::new("seatbelt-test", &workspace)?
            .grant(&workspace, Access::ReadWrite)?
            .grant(&read_only, Access::Read)?
            .grant(&outside, Access::ReadExecute)?;
        assert_seatbelt_grants(&profile, &workspace, &read_only, &outside)?;
        assert_seatbelt_network_modes(&profile)?;
        Ok(())
    }

    /// The Seatbelt profile grants exactly the requested accesses.
    fn assert_seatbelt_grants(
        profile: &Profile,
        workspace: &Path,
        read_only: &Path,
        outside: &Path,
    ) -> Result<(), SandboxError> {
        let off = seatbelt_profile(&profile.clone().network(NetworkMode::Off))?;
        assert!(off.starts_with("(version 1)\n(deny default)"));
        assert!(off.contains("(deny network*)"), "{off}");
        assert!(!off.contains("allow network*"), "{off}");
        assert!(off.contains("file-write*"), "{off}");
        let workspace_path = workspace
            .canonicalize()
            .map_err(|error| SandboxError::Wire {
                detail: error.to_string(),
            })?;
        let workspace_quoted = sbpl_quote(workspace_path.to_string_lossy().as_ref());
        assert!(
            !off.contains(&format!(
                "(allow process-exec (subpath {workspace_quoted}))"
            )),
            "{off}"
        );
        let quoted = seatbelt_profile(profile)?;
        assert!(
            quoted.contains("\\\"quoted"),
            "path quote escaped: {quoted}"
        );
        for (access, path) in [
            (
                Access::ReadWrite,
                workspace
                    .canonicalize()
                    .map_err(|error| SandboxError::Wire {
                        detail: error.to_string(),
                    })?,
            ),
            (
                Access::Read,
                read_only
                    .canonicalize()
                    .map_err(|error| SandboxError::Wire {
                        detail: error.to_string(),
                    })?,
            ),
            (
                Access::ReadExecute,
                outside.canonicalize().map_err(|error| SandboxError::Wire {
                    detail: error.to_string(),
                })?,
            ),
        ] {
            let rendered = sbpl_quote(path.to_string_lossy().as_ref());
            match access {
                Access::Read => {
                    assert!(quoted.contains(&format!("(allow file-read* (subpath {rendered}))")));
                }
                Access::ReadExecute => {
                    assert!(quoted.contains(&format!("(allow process-exec (subpath {rendered}))")));
                }
                Access::ReadWrite => {
                    assert!(quoted.contains(&format!("(allow file-write* (subpath {rendered}))")));
                }
            }
        }
        Ok(())
    }

    /// The Seatbelt profile renders all three network modes.
    fn assert_seatbelt_network_modes(profile: &Profile) -> Result<(), SandboxError> {
        let proxy = NetworkMode::Proxy(Endpoint::parse("127.0.0.1:3128").map_err(|error| {
            SandboxError::Wire {
                detail: error.to_string(),
            }
        })?);
        let proxy_script = seatbelt_profile(&profile.clone().network(proxy))?;
        assert!(
            proxy_script.contains("(allow network-outbound (remote tcp \"127.0.0.1:3128\"))"),
            "{proxy_script}"
        );
        let on_script = seatbelt_profile(&profile.clone().network(NetworkMode::On))?;
        assert!(on_script.contains("(allow network*)"), "{on_script}");
        let proxy_mode =
            NetworkMode::Proxy(Endpoint::parse("127.0.0.1:3128").map_err(|error| {
                SandboxError::Wire {
                    detail: error.to_string(),
                }
            })?);
        let proxy_profile = profile_with_network(proxy_mode)?;
        assert!(matches!(
            negotiate_for(Platform::Macos, &proxy_profile, HostCheck::Passed)?,
            BackendPlan::Seatbelt { .. }
        ));
        Ok(())
    }
}
