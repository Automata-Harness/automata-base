//! Checkout-local builds of sibling replen binaries and development assets.
//!
//! The component repositories are separate single-package repositories. Local path
//! dependencies rebuild automatically, but sibling binaries such as
//! `replend` and `replen-sandbox-exec` are not part of the running
//! workspace. When a binary runs from its own checkout target, these helpers
//! locate the sibling checkout, build the requested binary with the same
//! profile into the sibling workspace target, and return the resulting path.
//!
//! Installed binaries never trigger a build. Setting `REPLEN_NO_AUTOBUILD=1`
//! disables checkout auto-build for CI and strict test runs.

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

/// Environment variable that disables checkout auto-build.
pub const NO_AUTOBUILD_ENV: &str = "REPLEN_NO_AUTOBUILD";

/// Environment variable naming an explicit daemon binary.
pub const DAEMON_ENV: &str = "REPLEN_DAEMON";

/// Environment variable naming an explicit sandbox launcher.
pub const SANDBOX_ENV: &str = "REPLEN_SANDBOX_EXEC";

/// Cargo build profile inferred from the running executable path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BuildProfile {
    /// Debug profile (`target/debug`).
    Debug,
    /// Release profile (`target/release`).
    Release,
}

impl BuildProfile {
    /// Directory name under `target`.
    #[must_use]
    pub const fn dir_name(self) -> &'static str {
        match self {
            Self::Debug => "debug",
            Self::Release => "release",
        }
    }

    /// Cargo flag for this profile, when one is needed.
    #[must_use]
    pub const fn cargo_flag(self) -> Option<&'static str> {
        match self {
            Self::Debug => None,
            Self::Release => Some("--release"),
        }
    }

    /// Parse a profile directory name.
    #[must_use]
    pub fn from_dir_name(name: &str) -> Option<Self> {
        match name {
            "debug" => Some(Self::Debug),
            "release" => Some(Self::Release),
            _ => None,
        }
    }
}

/// A running executable inside a component checkout target.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Checkout {
    /// Repository root that owns the executable.
    pub root: PathBuf,
    /// Build profile of the running executable.
    pub profile: BuildProfile,
}

/// Whether checkout auto-build is enabled for this process.
#[must_use]
pub fn autobuild_enabled() -> bool {
    std::env::var_os(NO_AUTOBUILD_ENV).is_none_or(|value| {
        let text = value.to_string_lossy();
        !(text == "1" || text.eq_ignore_ascii_case("true"))
    })
}

/// Checkout context for an executable path.
///
/// Only a binary directly under `<repo>/target/debug/<bin>` or
/// `<repo>/target/release/<bin>` counts. Test binaries under
/// `target/debug/deps` and installed prefixes return `None`.
#[must_use]
pub fn checkout_for(exe: &Path) -> Option<Checkout> {
    let profile_dir = exe.parent()?;
    let profile = BuildProfile::from_dir_name(profile_dir.file_name()?.to_str()?)?;
    let target_dir = profile_dir.parent()?;
    if target_dir.file_name()?.to_str()? != "target" {
        return None;
    }
    let root = target_dir.parent()?.to_path_buf();
    if !root.join("Cargo.toml").is_file() {
        return None;
    }
    Some(Checkout { root, profile })
}

/// Checkout context for the current executable.
#[must_use]
pub fn checkout_context() -> Option<Checkout> {
    std::env::current_exe()
        .ok()
        .and_then(|exe| checkout_for(&exe))
}

/// Locate a sibling repository from a component checkout root.
///
/// Both the standalone sibling layout (`../replen-daemon`) and the umbrella
/// submodule layout (`components/replen-daemon`) are searched.
#[must_use]
pub fn find_sibling_repo(root: &Path, names: &[&str], marker: &str) -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    let mut push = |base: PathBuf| {
        if base.join(marker).is_file() && !candidates.iter().any(|path| path == &base) {
            candidates.push(base);
        }
    };
    if let Some(parent) = root.parent() {
        for name in names {
            push(parent.join(name));
            push(root.join("components").join(name));
            push(root.join("plugins").join(name));
            push(root.join("repl-tools").join(name));
            if let Some(grand) = parent.parent() {
                push(grand.join(name));
                push(grand.join("components").join(name));
                push(grand.join("plugins").join(name));
                push(grand.join("repl-tools").join(name));
                push(grand.join("components").join("replen-base"));
            }
        }
    }
    candidates.into_iter().next()
}

/// One binary to build in a sibling checkout.
#[derive(Clone, Copy, Debug)]
pub struct SiblingBinary {
    /// Candidate sibling directory names.
    pub repo_names: &'static [&'static str],
    /// Relative marker file that identifies the repository root.
    pub marker: &'static str,
    /// Cargo package that owns the binary.
    pub package: &'static str,
    /// Binary name.
    pub bin: &'static str,
}

/// Ensure a sibling checkout binary is present and built for the current profile.
///
/// Returns `None` when the caller is not running from a checkout target, auto-
/// build is disabled, or no sibling repository exists. Returns `Some(Ok(path))`
/// with the built binary path, or `Some(Err(message))` when the build failed.
#[must_use]
pub fn ensure_checkout_binary(spec: &SiblingBinary) -> Option<Result<PathBuf, String>> {
    if !autobuild_enabled() {
        return None;
    }
    let checkout = checkout_context()?;
    let sibling = find_sibling_repo(&checkout.root, spec.repo_names, spec.marker)?;
    Some(build_in_sibling(&sibling, spec, checkout.profile))
}

/// Ensure a binary in the current checkout workspace is present and built.
///
/// Used by companion binaries that live in the same checkout target as the running
/// executable.
///
/// Returns `None` when the caller is not running from a checkout target or
/// auto-build is disabled.
#[must_use]
pub fn ensure_same_checkout_binary(
    package: &'static str,
    bin: &'static str,
) -> Option<Result<PathBuf, String>> {
    if !autobuild_enabled() {
        return None;
    }
    let checkout = checkout_context()?;
    Some(build_in_sibling(
        &checkout.root,
        &SiblingBinary {
            repo_names: &[],
            marker: "Cargo.toml",
            package,
            bin,
        },
        checkout.profile,
    ))
}

/// Build one binary in a sibling checkout using its own target directory.
///
/// Inherited target/build-dir variables are removed so a nested Cargo build
/// cannot wait on the parent build directory lock.
///
/// # Errors
///
/// Returns a message when Cargo cannot run or exits non-zero.
pub fn build_in_sibling(
    sibling: &Path,
    spec: &SiblingBinary,
    profile: BuildProfile,
) -> Result<PathBuf, String> {
    let manifest = sibling.join("Cargo.toml");
    if !manifest.is_file() {
        return Err(format!(
            "sibling manifest {} does not exist",
            manifest.display()
        ));
    }
    let output = sibling
        .join("target")
        .join(profile.dir_name())
        .join(spec.bin);
    if output.is_file() && binary_is_fresh(&output, sibling) {
        return Ok(output);
    }
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| OsString::from("cargo"));
    let mut command = Command::new(cargo);
    command
        .arg("build")
        .arg("--manifest-path")
        .arg(&manifest)
        .arg("-p")
        .arg(spec.package)
        .arg("--bin")
        .arg(spec.bin);
    if let Some(flag) = profile.cargo_flag() {
        command.arg(flag);
    }
    command
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET_DIR")
        .env_remove("CARGO_BUILD_BUILD_DIR");
    let result = command
        .output()
        .map_err(|error| format!("cannot run `cargo build` in {}: {error}", sibling.display()))?;
    if !result.status.success() {
        let stderr = String::from_utf8_lossy(&result.stderr);
        let detail = stderr.trim();
        return Err(format!(
            "`cargo build -p {} --bin {}` exited {} in {}{}",
            spec.package,
            spec.bin,
            result.status,
            sibling.display(),
            if detail.is_empty() {
                String::new()
            } else {
                format!(": {detail}")
            }
        ));
    }
    if output.is_file() {
        Ok(output)
    } else {
        Err(format!(
            "cargo reported success but {} is missing",
            output.display()
        ))
    }
}

/// Whether a built binary is newer than the sibling checkout sources.
#[must_use]
pub fn binary_is_fresh(binary: &Path, sibling: &Path) -> bool {
    let Ok(metadata) = fs::metadata(binary) else {
        return false;
    };
    let Ok(binary_time) = metadata.modified() else {
        return false;
    };
    let Some(source_time) = newest_source_mtime(sibling) else {
        return false;
    };
    binary_time >= source_time
}

fn newest_source_mtime(root: &Path) -> Option<SystemTime> {
    let mut newest = None;
    let mut stack = vec![root.to_path_buf()];
    while let Some(path) = stack.pop() {
        let Ok(entries) = fs::read_dir(&path) else {
            continue;
        };
        for entry in entries.flatten() {
            let entry_path = entry.path();
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_dir() {
                if name == crate::replen_core::WORKSPACE_MARKER
                    || matches!(name.as_ref(), "target" | ".git" | "node_modules" | "dist")
                    || name.starts_with('.')
                {
                    continue;
                }
                stack.push(entry_path);
                continue;
            }
            if !file_type.is_file() {
                continue;
            }
            let relevant = matches!(
                name.as_ref(),
                "Cargo.toml"
                    | "Cargo.lock"
                    | "build.rs"
                    | "plugin.toml"
                    | "go.mod"
                    | "go.sum"
                    | "tool.toml"
            ) || name.ends_with(".rs")
                || name.ends_with(".go")
                || name.ends_with(".py");
            if !relevant {
                continue;
            }
            if let Ok(modified) = entry.metadata().and_then(|metadata| metadata.modified()) {
                newest = Some(match newest {
                    Some(current) if current >= modified => current,
                    _ => modified,
                });
            }
        }
    }
    newest
}

/// Find a checkout-local Python runtime used by development builds.
///
/// Returns the base sibling's `python` directory when the running binary is in
/// a checkout target and the runtime tree exists.
#[must_use]
pub fn checkout_python_runtime() -> Option<PathBuf> {
    let checkout = checkout_context()?;
    let base = find_sibling_repo(&checkout.root, &["replen-base", "base"], "Cargo.toml")?;
    let runtime = base.join("python");
    runtime
        .join("replen_runtime/__init__.py")
        .is_file()
        .then_some(runtime)
}

/// Build the sibling sandbox launcher for the current checkout profile.
///
/// Returns `None` when auto-build is disabled or the running binary is not in
/// a checkout target.
#[must_use]
pub fn ensure_sandbox_launcher() -> Option<Result<PathBuf, String>> {
    if std::env::var_os(SANDBOX_ENV).is_some_and(|value| !value.is_empty()) {
        return None;
    }
    ensure_checkout_binary(&SiblingBinary {
        repo_names: &["replen-sandbox-exec", "sandbox-exec"],
        marker: "Cargo.toml",
        package: "replen-sandbox-exec",
        bin: "replen-sandbox-exec",
    })
}

/// Build the sibling daemon for the current checkout profile.
///
/// Returns `None` when auto-build is disabled or the running binary is not in
/// a checkout target.
#[must_use]
pub fn ensure_daemon_binary() -> Option<Result<PathBuf, String>> {
    if std::env::var_os(DAEMON_ENV).is_some_and(|value| !value.is_empty()) {
        return None;
    }
    ensure_checkout_binary(&SiblingBinary {
        repo_names: &["replend", "replen-daemon"],
        marker: "Cargo.toml",
        package: "replend",
        bin: "replend",
    })
}

#[cfg(test)]
mod tests {
    use super::{BuildProfile, Checkout, binary_is_fresh, checkout_for, find_sibling_repo};
    use std::fs;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(name: &str) -> PathBuf {
        let base = std::env::temp_dir().join(format!(
            "replen-devbuild-{name}-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |duration| duration.as_nanos())
        ));
        fs::create_dir_all(&base).unwrap_or_else(|error| panic!("temp dir: {error}"));
        base
    }

    #[test]
    fn profile_names_round_trip() {
        assert_eq!(
            BuildProfile::from_dir_name("debug"),
            Some(BuildProfile::Debug)
        );
        assert_eq!(
            BuildProfile::from_dir_name("release"),
            Some(BuildProfile::Release)
        );
        assert_eq!(BuildProfile::from_dir_name("deps"), None);
        assert_eq!(BuildProfile::Debug.cargo_flag(), None);
        assert_eq!(BuildProfile::Release.cargo_flag(), Some("--release"));
    }

    #[test]
    fn checkout_detection_accepts_only_direct_profile_binaries() {
        let root = temp_dir("checkout");
        fs::write(root.join("Cargo.toml"), "[package]\nname = \"fixture\"\n")
            .unwrap_or_else(|e| panic!("{e}"));
        let exe = root.join("target/release/replen-tui");
        assert_eq!(
            checkout_for(&exe),
            Some(Checkout {
                root: root.clone(),
                profile: BuildProfile::Release,
            })
        );
        assert!(checkout_for(&root.join("target/release/deps/test-bin")).is_none());
        assert!(checkout_for(&root.join("bin/replen-tui")).is_none());
        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn sibling_lookup_finds_umbrella_and_standalone_layouts() {
        let base = temp_dir("siblings");
        let umbrella = base.join("replen");
        let component = umbrella.join("components/replen-daemon");
        let daemon = umbrella.join("components/replen-daemon");
        fs::create_dir_all(&daemon).unwrap_or_else(|e| panic!("{e}"));
        fs::write(daemon.join("Cargo.toml"), "[package]\n").unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(
            find_sibling_repo(&component, &["replen-daemon"], "Cargo.toml"),
            Some(daemon.clone())
        );
        let standalone = temp_dir("standalone");
        let component = standalone.join("replen-tui-lib");
        let standalone_sibling = standalone.join("replen-daemon");
        fs::create_dir_all(&component).unwrap_or_else(|e| panic!("{e}"));
        fs::create_dir_all(&standalone_sibling).unwrap_or_else(|e| panic!("{e}"));
        fs::write(standalone_sibling.join("Cargo.toml"), "[package]\n")
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(
            find_sibling_repo(&component, &["replen-daemon"], "Cargo.toml"),
            Some(standalone_sibling)
        );
        fs::remove_dir_all(base).ok();
        fs::remove_dir_all(standalone).ok();
    }

    #[test]
    fn freshness_compares_binary_to_sources() {
        let root = temp_dir("fresh");
        let src = root.join("src/a/src/lib.rs");
        fs::create_dir_all(src.parent().unwrap_or(&root)).unwrap_or_else(|e| panic!("{e}"));
        fs::write(&src, "// source\n").unwrap_or_else(|e| panic!("{e}"));
        let binary = root.join("target/debug/bin");
        fs::create_dir_all(binary.parent().unwrap_or(&root)).unwrap_or_else(|e| panic!("{e}"));
        fs::write(&binary, b"bin").unwrap_or_else(|e| panic!("{e}"));
        assert!(binary_is_fresh(&binary, &root));
        fs::remove_dir_all(root).ok();
    }
}
