//! Build cache for source-distributed Go plugins.
//!
//! A plugin layer may contain only `plugin.toml` and Go sources (the state of a
//! git submodule checkout). The build cache compiles such a plugin into an
//! ignored cache directory keyed by the source tree hash, the host platform and
//! the installed Go version, and records a metadata document with the built
//! executable's BLAKE3 digest. It never writes into the tracked layer.
//!
//! A prebuilt executable matching `plugin.toml:entry` wins under the automatic
//! policy after its optional digest pin is verified; `always` rebuilds from
//! source, and `never` refuses a source-only plugin.

use std::fs;
use std::io::Write as _;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::{PluginError, PluginManifest};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// How a source plugin is resolved: prebuilt first (automatic), source only
/// (always), or prebuilt only (never).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BuildPolicy {
    /// Use a verified prebuilt executable when present, otherwise build.
    #[default]
    Auto,
    /// Always compile from source into the cache.
    Always,
    /// Never compile; require a verified prebuilt executable.
    Never,
}

impl BuildPolicy {
    /// Parse the configuration word `auto`, `always` or `never`.
    ///
    /// # Errors
    ///
    /// Returns a message naming the invalid word.
    pub fn parse(value: &str) -> Result<Self, String> {
        match value {
            "auto" => Ok(Self::Auto),
            "always" => Ok(Self::Always),
            "never" => Ok(Self::Never),
            other => Err(format!(
                "unknown plugin build policy `{other}`; use auto, always or never"
            )),
        }
    }

    /// The configuration word.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Always => "always",
            Self::Never => "never",
        }
    }
}

/// Metadata recorded next to one cached plugin executable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildReport {
    /// Metadata schema version.
    pub schema_version: u32,
    /// Plugin name from `plugin.toml`.
    pub name: String,
    /// Version from `plugin.toml`.
    pub version: String,
    /// BLAKE3 hash of the source tree.
    pub source_hash: String,
    /// Host OS and architecture, `os-arch`.
    pub platform: String,
    /// Full `go version` output used for the build.
    pub go_version: String,
    /// Entry file name from the manifest.
    pub entry: String,
    /// Resolved executable used by the host.
    pub executable: PathBuf,
    /// BLAKE3 digest of the executable.
    pub digest: String,
    /// Source directory the build came from.
    pub source_dir: PathBuf,
    /// Whether the artifact was reused from cache.
    pub reused: bool,
}

/// Where a resolved executable came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BuildOutcome {
    /// A verified prebuilt executable in the plugin layer.
    Prebuilt(BuildReport),
    /// A verified executable from the ignored cache.
    Cached(BuildReport),
    /// A freshly built executable written to the cache.
    Built(BuildReport),
}

impl BuildOutcome {
    /// The metadata for the resolved executable.
    #[must_use]
    pub const fn report(&self) -> &BuildReport {
        match self {
            Self::Prebuilt(report) | Self::Cached(report) | Self::Built(report) => report,
        }
    }

    /// The executable path.
    #[must_use]
    pub fn executable(&self) -> &Path {
        &self.report().executable
    }
}

/// The root directory for plugin build artifacts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginBuildCache {
    root: PathBuf,
}

impl PluginBuildCache {
    /// A cache rooted at `root` (for example `<workspace cache_dir>/plugins`).
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// The cache root.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }
}
/// The host platform key, `os-arch`.
#[must_use]
pub fn host_platform() -> String {
    format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}

/// Ask the installed Go toolchain for its version string.
///
/// # Errors
///
/// Returns [`PluginError::Manifest`] when `go version` cannot be run or fails.
pub fn go_version() -> Result<String, PluginError> {
    let output = Command::new("go")
        .arg("version")
        .output()
        .map_err(|error| PluginError::Manifest(format!("cannot run `go version`: {error}")))?;
    if !output.status.success() {
        return Err(PluginError::Manifest(format!(
            "`go version` failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    let version = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if version.is_empty() {
        return Err(PluginError::Manifest(String::from(
            "`go version` printed nothing",
        )));
    }
    Ok(version)
}

/// Hash a plugin source tree deterministically.
///
/// The walk skips VCS metadata and build output directories, and excludes the
/// manifest entry executable itself so a prebuilt binary left in a checkout
/// does not change the source identity. Paths are hashed with their bytes so a
/// rename is a different tree.
///
/// # Errors
///
/// Returns [`PluginError::Io`] when the directory or a file cannot be read.
pub fn source_tree_hash(source_dir: &Path, entry: &str) -> Result<String, PluginError> {
    let mut hasher = blake3::Hasher::new();
    let entry_path = Path::new(entry);
    walk_hash(source_dir, source_dir, entry_path, &mut hasher)?;
    Ok(hasher.finalize().to_hex().to_string())
}

fn walk_hash(
    root: &Path,
    directory: &Path,
    entry: &Path,
    hasher: &mut blake3::Hasher,
) -> Result<(), PluginError> {
    let mut entries: Vec<PathBuf> = fs::read_dir(directory)?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .collect();
    entries.sort();
    for path in entries {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        if matches!(
            name,
            ".git"
                | "target"
                | "dist"
                | "node_modules"
                | "__pycache__"
                | ".automata"
                | ".ruff_cache"
        ) {
            continue;
        }
        let relative = path.strip_prefix(root).unwrap_or(&path);
        if relative == entry {
            continue;
        }
        let metadata = fs::symlink_metadata(&path)?;
        if metadata.file_type().is_symlink() {
            let target = fs::read_link(&path)?;
            hasher.update(b"L");
            hasher.update(relative.to_string_lossy().as_bytes());
            hasher.update(b"\0");
            hasher.update(target.to_string_lossy().as_bytes());
            hasher.update(b"\0");
            continue;
        }
        if metadata.is_dir() {
            walk_hash(root, &path, entry, hasher)?;
            continue;
        }
        if !metadata.is_file() {
            continue;
        }
        let bytes = fs::read(&path)?;
        hasher.update(b"F");
        hasher.update(relative.to_string_lossy().as_bytes());
        hasher.update(b"\0");
        hasher.update(&bytes);
        hasher.update(b"\0");
    }
    Ok(())
}

/// Resolve one plugin directory: prebuilt executable or compiled cache entry.
///
/// # Errors
///
/// Returns [`PluginError::Manifest`] for an invalid source plugin, a missing
/// prebuilt executable under `never`, or a failed/failed-pinned build, and
/// [`PluginError::Io`] for filesystem writes in the cache.
pub fn build_source_plugin(
    plugin_dir: &Path,
    cache: &PluginBuildCache,
    policy: BuildPolicy,
) -> Result<BuildOutcome, PluginError> {
    let manifest_path = plugin_dir.join("plugin.toml");
    let manifest = PluginManifest::load_source(&manifest_path)?;
    let prebuilt = if Path::new(&manifest.entry).is_absolute() {
        PathBuf::from(&manifest.entry)
    } else {
        plugin_dir.join(&manifest.entry)
    };
    if let Some(outcome) =
        prebuilt_outcome(plugin_dir, &manifest_path, &manifest, &prebuilt, policy)?
    {
        return Ok(outcome);
    }
    if policy == BuildPolicy::Never {
        return Err(PluginError::Manifest(format!(
            "{}: prebuilt entry `{}` is missing and build policy is never",
            plugin_dir.display(),
            manifest.entry
        )));
    }
    compile_source_plugin(plugin_dir, cache, &manifest)
}

fn prebuilt_outcome(
    plugin_dir: &Path,
    manifest_path: &Path,
    manifest: &PluginManifest,
    prebuilt: &Path,
    policy: BuildPolicy,
) -> Result<Option<BuildOutcome>, PluginError> {
    if policy == BuildPolicy::Always || !prebuilt.is_file() {
        return Ok(None);
    }
    let _ = PluginManifest::load(manifest_path)?;
    let digest = digest_file(prebuilt)?;
    if let Some(expected) = &manifest.digest
        && expected != &digest
    {
        return Err(PluginError::Digest {
            expected: expected.clone(),
            actual: digest,
        });
    }
    let (source_hash, go) = if policy == BuildPolicy::Never {
        (String::new(), String::new())
    } else {
        (
            source_tree_hash(plugin_dir, &manifest.entry)?,
            go_version().unwrap_or_default(),
        )
    };
    Ok(Some(BuildOutcome::Prebuilt(BuildReport {
        schema_version: 1,
        name: manifest.name.clone(),
        version: manifest.version.clone(),
        source_hash,
        platform: host_platform(),
        go_version: go,
        entry: manifest.entry.clone(),
        executable: prebuilt.to_path_buf(),
        digest,
        source_dir: plugin_dir.to_path_buf(),
        reused: true,
    })))
}

fn compile_source_plugin(
    plugin_dir: &Path,
    cache: &PluginBuildCache,
    manifest: &PluginManifest,
) -> Result<BuildOutcome, PluginError> {
    let source_hash = source_tree_hash(plugin_dir, &manifest.entry)?;
    let platform = host_platform();
    let go = go_version()?;
    let entry = validate_entry(&manifest.entry)?;
    if !plugin_dir.join("go.mod").is_file() {
        return Err(PluginError::Manifest(format!(
            "{}: source plugin has no go.mod and no prebuilt entry `{}`",
            plugin_dir.display(),
            manifest.entry
        )));
    }
    let key_input = format!("{source_hash}\n{platform}\n{go}");
    let key = blake3::hash(key_input.as_bytes()).to_hex().to_string();
    let directory = cache.root().join(&manifest.name).join(&key);
    let executable = directory.join(&entry);
    let metadata_path = directory.join("metadata.json");
    if let Ok(report) = read_cached_report(
        &metadata_path,
        manifest,
        &source_hash,
        &platform,
        &go,
        &executable,
    ) {
        return Ok(BuildOutcome::Cached(report));
    }
    fs::create_dir_all(&directory)?;
    let temp = directory.join(format!(
        ".{entry}.tmp.{}.{}",
        std::process::id(),
        TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let status = run_go_build(plugin_dir, &temp)?;
    if !status.success() {
        let _ = fs::remove_file(&temp);
        return Err(PluginError::Manifest(format!(
            "{}: `go build` failed for plugin `{}`",
            plugin_dir.display(),
            manifest.name
        )));
    }
    let digest = digest_file(&temp)?;
    if let Some(expected) = &manifest.digest
        && expected != &digest
    {
        let _ = fs::remove_file(&temp);
        return Err(PluginError::Digest {
            expected: expected.clone(),
            actual: digest,
        });
    }
    if executable.exists() {
        let _ = fs::remove_file(&executable);
    }
    fs::rename(&temp, &executable)?;
    let report = BuildReport {
        schema_version: 1,
        name: manifest.name.clone(),
        version: manifest.version.clone(),
        source_hash,
        platform,
        go_version: go,
        entry: manifest.entry.clone(),
        executable,
        digest,
        source_dir: plugin_dir.to_path_buf(),
        reused: false,
    };
    write_metadata(&metadata_path, &report)?;
    Ok(BuildOutcome::Built(report))
}

fn run_go_build(plugin_dir: &Path, temp: &Path) -> Result<std::process::ExitStatus, PluginError> {
    let build = |gowork: Option<&str>| {
        let mut command = Command::new("go");
        command
            .arg("build")
            .arg("-o")
            .arg(temp)
            .arg(".")
            .current_dir(plugin_dir);
        if let Some(gowork) = gowork {
            command.env("GOWORK", gowork);
        }
        command.status()
    };
    // A plugin embedded in a larger checkout can inherit a parent go.work that
    // does not list its module. Retry outside that workspace so a self-contained
    // plugin with local replaces still builds; standalone plugin checkouts keep
    // using their go.work for sibling SDK resolution.
    let status = build(None)
        .map_err(|error| PluginError::Manifest(format!("cannot run `go build`: {error}")))?;
    if status.success() {
        return Ok(status);
    }
    build(Some("off"))
        .map_err(|error| PluginError::Manifest(format!("cannot run `go build`: {error}")))
}

fn validate_entry(entry: &str) -> Result<String, PluginError> {
    let path = Path::new(entry);
    if path.is_absolute()
        || path.components().any(|component| {
            matches!(
                component,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err(PluginError::Manifest(format!(
            "source plugin entry `{entry}` must be a relative file name inside the plugin directory"
        )));
    }
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| PluginError::Manifest(format!("invalid plugin entry `{entry}`")))?;
    Ok(name.to_owned())
}

fn digest_file(path: &Path) -> Result<String, PluginError> {
    let bytes = fs::read(path)?;
    Ok(blake3::hash(&bytes).to_hex().to_string())
}

fn read_cached_report(
    metadata_path: &Path,
    manifest: &PluginManifest,
    source_hash: &str,
    platform: &str,
    go: &str,
    executable: &Path,
) -> Result<BuildReport, PluginError> {
    let text = fs::read_to_string(metadata_path)?;
    let mut report: BuildReport = serde_json::from_str(&text)
        .map_err(|error| PluginError::Manifest(format!("invalid build metadata: {error}")))?;
    if report.name != manifest.name
        || report.source_hash != source_hash
        || report.platform != platform
        || report.go_version != go
        || !executable.is_file()
    {
        return Err(PluginError::Manifest(String::from("stale build metadata")));
    }
    let actual = digest_file(executable)?;
    if actual != report.digest {
        return Err(PluginError::Digest {
            expected: report.digest,
            actual,
        });
    }
    report.executable = executable.to_path_buf();
    report.reused = true;
    Ok(report)
}

fn write_metadata(path: &Path, report: &BuildReport) -> Result<(), PluginError> {
    let bytes = serde_json::to_vec_pretty(report)
        .map_err(|error| PluginError::Manifest(format!("cannot encode build metadata: {error}")))?;
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let temp = parent.join(format!(
        ".metadata.tmp.{}.{}",
        std::process::id(),
        TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let mut file = fs::File::create(&temp)?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    drop(file);
    if path.exists() {
        let _ = fs::remove_file(path);
    }
    fs::rename(&temp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn write_plugin(dir: &Path, body: &str) -> Result<(), std::io::Error> {
        fs::create_dir_all(dir)?;
        fs::write(
            dir.join("plugin.toml"),
            "name = \"demo\"\nversion = \"0.1.0\"\nentry = \"demo\"\ncapabilities = []\ntargets = [\"tui\"]\n",
        )?;
        fs::write(dir.join("go.mod"), "module example.test/demo\n\ngo 1.22\n")?;
        fs::write(dir.join("main.go"), body)?;
        Ok(())
    }

    #[test]
    fn source_hash_is_stable_and_changes_with_source() -> TestResult {
        let fixture = automata_testkit::TempDir::new("plugin-build-hash")?;
        let plugin = fixture.path().join("demo");
        write_plugin(&plugin, "package main\nfunc main() {}\n")?;
        let first = source_tree_hash(&plugin, "demo")?;
        let second = source_tree_hash(&plugin, "demo")?;
        assert_eq!(first, second);
        fs::write(
            plugin.join("main.go"),
            "package main\nfunc main() { println(1) }\n",
        )?;
        let changed = source_tree_hash(&plugin, "demo")?;
        assert_ne!(first, changed);
        Ok(())
    }

    #[test]
    fn source_build_ignores_an_unrelated_workspace_go_work() -> TestResult {
        let fixture = automata_testkit::TempDir::new("plugin-build-gowork")?;
        let plugin = fixture.path().join("demo");
        let other = fixture.path().join("other");
        write_plugin(
            &plugin,
            "package main
func main() {}
",
        )?;
        fs::create_dir_all(&other)?;
        fs::write(
            other.join("go.mod"),
            "module example.test/other

go 1.22
",
        )?;
        fs::write(
            fixture.path().join("go.work"),
            "go 1.22

use (
    ./other
)
",
        )?;
        let cache = PluginBuildCache::new(fixture.path().join("cache"));
        let outcome = build_source_plugin(&plugin, &cache, BuildPolicy::Auto)?;
        assert!(matches!(outcome, BuildOutcome::Built(_)));
        assert!(outcome.executable().is_file());
        Ok(())
    }

    #[test]
    fn source_build_lands_in_cache_reuses_and_invalidates() -> TestResult {
        let fixture = automata_testkit::TempDir::new("plugin-build-cache")?;
        let plugin = fixture.path().join("demo");
        let cache = PluginBuildCache::new(fixture.path().join("cache"));
        write_plugin(&plugin, "package main\nfunc main() {}\n")?;
        let refused = build_source_plugin(&plugin, &cache, BuildPolicy::Never);
        assert!(
            refused.is_err(),
            "never policy refuses a source-only plugin"
        );
        let first = build_source_plugin(&plugin, &cache, BuildPolicy::Auto)?;
        let report = first.report();
        assert!(matches!(first, BuildOutcome::Built(_)));
        assert!(report.executable.is_file());
        assert!(report.executable.starts_with(cache.root()));
        assert!(
            !plugin.join("demo").exists(),
            "build never writes into the layer"
        );
        assert_ne!(report.source_hash, "");
        assert!(report.go_version.starts_with("go version"));
        assert_eq!(report.platform, host_platform());
        assert_eq!(report.digest, digest_file(&report.executable)?);
        let metadata = report
            .executable
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("metadata.json");
        assert!(metadata.is_file());
        let second = build_source_plugin(&plugin, &cache, BuildPolicy::Auto)?;
        assert!(matches!(second, BuildOutcome::Cached(_)));
        assert_eq!(second.executable(), report.executable);
        // Editing the source changes the key and builds a new entry.
        fs::write(
            plugin.join("main.go"),
            "package main\nfunc main() { println(2) }\n",
        )?;
        let third = build_source_plugin(&plugin, &cache, BuildPolicy::Auto)?;
        assert!(matches!(third, BuildOutcome::Built(_)));
        assert_ne!(third.executable(), report.executable);
        // A prebuilt entry wins under Auto and verifies its digest pin.
        fs::write(plugin.join("demo"), "#!/bin/sh\nexit 0\n")?;
        let prebuilt = build_source_plugin(&plugin, &cache, BuildPolicy::Auto)?;
        assert!(matches!(prebuilt, BuildOutcome::Prebuilt(_)));
        assert_eq!(prebuilt.executable(), plugin.join("demo"));
        let forced = build_source_plugin(&plugin, &cache, BuildPolicy::Always)?;
        assert!(matches!(
            forced,
            BuildOutcome::Built(_) | BuildOutcome::Cached(_)
        ));
        assert!(forced.executable().starts_with(cache.root()));
        assert_ne!(forced.executable(), plugin.join("demo"));
        Ok(())
    }
}
