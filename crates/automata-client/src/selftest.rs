//! The `serve --selftest` half a runner can ask for: boot, handshake, stop.
//!
//! # Why this lives here and not in the CLI
//!
//! `SPEC.md` section 9 names `automata serve --protocol jsonrpc --socket <path>` as
//! the integration's only entry point, and X7.10's evidence asks for a
//! `--selftest` that boots the daemon and completes the handshake. The verb is
//! `crates/automata-cli`'s (`H8.118` owns it) and this item's scope does not name
//! that crate, so the self-test is written against the crate that owns the
//! client side and is runnable on its own:
//!
//! ```sh
//! cargo run -p automata-client --example selftest -- \
//!     --socket "$HOME/.local/state/automata/run/automata.sock" --daemon target/debug/automatad
//! ```
//!
//! The socket's directory must be one the daemon may own: it tightens it to
//! `0700` and refuses a world-writable one, so `--socket /tmp/automata.sock` is a
//! refusal naming `/tmp` rather than a socket. `--daemon` may be relative; the
//! example resolves it against the current directory before the launcher, which
//! refuses a relative program because a bare name is a `PATH` search.
//!
//! # Two self-tests, and which one the example runs
//!
//! [`daemon_selftest`] is the one a runner's startup check wants, and the one
//! the example runs: it starts **the shipped binary** through
//! [`crate::launch::spawn`] - the same `execve`, the same argv, the same
//! environment allowlist and the same `0600` log the terminal client uses -
//! waits for the socket to answer, completes `hello` with the reference client,
//! and stops the daemon it started. That is the question a runner asks before
//! it drives anything: *does the binary I am about to talk to answer this
//! protocol?* An in-process hub cannot answer it, because the process under
//! test is then the client's own.
//!
//! [`selftest`] is the unit-level half: it binds `automata_proto::server::Hub` - the
//! type `automatad serve` binds - on a real socket with the daemon's own mode rules
//! and completes the same handshake. It needs no daemon binary, so it is what
//! `cargo test -p automata-client` can run: an integration test of this crate is
//! built beside this crate's binaries, not beside `automatad`'s. Both return the
//! same [`SelftestReport`], and the report's `server` member is what tells a
//! caller which one answered.
//!
//! # What neither does
//!
//! Neither resolves a workspace's configuration, serves a session or runs a
//! turn. The question is the handshake - the version and the feature flags - and
//! a self-test that needed a provider, a model or a workspace to answer it would
//! be a different check.

use std::io::{BufReader, ErrorKind};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::Arc;
use std::time::{Duration, Instant};

use automata_core::PROTOCOL;
use automata_proto::client::Client;
use automata_proto::handshake::{ClientInfo, FeatureSet, Hello, ServerIdentity, Welcome};
use automata_proto::server::{Backend, Hub, Limits};

use crate::SocketClient;
use crate::attach::PROBE_INTERVAL;
use crate::launch::{self, LaunchError};

/// How long the self-test waits for an answer before it calls the server dead.
///
/// A deadline, not a sleep: the wait ends when the frame arrives, and an expiry
/// is [`SelftestError::Deadline`] naming the socket.
pub const SELFTEST_DEADLINE: Duration = Duration::from_secs(10);

/// The backend the hub-level self-test serves: the protocol's defaults.
///
/// Every method refuses `protocol.unsupported_method`, which is a legitimate
/// answer to a call this server was not asked to serve. It exists so the hub is
/// a real hub rather than a hand-written frame echo: the handshake, the version
/// rule and the feature negotiation under test are the daemon's code.
#[derive(Default)]
struct EmptyBackend;

impl Backend for EmptyBackend {}

/// Why the self-test did not complete.
#[derive(Debug)]
pub enum SelftestError {
    /// The run directory could not be prepared with the daemon's mode rules.
    RunDirectory {
        /// The directory that was needed.
        path: PathBuf,
        /// What the filesystem said.
        reason: String,
    },
    /// A file already exists at the socket path.
    ///
    /// The self-test never unlinks it: a live socket belongs to a running
    /// daemon, and unlinking a dead one would make this process the arbiter of
    /// a rule `docs/protocol.md` gives to the client that starts a daemon. The
    /// caller picks a fresh path.
    Taken {
        /// The path that is already occupied.
        socket: PathBuf,
    },
    /// The socket file could not be bound.
    Bind {
        /// The socket that was refused.
        socket: PathBuf,
        /// What the kernel said.
        reason: String,
    },
    /// The socket's mode could not be set to the daemon's `0600`.
    Mode {
        /// The socket whose mode was refused.
        socket: PathBuf,
        /// What the kernel said.
        reason: String,
    },
    /// The client could not connect to the socket it just bound.
    Connect {
        /// The socket that was refused.
        socket: PathBuf,
        /// What the kernel said.
        reason: String,
    },
    /// The daemon could not be started.
    Launch {
        /// The launcher's refusal, which names the program and its log.
        source: LaunchError,
    },
    /// The daemon was started and never made its socket answer.
    ///
    /// The log is the daemon's own: a daemon that refused to bind, or died at
    /// its trust check, wrote the reason there.
    Daemon {
        /// The socket that was asked.
        socket: PathBuf,
        /// The daemon's log.
        log: PathBuf,
        /// What happened.
        reason: String,
    },
    /// The daemon the self-test started would not stop.
    Stop {
        /// The socket the daemon held.
        socket: PathBuf,
        /// What happened.
        reason: String,
    },
    /// The socket the self-test's daemon left behind could not be removed.
    Cleanup {
        /// The socket that remains.
        socket: PathBuf,
        /// What the filesystem said.
        reason: String,
    },
    /// The server accepted the connection and did not answer in time.
    Deadline {
        /// The socket that was asked.
        socket: PathBuf,
        /// How long the client waited.
        after: Duration,
    },
    /// The handshake was refused, or the welcome did not name this build.
    Handshake {
        /// The socket that was asked.
        socket: PathBuf,
        /// The refusal in the server's or the client's own words.
        reason: String,
    },
}

impl SelftestError {
    /// The exit code the gates' convention gives this failure.
    ///
    /// `2` is "the check could not run" - a path already taken, no daemon
    /// binary, a run directory or a log that cannot be prepared - and `1` is
    /// "the check ran and the daemon did not answer". A caller that printed `0`
    /// for either would be reporting a pass it did not have.
    #[must_use]
    pub fn exit_code(&self) -> u8 {
        match self {
            SelftestError::RunDirectory { .. }
            | SelftestError::Taken { .. }
            | SelftestError::Bind { .. }
            | SelftestError::Mode { .. }
            | SelftestError::Connect { .. }
            | SelftestError::Launch { .. }
            | SelftestError::Cleanup { .. } => 2,
            SelftestError::Daemon { .. }
            | SelftestError::Stop { .. }
            | SelftestError::Deadline { .. }
            | SelftestError::Handshake { .. } => 1,
        }
    }
}

impl std::fmt::Display for SelftestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SelftestError::RunDirectory { path, reason } => {
                write!(f, "cannot prepare {}: {reason}", path.display())
            }
            SelftestError::Taken { socket } => write!(
                f,
                "{} already exists; the self-test needs a socket nothing is serving",
                socket.display()
            ),
            SelftestError::Bind { socket, reason } => {
                write!(f, "cannot bind {}: {reason}", socket.display())
            }
            SelftestError::Mode { socket, reason } => {
                write!(f, "cannot set the mode of {}: {reason}", socket.display())
            }
            SelftestError::Connect { socket, reason } => {
                write!(f, "cannot connect to {}: {reason}", socket.display())
            }
            SelftestError::Launch { source } => write!(f, "cannot start the daemon: {source}"),
            SelftestError::Daemon {
                socket,
                log,
                reason,
            } => write!(
                f,
                "the daemon did not answer on {}: {reason}; its log is {}",
                socket.display(),
                log.display(),
            ),
            SelftestError::Stop { socket, reason } => write!(
                f,
                "the daemon the self-test started on {} did not stop: {reason}",
                socket.display()
            ),
            SelftestError::Cleanup { socket, reason } => write!(
                f,
                "cannot remove the self-test's socket {}: {reason}",
                socket.display()
            ),
            SelftestError::Deadline { socket, after } => write!(
                f,
                "the server at {} did not answer within {}s",
                socket.display(),
                after.as_secs(),
            ),
            SelftestError::Handshake { socket, reason } => {
                write!(
                    f,
                    "the server at {} refused the handshake: {reason}",
                    socket.display()
                )
            }
        }
    }
}

impl std::error::Error for SelftestError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            SelftestError::Launch { source } => Some(source),
            _ => None,
        }
    }
}

/// What a completed self-test saw.
#[derive(Clone, Debug)]
pub struct SelftestReport {
    /// The socket the server was bound to.
    pub socket: PathBuf,
    /// The handshake's answer.
    pub welcome: Welcome,
}

impl SelftestReport {
    /// The sentence a caller prints: one line, naming what agreed.
    ///
    /// The server's own name and version are in it, because "the handshake
    /// completed" is not the whole claim: which binary answered is.
    #[must_use]
    pub fn summary(&self) -> String {
        format!(
            "selftest: handshake completed on {} (protocol {}, {} {}, {} feature flags)",
            self.socket.display(),
            self.welcome.protocol,
            self.welcome.server.name,
            self.welcome.server.version,
            self.welcome.features.len(),
        )
    }
}

/// Start the shipped daemon at `program`, complete the handshake, and stop it.
///
/// This is the self-test a runner runs. It refuses a socket that already
/// exists - the daemon it starts must be the one that answers - then starts
/// `program` through [`crate::launch::spawn`], which is the same path the
/// terminal client takes: `serve --socket <path>`, no shell, no `PATH` lookup,
/// an environment allowlist and a `0600` log in the `0700` run directory.
///
/// The socket is probed until it answers or [`SELFTEST_DEADLINE`] passes, so
/// the wait is a deadline with a probe rather than a sleep. A daemon that exits
/// early ends the wait at once, and the refusal names the daemon's log, which
/// is where a refused bind or a refused trust check writes its reason.
///
/// When the handshake completes the daemon is stopped with `SIGTERM` and
/// reaped, and the socket file is removed **after** the process is gone: an
/// unlink of a live socket steals its clients, which is the rule
/// `docs/protocol.md` states.
///
/// # Errors
///
/// [`SelftestError`] for each step: the socket path already taken, the
/// launcher's refusal, a daemon that never answered or exited early, a
/// handshake refusal or version mismatch, and the stop and the cleanup.
pub fn daemon_selftest(socket: &Path, program: &Path) -> Result<SelftestReport, SelftestError> {
    if std::fs::symlink_metadata(socket).is_ok() {
        return Err(SelftestError::Taken {
            socket: socket.to_path_buf(),
        });
    }
    // `spawn` prepares the run directory `0700` and the log `0600` beside the
    // socket, so the self-test proves the same transport a runner will meet.
    let log = automata_config::log_path(socket);
    let mut child =
        launch::spawn(program, socket, &log).map_err(|source| SelftestError::Launch { source })?;
    let outcome = wait_for_daemon(socket, &log, &mut child, SELFTEST_DEADLINE);
    // `wait_for_daemon` reaps the child on its early-exit path, and a reaped
    // child's pid is free for reuse: a `SIGTERM` to it would reach whatever
    // process took the number. So the decision is its own function, and it is
    // the one thing `should_stop` answers.
    let stop = if should_stop(&mut child) {
        stop(socket, &mut child)
    } else {
        Ok(())
    };
    // Removed only once the process is gone. A `stop` that could not confirm
    // the exit leaves the file alone rather than unlinking a live socket.
    let cleanup = match child.try_wait() {
        Ok(Some(_)) => remove_socket(socket),
        _ => Ok(()),
    };
    // The check's own failure is the one to report, so it is unwrapped first.
    let welcome = outcome?;
    stop?;
    cleanup?;
    Ok(SelftestReport {
        socket: socket.to_path_buf(),
        welcome,
    })
}

/// Boot the hub on `socket`, complete the handshake, and stop.
///
/// The socket is bound with the daemon's own rules: its run directory is
/// tightened to `0700` and the socket to `0600`, so the self-test proves the
/// same transport a runner will meet. An existing file at `socket` is a
/// [`SelftestError::Bind`], not an unlink: unlinking a live socket steals its
/// clients, which is the rule `docs/protocol.md` states.
///
/// The server thread ends when this function returns: the listener is dropped,
/// and the accept loop exits on the error that follows.
///
/// This is the unit-level half, for a build that has no `automatad` binary beside
/// it. [`daemon_selftest`] is the one that starts the shipped daemon.
///
/// # Errors
///
/// [`SelftestError`] for each step: the run directory, the bind, the mode, the
/// connect, the deadline, and the handshake's refusal or version mismatch.
pub fn selftest(socket: &Path) -> Result<SelftestReport, SelftestError> {
    if let Some(directory) = socket
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        automata_config::ensure_run_directory(directory).map_err(|error| {
            SelftestError::RunDirectory {
                path: directory.to_path_buf(),
                reason: error.to_string(),
            }
        })?;
    }
    let listener = UnixListener::bind(socket).map_err(|error| SelftestError::Bind {
        socket: socket.to_path_buf(),
        reason: error.to_string(),
    })?;
    std::fs::set_permissions(
        socket,
        std::fs::Permissions::from_mode(automata_config::SOCKET_MODE),
    )
    .map_err(|error| SelftestError::Mode {
        socket: socket.to_path_buf(),
        reason: error.to_string(),
    })?;

    let hub = Arc::new(Hub::new(
        Arc::new(EmptyBackend),
        ServerIdentity::new("automatad", env!("CARGO_PKG_VERSION")),
        Limits::default(),
    ));
    let serving = Arc::clone(&hub);
    let server = std::thread::spawn(move || {
        // One connection is the whole self-test. The accept ends with the
        // listener when this function returns.
        if let Ok((stream, _address)) = listener.accept()
            && let (Ok(reader), Ok(disconnect)) = (stream.try_clone(), stream.try_clone())
        {
            let _ = serving.attach(reader, stream, Arc::new(disconnect));
        }
    });

    let outcome = handshake(socket);
    // The client end is dropped inside `handshake`, so the connection's read
    // returns and the accept loop ends. The join is what proves the server
    // thread stopped rather than outliving the test.
    let _ = server.join();
    outcome.map(|welcome| SelftestReport {
        socket: socket.to_path_buf(),
        welcome,
    })
}

/// Probe a started daemon until its socket answers, or the deadline passes.
///
/// A probe, not a sleep: the condition is "the socket answers" and
/// [`PROBE_INTERVAL`] only decides how often it is asked. A child that has
/// exited ends the wait immediately - the daemon is not coming - and the
/// refusal names its log.
fn wait_for_daemon(
    socket: &Path,
    log: &Path,
    child: &mut Child,
    deadline: Duration,
) -> Result<Welcome, SelftestError> {
    let start = Instant::now();
    loop {
        if let Some(welcome) = probe(socket)? {
            return Ok(welcome);
        }
        let exited = child.try_wait().map_err(|error| SelftestError::Daemon {
            socket: socket.to_path_buf(),
            log: log.to_path_buf(),
            reason: format!("cannot watch the daemon: {error}"),
        })?;
        if let Some(status) = exited {
            return Err(SelftestError::Daemon {
                socket: socket.to_path_buf(),
                log: log.to_path_buf(),
                reason: format!("the daemon exited with {status}"),
            });
        }
        if start.elapsed() >= deadline {
            return Err(SelftestError::Daemon {
                socket: socket.to_path_buf(),
                log: log.to_path_buf(),
                reason: format!("the socket did not answer within {}s", deadline.as_secs()),
            });
        }
        std::thread::park_timeout(PROBE_INTERVAL);
    }
}

/// One probe: connect and handshake, or `None` when nothing is listening yet.
///
/// `ENOENT` and `ECONNREFUSED` are the two reasons a daemon may legitimately
/// not be there yet, exactly the two [`crate::attach`] treats as "no daemon".
/// Anything else is a real failure and is returned.
fn probe(socket: &Path) -> Result<Option<Welcome>, SelftestError> {
    match UnixStream::connect(socket) {
        Ok(stream) => handshake_on(stream, socket).map(Some),
        Err(error)
            if matches!(
                error.kind(),
                ErrorKind::NotFound | ErrorKind::ConnectionRefused
            ) =>
        {
            Ok(None)
        }
        Err(error) => Err(SelftestError::Connect {
            socket: socket.to_path_buf(),
            reason: error.to_string(),
        }),
    }
}

/// Whether the self-test should signal this child, i.e. whether its pid is
/// still this process's to signal.
///
/// `Child::try_wait` **reaps**: a child that has already exited - including one
/// that is a zombie waiting to be collected - is collected here and answers
/// `Some`. From that moment the pid is released and the kernel may hand it to
/// another process, so a `SIGTERM` would reach a stranger. That is the case
/// this returns `false` for, and it covers the zombie: a zombie is collected by
/// the very call that inspects it, so it is reaped, not merely exited.
///
/// `Ok(None)` is a child that has not exited and so has not been collected: its
/// pid is still this process's, and the signal is safe. An error from `try_wait`
/// is also treated as "do not signal", because a child whose state cannot be
/// read is not one to aim a signal at; the `Daemon` refusal that follows names
/// the log either way.
///
/// Split out of [`daemon_selftest`] so the decision can be asserted directly:
/// removing the guard has to make a test fail, and a guard buried in the
/// function could only be observed by a race.
fn should_stop(child: &mut Child) -> bool {
    matches!(child.try_wait(), Ok(None))
}

/// Stop the daemon the self-test started, and reap it.
///
/// `SIGTERM`, not `SIGKILL`: the daemon installs no handler, so the default
/// action ends it and the listener closes before the socket file is removed.
/// A process that is already gone is not a failure. A process that ignores the
/// signal past [`SELFTEST_DEADLINE`] is killed and reported, so a self-test
/// never leaves a daemon behind silently.
fn stop(socket: &Path, child: &mut Child) -> Result<(), SelftestError> {
    let pid =
        nix::unistd::Pid::from_raw(i32::try_from(child.id()).map_err(|_| SelftestError::Stop {
            socket: socket.to_path_buf(),
            reason: format!("the daemon's pid {} does not fit", child.id()),
        })?);
    if let Err(error) = nix::sys::signal::kill(pid, nix::sys::signal::Signal::SIGTERM)
        && error != nix::errno::Errno::ESRCH
    {
        return Err(SelftestError::Stop {
            socket: socket.to_path_buf(),
            reason: format!("cannot signal the daemon: {error}"),
        });
    }
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return Ok(()),
            Ok(None) => {}
            Err(error) => {
                return Err(SelftestError::Stop {
                    socket: socket.to_path_buf(),
                    reason: format!("cannot watch the daemon: {error}"),
                });
            }
        }
        if start.elapsed() >= SELFTEST_DEADLINE {
            let _ = child.kill();
            let _ = child.wait();
            return Err(SelftestError::Stop {
                socket: socket.to_path_buf(),
                reason: format!(
                    "it ignored SIGTERM for {}s and was killed",
                    SELFTEST_DEADLINE.as_secs()
                ),
            });
        }
        std::thread::park_timeout(PROBE_INTERVAL);
    }
}

/// Remove the socket file a stopped daemon left, tolerating an absent one.
fn remove_socket(socket: &Path) -> Result<(), SelftestError> {
    match std::fs::remove_file(socket) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(SelftestError::Cleanup {
            socket: socket.to_path_buf(),
            reason: error.to_string(),
        }),
    }
}

/// Connect, handshake, and answer the welcome.
fn handshake(socket: &Path) -> Result<Welcome, SelftestError> {
    let stream = UnixStream::connect(socket).map_err(|error| SelftestError::Connect {
        socket: socket.to_path_buf(),
        reason: error.to_string(),
    })?;
    handshake_on(stream, socket)
}

/// Handshake over an open stream, with the self-test's deadline on both halves.
fn handshake_on(stream: UnixStream, socket: &Path) -> Result<Welcome, SelftestError> {
    stream
        .set_read_timeout(Some(SELFTEST_DEADLINE))
        .map_err(|error| SelftestError::Connect {
            socket: socket.to_path_buf(),
            reason: error.to_string(),
        })?;
    stream
        .set_write_timeout(Some(SELFTEST_DEADLINE))
        .map_err(|error| SelftestError::Connect {
            socket: socket.to_path_buf(),
            reason: error.to_string(),
        })?;
    let reader = stream.try_clone().map_err(|error| SelftestError::Connect {
        socket: socket.to_path_buf(),
        reason: error.to_string(),
    })?;
    let mut client: SocketClient = Client::new(BufReader::new(reader), stream);
    let mut features = FeatureSet::new();
    for flag in FeatureSet::server().iter() {
        features.insert(flag);
    }
    let hello = Hello::new(
        PROTOCOL,
        ClientInfo::new(
            "automata-selftest",
            Some(env!("CARGO_PKG_VERSION").to_owned()),
        ),
        features,
    );
    client.handshake(hello).map_err(|error| match error {
        automata_proto::client::ClientError::Timeout => SelftestError::Deadline {
            socket: socket.to_path_buf(),
            after: SELFTEST_DEADLINE,
        },
        other => SelftestError::Handshake {
            socket: socket.to_path_buf(),
            reason: other.to_string(),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use automata_testkit::SocketDir;

    #[test]
    fn the_selftest_boots_a_server_and_completes_the_handshake()
    -> Result<(), Box<dyn std::error::Error>> {
        let directory = SocketDir::new("selftest")?;
        let socket = directory.socket();
        let report = selftest(&socket)?;
        assert_eq!(
            report.welcome.protocol, PROTOCOL,
            "the welcome names this build's version"
        );
        assert_eq!(
            report.welcome.features.iter().collect::<Vec<_>>(),
            FeatureSet::server().iter().collect::<Vec<_>>(),
            "the server advertises the flags this build implements"
        );
        let mode = std::fs::metadata(&socket)?.permissions().mode() & 0o777;
        assert_eq!(
            mode, 0o600,
            "the self-test socket is owner-only: {mode:04o}"
        );
        assert!(
            report.summary().contains("handshake completed"),
            "the summary says what happened: {}",
            report.summary()
        );
        Ok(())
    }

    #[test]
    fn an_existing_file_at_the_socket_is_a_refusal_not_an_unlink()
    -> Result<(), Box<dyn std::error::Error>> {
        let directory = SocketDir::new("selftest-taken")?;
        let socket = directory.join("automata.sock");
        std::fs::write(&socket, "another process's socket")?;
        match selftest(&socket) {
            Err(SelftestError::Bind { socket: named, .. }) => {
                assert_eq!(named, socket, "the refusal names the path");
            }
            other => panic!("an existing file was bound over: {other:?}"),
        }
        assert!(
            socket.exists(),
            "the file the self-test refused was not removed"
        );
        Ok(())
    }

    #[test]
    fn the_daemon_selftest_refuses_a_socket_that_already_exists()
    -> Result<(), Box<dyn std::error::Error>> {
        let directory = SocketDir::new("daemon-taken")?;
        let socket = directory.join("automata.sock");
        std::fs::write(&socket, "another process's socket")?;
        match daemon_selftest(&socket, Path::new("/nonexistent/automatad")) {
            Err(SelftestError::Taken { socket: named }) => {
                assert_eq!(named, socket, "the refusal names the path");
            }
            other => panic!("the daemon was started over an existing socket: {other:?}"),
        }
        assert!(
            socket.exists(),
            "the file the self-test refused was not removed"
        );
        Ok(())
    }

    #[test]
    fn a_daemon_binary_that_does_not_exist_is_a_launch_refusal()
    -> Result<(), Box<dyn std::error::Error>> {
        let directory = SocketDir::new("daemon-absent")?;
        let socket = directory.join("automata.sock");
        match daemon_selftest(&socket, Path::new("/nonexistent/automatad")) {
            Err(error @ SelftestError::Launch { .. }) => {
                assert_eq!(
                    error.exit_code(),
                    2,
                    "a missing daemon is 'could not run', not a failed check"
                );
            }
            other => panic!("an absent daemon binary was not a launch refusal: {other:?}"),
        }
        Ok(())
    }

    /// The guard the pid-reuse fix rests on, asserted in both directions.
    ///
    /// A guard buried inside [`daemon_selftest`] could only be observed by a
    /// race, so the decision is [`should_stop`] and this test is what makes
    /// removing it fail: an unconditional `true` reds the first half, an
    /// unconditional `false` reds the second.
    #[test]
    fn a_running_child_is_stopped_and_a_reaped_one_is_not() -> Result<(), Box<dyn std::error::Error>>
    {
        // A child that has exited and been collected: its pid is released, so
        // signalling it could reach a process that took the number.
        let mut gone = std::process::Command::new("/bin/true")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()?;
        gone.wait()?;
        assert!(
            !should_stop(&mut gone),
            "a reaped child's pid is not ours to signal, and the guard must say so"
        );

        // A child that is still running: its pid is this process's, so the
        // signal is safe and the guard must allow it.
        let mut running = std::process::Command::new("/bin/sleep")
            .arg("30")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()?;
        assert!(
            should_stop(&mut running),
            "a child that has not exited still holds its pid, so it may be signalled"
        );
        let _ = running.kill();
        let _ = running.wait();
        Ok(())
    }

    /// A daemon that exits at once takes the early-exit path of
    /// [`wait_for_daemon`], which reaps it - the path where a `SIGTERM` to
    /// `child.id()` could reach a reused pid. This test covers what that path
    /// returns: a [`SelftestError::Daemon`] naming the log, exit code 1. That
    /// the signal is withheld is
    /// [`a_running_child_is_stopped_and_a_reaped_one_is_not`]'s, which asserts
    /// the guard itself; this one would stay green with the guard removed.
    #[test]
    fn a_daemon_that_exits_early_is_a_check_failure_naming_its_log()
    -> Result<(), Box<dyn std::error::Error>> {
        let directory = SocketDir::new("daemon-early")?;
        let socket = directory.join("automata.sock");
        // A program that exits 0 whatever its argv: the smallest stand-in for
        // a daemon that refuses to bind. Installed, not written: the selftest
        // execs it, and a launcher this process wrote holds a write descriptor
        // on the executed inode that a sibling test thread's `fork` inherits,
        // which makes the exec fail with `ETXTBSY`. See
        // [`automata_testkit::executable`].
        let program = automata_testkit::executable::install(
            directory.path(),
            "exits-at-once",
            "#!/bin/sh\nexit 0\n",
        )?;
        match daemon_selftest(&socket, &program) {
            Err(error @ SelftestError::Daemon { .. }) => {
                assert_eq!(
                    error.exit_code(),
                    1,
                    "the daemon ran and did not answer: a failed check, not 'could not run'"
                );
                assert!(
                    error.to_string().contains("daemon.log"),
                    "the refusal names the daemon's log: {error}"
                );
            }
            other => panic!("a daemon that exited at once was not a check failure: {other:?}"),
        }
        Ok(())
    }

    #[test]
    fn a_relative_daemon_path_is_refused_rather_than_searched_on_path()
    -> Result<(), Box<dyn std::error::Error>> {
        let directory = SocketDir::new("daemon-relative")?;
        let socket = directory.join("automata.sock");
        match daemon_selftest(&socket, Path::new("automatad")) {
            Err(SelftestError::Launch { source }) => {
                assert!(
                    matches!(source, LaunchError::NotAbsolute { .. }),
                    "a bare name is not searched on PATH: {source}"
                );
            }
            other => panic!("a relative daemon path was accepted: {other:?}"),
        }
        Ok(())
    }
}
