//! The one resolver for the daemon's socket.
//!
//! `SPEC.md` section 3 puts derived state under `[workspace] state_dir`, and a
//! socket is derived state. This module is the single answer to "where is this
//! workspace's socket": [`socket_path`] is the rule, [`workspace_socket`] is
//! the same rule reached from a workspace root, and both the daemon
//! (`automatad serve`, `crates/automata-daemon/src/serve.rs`) and the terminal client
//! (`automata-tui`, through `automata-client`) call one of them.
//!
//! # Why one function and not two
//!
//! A client that resolves a different path from its daemon connects to nothing
//! while a daemon is listening somewhere else, and the failure reads as "no
//! daemon" rather than "two answers". The second expansion is the way that
//! happens: `~/` expanded in the daemon and left alone in the client is two
//! paths, one of which is a directory literally named `~`.
//!
//! # What this module owns beyond the path
//!
//! The run directory's shape is the same agreement one level down: the socket
//! is bound in a `0700` directory, and the client writes the daemon's log in
//! that same directory. [`ensure_run_directory`] is that rule, shared so the
//! client cannot create a directory the daemon then refuses, or the other way
//! round. The kernel's socket-path limit lives here too: [`PATH_LIMIT`] and
//! [`check_socket_path`] are one answer that both processes measure a path
//! against before either touches the filesystem.

use std::error::Error;
use std::fmt;
use std::fs;
use std::io;
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};

use crate::error::ConfigError;
use crate::resolve::{Layers, Resolved, resolve};

/// The longest socket path the kernel accepts, in bytes.
///
/// Linux's `sockaddr_un.sun_path` is 108 bytes **including** the terminating
/// NUL, so a path of 107 bytes binds and a path of 108 is refused at the
/// syscall. This is the one definition: the daemon's bind, the client that
/// starts it, and the socket fixture all measure against this value, because
/// three copies of a kernel fact are three chances to drift from it.
pub const PATH_LIMIT: usize = 107;

/// The file name of the socket inside the run directory.
pub const SOCKET_FILE: &str = "automata.sock";

/// The subdirectory of `state_dir` the socket and the daemon's log live in.
pub const RUN_DIRECTORY: &str = "run";

/// The name of the daemon's log inside the run directory.
pub const LOG_FILE: &str = "daemon.log";

/// The mode of the daemon's log: owner read and write, nobody else.
///
/// The log carries the daemon's startup refusals, which can name a path and,
/// on a bad configuration, a value. It is not a second event stream, but it is
/// still the workspace's and not the host's.
pub const LOG_MODE: u32 = 0o600;

/// The mode of the socket file: owner read and write, nobody else.
pub const SOCKET_MODE: u32 = 0o600;

/// The mode of the directory holding the socket: owner only.
pub const RUN_DIRECTORY_MODE: u32 = 0o700;

/// Why the socket path could not be derived.
///
/// One refusal, because there is one way the derivation fails: a `state_dir`
/// that starts with `~` and that this build cannot expand. The value is kept
/// so the sentence can name what the operator wrote rather than the expansion
/// that did not happen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SocketError {
    /// The value that was not expanded.
    pub value: String,
}

impl fmt::Display for SocketError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "`{}` starts with `~`, which this build expands only as `~/...` with a known home \
             directory: set an absolute path or pass --socket",
            self.value,
        )
    }
}

impl Error for SocketError {}

/// Why a socket path does not fit the kernel's `sun_path`.
///
/// One refusal for one rule: the path is measured in bytes before a run
/// directory exists or a log is created, rather than left to
/// `UnixListener::bind`, which reports an over-long path as an opaque
/// `InvalidInput` and sends the operator looking for another cause.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SocketPathTooLong {
    /// The path that was refused.
    pub path: PathBuf,
    /// The path's length in bytes.
    pub bytes: usize,
    /// The kernel's limit, [`PATH_LIMIT`].
    pub limit: usize,
}

impl fmt::Display for SocketPathTooLong {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "the socket path {} is {} bytes, over the kernel's {}-byte limit for a Unix socket: \
             pass a shorter --socket or move workspace.state_dir",
            self.path.display(),
            self.bytes,
            self.limit,
        )
    }
}

impl Error for SocketPathTooLong {}

/// Measure a socket path against [`PATH_LIMIT`].
///
/// The daemon's bind and the client's start both call this before touching the
/// filesystem, so an over-long path is one rule on both surfaces: the daemon
/// refuses before it creates the run directory, and the client refuses before
/// it creates the directory and the log for a daemon that could not bind.
///
/// # Errors
///
/// [`SocketPathTooLong`] when `path` is longer than [`PATH_LIMIT`] bytes.
pub fn check_socket_path(path: &Path) -> Result<(), SocketPathTooLong> {
    let bytes = path.as_os_str().len();
    if bytes > PATH_LIMIT {
        return Err(SocketPathTooLong {
            path: path.to_path_buf(),
            bytes,
            limit: PATH_LIMIT,
        });
    }
    Ok(())
}

/// Why resolving the socket from a workspace root failed.
///
/// The two halves are kept apart because an operator acts on them differently:
/// a malformed `<marker>/*.toml` names the file and the line, while an unexpandable
/// `state_dir` names a value to replace.
#[derive(Debug)]
pub enum WorkspaceSocketError {
    /// The workspace's configuration could not be resolved.
    Config {
        /// The refusal, which names the file, the line and the key.
        source: ConfigError,
    },
    /// The resolved `state_dir` carries a `~` this build cannot expand.
    Socket {
        /// The refusal, naming the value.
        source: SocketError,
    },
}

impl fmt::Display for WorkspaceSocketError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Config { source } => {
                write!(f, "cannot resolve the configuration: {source}")
            }
            Self::Socket { source } => write!(f, "{source}"),
        }
    }
}

impl Error for WorkspaceSocketError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Config { source } => Some(source),
            Self::Socket { source } => Some(source),
        }
    }
}

/// The socket file: the operator's choice, else the configuration's.
///
/// `chosen` wins when it is present, so `--socket` overrides the resolved
/// configuration for a machine that hosts several workspaces on the built-in
/// default. Otherwise the socket is `<state_dir>/run/automata.sock`, with a leading
/// `~` expanded through [`expand_tilde`].
///
/// # Errors
///
/// [`SocketError`] when `state_dir` starts with `~` and no home directory is
/// known (or the form is `~user`, which is not supported).
pub fn socket_path(config: &Resolved, chosen: Option<&Path>) -> Result<PathBuf, SocketError> {
    if let Some(chosen) = chosen {
        return Ok(chosen.to_path_buf());
    }
    Ok(state_dir(config)?.join(RUN_DIRECTORY).join(SOCKET_FILE))
}

/// The resolved `[workspace] state_dir`, with a leading `~` expanded.
///
/// The socket is one thing under this directory; the session's durable audit
/// record (H8.13) is another. Both are derived state, so both go through this
/// one expansion rather than a second copy of it: two answers to where state
/// lives is how a daemon writes beside a record its reader does not find.
///
/// # Errors
///
/// [`SocketError`] when `state_dir` starts with `~` and no home directory is
/// known, or uses the unsupported `~user` form.
pub fn state_dir(config: &Resolved) -> Result<PathBuf, SocketError> {
    let value = config.config().workspace.state_dir.clone();
    expand_tilde(Path::new(&value), home_dir().as_deref()).ok_or(SocketError { value })
}

/// The socket of the workspace rooted at `root`: the same rule, discovered.
///
/// This is the client's entry point: it reads the same layers the daemon reads
/// (the workspace's `<marker>`, the global directory and the built-in defaults) and
/// then calls [`socket_path`]. The daemon already holds a [`Resolved`] for its
/// own reasons and calls [`socket_path`] directly; both end in the same
/// function, which is what keeps the two processes on one socket.
///
/// # Errors
///
/// [`WorkspaceSocketError`] when a layer is malformed or the state directory
/// cannot be expanded.
pub fn workspace_socket(
    root: &Path,
    chosen: Option<&Path>,
) -> Result<PathBuf, WorkspaceSocketError> {
    let layers = Layers::discover(root, None);
    let resolved = resolve(&layers).map_err(|source| WorkspaceSocketError::Config { source })?;
    socket_path(&resolved, chosen).map_err(|source| WorkspaceSocketError::Socket { source })
}

/// Where a started daemon writes its log: beside its socket.
///
/// `<state_dir>/run/daemon.log` for the default socket, and the socket's own
/// directory when `--socket` moved it. It is the run directory, not a path of
/// its own, because the directory is already the daemon's private one.
#[must_use]
pub fn log_path(socket: &Path) -> PathBuf {
    socket
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .join(LOG_FILE)
}

/// Expand a leading `~` against a home directory.
///
/// `None` means the path starts with `~` and no home was given: a typed
/// refusal, because silently writing to a relative `~/...` would create a
/// directory named `~` in the current directory. `~` alone and `~/x` expand;
/// `~user/x` is not supported and is treated as a literal path, which is what
/// `Path` does.
#[must_use]
pub fn expand_tilde(path: &Path, home: Option<&Path>) -> Option<PathBuf> {
    let text = path.to_str()?;
    let Some(rest) = text.strip_prefix('~') else {
        return Some(path.to_path_buf());
    };
    let home = home?;
    if rest.is_empty() {
        return Some(home.to_path_buf());
    }
    let rest = rest.strip_prefix('/')?;
    Some(home.join(rest))
}

/// The home directory, from the process environment.
fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

/// Why the run directory could not be prepared.
#[derive(Debug)]
pub enum RunDirError {
    /// The socket's directory is a symbolic link.
    ///
    /// Refused rather than followed: `chmod` follows symlinks, so a directory
    /// this process did not create could redirect the mode change at any
    /// target the owner can reach.
    Symlink {
        /// The path that is a link.
        path: PathBuf,
    },
    /// The socket's parent exists and is not a directory.
    NotADirectory {
        /// The path that is not a directory.
        path: PathBuf,
    },
    /// The socket's directory is world-writable.
    ///
    /// Refused rather than corrected: a shared scratch directory such as
    /// `/tmp` is not the daemon's to re-mode, and `--socket /tmp/automata.sock` is
    /// a plausible typo whose "fix" would break the machine.
    SharedDirectory {
        /// The directory.
        path: PathBuf,
        /// The mode it has.
        found: u32,
    },
    /// The directory could not be created.
    Create {
        /// The directory that was needed.
        path: PathBuf,
        /// What the filesystem said.
        source: io::Error,
    },
    /// The mode of the directory could not be set.
    Mode {
        /// The path whose mode was being set.
        path: PathBuf,
        /// What the filesystem said.
        source: io::Error,
    },
}

impl fmt::Display for RunDirError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Symlink { path } => write!(
                f,
                "{} is a symbolic link: the socket's directory must be a real directory",
                path.display(),
            ),
            Self::NotADirectory { path } => {
                write!(f, "{} exists and is not a directory", path.display())
            }
            Self::SharedDirectory { path, found } => write!(
                f,
                "{} is {found:04o} and world-writable, so it is not the daemon's to tighten: \
                 point --socket at a directory of its own",
                path.display(),
            ),
            Self::Create { path, source } => {
                write!(f, "cannot create {}: {source}", path.display())
            }
            Self::Mode { path, source } => {
                write!(f, "cannot set the mode of {}: {source}", path.display())
            }
        }
    }
}

impl Error for RunDirError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Create { source, .. } | Self::Mode { source, .. } => Some(source),
            Self::Symlink { .. } | Self::NotADirectory { .. } | Self::SharedDirectory { .. } => {
                None
            }
        }
    }
}

/// Create the socket's directory `0700`, or tighten one that already exists.
///
/// A pre-existing directory is tightened rather than refused, because the
/// daemon's contract is that the socket's parent is its own run directory: an
/// operator who restarted over an older, looser directory wants it fixed, not
/// an error.
///
/// The exception is a world-writable directory. `chmod`-ing `/tmp` to `0700`
/// would break the machine, and `--socket /tmp/automata.sock` is a plausible typo,
/// so that case is refused and named.
///
/// # Errors
///
/// [`RunDirError`] for a link, a non-directory, a world-writable directory, or
/// a filesystem refusal.
#[cfg(unix)]
pub fn ensure_run_directory(directory: &Path) -> Result<(), RunDirError> {
    match fs::symlink_metadata(directory) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() {
                return Err(RunDirError::Symlink {
                    path: directory.to_path_buf(),
                });
            }
            if !metadata.is_dir() {
                return Err(RunDirError::NotADirectory {
                    path: directory.to_path_buf(),
                });
            }
            let found = metadata.permissions().mode() & 0o777;
            if found == RUN_DIRECTORY_MODE {
                return Ok(());
            }
            if found & 0o002 != 0 {
                return Err(RunDirError::SharedDirectory {
                    path: directory.to_path_buf(),
                    found,
                });
            }
            set_mode(directory, RUN_DIRECTORY_MODE)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            fs::DirBuilder::new()
                .recursive(true)
                .mode(RUN_DIRECTORY_MODE)
                .create(directory)
                .map_err(|source| RunDirError::Create {
                    path: directory.to_path_buf(),
                    source,
                })?;
            // `mode` is filtered through the umask, so a `0022` umask would
            // still leave `0700` here; the `set_permissions` is what makes the
            // result independent of the umask rather than merely usually right.
            set_mode(directory, RUN_DIRECTORY_MODE)
        }
        Err(source) => Err(RunDirError::Create {
            path: directory.to_path_buf(),
            source,
        }),
    }
}

/// Create the socket directory on platforms without Unix permission bits.
#[cfg(not(unix))]
pub fn ensure_run_directory(directory: &Path) -> Result<(), RunDirError> {
    match fs::symlink_metadata(directory) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() {
                return Err(RunDirError::Symlink {
                    path: directory.to_path_buf(),
                });
            }
            if metadata.is_dir() {
                Ok(())
            } else {
                Err(RunDirError::NotADirectory {
                    path: directory.to_path_buf(),
                })
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => fs::create_dir_all(directory)
            .map_err(|source| RunDirError::Create {
                path: directory.to_path_buf(),
                source,
            }),
        Err(source) => Err(RunDirError::Create {
            path: directory.to_path_buf(),
            source,
        }),
    }
}

/// Set the permission bits of a path, without following a symbolic link at the
/// leaf (the caller has already refused one).
#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) -> Result<(), RunDirError> {
    let mut permissions = fs::symlink_metadata(path)
        .map_err(|source| RunDirError::Mode {
            path: path.to_path_buf(),
            source,
        })?
        .permissions();
    permissions.set_mode(mode);
    fs::set_permissions(path, permissions).map_err(|source| RunDirError::Mode {
        path: path.to_path_buf(),
        source,
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use automata_core::WORKSPACE_MARKER;
    use automata_testkit::TempDir;
    use std::io::ErrorKind;

    /// The permission bits of a path, without following a symlink.
    fn mode_of(path: &Path) -> Result<u32, io::Error> {
        Ok(fs::symlink_metadata(path)?.permissions().mode() & 0o777)
    }

    #[test]
    fn the_socket_path_is_read_from_the_configuration() -> Result<(), Box<dyn Error>> {
        // An absolute state_dir, so the assertion needs no home directory and
        // no filesystem: the path is a value the configuration carries.
        let mut layers = Layers::new();
        layers.set("workspace.state_dir", "/var/lib/automata");
        let resolved = resolve(&layers)?;
        assert_eq!(
            socket_path(&resolved, None)?,
            PathBuf::from("/var/lib/automata/run/automata.sock"),
            "the socket lives under the configured state directory"
        );

        // The operator's choice wins over the configuration.
        assert_eq!(
            socket_path(&resolved, Some(Path::new("/run/automata/other.sock")))?,
            PathBuf::from("/run/automata/other.sock")
        );

        // The built-in default is a value in defaults.toml, not a constant in
        // the daemon: change the layer and the path changes.
        let mut moved = Layers::new();
        moved.set("workspace.state_dir", "/srv/automata-state");
        let moved = resolve(&moved)?;
        assert_eq!(
            socket_path(&moved, None)?,
            PathBuf::from("/srv/automata-state/run/automata.sock")
        );
        Ok(())
    }

    #[test]
    fn the_state_directory_is_the_one_the_socket_is_built_from() -> Result<(), Box<dyn Error>> {
        // One expansion answers both questions. The audit record's directory
        // (H8.13) and the socket must not be two resolutions that drift.
        let mut layers = Layers::new();
        layers.set("workspace.state_dir", "/var/lib/automata");
        let resolved = resolve(&layers)?;
        assert_eq!(state_dir(&resolved)?, PathBuf::from("/var/lib/automata"));
        assert_eq!(
            socket_path(&resolved, None)?,
            state_dir(&resolved)?.join(RUN_DIRECTORY).join(SOCKET_FILE)
        );
        Ok(())
    }

    #[test]
    fn a_socket_path_is_measured_against_the_kernel_limit() -> Result<(), Box<dyn Error>> {
        // The rule has one boundary: a path of exactly the limit passes, and a
        // path one byte over is refused by name, with its bytes and the limit.
        let at_limit = PathBuf::from("s".repeat(PATH_LIMIT));
        assert!(
            check_socket_path(&at_limit).is_ok(),
            "a path of exactly {PATH_LIMIT} bytes binds, so the check must accept it"
        );

        let over = PathBuf::from("s".repeat(PATH_LIMIT + 1));
        let error = check_socket_path(&over)
            .err()
            .ok_or("a path one byte over the limit was accepted")?;
        assert_eq!(error.path, over, "the refusal names the path it refused");
        assert_eq!(error.bytes, PATH_LIMIT + 1);
        assert_eq!(error.limit, PATH_LIMIT);

        let message = error.to_string();
        assert!(message.contains(&over.display().to_string()));
        assert!(message.contains(&format!("{} bytes", PATH_LIMIT + 1)));
        assert!(message.contains(&format!("{PATH_LIMIT}-byte limit")));
        Ok(())
    }

    #[test]
    fn a_tilde_state_dir_expands_against_the_home_directory() {
        let home = Path::new("/home/operator");
        assert_eq!(
            expand_tilde(Path::new("~/.local/state/automata"), Some(home)),
            Some(PathBuf::from("/home/operator/.local/state/automata"))
        );
        assert_eq!(
            expand_tilde(Path::new("~"), Some(home)),
            Some(PathBuf::from("/home/operator"))
        );
        // No home known is a refusal, not a directory called `~`.
        assert_eq!(
            expand_tilde(Path::new("~/.local/state/automata"), None),
            None
        );
        // `~user` is not this build's form, and is left as the literal path it
        // is rather than silently expanded against the wrong home.
        assert_eq!(
            expand_tilde(Path::new("~operator/state"), Some(home)),
            None,
            "a `~user` prefix is refused rather than expanded to the wrong home"
        );
        // An absolute path does not involve home at all.
        assert_eq!(
            expand_tilde(Path::new("/var/lib/automata"), None),
            Some(PathBuf::from("/var/lib/automata"))
        );
    }

    #[test]
    fn an_unexpandable_state_dir_is_refused_by_name() -> Result<(), Box<dyn Error>> {
        let mut layers = Layers::new();
        layers.set("workspace.state_dir", "~operator/state");
        let resolved = resolve(&layers)?;
        match socket_path(&resolved, None) {
            Err(error) => {
                assert_eq!(error.value, "~operator/state");
                assert!(
                    error.to_string().contains("~operator/state"),
                    "the refusal names what the operator wrote: {error}"
                );
            }
            Ok(path) => {
                return Err(
                    format!("the unexpandable value was accepted as {}", path.display()).into(),
                );
            }
        }
        Ok(())
    }

    #[test]
    fn a_workspace_resolves_the_same_path_as_the_configuration() -> Result<(), Box<dyn Error>> {
        // The client's route: discover the workspace's `<marker>` and answer the
        // socket. The daemon's route reads the same file through `Layers`, so
        // the two must agree byte for byte.
        let directory = TempDir::new("workspace-socket")?;
        fs::create_dir_all(directory.join(WORKSPACE_MARKER))?;
        let state = directory.join("state");
        fs::write(
            directory.join(WORKSPACE_MARKER).join("workspace.toml"),
            format!(
                "[workspace]\nstate_dir = {:?}\n",
                state.display().to_string()
            ),
        )?;
        let expected = workspace_socket(&directory, None)?;
        assert_eq!(expected, state.join("run").join("automata.sock"));

        let layers = Layers::discover(&directory, None);
        let resolved = resolve(&layers)?;
        assert_eq!(
            socket_path(&resolved, None)?,
            expected,
            "the TUI's route and the daemon's route are one answer"
        );
        Ok(())
    }

    #[test]
    fn the_log_lives_beside_the_socket() {
        assert_eq!(
            log_path(Path::new("/var/lib/automata/run/automata.sock")),
            PathBuf::from("/var/lib/automata/run/daemon.log")
        );
        assert_eq!(
            log_path(Path::new("automata.sock")),
            PathBuf::from("./daemon.log"),
            "a socket with no directory logs in the current one"
        );
    }

    #[test]
    fn the_run_directory_is_created_owner_only() -> Result<(), Box<dyn Error>> {
        let directory = TempDir::new("run-dir")?;
        let run = directory.join("run");
        ensure_run_directory(&run)?;
        assert_eq!(mode_of(&run)?, 0o700);
        Ok(())
    }

    #[test]
    fn a_loose_run_directory_is_tightened_and_a_shared_one_is_refused() -> Result<(), Box<dyn Error>>
    {
        let directory = TempDir::new("run-dir-modes")?;
        let loose = directory.join("loose");
        fs::create_dir(&loose)?;
        fs::set_permissions(&loose, fs::Permissions::from_mode(0o755))?;
        ensure_run_directory(&loose)?;
        assert_eq!(
            mode_of(&loose)?,
            0o700,
            "an older build's looser directory is tightened, not refused"
        );

        let shared = directory.join("shared");
        fs::create_dir(&shared)?;
        fs::set_permissions(&shared, fs::Permissions::from_mode(0o777))?;
        match ensure_run_directory(&shared) {
            Err(RunDirError::SharedDirectory { found, .. }) => assert_eq!(found, 0o777),
            other => return Err(format!("unexpected: {other:?}").into()),
        }
        assert_eq!(
            mode_of(&shared)?,
            0o777,
            "the shared directory is untouched"
        );
        Ok(())
    }

    #[test]
    fn a_symlinked_run_directory_is_refused() -> Result<(), Box<dyn Error>> {
        let directory = TempDir::new("run-dir-symlink")?;
        let real = directory.join("elsewhere");
        fs::create_dir(&real)?;
        fs::set_permissions(&real, fs::Permissions::from_mode(0o700))?;
        std::os::unix::fs::symlink(&real, directory.join("run"))?;
        match ensure_run_directory(&directory.join("run")) {
            Err(RunDirError::Symlink { .. }) => {}
            other => return Err(format!("unexpected: {other:?}").into()),
        }
        assert_eq!(mode_of(&real)?, 0o700);
        Ok(())
    }

    #[test]
    fn a_missing_parent_is_reported_not_created_under_a_file() -> Result<(), Box<dyn Error>> {
        let directory = TempDir::new("run-dir-file")?;
        let file = directory.join("file");
        fs::write(&file, "not a directory")?;
        match ensure_run_directory(&file.join("run")) {
            Err(RunDirError::Create { source, .. }) => {
                assert_ne!(
                    source.kind(),
                    ErrorKind::Other,
                    "the OS reason is carried, not replaced: {source}"
                );
            }
            other => return Err(format!("unexpected: {other:?}").into()),
        }
        Ok(())
    }
}
