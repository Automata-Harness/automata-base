//! Machine-local server discovery and zero-argument client startup.
//!
//! The TUI and GUI do not require a hand-started HTTP server. They discover the
//! running daemon's published loopback URL from the machine state directory,
//! and when none is listening they start the daemon detached, wait for its web
//! surface to become healthy, and connect to the URL the daemon publishes.
//!
//! One daemon per machine is the default because discovery, the Unix socket and
//! the default web port all live at machine scope. `AUTOMATA_STATE_DIR`,
//! `AUTOMATA_PORT`, `AUTOMATA_WORKSPACE`, `AUTOMATA_DAEMON` and the matching
//! CLI options let a user run an isolated daemon when they want one.

use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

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
    explicit
        .or_else(|| std::env::var(PORT_ENV).ok()?.parse().ok())
        .unwrap_or(DEFAULT_PORT)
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
    nearest_workspace(&cwd, home.as_deref(), automata_home.as_deref())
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

fn health_is_healthy(value: &serde_json::Value) -> bool {
    value.get("ok") == Some(&serde_json::Value::Bool(true))
        && value.get("service").and_then(serde_json::Value::as_str) == Some("automata-web")
        && supports_required_actions(value)
}

/// Whether a health document names the workspace a client is requesting.
///
/// The machine state directory has one daemon slot. A healthy daemon that
/// serves a different workspace is still the wrong backend for this client:
/// silently attaching to it shows another workspace's sessions and can leave
/// a client watching a stale run from a checkout that no longer exists.
fn health_workspace(value: &serde_json::Value) -> Option<&str> {
    value
        .get("daemon")
        .and_then(|daemon| daemon.get("workspace"))
        .and_then(serde_json::Value::as_str)
}

fn health_serves_workspace(value: &serde_json::Value, expected: &Path) -> bool {
    health_workspace(value).is_some_and(|served| same_path(expected, Path::new(served)))
}

fn same_path(left: &Path, right: &Path) -> bool {
    let canonical = |path: &Path| fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    canonical(left) == canonical(right)
}

fn health_pid(health: &serde_json::Value, fallback_pid: Option<u32>) -> Option<u32> {
    health
        .get("daemon")
        .and_then(|daemon| daemon.get("pid"))
        .and_then(serde_json::Value::as_u64)
        .and_then(|pid| u32::try_from(pid).ok())
        .or(fallback_pid)
}

fn stale_daemon_pid(
    health: &serde_json::Value,
    expected: &Path,
    fallback_pid: Option<u32>,
) -> Option<u32> {
    if health_is_healthy(health) && health_serves_workspace(health, expected) {
        return None;
    }
    health_pid(health, fallback_pid)
}

fn healthy(client: &BackendClient, expected: &Path) -> bool {
    client
        .health()
        .is_ok_and(|value| health_is_healthy(&value) && health_serves_workspace(&value, expected))
}

fn terminate_stale(client: &BackendClient, pid: Option<u32>, discovery: &Path) {
    if let Some(pid) = pid {
        let _ = std::process::Command::new("kill")
            .arg("-TERM")
            .arg(pid.to_string())
            .status();
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && client.health().is_ok() {
            std::thread::sleep(Duration::from_millis(40));
        }
    }
    let _ = std::fs::remove_file(discovery);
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

/// Resolve a backend for a UI client.
///
/// With `--backend` (or `AUTOMATA_BACKEND`) the URL is used as given. Otherwise
/// the function probes the published discovery URL and the configured loopback
/// port, and if neither answers it starts `automatad serve` detached and waits
/// for the daemon's embedded web surface to publish and become healthy.
///
/// # Errors
///
/// Returns a message naming the refused URL, the missing server, or the
/// daemon's log when startup fails.
#[expect(
    clippy::too_many_lines,
    reason = "ensure_backend keeps backend selection, discovery and startup in one documented sequence"
)]
pub fn ensure_backend(options: &BackendOptions) -> Result<BackendClient, String> {
    if let Some(url) = options.backend.as_deref().map(str::to_owned).or_else(|| {
        std::env::var(BACKEND_ENV)
            .ok()
            .filter(|value| !value.is_empty())
    }) {
        return BackendClient::parse(&url).map_err(|error| error.to_string());
    }

    let state_dir = options.state_dir.clone().unwrap_or_else(state_dir);
    let workspace = resolve_workspace(options);
    let discovery = discovery_path_in(&state_dir);
    if let Some(info) = read_discovery_from(&discovery)
        && let Ok(client) = BackendClient::parse(&info.url)
        && let Ok(health) = client.health()
    {
        if health_is_healthy(&health) && health_serves_workspace(&health, &workspace) {
            return Ok(client);
        }
        if let Some(pid) = stale_daemon_pid(&health, &workspace, Some(info.pid)) {
            terminate_stale(&client, Some(pid), &discovery);
        } else if health_is_healthy(&health) && !health_serves_workspace(&health, &workspace) {
            return Err(format!(
                "the running automata daemon at {} serves workspace {}, not {}; stop it or configure a separate {STATE_DIR_ENV} and {PORT_ENV}",
                info.url,
                health_workspace(&health).unwrap_or("<unknown>"),
                workspace.display()
            ));
        }
    }

    let port = configured_port(options.port);
    let fallback_url = format!("http://127.0.0.1:{port}");
    if let Ok(client) = BackendClient::parse(&fallback_url)
        && let Ok(health) = client.health()
    {
        if health_is_healthy(&health) && health_serves_workspace(&health, &workspace) {
            return Ok(client);
        }
        if let Some(pid) = stale_daemon_pid(&health, &workspace, None) {
            terminate_stale(&client, Some(pid), &discovery);
        } else if health_is_healthy(&health) && !health_serves_workspace(&health, &workspace) {
            return Err(format!(
                "the running automata daemon at {fallback_url} serves workspace {}, not {}; stop it or configure a separate {STATE_DIR_ENV} and {PORT_ENV}",
                health_workspace(&health).unwrap_or("<unknown>"),
                workspace.display()
            ));
        }
    }

    let no_start =
        options.no_start || std::env::var_os(NO_START_ENV).is_some_and(|value| value != "0");
    if no_start {
        return Err(format!(
            "no automata daemon is listening at {fallback_url}; start one with `automatad serve` or pass --backend URL"
        ));
    }

    let program = daemon_program(options.daemon_binary.as_deref())?;
    fs::create_dir_all(&workspace)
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

    let mut command = Command::new(&program);
    command
        .arg("serve")
        .arg("--root")
        .arg(&workspace)
        .arg("--socket")
        .arg(&socket)
        .env(STATE_DIR_ENV, &state_dir)
        .env(PORT_ENV, port.to_string())
        .env(DETACH_MARKER, "1")
        .stdin(Stdio::null())
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(log_err));
    if std::env::var_os("AUTOMATA_PYTHON_PATH").is_none() {
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
        if let Some(repo) = manifest.parent().and_then(Path::parent)
            && let Some(runtime) = daemon_runtime(repo, &workspace, &state_dir)?
        {
            command.env("AUTOMATA_PYTHON_PATH", runtime);
        }
    }
    let mut child = command
        .spawn()
        .map_err(|error| format!("cannot start {}: {error}", program.display()))?;
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut exited: Option<(std::process::ExitStatus, Instant)> = None;
    loop {
        if let Some(info) = read_discovery_from(&discovery)
            && let Ok(client) = BackendClient::parse(&info.url)
            && healthy(&client, &workspace)
        {
            return Ok(client);
        }
        if let Ok(client) = BackendClient::parse(&fallback_url)
            && healthy(&client, &workspace)
        {
            return Ok(client);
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
                    log_tail(&log_path)
                ));
            }
            std::thread::sleep(Duration::from_millis(25));
        } else if Instant::now() >= deadline {
            let _ = child.kill();
            return Err(format!(
                "automata daemon did not publish a healthy web surface within 15s; log {}: {}",
                log_path.display(),
                log_tail(&log_path)
            ));
        } else {
            std::thread::sleep(Duration::from_millis(25));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ServerInfo, daemon_runtime, discovery_path_in, health_is_healthy, health_serves_workspace,
        nearest_workspace, read_discovery_from, stale_daemon_pid, supports_required_actions,
        write_discovery_to,
    };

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
    fn health_for_another_workspace_is_replaced_not_attached() {
        let health = serde_json::json!({
            "ok": true,
            "service": "automata-web",
            "actions": ["close_session_tab"],
            "daemon": {"pid": 42, "workspace": "/tmp/other-workspace"}
        });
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
        };
        write_discovery_to(&path, &info).expect("write discovery");
        assert_eq!(read_discovery_from(&path), Some(info));
        let _ = std::fs::remove_dir_all(&dir);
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
        std::fs::create_dir_all(repo.join("python/automata_runtime")).expect("repo runtime");
        std::fs::create_dir_all(&state).expect("state");
        std::fs::write(
            repo.join("python/automata_runtime/__init__.py"),
            b"# runtime\n",
        )
        .expect("runtime file");

        let staged = daemon_runtime(&repo, &repo, &state)
            .expect("staging")
            .expect("staged runtime");
        assert!(
            !staged.starts_with(&repo),
            "runtime stayed inside the workspace: {}",
            staged.display()
        );
        assert!(staged.join("automata_runtime/__init__.py").is_file());

        let other_workspace = base.join("other");
        std::fs::create_dir_all(&other_workspace).expect("other");
        let direct = daemon_runtime(&repo, &other_workspace, &state)
            .expect("direct")
            .expect("direct runtime");
        assert_eq!(direct, repo.join("python"));

        let inside_state = repo.join("state");
        std::fs::create_dir_all(&inside_state).expect("inside state");
        assert_eq!(
            daemon_runtime(&repo, &repo, &inside_state).expect("inside state"),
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
        std::fs::create_dir_all(home.join(".automata")).expect("global layer");
        std::fs::create_dir_all(&deep).expect("deep directory");

        assert_eq!(
            nearest_workspace(&deep, Some(&home), None),
            deep,
            "the global ~/.automata layer is not a workspace marker"
        );

        let project = home.join("workspace").join("marked");
        let nested = project.join("src").join("deep");
        std::fs::create_dir_all(project.join(".automata")).expect("workspace marker");
        std::fs::create_dir_all(&nested).expect("nested directory");
        assert_eq!(
            nearest_workspace(&nested, Some(&home), None),
            project,
            "the nearest real marker still wins"
        );

        let global = base.join("global").join(".automata");
        let beside = base.join("global").join("work");
        std::fs::create_dir_all(&global).expect("custom global layer");
        std::fs::create_dir_all(&beside).expect("beside directory");
        assert_eq!(
            nearest_workspace(&beside, Some(&home), Some(&global)),
            beside,
            "AUTOMATA_HOME is not a workspace marker either"
        );

        let _ = std::fs::remove_dir_all(&base);
    }
}
