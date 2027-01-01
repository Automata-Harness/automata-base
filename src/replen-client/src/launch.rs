//! Starting the workspace daemon: one binary, by its exact path.
//!
//! # Why the client starts a process at all
//!
//! One daemon per workspace is the design, and the terminal client is the
//! front door a person opens first. A client that refuses to connect until a
//! daemon is started by hand makes the user paste a path from `--help` into
//! another terminal; the daemon's whole job is to be there. So the client
//! tries the socket, and only when nothing is listening does it start `replend`.
//!
//! # What this module refuses
//!
//! - **A shell.** `Command::new(program).arg("serve")...` is an `execve` of one
//!   program with an argv. `sh -c` would put a second parser between the client
//!   and the daemon, and quoting a path through it is the bug this avoids.
//! - **A `PATH` search.** [`daemon_program`] answers an absolute path: the
//!   sibling of the running client, or `REPLEN_DAEMON` for a test. A bare name
//!   would be resolved by `execvp` against whatever `PATH` the user's shell
//!   had, which is the same class of "it worked on my machine" the gates exist
//!   to remove. A relative name is refused rather than made absolute, because
//!   making it absolute would silently accept the other form.
//! - **The parent's whole environment.** Credentials are resolved from the
//!   store, not from the environment, so the daemon gets an allowlist: home,
//!   configuration directories, the toolchain's search path, the scratch
//!   directory and the locale. A provider key in the parent's environment is
//!   not passed on, and none of it is ever in argv.
//!
//! # The log and the session
//!
//! stdout and stderr go to `<run>/daemon.log`, created `0600` in the same
//! `0700` run directory as the socket. A daemon that refuses to bind writes its
//! reason there, which is what makes a failed start a typed error naming a file
//! instead of a mystery.
//!
//! The child is marked with `REPLEN_DAEMON_DETACH`, and `replend` answers by calling
//! `setsid` as its first act (`crates/replen-daemon/src/serve.rs`). `std` has no
//! safe way to call `setsid` between `fork` and `exec`, and
//! `CommandExt::pre_exec` needs an exemption from the workspace's `forbid`
//! rule. The marker makes the child do it itself, which is the same result
//! without the exemption.
//!
//! # Where this moves when `replen serve` lands
//!
//! `replen serve` is a stub in `crates/replen-cli/src/main.rs` today: its `VERBS`
//! table says "no daemon exists in this build", which was true when the table
//! was written and is now only true of that verb. The client does not call it,
//! because it would have to spawn `replen` and rely on the stub to forward. When
//! the front door lands, this module's spawn moves behind `replen serve` and the
//! argv contract here becomes that verb's; until then this is the one place a
//! daemon process is created.

use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

/// The environment variable a test, or an operator with a custom build, uses to
/// name the daemon instead of the sibling binary.
pub const DAEMON_ENV: &str = "REPLEN_DAEMON";

/// The daemon binary's file name, beside the client that starts it.
pub const DAEMON_BINARY: &str = "replend";

/// The environment marker that tells the daemon it was started detached.
pub const DETACH_MARKER: &str = "REPLEN_DAEMON_DETACH";

/// The parent environment a started daemon keeps.
///
/// An allowlist, not a filter: a variable added to this list is a decision that
/// the daemon needs it, and everything absent is dropped. The four `REPLEN_*`
/// entries are the documented overrides an operator sets for the kernel and the
/// sandbox launcher; they carry paths, never secrets. `REPLEN_DAEMON` itself is
/// the client's own hook and is not passed on.
pub const INHERITED_ENV: &[&str] = &[
    "HOME",
    "XDG_CONFIG_HOME",
    "XDG_STATE_HOME",
    "XDG_CACHE_HOME",
    "XDG_DATA_HOME",
    "PATH",
    "TMPDIR",
    "TMP",
    "TEMP",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "USER",
    "LOGNAME",
    "SHELL",
    "TERM",
    "COLORTERM",
    "TZ",
    "XDG_RUNTIME_DIR",
    "CARGO_HOME",
    "RUSTUP_HOME",
    "RUSTUP_TOOLCHAIN",
    "UV_PYTHON_INSTALL_DIR",
    "UV_TOOL_DIR",
    "UV_CACHE_DIR",
    "PYENV_ROOT",
    "VIRTUAL_ENV",
    "GOPATH",
    "GOMODCACHE",
    "NPM_CONFIG_PREFIX",
    "PNPM_HOME",
    "GIT_CONFIG_GLOBAL",
    "GIT_CONFIG_SYSTEM",
    "REPLEN_UV",
    "REPLEN_HOME",
    "REPLEN_PYTHON_PATH",
    "REPLEN_SANDBOX_EXEC",
    "REPLEN_OVERLAY_ROOT",
    "REPLEN_STATE_DIR",
    "REPLEN_PORT",
    "REPLEN_WORKSPACE",
];

/// Why the daemon could not be started.
#[derive(Debug)]
pub enum LaunchError {
    /// The program is not an absolute path, so `execvp` would search `PATH`.
    NotAbsolute {
        /// What was named.
        program: PathBuf,
    },
    /// The running client's own path could not be read, so the sibling daemon
    /// has no location.
    Sibling {
        /// What the operating system said.
        source: io::Error,
    },
    /// The run directory could not be prepared.
    RunDirectory {
        /// The directory that was needed.
        path: PathBuf,
        /// The shared rule's refusal.
        source: crate::replen_config::RunDirError,
    },
    /// The socket path is over the kernel's limit, so no daemon could bind it:
    /// the client refuses it before it starts anything or creates the run
    /// directory or the log, and the attach path refuses it before it probes.
    SocketPathTooLong {
        /// The shared refusal, which names the path, its bytes and the limit.
        source: crate::replen_config::socket::SocketPathTooLong,
    },
    /// The daemon's log could not be opened or restricted.
    Log {
        /// The log path.
        path: PathBuf,
        /// What the operating system said.
        source: io::Error,
    },
    /// The checkout daemon build failed.
    Build {
        /// The build failure message.
        message: String,
    },
    /// The program could not be executed.
    Spawn {
        /// The program that was named.
        program: PathBuf,
        /// The daemon's log, which is where a refusing daemon writes.
        log: PathBuf,
        /// What the operating system said.
        source: io::Error,
    },
}

impl std::fmt::Display for LaunchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotAbsolute { program } => write!(
                f,
                "cannot start {}: the daemon must be named by an absolute path, because a \
                 name without one is searched on PATH",
                program.display(),
            ),
            Self::Sibling { source } => {
                write!(f, "cannot read this program's own path: {source}")
            }
            Self::RunDirectory { path, source } => {
                write!(f, "cannot prepare {}: {source}", path.display())
            }
            // The sentence is about the path, not the action: the attach path
            // returns this refusal with no start attempted.
            Self::SocketPathTooLong { source } => write!(f, "{source}"),
            Self::Log { path, source } => {
                write!(
                    f,
                    "cannot write the daemon's log at {}: {source}",
                    path.display()
                )
            }
            Self::Build { message } => write!(f, "{message}"),
            Self::Spawn {
                program,
                log,
                source,
            } => write!(
                f,
                "cannot execute {}: {source}; its log is {}",
                program.display(),
                log.display(),
            ),
        }
    }
}

impl std::error::Error for LaunchError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Sibling { source } | Self::Log { source, .. } | Self::Spawn { source, .. } => {
                Some(source)
            }
            Self::RunDirectory { source, .. } => Some(source),
            Self::SocketPathTooLong { source } => Some(source),
            Self::NotAbsolute { .. } | Self::Build { .. } => None,
        }
    }
}

/// The daemon this client starts: `REPLEN_DAEMON`, else the sibling binary.
///
/// The result is always absolute. `REPLEN_DAEMON` is the seam a test uses to put a
/// known program in place of the compiled daemon; an operator with a daemon
/// installed elsewhere can use it too, and gets the same no-`PATH` rule.
///
/// # Errors
///
/// [`LaunchError::NotAbsolute`] when `REPLEN_DAEMON` is relative, and
/// [`LaunchError::Sibling`] when the client's own path cannot be read.
pub fn daemon_program() -> Result<PathBuf, LaunchError> {
    if let Some(named) = std::env::var_os(DAEMON_ENV) {
        return absolute(PathBuf::from(named));
    }
    match crate::replen_core::devbuild::ensure_daemon_binary() {
        Some(Ok(path)) => return absolute(path),
        Some(Err(message)) => return Err(LaunchError::Build { message }),
        None => {}
    }
    let current = std::env::current_exe().map_err(|source| LaunchError::Sibling { source })?;
    let directory = current.parent().ok_or_else(|| LaunchError::NotAbsolute {
        program: current.clone(),
    })?;
    absolute(directory.join(DAEMON_BINARY))
}

/// Refuse a program name that `execvp` would search for.
fn absolute(program: PathBuf) -> Result<PathBuf, LaunchError> {
    if program.is_absolute() {
        Ok(program)
    } else {
        Err(LaunchError::NotAbsolute { program })
    }
}

/// The command that runs the daemon, with its stdio already attached.
///
/// Kept separate from [`spawn`] so a test can read the argv, the environment and
/// the standard streams it would run with, and so there is exactly one place
/// that decides what the daemon receives. `log` is the opened log file: both
/// stdout and stderr are duplicates of it.
///
/// # Errors
///
/// [`LaunchError::NotAbsolute`] when `program` is relative.
pub fn command(
    program: &Path,
    socket: &Path,
    log: &File,
    log_path: &Path,
) -> Result<Command, LaunchError> {
    let program = absolute(program.to_path_buf())?;
    let mut command = Command::new(&program);
    command
        .arg("serve")
        .arg("--socket")
        .arg(socket)
        .env_clear()
        .stdin(Stdio::null());
    for name in INHERITED_ENV {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    command.env(DETACH_MARKER, "1");
    let stdout = log.try_clone().map_err(|source| LaunchError::Log {
        path: log_path.to_path_buf(),
        source,
    })?;
    let stderr = log.try_clone().map_err(|source| LaunchError::Log {
        path: log_path.to_path_buf(),
        source,
    })?;
    command
        .stdout(Stdio::from(stdout))
        .stderr(Stdio::from(stderr));
    Ok(command)
}

/// Start the daemon: check the socket, prepare the run directory and the log,
/// then exec.
///
/// The command inherits the client's working directory on purpose: `replend serve`
/// resolves the workspace from its current directory, exactly as it does when a
/// person runs it from the workspace. The socket is passed explicitly, so the
/// daemon does not have to re-derive the path the client already resolved.
///
/// The socket is measured before anything is created. A daemon started on an
/// over-long path would create the run directory and the log and then die at
/// its bind, so the client would report a start failure naming a log for a
/// daemon that never listened; the shared check is the same one `replend serve`
/// runs, and it names the path, its bytes and the kernel's limit instead.
///
/// # Errors
///
/// [`LaunchError`] when the socket is over the kernel's limit, the run
/// directory or log cannot be prepared, or the program cannot be executed.
pub fn spawn(program: &Path, socket: &Path, log: &Path) -> Result<Child, LaunchError> {
    if let Err(source) = crate::replen_config::socket::check_socket_path(socket) {
        return Err(LaunchError::SocketPathTooLong { source });
    }
    if let Some(directory) = log.parent().filter(|parent| !parent.as_os_str().is_empty()) {
        crate::replen_config::ensure_run_directory(directory).map_err(|source| {
            LaunchError::RunDirectory {
                path: directory.to_path_buf(),
                source,
            }
        })?;
    }
    let file = prepare_log(log)?;
    let mut command = command(program, socket, &file, log)?;
    command.spawn().map_err(|source| LaunchError::Spawn {
        program: program.to_path_buf(),
        log: log.to_path_buf(),
        source,
    })
}

/// Open the daemon's log `0600`, tightening a file an older run left looser.
///
/// The mode argument to `open` is filtered through the umask, so a `0002` umask
/// would leave `0640`; `set_permissions` is what makes the result independent of
/// the operator's umask, the same reason the daemon sets the socket's mode
/// itself rather than trusting `bind`.
fn prepare_log(path: &Path) -> Result<File, LaunchError> {
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(crate::replen_config::socket::LOG_MODE)
        .open(path)
        .map_err(|source| LaunchError::Log {
            path: path.to_path_buf(),
            source,
        })?;
    file.set_permissions(std::fs::Permissions::from_mode(
        crate::replen_config::socket::LOG_MODE,
    ))
    .map_err(|source| LaunchError::Log {
        path: path.to_path_buf(),
        source,
    })?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replen_testkit::TempDir;
    use std::error::Error;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn a_relative_program_is_refused_rather_than_searched_on_path() {
        // `Command::new("replend")` is `execvp`, which walks `PATH`. The refusal
        // is what makes "no PATH search" a property of the code rather than of
        // the caller's discipline.
        match absolute(PathBuf::from("replend")) {
            Err(LaunchError::NotAbsolute { program }) => {
                assert_eq!(program, PathBuf::from("replend"));
            }
            other => panic!("a bare name was accepted: {other:?}"),
        }
        assert!(absolute(PathBuf::from("/usr/local/bin/replend")).is_ok());
        // A relative path with a slash execs directly but is still refused: the
        // rule is one rule, not "no bare names".
        assert!(absolute(PathBuf::from("./replend")).is_err());
    }

    #[test]
    fn the_argv_is_the_verb_and_the_socket_and_nothing_else() -> Result<(), Box<dyn Error>> {
        let directory = TempDir::new("launch-argv")?;
        let log = directory.join("daemon.log");
        let file = prepare_log(&log)?;
        let socket = directory.join("run").join("replen.sock");
        let command = command(Path::new("/opt/replen/bin/replend"), &socket, &file, &log)?;
        assert_eq!(
            command.get_program(),
            std::ffi::OsStr::new("/opt/replen/bin/replend"),
            "the program is the exact path, not a name"
        );
        let argv: Vec<_> = command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            argv,
            vec![
                "serve".to_owned(),
                "--socket".to_owned(),
                socket.display().to_string()
            ],
            "the daemon is asked for one verb and one path"
        );
        Ok(())
    }

    #[test]
    fn no_var_outside_the_allowlist_reaches_the_daemon() -> Result<(), Box<dyn Error>> {
        let directory = TempDir::new("launch-env")?;
        let log = directory.join("daemon.log");
        let file = prepare_log(&log)?;
        let command = command(
            Path::new("/opt/replen/bin/replend"),
            &directory.join("replen.sock"),
            &file,
            &log,
        )?;
        let mut seen = Vec::new();
        for (name, _) in command.get_envs() {
            let name = name.to_string_lossy().into_owned();
            assert!(
                INHERITED_ENV.contains(&name.as_str()) || name == DETACH_MARKER,
                "{name} is not on the allowlist and was passed to the daemon"
            );
            assert!(
                !name.contains("KEY") && !name.contains("TOKEN") && !name.contains("SECRET"),
                "a credential-shaped variable reached the daemon: {name}"
            );
            seen.push(name);
        }
        assert!(
            seen.contains(&DETACH_MARKER.to_owned()),
            "the daemon is not told it was started detached, so it would keep the terminal's session"
        );
        for name in crate::replen_core::USER_SHELL_ENV {
            assert!(
                INHERITED_ENV.contains(name),
                "user shell variable {name} is missing from the daemon launch allowlist"
            );
        }
        assert!(
            INHERITED_ENV.contains(&"REPLEN_HOME"),
            "the daemon must inherit the operator's global configuration override"
        );
        assert!(
            !seen.iter().any(|name| name == DAEMON_ENV),
            "the client's own program hook is not the daemon's business"
        );
        Ok(())
    }

    #[test]
    fn the_log_is_owner_only_even_over_a_looser_file() -> Result<(), Box<dyn Error>> {
        let directory = TempDir::new("launch-log")?;
        let log = directory.join("daemon.log");
        std::fs::write(&log, "an older build's log\n")?;
        std::fs::set_permissions(&log, std::fs::Permissions::from_mode(0o644))?;
        drop(prepare_log(&log)?);
        let mode = std::fs::metadata(&log)?.permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "the log is owner-only: {mode:04o}");
        Ok(())
    }

    #[test]
    fn a_spawn_with_an_over_long_socket_creates_neither_directory_nor_log()
    -> Result<(), Box<dyn Error>> {
        let directory = TempDir::new("launch-long-socket")?;
        // A root that does not exist, and a socket path under it far past the
        // kernel's budget. The refusal must come before the directory and the
        // log are created, or a client reports a log for a daemon that could
        // never bind.
        let root = directory.join(&"x".repeat(200));
        let socket = root.join("run").join("replen.sock");
        let bytes = socket.as_os_str().len();
        assert!(
            bytes > crate::replen_config::socket::PATH_LIMIT,
            "the test's path is {bytes} bytes, which the kernel would accept: {}",
            socket.display()
        );
        let log = crate::replen_config::log_path(&socket);
        let program = directory.join("absent").join("replend");

        let error = spawn(&program, &socket, &log)
            .err()
            .ok_or("a path the kernel cannot hold was started")?;
        // Checked before the variant on purpose: a regression that removes the
        // client's check creates both files and then fails at the exec, and the
        // failure must say the directory appeared, not merely name the wrong
        // variant.
        assert!(
            !root.exists(),
            "the refusal came after the run directory was created: {}",
            root.display()
        );
        assert!(
            !log.exists(),
            "the refusal came after the daemon log was created: {}",
            log.display()
        );
        match &error {
            LaunchError::SocketPathTooLong { source } => {
                assert_eq!(source.path, socket, "the refusal names the socket");
                assert_eq!(source.bytes, bytes, "the refusal names its length");
                assert_eq!(
                    source.limit,
                    crate::replen_config::socket::PATH_LIMIT,
                    "the refusal names the kernel's limit"
                );
            }
            other => return Err(format!("unexpected refusal: {other}").into()),
        }

        let message = error.to_string();
        assert!(
            message.contains(&format!(
                "{}-byte limit",
                crate::replen_config::socket::PATH_LIMIT
            )),
            "the refusal does not name the limit: {message}"
        );
        assert!(
            !message.contains("daemon.log"),
            "the refusal names a log path instead of the limit: {message}"
        );
        Ok(())
    }

    #[test]
    fn a_spawn_of_a_missing_program_names_the_log() -> Result<(), Box<dyn Error>> {
        let directory = TempDir::new("launch-missing")?;
        let log = directory.join("daemon.log");
        let program = directory.join("absent").join("replend");
        match spawn(&program, &directory.join("replen.sock"), &log) {
            Err(LaunchError::Spawn { log: named, .. }) => {
                assert_eq!(named, log, "the error must name the log");
            }
            other => panic!("a missing program was accepted: {other:?}"),
        }
        assert!(log.exists(), "the log file is created before the exec");
        Ok(())
    }
}
