// SPDX-License-Identifier: MIT OR Apache-2.0
//! Plugin process launch confinement, environment sanitization and limits.
//!
//! Every plugin starts in a per-plugin runtime directory (mode 0700) with a
//! cleared environment rebuilt from a fixed safe set plus the manifest's
//! non-secret allowlist. On platforms with a sandbox backend the process runs
//! under the same replen-sandbox launcher as kernel cells with a minimal
//! profile: only its runtime directory is writable, its executable is
//! read-execute, network is off, and host home/tmp/workspace paths are not
//! granted. If no launcher/backend is available the process is still started
//! with the sanitized environment and cwd, but the report says
//! `unsandboxed` with an explicit warning unless the manifest or
//! operator requires a sandbox, in which case launch is refused.
//!
//! Resource limits use Linux `prlimit` when present (numeric process/file
//! descriptors and CPU ceiling); platforms without it report
//! `resource_limits: false` rather than claiming an unset bound.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::replen_sandbox::{Access, NetworkMode, Profile};

use crate::replen_plugins::{PluginError, PluginManifest};

/// Environment variable that refuses unsandboxed plugin launch.
pub const REQUIRE_SANDBOX_ENV: &str = "REPLEN_PLUGIN_REQUIRE_SANDBOX";
/// Default plugin runtime directory name under the state root.
pub const RUNTIME_DIR_NAME: &str = "runtime";

/// Isolation and environment report for one launched plugin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchReport {
    /// `sandbox:<backend>` or `unsandboxed`.
    pub isolation: String,
    /// Short warning when isolation is degraded, or unsigned identity warning.
    pub warning: Option<String>,
    /// Whether prlimit resource ceilings were applied.
    pub resource_limits: bool,
    /// Environment variables forwarded from the host safe allowlist.
    pub forwarded_env: Vec<String>,
    /// Plugin working directory.
    pub runtime_dir: PathBuf,
}

impl LaunchReport {
    /// Whether conformance sandboxing is active.
    #[must_use]
    pub fn sandboxed(&self) -> bool {
        self.isolation.starts_with("sandbox:")
    }
}

/// A prepared child command plus its report.
pub struct PreparedLaunch {
    /// Command configured with cwd/env/stdio and sandbox wrapper.
    pub command: Command,
    /// Isolation and environment report.
    pub report: LaunchReport,
}

/// Current process environment as host key/value pairs (no mutation).
#[must_use]
pub fn host_environment() -> Vec<(OsString, OsString)> {
    std::env::vars_os().collect()
}

/// Whether an environment name looks like a credential and must never forward.
#[must_use]
pub fn is_secret_env_name(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    [
        "KEY",
        "TOKEN",
        "SECRET",
        "PASSWORD",
        "PASSWD",
        "CREDENTIAL",
        "AUTH",
        "COOKIE",
        "SESSION",
    ]
    .iter()
    .any(|needle| upper.contains(needle))
        || upper.starts_with("REPLEN_")
}

fn lookup<'a>(env: &'a [(OsString, OsString)], name: &str) -> Option<&'a OsStr> {
    env.iter()
        .find(|(key, _)| key == OsStr::new(name))
        .map(|(_, value)| value.as_os_str())
}

/// Build the sanitized environment passed to a plugin process.
///
/// The host environment is not inherited: only the fixed safe runtime/home,
/// locale/timezone, a minimal PATH and manifest `env` names that are not
/// secret-shaped and were actually present are forwarded. Provider keys and
/// other credentials are always stripped even if a manifest lists them.
#[must_use]
pub fn sanitized_environment(
    manifest: &PluginManifest,
    plugin_dir: &Path,
    runtime_dir: &Path,
    host_env: &[(OsString, OsString)],
) -> Vec<(OsString, OsString)> {
    let mut values: BTreeMap<OsString, OsString> = BTreeMap::new();
    let path = lookup(host_env, "PATH")
        .filter(|value| !value.is_empty())
        .map_or_else(
            || OsString::from("/usr/local/bin:/usr/bin:/bin"),
            OsStr::to_os_string,
        );
    values.insert(OsString::from("PATH"), path);
    let names = [
        ("HOME", runtime_dir.to_path_buf()),
        ("TMPDIR", runtime_dir.join("tmp")),
        ("TMP", runtime_dir.join("tmp")),
        ("TEMP", runtime_dir.join("tmp")),
        ("XDG_CACHE_HOME", runtime_dir.join("cache")),
        ("XDG_CONFIG_HOME", runtime_dir.join("config")),
        ("XDG_STATE_HOME", runtime_dir.join("state")),
    ];
    for (name, value) in names {
        values.insert(OsString::from(name), value.into_os_string());
    }
    values.insert(OsString::from("LANG"), OsString::from("C"));
    values.insert(OsString::from("LC_ALL"), OsString::from("C"));
    values.insert(OsString::from("TZ"), OsString::from("UTC"));
    values.insert(
        OsString::from("REPLEN_PLUGIN_NAME"),
        OsString::from(&manifest.name),
    );
    values.insert(
        OsString::from("REPLEN_PLUGIN_DIR"),
        plugin_dir.as_os_str().to_os_string(),
    );
    for name in &manifest.env {
        if is_secret_env_name(name)
            || matches!(
                name.as_str(),
                "PATH" | "HOME" | "TMPDIR" | "TMP" | "TEMP" | "LANG" | "LC_ALL" | "TZ"
            )
        {
            continue;
        }
        let key = OsString::from(name);
        if values.contains_key(&key) {
            continue;
        }
        if let Some(value) = lookup(host_env, name) {
            values.insert(key, value.to_os_string());
        }
    }
    values.into_iter().collect()
}

fn executable_file(path: &Path) -> bool {
    let Ok(metadata) = fs::metadata(path) else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o111 == 0 {
            return false;
        }
    }
    true
}

fn find_prlimit(host_env: &[(OsString, OsString)]) -> Option<PathBuf> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let direct = PathBuf::from("/usr/bin/prlimit");
    if executable_file(&direct) {
        return Some(direct);
    }
    let path = lookup(host_env, "PATH")?;
    std::env::split_paths(path)
        .map(|directory| directory.join("prlimit"))
        .find(|candidate| executable_file(candidate))
}

fn limit_arguments() -> Vec<OsString> {
    vec![
        OsString::from("--nproc=4096"),
        OsString::from("--nofile=256"),
        OsString::from("--cpu=600"),
    ]
}

fn prepare_runtime_dir(runtime_dir: &Path) -> Result<(), PluginError> {
    fs::create_dir_all(runtime_dir).map_err(|error| {
        PluginError::Launch(format!(
            "cannot create plugin runtime dir {}: {error}",
            runtime_dir.display()
        ))
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(runtime_dir, fs::Permissions::from_mode(0o700)).map_err(|error| {
            PluginError::Launch(format!(
                "cannot secure plugin runtime dir {}: {error}",
                runtime_dir.display()
            ))
        })?;
    }
    Ok(())
}

/// Preview isolation labels without creating runtime directories or spawning.
///
/// Returns `sandbox:<backend>` when a backend and launcher are available, or
/// unsandboxed with the same explicit warning prepare would report.
#[must_use]
pub fn isolation_preview(
    manifest: &PluginManifest,
    host_env: &[(OsString, OsString)],
) -> (String, Option<String>) {
    let platform = crate::replen_sandbox::current_platform();
    let capabilities = crate::replen_sandbox::capabilities(platform);
    let host_check = !capabilities.requires_host_check || crate::replen_sandbox::wsl_host_check();
    if capabilities.available && host_check && crate::replen_sandbox::Launcher::resolve().is_ok() {
        return (format!("sandbox:{}", capabilities.backend.as_str()), None);
    }
    let warning = if !capabilities.available || !host_check {
        format!(
            "plugin {} runs UNSANDBOXED: {}",
            manifest.name, capabilities.detail
        )
    } else {
        format!(
            "plugin {} runs UNSANDBOXED: no replen-sandbox-exec launcher was found (build it with cargo build -p replen-sandbox-exec or set REPLEN_SANDBOX_EXEC)",
            manifest.name
        )
    };
    let require_env = lookup(host_env, REQUIRE_SANDBOX_ENV).is_some_and(|value| value == "1");
    if manifest.require_sandbox || require_env {
        (
            String::from("refused"),
            Some(format!(
                "plugin {} requires sandbox confinement, but {warning}",
                manifest.name
            )),
        )
    } else {
        (String::from("unsandboxed"), Some(warning))
    }
}

/// Prepare the sandboxed (or explicitly degraded) plugin command./// Prepare the sandboxed (or explicitly degraded) plugin command.
///
/// # Errors
///
/// Returns `PluginError::Launch` when the runtime directory cannot be
/// created/secured, the sandbox profile cannot be built, or the manifest/operator
/// requires a sandbox while no launcher/backend is available.
pub fn prepare(
    manifest: &PluginManifest,
    executable: &Path,
    plugin_dir: &Path,
    runtime_dir: &Path,
    host_env: &[(OsString, OsString)],
) -> Result<PreparedLaunch, PluginError> {
    let (canonical_runtime, canonical_plugin, canonical_executable) =
        canonicalize_launch_paths(plugin_dir, executable, runtime_dir)?;
    let runtime_dir = canonical_runtime.as_path();
    let environment = sanitized_environment(manifest, &canonical_plugin, runtime_dir, host_env);
    let forwarded_env = forwarded_environment(manifest, host_env);
    let setup = prepare_sandbox(
        manifest,
        &canonical_plugin,
        &canonical_executable,
        runtime_dir,
    )?;
    let require_env = lookup(host_env, REQUIRE_SANDBOX_ENV).is_some_and(|value| value == "1");
    if setup.profile.is_none() && (manifest.require_sandbox || require_env) {
        return Err(PluginError::Launch(format!(
            "plugin {} requires sandbox confinement, but {}",
            manifest.name,
            setup
                .warning
                .as_deref()
                .unwrap_or("no sandbox backend is available")
        )));
    }
    let prlimit = find_prlimit(host_env);
    let command = build_launch_command(
        setup.profile.as_ref(),
        prlimit.as_deref(),
        &canonical_executable,
        executable,
        runtime_dir,
        &environment,
    );
    let report = LaunchReport {
        isolation: setup.isolation,
        warning: setup.warning,
        resource_limits: prlimit.is_some(),
        forwarded_env,
        runtime_dir: runtime_dir.to_path_buf(),
    };
    Ok(PreparedLaunch { command, report })
}

struct SandboxSetup {
    profile: Option<(PathBuf, Profile)>,
    warning: Option<String>,
    isolation: String,
}

fn canonicalize_launch_paths(
    plugin_dir: &Path,
    executable: &Path,
    runtime_dir: &Path,
) -> Result<(PathBuf, PathBuf, PathBuf), PluginError> {
    prepare_runtime_dir(runtime_dir)?;
    let canonical_runtime = fs::canonicalize(runtime_dir).map_err(|error| {
        PluginError::Launch(format!(
            "cannot resolve plugin runtime dir {}: {error}",
            runtime_dir.display()
        ))
    })?;
    let canonical_plugin = fs::canonicalize(plugin_dir).map_err(|error| {
        PluginError::Launch(format!(
            "cannot resolve plugin directory {}: {error}",
            plugin_dir.display()
        ))
    })?;
    let canonical_executable = fs::canonicalize(executable).map_err(|error| {
        PluginError::Launch(format!(
            "cannot resolve plugin executable {}: {error}",
            executable.display()
        ))
    })?;
    Ok((canonical_runtime, canonical_plugin, canonical_executable))
}

fn forwarded_environment(
    manifest: &PluginManifest,
    host_env: &[(OsString, OsString)],
) -> Vec<String> {
    manifest
        .env
        .iter()
        .filter(|name| !is_secret_env_name(name))
        .filter(|name| {
            host_env
                .iter()
                .any(|(key, _)| key == OsStr::new(name.as_str()))
        })
        .cloned()
        .collect()
}

fn prepare_sandbox(
    manifest: &PluginManifest,
    canonical_plugin: &Path,
    canonical_executable: &Path,
    runtime_dir: &Path,
) -> Result<SandboxSetup, PluginError> {
    let platform = crate::replen_sandbox::current_platform();
    let capabilities = crate::replen_sandbox::capabilities(platform);
    let host_check = !capabilities.requires_host_check || crate::replen_sandbox::wsl_host_check();
    let backed = capabilities.available && host_check;
    let launcher = if backed {
        crate::replen_sandbox::Launcher::resolve().ok()
    } else {
        None
    };
    let mut warning = None;
    let mut profile: Option<(PathBuf, Profile)> = None;
    if let Some(launcher) = launcher {
        let mut built = Profile::kernel_with_roots(runtime_dir, runtime_dir, &[])
            .and_then(|profile| {
                profile
                    .network(NetworkMode::Off)
                    .grant(canonical_plugin, Access::Read)
                    .and_then(|profile| profile.grant(canonical_executable, Access::ReadExecute))
            })
            .map_err(|error| {
                PluginError::Launch(format!("plugin {} sandbox profile: {error}", manifest.name))
            })?;
        // Workspace plugins live under `<workspace>/.replen/plugins/<id>`.
        // Their session state (`sessions/`) is input data for plugins such as
        // the todolist; grant read only to that subtree, never the workspace
        // source tree or the rest of `.replen` (which holds credentials).
        if let Some(sessions) = canonical_plugin
            .parent()
            .filter(|parent| parent.file_name() == Some(std::ffi::OsStr::new("plugins")))
            .and_then(|parent| parent.parent())
            .filter(|parent| parent.file_name() == Some(std::ffi::OsStr::new(".replen")))
            .map(|parent| parent.join("sessions"))
        {
            // Plugins launch before the first session exists; create the empty
            // directory so the Landlock rule covers future session state.
            let _ = std::fs::create_dir_all(&sessions);
            if sessions.is_dir() {
                built = built.grant(&sessions, Access::Read).map_err(|error| {
                    PluginError::Launch(format!(
                        "plugin {} sandbox sessions grant: {error}",
                        manifest.name
                    ))
                })?;
            }
        }
        built.validate().map_err(|error| {
            PluginError::Launch(format!(
                "plugin {} sandbox profile is invalid: {error}",
                manifest.name
            ))
        })?;
        profile = Some((launcher.path().to_path_buf(), built));
    } else if !capabilities.available || !host_check {
        warning = Some(format!(
            "plugin {} runs UNSANDBOXED: {}",
            manifest.name, capabilities.detail
        ));
    } else {
        warning = Some(format!(
            "plugin {} runs UNSANDBOXED: no replen-sandbox-exec launcher was found (build it with cargo build -p replen-sandbox-exec or set REPLEN_SANDBOX_EXEC)",
            manifest.name
        ));
    }
    let isolation = if profile.is_some() {
        format!("sandbox:{}", capabilities.backend.as_str())
    } else {
        String::from("unsandboxed")
    };
    Ok(SandboxSetup {
        profile,
        warning,
        isolation,
    })
}

fn build_launch_command(
    profile: Option<&(PathBuf, Profile)>,
    prlimit: Option<&Path>,
    canonical_executable: &Path,
    executable: &Path,
    runtime_dir: &Path,
    environment: &[(OsString, OsString)],
) -> Command {
    let mut command;
    if let Some((launcher, profile)) = profile {
        command = Command::new(launcher);
        command.args(profile.launcher_args());
        if let Some(prlimit) = prlimit {
            command.arg(prlimit);
            command.args(limit_arguments());
            command.arg("--");
        }
        command.arg(canonical_executable);
    } else if let Some(prlimit) = prlimit {
        command = Command::new(prlimit);
        command.args(limit_arguments());
        command.arg("--");
        command.arg(executable);
    } else {
        command = Command::new(canonical_executable);
    }
    command.current_dir(runtime_dir);
    command.env_clear();
    for (key, value) in environment {
        command.env(key, value);
    }
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn manifest() -> PluginManifest {
        PluginManifest {
            name: String::from("launch-demo"),
            version: String::from("0.1.0"),
            description: String::new(),
            entry: String::from("demo"),
            capabilities: Vec::new(),
            digest: None,
            targets: crate::replen_plugins::all_targets(),
            manifest_version: crate::replen_plugins::MANIFEST_VERSION,
            runtime: Some(crate::replen_plugins::RuntimePart {
                capabilities: vec![String::from("tool:register")],
            }),
            ui: None,
            publisher: None,
            signature: None,
            env: vec![
                String::from("SAFE_FLAG"),
                String::from("OPENAI_API_KEY"),
                String::from("CUSTOM_TOKEN"),
            ],
            require_sandbox: false,
        }
    }

    #[test]
    fn environment_is_cleared_and_provider_keys_never_forwarded() {
        let dir = crate::replen_testkit::TempDir::new("plugin-launch-env")
            .unwrap_or_else(|error| panic!("{}: {error:?}", "temp"));
        let runtime = dir.path().join("runtime");
        fs::create_dir_all(&runtime).unwrap_or_else(|error| panic!("{}: {error:?}", "runtime"));
        let host = vec![
            (OsString::from("PATH"), OsString::from("/usr/bin:/bin")),
            (
                OsString::from("OPENAI_API_KEY"),
                OsString::from("sk-secret"),
            ),
            (OsString::from("CUSTOM_TOKEN"), OsString::from("tok-secret")),
            (OsString::from("SAFE_FLAG"), OsString::from("yes")),
            (
                OsString::from("ANTHROPIC_API_KEY"),
                OsString::from("secret"),
            ),
        ];
        let env = sanitized_environment(&manifest(), &runtime, &runtime, &host);
        let keys: Vec<String> = env
            .iter()
            .map(|(key, _)| key.to_string_lossy().into_owned())
            .collect();
        assert!(keys.contains(&String::from("SAFE_FLAG")));
        for blocked in ["OPENAI_API_KEY", "CUSTOM_TOKEN", "ANTHROPIC_API_KEY"] {
            assert!(
                !keys.contains(&String::from(blocked)),
                "{blocked} leaked: {keys:?}"
            );
        }
        assert_eq!(
            env.iter()
                .find(|(key, _)| key == "HOME")
                .map(|(_, value)| value.clone()),
            Some(runtime.as_os_str().to_os_string())
        );
    }

    #[test]
    fn prepare_reports_sandbox_or_explicit_unsandboxed_state_and_limits() {
        let dir = crate::replen_testkit::TempDir::new("plugin-launch-prepare")
            .unwrap_or_else(|error| panic!("{}: {error:?}", "temp"));
        let runtime = dir.path().join("runtime");
        fs::create_dir_all(&runtime).unwrap_or_else(|error| panic!("{}: {error:?}", "runtime"));
        let executable = dir.path().join("demo");
        fs::write(&executable, "#!/bin/sh\nexit 0\n")
            .unwrap_or_else(|error| panic!("{}: {error:?}", "write"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&executable, fs::Permissions::from_mode(0o755))
                .unwrap_or_else(|error| panic!("{}: {error:?}", "chmod"));
        }
        let host = vec![
            (OsString::from("PATH"), OsString::from("/usr/bin:/bin")),
            (OsString::from("SAFE_FLAG"), OsString::from("yes")),
        ];
        let prepared = prepare(&manifest(), &executable, &runtime, &runtime, &host)
            .unwrap_or_else(|error| panic!("{}: {error:?}", "prepared"));
        assert!(
            prepared.report.sandboxed()
                || (prepared.report.isolation == "unsandboxed"
                    && prepared.report.warning.is_some()),
            "{:?}",
            prepared.report
        );
        assert_eq!(prepared.report.forwarded_env, vec!["SAFE_FLAG"]);
        let program = prepared
            .command
            .get_program()
            .to_string_lossy()
            .into_owned();
        if prepared.report.sandboxed() {
            assert!(program.contains("replen-sandbox-exec"), "{program}");
        }
        #[cfg(target_os = "linux")]
        assert_eq!(
            prepared.report.resource_limits,
            Path::new("/usr/bin/prlimit").is_file()
        );
    }

    #[test]
    fn require_sandbox_refuses_when_manifest_requires_but_no_backend() {
        let dir = crate::replen_testkit::TempDir::new("plugin-launch-require")
            .unwrap_or_else(|error| panic!("{}: {error:?}", "temp"));
        let runtime = dir.path().join("runtime");
        fs::create_dir_all(&runtime).unwrap_or_else(|error| panic!("{}: {error:?}", "runtime"));
        let executable = dir.path().join("demo");
        fs::write(&executable, "#!/bin/sh\nexit 0\n")
            .unwrap_or_else(|error| panic!("{}: {error:?}", "write"));
        let mut manifest = manifest();
        manifest.require_sandbox = true;
        let host = vec![
            (OsString::from("PATH"), OsString::from("/usr/bin:/bin")),
            (
                OsString::from("REPLEN_PLUGIN_REQUIRE_SANDBOX"),
                OsString::from("1"),
            ),
        ];
        let result = prepare(&manifest, &executable, &runtime, &runtime, &host);
        match result {
            Ok(prepared) => assert!(prepared.report.sandboxed()),
            Err(PluginError::Launch(message)) => assert!(message.contains("requires sandbox")),
            Err(other) => panic!("unexpected error: {other}"),
        }
    }

    #[test]
    fn status_json_shape_can_carry_labels() {
        let report = LaunchReport {
            isolation: String::from("unsandboxed"),
            warning: Some(String::from("no backend")),
            resource_limits: false,
            forwarded_env: vec![],
            runtime_dir: PathBuf::from("/tmp/plugin"),
        };
        let value = json!({
            "isolation": report.isolation,
            "warning": report.warning,
            "resource_limits": report.resource_limits,
        });
        assert_eq!(value["isolation"], "unsandboxed");
    }
}
