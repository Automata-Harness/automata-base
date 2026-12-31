//! Machine-local server discovery and zero-argument client startup.
//!
//! The TUI and GUI do not require a hand-started HTTP server. They discover the
//! running daemon's published loopback URL from the machine state directory,
//! and when none is listening they start the daemon detached, wait for its web
//! surface to become healthy, and connect to the URL the daemon publishes.
//!
//! One daemon per machine is the default because discovery, the Unix socket and
//! the default web port all live at machine scope. That daemon may host several
//! workspaces; its health advertises `daemon.multi_workspace`, and a client that
//! resolves a different directory attaches instead of replacing it. A healthy
//! daemon found only by probing the fallback port is never terminated.
//!
//! `AUTOMATA_STATE_DIR`, `AUTOMATA_PORT`, `AUTOMATA_WORKSPACE`,
//! `AUTOMATA_DAEMON` and the matching CLI options let a user run an isolated
//! daemon when they want one.

use std::fs::{self, File, OpenOptions};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use automata_core::{DAEMON_API, PROTOCOL, Version};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::net::BackendClient;

/// Default loopback HTTP port for the daemon-hosted web surface.
pub const DEFAULT_PORT: u16 = 8787;
/// Environment override for the machine state directory.
pub const STATE_DIR_ENV: &str = "AUTOMATA_STATE_DIR";
/// Environment override for the loopback HTTP port.
pub const PORT_ENV: &str = "AUTOMATA_PORT";
/// Environment override for an explicit backend URL.
pub const BACKEND_ENV: &str = "AUTOMATA_BACKEND";
/// Environment override for the workspace root of an auto-started daemon.
pub const WORKSPACE_ENV: &str = "AUTOMATA_WORKSPACE";
/// Environment override for the daemon binary.
pub const DAEMON_ENV: &str = "AUTOMATA_DAEMON";
/// Environment flag that refuses starting a server when none is listening.
pub const NO_START_ENV: &str = "AUTOMATA_NO_START";

/// Discovery file inside the machine state directory.
pub const DISCOVERY_FILE: &str = "server.json";
/// The detached-start marker understood by `automatad serve`.
pub const DETACH_MARKER: &str = "AUTOMATA_DAEMON_DETACH";
/// The socket filename under `<state_dir>/run`.
pub const SOCKET_FILE: &str = "automata.sock";
/// The cooperative lock held while a client probes, replaces or starts a daemon.
pub const LOCK_FILE: &str = "daemon.lock";

/// What the daemon publishes so clients can find its loopback web surface.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerInfo {
    /// Loopback base URL, `http://127.0.0.1:<port>`.
    pub url: String,
    /// Bound HTTP port.
    pub port: u16,
    /// Process id of the daemon serving the web surface.
    pub pid: u32,
    /// Workspace root the daemon is serving.
    pub workspace: String,
    /// Service name, normally `automata-web`.
    #[serde(default)]
    pub service: String,
    /// Daemon package version, for diagnostics.
    #[serde(default)]
    pub version: String,
    /// Daemon build label, for diagnostics.
    #[serde(default)]
    pub build: String,
    /// Daemon HTTP/UI contract version.
    #[serde(default)]
    pub api: String,
    /// Daemon socket protocol version.
    #[serde(default)]
    pub protocol: String,
}

/// Options for [`ensure_backend`]. Every field is optional; defaults discover
/// or auto-start the machine daemon.
#[derive(Debug, Clone, Default)]
pub struct BackendOptions {
    /// Explicit `--backend` URL; disables auto-start.
    pub backend: Option<String>,
    /// Explicit web port for auto-start.
    pub port: Option<u16>,
    /// Workspace root for an auto-started daemon.
    pub workspace: Option<PathBuf>,
    /// Machine state directory override.
    pub state_dir: Option<PathBuf>,
    /// Refuse to start when no server is listening.
    pub no_start: bool,
    /// Explicit daemon binary override.
    pub daemon_binary: Option<PathBuf>,
}

/// Resolve the machine state directory.
#[must_use]
pub fn state_dir() -> PathBuf {
    if let Some(value) = std::env::var_os(STATE_DIR_ENV)
        && !value.is_empty()
    {
        return PathBuf::from(value);
    }
    if let Some(value) = std::env::var_os("XDG_STATE_HOME")
        && !value.is_empty()
    {
        return PathBuf::from(value).join("automata");
    }
    if let Some(home) = std::env::var_os("HOME")
        && !home.is_empty()
    {
        return PathBuf::from(home).join(".local/state/automata");
    }
    std::path::PathBuf::from("/tmp/automata")
}

/// The discovery file path in the machine state directory.
#[must_use]
pub fn discovery_path() -> PathBuf {
    state_dir().join(DISCOVERY_FILE)
}

/// The discovery file path in an explicit state directory.
#[must_use]
pub fn discovery_path_in(dir: &Path) -> PathBuf {
    dir.join(DISCOVERY_FILE)
}

/// Configured web port: explicit option, environment, or the default.
#[must_use]
pub fn configured_port(explicit: Option<u16>) -> u16 {
    requested_port(explicit).unwrap_or(DEFAULT_PORT)
}

/// The port explicitly requested by the caller or `AUTOMATA_PORT`, if any.
///
/// A value of 0 asks the operating system to choose a free loopback port.
#[must_use]
pub fn requested_port(explicit: Option<u16>) -> Option<u16> {
    explicit.or_else(|| std::env::var(PORT_ENV).ok()?.parse().ok())
}

fn loopback_port_available(port: u16) -> bool {
    TcpListener::bind(("127.0.0.1", port)).is_ok()
}

fn free_loopback_port() -> Result<u16, String> {
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .map_err(|error| format!("cannot allocate a free loopback port: {error}"))?;
    listener
        .local_addr()
        .map(|address| address.port())
        .map_err(|error| format!("cannot read the allocated loopback port: {error}"))
}

/// Pick the loopback port for an auto-started daemon.
///
/// An explicitly requested port must be available (0 lets the OS choose a free
/// port). With no requested port, use the preferred default when it is free and
/// otherwise allocate a free port, so another local service cannot block client
/// startup.
fn select_daemon_port(requested: Option<u16>, preferred: u16) -> Result<u16, String> {
    if let Some(port) = requested {
        if port == 0 {
            return free_loopback_port();
        }
        if !loopback_port_available(port) {
            return Err(format!(
                "port {port} on 127.0.0.1 is already in use; stop the process using it or omit --port/{PORT_ENV} so Automata can choose a free port"
            ));
        }
        return Ok(port);
    }
    if loopback_port_available(preferred) {
        return Ok(preferred);
    }
    free_loopback_port()
}

/// Read the published server info, if the file exists and parses.
#[must_use]
pub fn read_discovery() -> Option<ServerInfo> {
    read_discovery_from(&discovery_path())
}

/// Read the published server info from an explicit path.
#[must_use]
pub fn read_discovery_from(path: &Path) -> Option<ServerInfo> {
    let text = fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

/// Atomically publish server discovery information.
///
/// # Errors
///
/// Returns an IO error when the directory cannot be created or the file cannot
/// be written and renamed.
pub fn write_discovery(info: &ServerInfo) -> std::io::Result<()> {
    let path = discovery_path();
    write_discovery_to(&path, info)
}

/// Atomically publish server discovery information at an explicit path.
///
/// # Errors
///
/// Returns an IO error when the directory cannot be created or the file cannot
/// be written and renamed.
pub fn write_discovery_to(path: &Path, info: &ServerInfo) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let text = serde_json::to_string_pretty(info)
        .map_err(|error| std::io::Error::other(error.to_string()))?;
    let temporary = path.with_extension(format!("json.tmp-{}", std::process::id()));
    fs::write(&temporary, text)?;
    fs::rename(&temporary, path)?;
    Ok(())
}

/// Remove a discovery file when it names `url`, avoiding deleting another
/// server's publication.
pub fn clear_discovery(url: &str) {
    let path = discovery_path();
    let Some(info) = read_discovery_from(&path) else {
        return;
    };
    if info.url == url {
        let _ = fs::remove_file(path);
    }
}

/// Find the daemon binary: explicit option, `AUTOMATA_DAEMON`, sibling, or PATH.
///
/// # Errors
///
/// Returns a message when no absolute executable path can be found.
pub fn daemon_program(explicit: Option<&Path>) -> Result<PathBuf, String> {
    if let Some(path) = explicit {
        return absolute_existing(path);
    }
    if let Some(path) = std::env::var_os(DAEMON_ENV)
        && !path.is_empty()
    {
        return absolute_existing(&PathBuf::from(path));
    }
    let exe = std::env::current_exe()
        .map_err(|error| format!("cannot read this program's path: {error}"))?;
    let parent = exe
        .parent()
        .ok_or_else(|| format!("cannot find the directory of {}", exe.display()))?;
    let sibling = parent.join("automatad");
    if sibling.is_file() {
        return Ok(sibling);
    }
    if let Some(path) = std::env::var_os("PATH")
        && let Some(found) = std::env::split_paths(&path)
            .map(|directory| directory.join("automatad"))
            .find(|candidate| candidate.is_file())
    {
        return absolute_existing(&found);
    }
    Err(format!(
        "cannot find {} or `automatad` on PATH; build `cargo build -p automata-daemon --bin automatad` or set {DAEMON_ENV}",
        sibling.display()
    ))
}

fn absolute_existing(path: &Path) -> Result<PathBuf, String> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|error| format!("cannot read the current directory: {error}"))?
            .join(path)
    };
    if absolute.is_file() {
        Ok(absolute)
    } else {
        Err(format!(
            "daemon binary {} does not exist",
            absolute.display()
        ))
    }
}

/// The workspace a client resolves from its options, canonicalized when it
/// exists. The TUI sends this as its focus workspace.
#[must_use]
pub fn resolved_workspace(options: &BackendOptions) -> PathBuf {
    let workspace = resolve_workspace(options);
    fs::canonicalize(&workspace).unwrap_or(workspace)
}

fn resolve_workspace(options: &BackendOptions) -> PathBuf {
    if let Some(workspace) = &options.workspace {
        return workspace.clone();
    }
    if let Some(workspace) = std::env::var_os(WORKSPACE_ENV)
        && !workspace.is_empty()
    {
        return PathBuf::from(workspace);
    }
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let home = std::env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
    let automata_home = std::env::var_os("AUTOMATA_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute());
    let state = options.state_dir.clone().unwrap_or_else(state_dir);
    chosen_workspace(&cwd, home.as_deref(), automata_home.as_deref(), &state)
}

/// The workspace a client with no explicit one should open.
///
/// `nearest_workspace` deliberately never returns the home directory or the
/// parent of the global `AUTOMATA_HOME` layer, because neither can be served
/// as a workspace: the state directory lies inside them and the daemon seeds
/// its project registry into `.automata`. When the current directory is such
/// a root the machine's registered workspace is used instead, or a default
/// workspace under the machine state directory when the registry is empty.
fn chosen_workspace(
    cwd: &Path,
    home: Option<&Path>,
    automata_home: Option<&Path>,
    state_dir: &Path,
) -> PathBuf {
    let candidate = nearest_workspace(cwd, home, automata_home);
    if is_global_root(&candidate, home, automata_home) {
        return fallback_workspace(state_dir);
    }
    candidate
}

fn is_global_root(path: &Path, home: Option<&Path>, automata_home: Option<&Path>) -> bool {
    home.is_some_and(|home| same_path(path, home))
        || automata_home.is_some_and(|global| {
            global
                .parent()
                .is_some_and(|parent| same_path(path, parent))
        })
}

/// The first existing registered workspace, else a default workspace under
/// the machine state directory.
fn fallback_workspace(state_dir: &Path) -> PathBuf {
    let registry = state_dir.join("workspaces.json");
    if let Ok(text) = fs::read_to_string(&registry)
        && let Ok(value) = serde_json::from_str::<Value>(&text)
        && let Some(roots) = value.get("workspaces").and_then(Value::as_array)
    {
        for root in roots.iter().filter_map(Value::as_str) {
            let path = PathBuf::from(root);
            if path.is_dir() {
                return path;
            }
        }
    }
    state_dir.join("workspaces").join("default")
}

/// The nearest ancestor carrying a workspace `.automata` marker.
///
/// `$HOME` and the global `AUTOMATA_HOME` are skipped: `~/.automata` is the
/// global configuration layer, not a marker that turns the user's home into
/// the workspace. Picking `$HOME` here would make every directory under home
/// without its own marker serve the whole home tree, whose default state
/// directory (`~/.local/state/automata`) lies inside it and is refused by the
/// audit sink.
fn nearest_workspace(cwd: &Path, home: Option<&Path>, automata_home: Option<&Path>) -> PathBuf {
    let mut cursor = cwd;
    loop {
        let marker = cursor.join(".automata");
        let is_home = home.is_some_and(|home| same_path(cursor, home));
        let is_global_marker = automata_home.is_some_and(|global| same_path(&marker, global));
        if marker.is_dir() && !is_home && !is_global_marker {
            return cursor.to_path_buf();
        }
        let Some(parent) = cursor.parent() else {
            break;
        };
        if parent == cursor {
            break;
        }
        cursor = parent;
    }
    cwd.to_path_buf()
}

fn copy_runtime_tree(source: &Path, destination: &Path) -> std::io::Result<()> {
    fs::create_dir_all(destination)?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let name = entry.file_name();
        if name == "__pycache__" {
            continue;
        }
        let file_type = entry.file_type()?;
        let target = destination.join(&name);
        if file_type.is_dir() {
            copy_runtime_tree(&entry.path(), &target)?;
        } else if file_type.is_file() {
            fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

/// Pick the Python runtime path for an auto-started daemon.
///
/// A checkout's `python/` directory is convenient when the workspace is
/// somewhere else, but running the TUI from the checkout itself puts that
/// directory inside the workspace and the kernel refuses a cell-writable
/// runtime. In that case stage a copy under the machine state directory,
/// which is outside the workspace and read-only to the confined cell. When
/// the state directory itself is inside the workspace, leave the runtime to
/// the interpreter's installed package instead of staging a refused path.
fn daemon_runtime(
    repo: &Path,
    workspace: &Path,
    state_dir: &Path,
) -> Result<Option<PathBuf>, String> {
    let source = repo.join("python");
    let package = source.join("automata_runtime");
    if !package.is_dir() {
        return Ok(None);
    }
    let canonical_workspace =
        fs::canonicalize(workspace).unwrap_or_else(|_| workspace.to_path_buf());
    let canonical_source = fs::canonicalize(&source).unwrap_or_else(|_| source.clone());
    let canonical_state = fs::canonicalize(state_dir).unwrap_or_else(|_| state_dir.to_path_buf());
    if !canonical_source.starts_with(&canonical_workspace) {
        return Ok(Some(source));
    }
    if canonical_state.starts_with(&canonical_workspace) {
        return Ok(None);
    }
    let runtime_root = state_dir.join("runtime");
    let staged_python = runtime_root.join("python");
    let temporary_python = runtime_root.join(format!("python.tmp-{}", std::process::id()));
    if temporary_python.exists() {
        fs::remove_dir_all(&temporary_python)
            .map_err(|error| format!("cannot clear {}: {error}", temporary_python.display()))?;
    }
    copy_runtime_tree(
        &source.join("automata_runtime"),
        &temporary_python.join("automata_runtime"),
    )
    .map_err(|error| format!("cannot stage the Python runtime: {error}"))?;
    if staged_python.exists() {
        fs::remove_dir_all(&staged_python)
            .map_err(|error| format!("cannot replace {}: {error}", staged_python.display()))?;
    }
    fs::rename(&temporary_python, &staged_python)
        .map_err(|error| format!("cannot publish {}: {error}", staged_python.display()))?;
    Ok(Some(staged_python))
}

/// Actions a client built from this tree relies on in the daemon adapter.
/// A daemon that answers health but does not advertise these is a stale build.
const REQUIRED_ACTIONS: &[&str] = &["close_session_tab"];

fn supports_required_actions(health: &serde_json::Value) -> bool {
    REQUIRED_ACTIONS.iter().all(|required| {
        health
            .get("actions")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|actions| {
                actions
                    .iter()
                    .any(|action| action.as_str() == Some(*required))
            })
    })
}

fn health_is_multi(value: &Value) -> bool {
    value
        .get("daemon")
        .and_then(|daemon| daemon.get("multi_workspace"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

fn health_is_healthy(value: &Value) -> bool {
    value.get("ok") == Some(&Value::Bool(true))
        && value.get("service").and_then(Value::as_str) == Some("automata-web")
        && supports_required_actions(value)
}

fn health_daemon_field<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value
        .get("daemon")
        .and_then(|daemon| daemon.get(key))
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
}

/// Check the daemon API and protocol identity advertised by health.
fn daemon_version_status(health: &Value) -> Result<(Version, Version), String> {
    let api_text = health_daemon_field(health, "api")
        .ok_or_else(|| String::from("the daemon does not report its API version"))?;
    let protocol_text = health_daemon_field(health, "protocol")
        .ok_or_else(|| String::from("the daemon does not report its protocol version"))?;
    let api = Version::parse(api_text)
        .map_err(|error| format!("invalid daemon API version '{api_text}': {error}"))?;
    let protocol = Version::parse(protocol_text)
        .map_err(|error| format!("invalid daemon protocol version '{protocol_text}': {error}"))?;
    api.check_peer(DAEMON_API).map_err(|mismatch| {
        format!("daemon API {api} is incompatible with this client's {DAEMON_API} ({mismatch})")
    })?;
    protocol.check_peer(PROTOCOL).map_err(|mismatch| {
        format!(
            "daemon protocol {protocol} is incompatible with this client's {PROTOCOL} ({mismatch})"
        )
    })?;
    Ok((api, protocol))
}

fn health_versions_compatible(health: &Value) -> bool {
    daemon_version_status(health).is_ok()
}

fn health_is_busy(health: &Value) -> bool {
    health
        .get("daemon")
        .and_then(|daemon| daemon.get("busy"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

fn health_version_description(health: &Value) -> String {
    format!(
        "version {}, build {}, daemon API {}, protocol {}",
        health_daemon_field(health, "version").unwrap_or("unknown"),
        health_daemon_field(health, "build").unwrap_or("unknown"),
        health_daemon_field(health, "api").unwrap_or("unknown"),
        health_daemon_field(health, "protocol").unwrap_or("unknown"),
    )
}

fn daemon_incompatible_error(url: &str, health: &Value, workspace: &Path) -> String {
    let reason = daemon_version_status(health)
        .err()
        .unwrap_or_else(|| String::from("incompatible daemon version"));
    let description = health_version_description(health);
    if health_is_busy(health) {
        format!(
            "the running automata daemon at {url} serves {workspace} but is busy with active runs and incompatible: {reason}; running {description}, this client requires daemon API {DAEMON_API}, protocol {PROTOCOL}. Wait for the active runs to finish or stop the daemon manually, then retry",
            workspace = workspace.display(),
        )
    } else {
        format!(
            "the running automata daemon at {url} serves {workspace} but is incompatible: {reason}; running {description}, this client requires daemon API {DAEMON_API}, protocol {PROTOCOL}. Stop it or configure a separate {STATE_DIR_ENV} and {PORT_ENV}",
            workspace = workspace.display(),
        )
    }
}

fn explicit_backend_incompatible_error(url: &str, health: &Value) -> String {
    let reason = daemon_version_status(health)
        .err()
        .unwrap_or_else(|| String::from("incompatible daemon version"));
    format!(
        "the explicit automata backend at {url} is incompatible: {reason}; running {}, this client requires daemon API {DAEMON_API}, protocol {PROTOCOL}. Use a matching daemon or a different --backend URL",
        health_version_description(health),
    )
}

/// Whether a health document names the workspace a client is requesting.
///
/// The machine state directory has one daemon slot. A healthy daemon that
/// serves a different workspace is still the wrong backend for this client:
/// silently attaching to it shows another workspace's sessions and can leave
/// a client watching a stale run from a checkout that no longer exists.
fn health_workspace(value: &Value) -> Option<&str> {
    health_daemon_field(value, "workspace")
}

fn health_serves_workspace(value: &Value, expected: &Path) -> bool {
    health_workspace(value).is_some_and(|served| same_path(expected, Path::new(served)))
}

fn health_is_current(value: &Value, expected: &Path) -> bool {
    health_is_healthy(value)
        && health_serves_workspace(value, expected)
        && health_versions_compatible(value)
}

fn same_path(left: &Path, right: &Path) -> bool {
    let canonical = |path: &Path| fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    canonical(left) == canonical(right)
}

fn health_pid(health: &Value, fallback_pid: Option<u32>) -> Option<u32> {
    health
        .get("daemon")
        .and_then(|daemon| daemon.get("pid"))
        .and_then(Value::as_u64)
        .and_then(|pid| u32::try_from(pid).ok())
        .or(fallback_pid)
}

fn stale_daemon_pid(health: &Value, expected: &Path, fallback_pid: Option<u32>) -> Option<u32> {
    if health_is_current(health, expected) {
        return None;
    }
    health_pid(health, fallback_pid)
}

fn terminate_stale(client: &BackendClient, pid: Option<u32>, discovery: &Path) {
    if let Some(pid) = pid {
        let _ = Command::new("kill")
            .arg("-TERM")
            .arg(pid.to_string())
            .status();
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && client.health().is_ok() {
            std::thread::sleep(Duration::from_millis(40));
        }
        if client.health().is_ok() {
            let _ = Command::new("kill")
                .arg("-KILL")
                .arg(pid.to_string())
                .status();
            let deadline = Instant::now() + Duration::from_secs(1);
            while Instant::now() < deadline && client.health().is_ok() {
                std::thread::sleep(Duration::from_millis(25));
            }
        }
    }
    let _ = fs::remove_file(discovery);
}

/// A cooperative lock serializing discovery, replacement and startup across clients.
struct DaemonLock {
    _file: File,
}

fn acquire_daemon_lock(state_dir: &Path) -> Result<DaemonLock, String> {
    fs::create_dir_all(state_dir).map_err(|error| {
        format!(
            "cannot create the state directory {}: {error}",
            state_dir.display()
        )
    })?;
    let path = state_dir.join(LOCK_FILE);
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&path)
        .map_err(|error| format!("cannot open the daemon lock {}: {error}", path.display()))?;
    file.lock()
        .map_err(|error| format!("cannot lock the daemon {}: {error}", path.display()))?;
    Ok(DaemonLock { _file: file })
}

fn log_tail(path: &Path) -> String {
    fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .rev()
        .take(8)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect::<Vec<_>>()
        .join(" | ")
}

/// Classify one local daemon probe, replacing a stale or incompatible
/// daemon when it is safe to do so.
fn resolve_local_probe(
    url: &str,
    fallback_pid: Option<u32>,
    workspace: &Path,
    discovery: &Path,
) -> Result<Option<BackendClient>, String> {
    let Ok(client) = BackendClient::parse(url) else {
        return Ok(None);
    };
    let Ok(health) = client.health() else {
        return Ok(None);
    };
    // A multi-workspace daemon serves every workspace; its health names the
    // active one, not the only one. Attaching is correct even when the client
    // resolved a different directory.
    if health_is_healthy(&health) && health_versions_compatible(&health) && health_is_multi(&health)
    {
        return Ok(Some(client));
    }
    if health_is_current(&health, workspace) {
        return Ok(Some(client));
    }
    if health_is_healthy(&health)
        && health_serves_workspace(&health, workspace)
        && !health_versions_compatible(&health)
        && health_is_busy(&health)
    {
        return Err(daemon_incompatible_error(url, &health, workspace));
    }
    if let Some(pid) = stale_daemon_pid(&health, workspace, fallback_pid) {
        terminate_stale(&client, Some(pid), discovery);
        return Ok(None);
    }
    if health_is_healthy(&health) && !health_serves_workspace(&health, workspace) {
        return Err(format!(
            "the running automata daemon at {url} serves workspace {}, not {}; stop it or configure a separate {STATE_DIR_ENV} and {PORT_ENV}",
            health_workspace(&health).unwrap_or("<unknown>"),
            workspace.display()
        ));
    }
    if health_is_healthy(&health) && health_serves_workspace(&health, workspace) {
        return Err(daemon_incompatible_error(url, &health, workspace));
    }
    Ok(None)
}

fn probe_spawned_health(
    client: BackendClient,
    health: &Value,
    workspace: &Path,
    child_pid: u32,
    fallback_pid: Option<u32>,
    program: &Path,
) -> Result<Option<BackendClient>, String> {
    if health_is_current(health, workspace) {
        return Ok(Some(client));
    }
    if health_pid(health, fallback_pid) == Some(child_pid)
        && health_is_healthy(health)
        && !health_versions_compatible(health)
    {
        let reason = daemon_version_status(health)
            .err()
            .unwrap_or_else(|| String::from("incompatible daemon version"));
        return Err(format!(
            "automata daemon {} reports an incompatible build: {reason}; rebuild or install a matching automatad",
            program.display()
        ));
    }
    Ok(None)
}

fn explicit_backend(options: &BackendOptions) -> Result<Option<BackendClient>, String> {
    let Some(url) = options.backend.as_deref().map(str::to_owned).or_else(|| {
        std::env::var(BACKEND_ENV)
            .ok()
            .filter(|value| !value.is_empty())
    }) else {
        return Ok(None);
    };
    let client = BackendClient::parse(&url).map_err(|error| error.to_string())?;
    if let Ok(health) = client.health()
        && health.get("daemon").is_some_and(Value::is_object)
        && !health_versions_compatible(&health)
    {
        return Err(explicit_backend_incompatible_error(&url, &health));
    }
    Ok(Some(client))
}

fn probe_running_daemon(
    workspace: &Path,
    discovery: &Path,
    fallback_url: &str,
) -> Result<Option<BackendClient>, String> {
    if let Some(info) = read_discovery_from(discovery) {
        match resolve_local_probe(&info.url, Some(info.pid), workspace, discovery) {
            Ok(Some(client)) => return Ok(Some(client)),
            Ok(None) => {}
            Err(error) => return Err(error),
        }
    }
    resolve_local_probe(fallback_url, None, workspace, discovery)
}

fn spawn_daemon(
    state_dir: &Path,
    workspace: &Path,
    program: &Path,
    port: u16,
) -> Result<(Child, PathBuf), String> {
    fs::create_dir_all(workspace)
        .map_err(|error| format!("cannot create workspace {}: {error}", workspace.display()))?;
    let run_dir = state_dir.join("run");
    fs::create_dir_all(&run_dir)
        .map_err(|error| format!("cannot create {}: {error}", run_dir.display()))?;
    let socket = run_dir.join(SOCKET_FILE);
    let log_path = state_dir.join("daemon.log");
    let log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .map_err(|error| format!("cannot open {}: {error}", log_path.display()))?;
    let log_err = log
        .try_clone()
        .map_err(|error| format!("cannot clone daemon log: {error}"))?;

    let mut command = Command::new(program);
    command
        .arg("serve")
        .arg("--root")
        .arg(workspace)
        .arg("--socket")
        .arg(&socket)
        .env(STATE_DIR_ENV, state_dir)
        .env(PORT_ENV, port.to_string())
        .env(DETACH_MARKER, "1")
        .stdin(Stdio::null())
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(log_err));
    if std::env::var_os("AUTOMATA_PYTHON_PATH").is_none() {
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
        if let Some(repo) = manifest.parent().and_then(Path::parent)
            && let Some(runtime) = daemon_runtime(repo, workspace, state_dir)?
        {
            command.env("AUTOMATA_PYTHON_PATH", runtime);
        }
    }
    let child = command
        .spawn()
        .map_err(|error| format!("cannot start {}: {error}", program.display()))?;
    Ok((child, log_path))
}

fn wait_for_spawned_daemon(
    child: &mut Child,
    program: &Path,
    workspace: &Path,
    discovery: &Path,
    fallback_url: &str,
    log_path: &Path,
) -> Result<BackendClient, String> {
    let child_pid = child.id();
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut exited: Option<(std::process::ExitStatus, Instant)> = None;
    loop {
        if let Some(info) = read_discovery_from(discovery)
            && let Ok(client) = BackendClient::parse(&info.url)
            && let Ok(health) = client.health()
        {
            match probe_spawned_health(
                client,
                &health,
                workspace,
                child_pid,
                Some(info.pid),
                program,
            ) {
                Ok(Some(client)) => return Ok(client),
                Ok(None) => {}
                Err(error) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(error);
                }
            }
        }
        if let Ok(client) = BackendClient::parse(fallback_url)
            && let Ok(health) = client.health()
        {
            match probe_spawned_health(client, &health, workspace, child_pid, None, program) {
                Ok(Some(client)) => return Ok(client),
                Ok(None) => {}
                Err(error) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(error);
                }
            }
        }
        if exited.is_none()
            && let Ok(Some(status)) = child.try_wait()
        {
            exited = Some((status, Instant::now()));
        }
        if let Some((status, at)) = exited {
            // A competing starter can win the socket race while our child
            // exits with AddrInUse; give the published URL one short grace.
            if at.elapsed() >= Duration::from_millis(700) {
                return Err(format!(
                    "automata daemon exited ({status}) before its web surface became healthy; log {}: {}",
                    log_path.display(),
                    log_tail(log_path)
                ));
            }
            std::thread::sleep(Duration::from_millis(25));
        } else if Instant::now() >= deadline {
            let _ = child.kill();
            return Err(format!(
                "automata daemon did not publish a healthy web surface within 15s; log {}: {}",
                log_path.display(),
                log_tail(log_path)
            ));
        } else {
            std::thread::sleep(Duration::from_millis(25));
        }
    }
}

/// Resolve a backend for a UI client.
///
/// With `--backend` (or `AUTOMATA_BACKEND`) the URL is used as given and is
/// never killed. Otherwise the function probes the published discovery URL and
/// the configured loopback port, replaces a stale or mismatched local daemon
/// when it is idle, and starts `automatad serve` detached when none is
/// listening. A single cooperative lock serializes startup and replacement
/// across clients.
///
/// # Errors
///
/// Returns a message naming the refused URL, the missing server, a busy
/// incompatible daemon, or the daemon's log when startup fails.
pub fn ensure_backend(options: &BackendOptions) -> Result<BackendClient, String> {
    if let Some(client) = explicit_backend(options)? {
        return Ok(client);
    }

    let state_dir = options.state_dir.clone().unwrap_or_else(state_dir);
    let _lock = acquire_daemon_lock(&state_dir)?;
    let workspace = resolve_workspace(options);
    let discovery = discovery_path_in(&state_dir);
    let requested = requested_port(options.port);
    let probe_port = requested.unwrap_or(DEFAULT_PORT);
    let fallback_url = format!("http://127.0.0.1:{probe_port}");
    if let Some(client) = probe_running_daemon(&workspace, &discovery, &fallback_url)? {
        return Ok(client);
    }

    let no_start =
        options.no_start || std::env::var_os(NO_START_ENV).is_some_and(|value| value != "0");
    if no_start {
        return Err(format!(
            "no automata daemon is listening at {fallback_url}; start one with `automatad serve` or pass --backend URL"
        ));
    }

    let program = daemon_program(options.daemon_binary.as_deref())?;
    let port = select_daemon_port(requested, DEFAULT_PORT)?;
    let fallback_url = format!("http://127.0.0.1:{port}");
    let (mut child, log_path) = spawn_daemon(&state_dir, &workspace, &program, port)?;
    wait_for_spawned_daemon(
        &mut child,
        &program,
        &workspace,
        &discovery,
        &fallback_url,
        &log_path,
    )
}

#[cfg(test)]
mod tests {
    use super::{
        DAEMON_API, PROTOCOL, ServerInfo, chosen_workspace, daemon_runtime, daemon_version_status,
        discovery_path_in, health_is_busy, health_is_current, health_is_healthy, health_is_multi,
        health_serves_workspace, health_versions_compatible, loopback_port_available,
        nearest_workspace, read_discovery_from, select_daemon_port, stale_daemon_pid,
        supports_required_actions, write_discovery_to,
    };

    fn current_health(workspace: &str) -> serde_json::Value {
        serde_json::json!({
            "ok": true,
            "service": "automata-web",
            "actions": ["close_session_tab"],
            "daemon": {
                "pid": 42,
                "workspace": workspace,
                "version": "0.1.0",
                "build": "test-build",
                "api": DAEMON_API.to_string(),
                "protocol": PROTOCOL.to_string(),
                "busy": false
            }
        })
    }

    #[test]
    fn health_must_advertise_the_stale_sensitive_actions() {
        assert!(!supports_required_actions(&serde_json::json!({
            "ok": true, "service": "automata-web"
        })));
        assert!(!supports_required_actions(&serde_json::json!({
            "ok": true, "service": "automata-web", "actions": ["set_style"]
        })));
        assert!(supports_required_actions(&serde_json::json!({
            "ok": true, "service": "automata-web", "actions": ["close_session_tab"]
        })));
    }

    #[test]
    fn a_multi_workspace_health_is_recognized() {
        let mut health = current_health("/tmp/other-workspace");
        health["daemon"]["multi_workspace"] = serde_json::json!(true);
        assert!(health_is_multi(&health));
        health["daemon"]["multi_workspace"] = serde_json::json!(false);
        assert!(!health_is_multi(&health));
    }

    #[test]
    fn health_for_another_workspace_is_replaced_not_attached() {
        let health = current_health("/tmp/other-workspace");
        assert!(health_is_healthy(&health));
        assert!(!health_serves_workspace(
            &health,
            std::path::Path::new("/tmp/current-workspace")
        ));
        assert_eq!(
            stale_daemon_pid(
                &health,
                std::path::Path::new("/tmp/current-workspace"),
                None
            ),
            Some(42),
            "a daemon for another workspace is replaced with its pid"
        );
        assert!(health_serves_workspace(
            &health,
            std::path::Path::new("/tmp/other-workspace")
        ));
        assert_eq!(
            stale_daemon_pid(&health, std::path::Path::new("/tmp/other-workspace"), None),
            None,
            "a daemon for the requested workspace is attached"
        );
    }

    #[test]
    fn health_with_a_different_daemon_api_is_replaced() {
        let mut health = current_health("/tmp/current-workspace");
        health["daemon"]["api"] = serde_json::json!("0.9");
        assert!(health_is_healthy(&health));
        assert!(!health_versions_compatible(&health));
        assert!(daemon_version_status(&health).is_err());
        assert_eq!(
            stale_daemon_pid(
                &health,
                std::path::Path::new("/tmp/current-workspace"),
                None
            ),
            Some(42),
            "a daemon with another API version is replaced with its pid"
        );
    }

    #[test]
    fn health_with_a_different_protocol_is_replaced() {
        let mut health = current_health("/tmp/current-workspace");
        health["daemon"]["protocol"] =
            serde_json::json!(format!("{}.{}", PROTOCOL.major(), PROTOCOL.minor() + 1));
        assert!(health_is_healthy(&health));
        assert!(!health_versions_compatible(&health));
        assert_eq!(
            stale_daemon_pid(
                &health,
                std::path::Path::new("/tmp/current-workspace"),
                None
            ),
            Some(42),
            "a daemon with another protocol version is replaced with its pid"
        );
    }

    #[test]
    fn health_without_version_identity_is_stale() {
        let mut health = current_health("/tmp/current-workspace");
        health["daemon"]
            .as_object_mut()
            .unwrap_or_else(|| panic!("{}", "daemon object"))
            .remove("api");
        assert!(health_is_healthy(&health));
        assert!(!health_versions_compatible(&health));
        assert!(
            health_is_healthy(&health)
                && health_serves_workspace(&health, std::path::Path::new("/tmp/current-workspace"))
                && !health_is_current(&health, std::path::Path::new("/tmp/current-workspace")),
            "an old daemon without a reported API is not current"
        );
    }

    #[test]
    fn health_reports_whether_the_daemon_is_busy() {
        let mut health = current_health("/tmp/current-workspace");
        assert!(!health_is_busy(&health));
        health["daemon"]["busy"] = serde_json::json!(true);
        assert!(health_is_busy(&health));
        health["daemon"]["busy"] = serde_json::json!(null);
        assert!(!health_is_busy(&health));
    }

    #[test]
    fn health_without_a_workspace_is_not_accepted_as_current() {
        let health = serde_json::json!({
            "ok": true,
            "service": "automata-web",
            "actions": ["close_session_tab"],
            "daemon": {"pid": null}
        });
        assert!(!health_serves_workspace(
            &health,
            std::path::Path::new("/tmp/current-workspace")
        ));
        assert_eq!(
            stale_daemon_pid(
                &health,
                std::path::Path::new("/tmp/current-workspace"),
                Some(9)
            ),
            Some(9),
            "a pid-less daemon still uses the discovery pid as a fallback"
        );
    }

    #[test]
    fn discovery_round_trips_atomically() {
        let dir = std::path::PathBuf::from("/tmp/opencode").join(format!(
            "automata-server-discovery-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |duration| duration.as_nanos())
        ));
        let path = discovery_path_in(&dir);
        let info = ServerInfo {
            url: String::from("http://127.0.0.1:8787"),
            port: 8787,
            pid: 42,
            workspace: String::from("/tmp/ws"),
            service: String::from("automata-web"),
            version: String::from("0.1.0"),
            build: String::from("test-build"),
            api: DAEMON_API.to_string(),
            protocol: PROTOCOL.to_string(),
        };
        write_discovery_to(&path, &info)
            .unwrap_or_else(|error| panic!("{}: {error:?}", "write discovery"));
        assert_eq!(read_discovery_from(&path), Some(info));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unspecified_port_falls_back_to_a_free_port_when_preferred_is_busy() {
        let held = std::net::TcpListener::bind(("127.0.0.1", 0))
            .unwrap_or_else(|error| panic!("{}: {error:?}", "hold port"));
        let busy = held
            .local_addr()
            .unwrap_or_else(|error| panic!("{}: {error:?}", "held address"))
            .port();
        let chosen = select_daemon_port(None, busy)
            .unwrap_or_else(|error| panic!("{}: {error:?}", "free port"));
        assert_ne!(chosen, busy);
        assert!(
            loopback_port_available(chosen),
            "chosen port must be bindable"
        );
    }

    #[test]
    fn explicit_busy_port_is_refused_with_cli_guidance() {
        let held = std::net::TcpListener::bind(("127.0.0.1", 0))
            .unwrap_or_else(|error| panic!("{}: {error:?}", "hold port"));
        let busy = held
            .local_addr()
            .unwrap_or_else(|error| panic!("{}: {error:?}", "held address"))
            .port();
        let error = select_daemon_port(Some(busy), 8787)
            .err()
            .unwrap_or_else(|| panic!("{}", "busy port refused"));
        assert!(error.contains("already in use"), "{error}");
        assert!(error.contains("--port"), "{error}");
        assert!(error.contains("AUTOMATA_PORT"), "{error}");
    }

    #[test]
    fn explicit_zero_port_allocates_a_free_loopback_port() {
        let chosen = select_daemon_port(Some(0), 8787)
            .unwrap_or_else(|error| panic!("{}: {error:?}", "ephemeral port"));
        assert_ne!(chosen, 0);
        assert!(
            loopback_port_available(chosen),
            "chosen port must be bindable"
        );
    }

    #[test]
    fn unspecified_port_prefers_the_default_when_it_is_free() {
        let held = std::net::TcpListener::bind(("127.0.0.1", 0))
            .unwrap_or_else(|error| panic!("{}: {error:?}", "free port"));
        let free = held
            .local_addr()
            .unwrap_or_else(|error| panic!("{}: {error:?}", "free address"))
            .port();
        drop(held);
        assert_eq!(
            select_daemon_port(None, free)
                .unwrap_or_else(|error| panic!("{}: {error:?}", "default")),
            free
        );
    }

    #[test]
    fn a_checkout_runtime_inside_the_workspace_is_staged_outside_it() {
        let base = std::path::PathBuf::from("/tmp/opencode").join(format!(
            "automata-server-runtime-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |duration| duration.as_nanos())
        ));
        let repo = base.join("repo");
        let state = base.join("state");
        std::fs::create_dir_all(repo.join("python/automata_runtime"))
            .unwrap_or_else(|error| panic!("{}: {error:?}", "repo runtime"));
        std::fs::create_dir_all(&state).unwrap_or_else(|error| panic!("{}: {error:?}", "state"));
        std::fs::write(
            repo.join("python/automata_runtime/__init__.py"),
            b"# runtime\n",
        )
        .unwrap_or_else(|error| panic!("runtime file: {error:?}"));

        let staged = daemon_runtime(&repo, &repo, &state)
            .unwrap_or_else(|error| panic!("staging: {error:?}"))
            .unwrap_or_else(|| panic!("staged runtime"));
        assert!(
            !staged.starts_with(&repo),
            "runtime stayed inside the workspace: {}",
            staged.display()
        );
        assert!(staged.join("automata_runtime/__init__.py").is_file());

        let other_workspace = base.join("other");
        std::fs::create_dir_all(&other_workspace)
            .unwrap_or_else(|error| panic!("other: {error:?}"));
        let direct = daemon_runtime(&repo, &other_workspace, &state)
            .unwrap_or_else(|error| panic!("direct: {error:?}"))
            .unwrap_or_else(|| panic!("direct runtime"));
        assert_eq!(direct, repo.join("python"));

        let inside_state = repo.join("state");
        std::fs::create_dir_all(&inside_state)
            .unwrap_or_else(|error| panic!("inside state: {error:?}"));
        assert_eq!(
            daemon_runtime(&repo, &repo, &inside_state)
                .unwrap_or_else(|error| panic!("inside state: {error:?}")),
            None,
            "a runtime staged inside the workspace would still be refused"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_subdirectory_under_home_does_not_resolve_to_the_global_layer() {
        let base = std::path::PathBuf::from("/tmp/opencode").join(format!(
            "automata-server-workspace-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |duration| duration.as_nanos())
        ));
        let home = base.join("home");
        let deep = home.join("workspace").join("project");
        std::fs::create_dir_all(home.join(".automata"))
            .unwrap_or_else(|error| panic!("global layer: {error:?}"));
        std::fs::create_dir_all(&deep).unwrap_or_else(|error| panic!("deep directory: {error:?}"));

        assert_eq!(
            nearest_workspace(&deep, Some(&home), None),
            deep,
            "the global ~/.automata layer is not a workspace marker"
        );

        let project = home.join("workspace").join("marked");
        let nested = project.join("src").join("deep");
        std::fs::create_dir_all(project.join(".automata"))
            .unwrap_or_else(|error| panic!("workspace marker: {error:?}"));
        std::fs::create_dir_all(&nested)
            .unwrap_or_else(|error| panic!("nested directory: {error:?}"));
        assert_eq!(
            nearest_workspace(&nested, Some(&home), None),
            project,
            "the nearest real marker still wins"
        );

        let global = base.join("global").join(".automata");
        let beside = base.join("global").join("work");
        std::fs::create_dir_all(&global)
            .unwrap_or_else(|error| panic!("custom global layer: {error:?}"));
        std::fs::create_dir_all(&beside)
            .unwrap_or_else(|error| panic!("beside directory: {error:?}"));
        assert_eq!(
            nearest_workspace(&beside, Some(&home), Some(&global)),
            beside,
            "AUTOMATA_HOME is not a workspace marker either"
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn home_falls_back_to_a_registered_or_default_workspace() {
        let base = std::path::PathBuf::from("/tmp/opencode").join(format!(
            "automata-server-chosen-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |duration| duration.as_nanos())
        ));
        let home = base.join("home");
        let state = base.join("state");
        std::fs::create_dir_all(home.join(".automata"))
            .unwrap_or_else(|error| panic!("global layer: {error:?}"));
        std::fs::create_dir_all(&state).unwrap_or_else(|error| panic!("state: {error:?}"));
        assert_eq!(
            chosen_workspace(&home, Some(&home), None, &state),
            state.join("workspaces").join("default"),
            "home is never served as a workspace; without a registry use the default"
        );

        let registered = base.join("registered");
        let missing = base.join("missing");
        std::fs::create_dir_all(&registered)
            .unwrap_or_else(|error| panic!("registered workspace: {error:?}"));
        std::fs::write(
            state.join("workspaces.json"),
            serde_json::json!({
                "schema": 1,
                "workspaces": [missing.display().to_string(), registered.display().to_string()],
            })
            .to_string(),
        )
        .unwrap_or_else(|error| panic!("registry: {error:?}"));
        assert_eq!(
            chosen_workspace(&home, Some(&home), None, &state),
            registered,
            "the first existing registered workspace is the fallback"
        );

        let subdir = home.join("projects");
        std::fs::create_dir_all(&subdir).unwrap_or_else(|error| panic!("subdir: {error:?}"));
        assert_eq!(
            chosen_workspace(&subdir, Some(&home), None, &state),
            subdir,
            "an unmarked subdirectory is still its own workspace"
        );
        let _ = std::fs::remove_dir_all(&base);
    }
}
