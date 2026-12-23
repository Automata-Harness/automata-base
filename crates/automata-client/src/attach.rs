//! Attaching to the workspace daemon, and starting it when it is not there.
//!
//! # The order is the contract
//!
//! [`attach`] tries the daemon **first**, always:
//!
//! 1. connect to the resolved socket, handshake, and resolve the session;
//! 2. only `ENOENT` and `ECONNREFUSED` mean "no daemon is there" - a socket
//!    that answers and refuses, or one the kernel says this process may not
//!    reach, is a typed error and never a reason to start a second daemon;
//! 3. a stale file (`ECONNREFUSED`) is removed under a `flock`, so exactly one
//!    starter removes it and a live socket is never unlinked;
//! 4. the daemon is started once and the socket is probed until the deadline.
//!    The daemon's own exclusive `bind` is the race's arbiter: when two clients
//!    start at once, one child binds, the loser's child exits with the bind
//!    refusal, and the loser attaches to the winner.
//!
//! # Why a wait and not a sleep
//!
//! The wait after a start is a **deadline with a probe**: the condition is "the
//! socket answers", and the interval only decides how often it is asked. That
//! is the shape P1.8b gave the reconnect budget, and it is deliberately not a
//! fixed `sleep` followed by a single attempt, which is a guess that the
//! daemon will be ready in time.
//!
//! # The workspace's first session
//!
//! A fresh daemon has no session, because the daemon's registry starts empty.
//! A client that refused to attach in that case would start a daemon and then
//! report that there is nothing to attach to, which is exactly the "one daemon
//! per workspace" design failing at its first step. So an unnamed attach asks
//! the daemon to **ensure** the first session: `session.ensure` is one call
//! that takes the session the workspace has or creates it, under one lock, so
//! two clients that attach at the same moment receive the same session instead
//! of each creating a "first" one. `--session <id>` stays strict: a named
//! session the daemon does not have is a refusal naming that id, never a
//! creation.
//!
//! # What the caller owns
//!
//! The returned [`Connection`] is the command connection: handshaken, bound to
//! the session, with the handshake deadline cleared. A stream is a second
//! connection, because the protocol carries one subscription per connection.

use std::borrow::Borrow;
use std::fs::{File, OpenOptions};
use std::io::{self, BufReader};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, ExitStatus};
use std::thread;
use std::time::{Duration, Instant};

use automata_core::SessionId;
use automata_proto::client::{Client, ClientError};
use automata_proto::handshake::Hello;
use automata_proto::method::{Method, SessionEnsure, SessionResume, SessionResumed};
use nix::fcntl::{Flock, FlockArg};

use crate::launch::{self, LaunchError};

/// How long the client waits for the daemon to answer the handshake.
///
/// A deadline, not a sleep: the wait ends when the daemon answers, and an
/// expiry is a typed error naming the socket instead of a client that froze
/// before it drew anything.
pub const HANDSHAKE_DEADLINE: Duration = Duration::from_secs(10);

/// How long a started daemon has to make its socket answer.
///
/// The daemon binds within milliseconds on a healthy machine; the bound exists
/// so a daemon that never gets there is a typed error naming its log rather
/// than a client that waits for ever.
pub const START_DEADLINE: Duration = Duration::from_secs(10);

/// The interval between probes of a daemon that was just started.
///
/// Not a synchronisation primitive: the deadline is the bound, and this only
/// decides how often the socket is asked. Twenty milliseconds is below what a
/// person can see and far below the daemon's own startup.
pub const PROBE_INTERVAL: Duration = Duration::from_millis(20);

/// How long a client keeps probing after the child it started has exited.
///
/// The child's exit is not proof that no daemon is coming: when two clients
/// start at once, the loser's child exits with the bind refusal while the
/// winner's daemon binds a moment later. The grace is what lets the loser
/// attach to the winner instead of reporting the loser's perfectly expected
/// exit. A start that fails for a real reason costs this grace, then names the
/// log.
pub const EXIT_GRACE: Duration = Duration::from_secs(2);

/// A client over a Unix socket: the reading half is buffered.
pub type SocketClient = Client<BufReader<UnixStream>, UnixStream>;

/// What the client should do when the socket is absent.
#[derive(Debug, Clone)]
pub enum Policy {
    /// Attach or refuse; never start. This is `--no-start`: a missing socket
    /// is refused as [`AttachError::Connect`], the same refusal the client
    /// produced before it could start anything. The over-long path check runs
    /// at the entry, before this policy is read, so it is a length refusal
    /// under every policy.
    AttachOnly,
    /// Start this daemon when the socket is absent, waiting at most `deadline`
    /// for it to answer.
    Start {
        /// The program to run: an absolute path, never a `PATH` lookup.
        program: PathBuf,
        /// Where its stdout and stderr go: `0600` in the run directory.
        log: PathBuf,
        /// How long to wait for the socket.
        deadline: Duration,
    },
}

impl Policy {
    /// The ordinary policy: start the sibling `automatad` (or `AUTOMATA_DAEMON`) once.
    ///
    /// # Errors
    ///
    /// [`AttachError::Launch`] when the program cannot be named: a relative
    /// `AUTOMATA_DAEMON`, or a client whose own path cannot be read.
    pub fn start(socket: &Path) -> Result<Policy, AttachError> {
        Ok(Policy::Start {
            program: launch::daemon_program().map_err(|source| AttachError::Launch { source })?,
            log: automata_config::log_path(socket),
            deadline: START_DEADLINE,
        })
    }
}

/// A connection that is open, handshaken, and bound to a session.
#[derive(Debug)]
pub struct Connection {
    /// The session the daemon named.
    pub session: SessionId,
    /// The highest event sequence the daemon holds for that session.
    pub last_seq: u64,
    /// The open, handshaken command connection.
    pub client: SocketClient,
}

/// Why the client could not attach.
#[derive(Debug)]
pub enum AttachError {
    /// The daemon could not be named or executed, its log could not be written,
    /// or the socket path is over the kernel's limit so no daemon could bind it.
    Launch {
        /// The reason, which names the log where there is one.
        source: LaunchError,
    },
    /// The socket could not be opened: no file there, no listener on it, or a
    /// permission the kernel refused.
    Connect {
        /// The socket that was asked for.
        path: PathBuf,
        /// What the kernel said.
        source: io::Error,
    },
    /// The socket is connected but could not be prepared: it would not split
    /// into two halves, or its deadline could not be set or cleared.
    Prepare {
        /// The socket that was asked for.
        path: PathBuf,
        /// What the kernel said.
        source: io::Error,
    },
    /// The daemon accepted the connection and did not answer it in time.
    Deadline {
        /// The socket that was asked for.
        path: PathBuf,
        /// How long the client waited.
        after: Duration,
    },
    /// The daemon refused the handshake, or closed before answering it.
    Handshake {
        /// The socket that was asked for.
        path: PathBuf,
        /// The daemon's own words, where it had any.
        reason: String,
    },
    /// The daemon refused a call the client cannot do without.
    Refused {
        /// The socket that was asked for.
        path: PathBuf,
        /// What was being asked for.
        what: String,
        /// The daemon's own words.
        reason: String,
    },
    /// The single-starter lock for a stale socket could not be taken.
    Lock {
        /// The lock file.
        path: PathBuf,
        /// The operating system's reason.
        reason: String,
    },
    /// A stale socket file could not be removed.
    Stale {
        /// The socket that was asked for.
        path: PathBuf,
        /// What the filesystem said.
        source: io::Error,
    },
    /// Waiting for the started child failed at the operating-system level.
    Wait {
        /// The socket that was asked for.
        path: PathBuf,
        /// What the kernel said.
        source: io::Error,
    },
    /// The daemon was started and never produced a usable socket.
    Start {
        /// The socket that was asked for.
        path: PathBuf,
        /// The daemon's log, where a refusing daemon writes its reason.
        log: PathBuf,
        /// Why the start failed.
        reason: StartFailure,
    },
}

/// Why a started daemon never became usable.
#[derive(Debug)]
pub enum StartFailure {
    /// The child ran and exited before its socket answered.
    Exited(ExitStatus),
    /// The child was still running, and the socket did not answer in time.
    Deadline(Duration),
}

impl std::fmt::Display for StartFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StartFailure::Exited(status) => write!(f, "the daemon exited ({status})"),
            StartFailure::Deadline(after) => {
                write!(f, "its socket did not answer within {}s", after.as_secs())
            }
        }
    }
}

impl std::fmt::Display for AttachError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AttachError::Launch { source } => write!(f, "{source}"),
            AttachError::Connect { path, source } => {
                write!(f, "cannot connect to {}: {source}", path.display())
            }
            AttachError::Prepare { path, source } => write!(
                f,
                "cannot prepare the connection to {}: {source}",
                path.display()
            ),
            AttachError::Deadline { path, after } => write!(
                f,
                "the daemon at {} did not answer within {}s",
                path.display(),
                after.as_secs(),
            ),
            AttachError::Handshake { path, reason } => write!(
                f,
                "the daemon at {} refused the handshake: {reason}",
                path.display(),
            ),
            AttachError::Refused { path, what, reason } => write!(
                f,
                "the daemon at {} refused {what}: {reason}",
                path.display(),
            ),
            AttachError::Lock { path, reason } => {
                write!(
                    f,
                    "cannot take the start lock at {}: {reason}",
                    path.display()
                )
            }
            AttachError::Stale { path, source } => write!(
                f,
                "cannot remove the stale socket at {}: {source}",
                path.display(),
            ),
            AttachError::Wait { path, source } => write!(
                f,
                "cannot wait for the daemon started for {}: {source}",
                path.display()
            ),
            AttachError::Start { path, log, reason } => write!(
                f,
                "cannot start the daemon for {}: {reason}; its log is {}",
                path.display(),
                log.display(),
            ),
        }
    }
}

impl std::error::Error for AttachError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            AttachError::Launch { source } => Some(source),
            AttachError::Connect { source, .. }
            | AttachError::Prepare { source, .. }
            | AttachError::Stale { source, .. }
            | AttachError::Wait { source, .. } => Some(source),
            AttachError::Deadline { .. }
            | AttachError::Handshake { .. }
            | AttachError::Refused { .. }
            | AttachError::Lock { .. }
            | AttachError::Start { .. } => None,
        }
    }
}

/// What one attempt at the socket found.
enum Attempt {
    /// The daemon answered and the session is resolved.
    Ready(Box<Connection>),
    /// Nothing is listening: `ENOENT` or `ECONNREFUSED`, the two reasons a
    /// daemon may legitimately be started.
    Missing(io::Error),
    /// Something answered and was not usable, or the kernel refused the
    /// connection for a reason a start cannot fix.
    Failed(AttachError),
}

/// What the stale-socket rule found under the lock.
enum Stale {
    /// A daemon appeared while this client waited for the lock.
    Live(Box<Connection>),
    /// The dead file was removed; the returned guard holds the start lock
    /// until the caller drops it.
    Removed(Flock<File>),
}

/// Attach to the daemon at `socket`, starting it according to `policy`.
///
/// `wanted` is the session `--session` named; without one the client asks the
/// daemon to ensure the workspace's first session and to create it when the
/// workspace has none.
///
/// The socket is measured against the kernel's limit before it is probed, for
/// the same reason [`launch::spawn`] measures it before it creates anything: a
/// path the kernel cannot put in `sun_path` cannot name a listening daemon, and
/// `connect` reports it as an opaque `InvalidInput` ("path must be shorter than
/// `SUN_LEN`"). The refusal is [`LaunchError::SocketPathTooLong`], the same
/// typed shape the start gives, naming the path, its bytes and the limit. It is
/// checked before the policy is read, so an attach that may not start anything
/// still gets the length refusal rather than a connect failure.
///
/// # Errors
///
/// [`AttachError::Launch`] carrying [`LaunchError::SocketPathTooLong`] when the
/// socket is over the kernel's limit; that check comes first, before the probe
/// and before the policy. [`AttachError::Connect`] is a real connect failure or
/// the missing socket under [`Policy::AttachOnly`]. The rest: a daemon that
/// refuses or ignores the handshake, a session the daemon does not have, a
/// stale file that cannot be removed, and a start that never produced a socket.
/// Every start failure names the daemon's log.
pub fn attach(
    socket: PathBuf,
    hello: impl Borrow<Hello>,
    wanted: Option<SessionId>,
    policy: Policy,
) -> Result<Connection, AttachError> {
    let hello = hello.borrow();
    // Before the probe, and before the policy is consulted: whatever the
    // caller would have done with a daemon, this path cannot name one. The
    // check is the launcher's own, so the attach and the start cannot disagree
    // about which paths the kernel accepts.
    if let Err(source) = automata_config::socket::check_socket_path(&socket) {
        return Err(AttachError::Launch {
            source: LaunchError::SocketPathTooLong { source },
        });
    }
    let missing = match probe(&socket, hello, wanted) {
        Attempt::Ready(connection) => return Ok(*connection),
        Attempt::Failed(error) => return Err(error),
        Attempt::Missing(source) => source,
    };
    let (program, log, deadline) = match policy {
        // The same refusal the client produced before it could start anything:
        // `--no-start` changes no error message.
        Policy::AttachOnly => {
            return Err(AttachError::Connect {
                path: socket,
                source: missing,
            });
        }
        Policy::Start {
            program,
            log,
            deadline,
        } => (program, log, deadline),
    };

    // A refused connection is a file with no listener: a daemon killed without
    // unlinking. The lock makes the removal one starter's job; a live socket is
    // never unlinked, which is why the probe runs again under the lock before
    // anything is removed.
    let lock = match missing.kind() {
        io::ErrorKind::ConnectionRefused => match remove_stale(&socket, hello, wanted)? {
            Stale::Live(connection) => return Ok(*connection),
            Stale::Removed(guard) => Some(guard),
        },
        _ => None,
    };

    let child =
        launch::spawn(&program, &socket, &log).map_err(|source| AttachError::Launch { source })?;
    let connection = wait_for(&socket, hello, wanted, child, &log, deadline);
    // The removal's lock is held until the started daemon answers: that is the
    // window another starter would remove the socket this client just bound.
    drop(lock);
    connection
}

/// One probe: connect, handshake, resolve the session.
fn probe(socket: &Path, hello: &Hello, wanted: Option<SessionId>) -> Attempt {
    let stream = match UnixStream::connect(socket) {
        Ok(stream) => stream,
        Err(source) => {
            return match source.kind() {
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused => {
                    Attempt::Missing(source)
                }
                _ => Attempt::Failed(AttachError::Connect {
                    path: socket.to_path_buf(),
                    source,
                }),
            };
        }
    };
    match prepare(stream, socket, hello, wanted) {
        Ok(connection) => Attempt::Ready(Box::new(connection)),
        Err(error) => Attempt::Failed(error),
    }
}

/// Turn a connected socket into a handshaken connection bound to a session.
fn prepare(
    stream: UnixStream,
    socket: &Path,
    hello: &Hello,
    wanted: Option<SessionId>,
) -> Result<Connection, AttachError> {
    // A third handle on the same socket, kept only to set and clear the
    // deadline: the two halves below are moved into the client, and the timeout
    // lives on the socket rather than on one descriptor.
    let control = stream.try_clone().map_err(|source| AttachError::Prepare {
        path: socket.to_path_buf(),
        source,
    })?;
    control
        .set_read_timeout(Some(HANDSHAKE_DEADLINE))
        .map_err(|source| AttachError::Prepare {
            path: socket.to_path_buf(),
            source,
        })?;
    control
        .set_write_timeout(Some(HANDSHAKE_DEADLINE))
        .map_err(|source| AttachError::Prepare {
            path: socket.to_path_buf(),
            source,
        })?;
    let reader = stream.try_clone().map_err(|source| AttachError::Prepare {
        path: socket.to_path_buf(),
        source,
    })?;
    let mut client = Client::new(BufReader::new(reader), stream);
    if let Err(error) = client.handshake(hello.clone()) {
        return Err(handshake_error(socket, error));
    }
    let (session, last_seq) = resolve(&mut client, wanted, socket)?;
    // The deadline was for the handshake and the lookup. A long-lived
    // connection must not carry one: `read_frame` reads a line into a buffer, so
    // a timeout in the middle of a frame drops the bytes it had already read.
    control
        .set_read_timeout(None)
        .map_err(|source| AttachError::Prepare {
            path: socket.to_path_buf(),
            source,
        })?;
    control
        .set_write_timeout(None)
        .map_err(|source| AttachError::Prepare {
            path: socket.to_path_buf(),
            source,
        })?;
    Ok(Connection {
        session,
        last_seq,
        client,
    })
}

/// The session this connection is for: the one `--session` named, or the first.
fn resolve(
    client: &mut SocketClient,
    wanted: Option<SessionId>,
    socket: &Path,
) -> Result<(SessionId, u64), AttachError> {
    match wanted {
        // Strict: a name the daemon does not have is refused, never created.
        Some(session) => match client
            .call::<_, SessionResumed>(Method::SessionResume, &SessionResume { session })
        {
            Ok(resumed) => Ok((resumed.session, resumed.last_seq)),
            Err(error) => Err(refusal(socket, &format!("session {session}"), error)),
        },
        // The daemon decides, in one call: the session the workspace has, or
        // the one it creates. Two unnamed attaches that arrive together are one
        // session because the get-or-create is the daemon's critical section,
        // not a list this client read a moment ago.
        None => match client.call::<_, SessionResumed>(Method::SessionEnsure, &SessionEnsure {}) {
            Ok(ensured) => Ok((ensured.session, ensured.last_seq)),
            Err(error) => Err(refusal(socket, "session.ensure", error)),
        },
    }
}

/// Remove a stale socket file under the one-starter lock.
///
/// The probe runs again under the lock on purpose: two clients that both saw
/// `ECONNREFUSED` arrive here, the first removes the file and starts, and the
/// second must find either the winner's live socket (attach) or no file at all
/// (it may start too, and the bind decides). Nothing here unlinks a socket that
/// answers.
fn remove_stale(
    socket: &Path,
    hello: &Hello,
    wanted: Option<SessionId>,
) -> Result<Stale, AttachError> {
    let path = lock_path(socket);
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(&path)
        .map_err(|source| AttachError::Lock {
            path: path.clone(),
            reason: source.to_string(),
        })?;
    let guard =
        Flock::lock(file, FlockArg::LockExclusive).map_err(|(_file, error)| AttachError::Lock {
            path: path.clone(),
            reason: error.to_string(),
        })?;

    match probe(socket, hello, wanted) {
        Attempt::Ready(connection) => return Ok(Stale::Live(connection)),
        Attempt::Failed(error) => return Err(error),
        Attempt::Missing(_) => {}
    }
    match std::fs::remove_file(socket) {
        Ok(()) => Ok(Stale::Removed(guard)),
        // `ENOENT` means another starter already removed it; the caller may
        // start, and the bind decides.
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Stale::Removed(guard)),
        Err(source) => Err(AttachError::Stale {
            path: socket.to_path_buf(),
            source,
        }),
    }
}

/// The lock file's path: the socket's path with `.lock` appended.
fn lock_path(socket: &Path) -> PathBuf {
    let mut name = socket.as_os_str().to_os_string();
    name.push(".lock");
    PathBuf::from(name)
}

/// Probe the socket of a just-started daemon until it answers or the deadline
/// passes, and make sure the child is reaped whatever happened.
///
/// The child is a direct child of this process, so an exited one that nobody
/// waits for stays a zombie until this process ends. The daemon outlives the
/// client by design, so the client must not wait for it here; a reaper thread
/// waits instead, and it is asleep inside `wait` for the daemon's whole life.
/// The client is never held open by it, and a daemon that refuses or dies still
/// leaves no zombie behind.
fn wait_for(
    socket: &Path,
    hello: &Hello,
    wanted: Option<SessionId>,
    mut child: Child,
    log: &Path,
    deadline: Duration,
) -> Result<Connection, AttachError> {
    let outcome = wait_until_answering(socket, hello, wanted, &mut child, log, deadline);
    thread::spawn(move || {
        // Blocking wait, not a poll: the thread exists only to reap.
        let _ = child.wait();
    });
    outcome
}

/// The probe loop [`wait_for`] wraps in a reaper.
fn wait_until_answering(
    socket: &Path,
    hello: &Hello,
    wanted: Option<SessionId>,
    child: &mut Child,
    log: &Path,
    deadline: Duration,
) -> Result<Connection, AttachError> {
    let start = Instant::now();
    let mut exited: Option<ExitStatus> = None;
    loop {
        match probe(socket, hello, wanted) {
            Attempt::Ready(connection) => return Ok(*connection),
            Attempt::Failed(error) => return Err(error),
            Attempt::Missing(_) => {}
        }
        if exited.is_none() {
            match child.try_wait() {
                Ok(Some(status)) => exited = Some(status),
                Ok(None) => {}
                Err(source) => {
                    return Err(AttachError::Wait {
                        path: socket.to_path_buf(),
                        source,
                    });
                }
            }
        }
        let elapsed = start.elapsed();
        if let Some(status) = exited {
            // The child may have lost the bind to a daemon another client
            // started: that daemon binds a moment later, so the loser keeps
            // probing through the grace before calling the exit a failure.
            if elapsed >= EXIT_GRACE.min(deadline) {
                return Err(AttachError::Start {
                    path: socket.to_path_buf(),
                    log: log.to_path_buf(),
                    reason: StartFailure::Exited(status),
                });
            }
        } else if elapsed >= deadline {
            return Err(AttachError::Start {
                path: socket.to_path_buf(),
                log: log.to_path_buf(),
                reason: StartFailure::Deadline(deadline),
            });
        }
        thread::park_timeout(PROBE_INTERVAL);
    }
}

/// Turn a handshake failure into the typed attach error it means.
fn handshake_error(socket: &Path, error: ClientError) -> AttachError {
    if matches!(error, ClientError::Timeout) {
        return AttachError::Deadline {
            path: socket.to_path_buf(),
            after: HANDSHAKE_DEADLINE,
        };
    }
    let reason = match error {
        ClientError::Refusal(refusal) => format!("{}: {}", refusal.code, refusal.message),
        // `Client::handshake` checks the welcome's version before decoding it,
        // and the mismatch names both versions. The client refuses it here, at
        // the one place a connection becomes attached.
        ClientError::VersionMismatch(mismatch) => mismatch.to_string(),
        other => other.to_string(),
    };
    AttachError::Handshake {
        path: socket.to_path_buf(),
        reason,
    }
}

/// Turn a failed call into the typed attach error it means.
fn refusal(socket: &Path, what: &str, error: ClientError) -> AttachError {
    if matches!(error, ClientError::Timeout) {
        return AttachError::Deadline {
            path: socket.to_path_buf(),
            after: HANDSHAKE_DEADLINE,
        };
    }
    let reason = match error {
        ClientError::Refusal(refusal) => format!("{}: {}", refusal.code, refusal.message),
        other => other.to_string(),
    };
    AttachError::Refused {
        path: socket.to_path_buf(),
        what: what.to_owned(),
        reason,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use automata_core::PROTOCOL;
    use automata_proto::handshake::{ClientInfo, FeatureSet};
    use std::error::Error;

    #[test]
    fn the_lock_path_is_the_socket_path_plus_a_suffix() {
        assert_eq!(
            lock_path(Path::new("/var/lib/automata/run/automata.sock")),
            PathBuf::from("/var/lib/automata/run/automata.sock.lock"),
            "the lock belongs beside the socket it guards"
        );
        assert_eq!(
            lock_path(Path::new("automata.sock")),
            PathBuf::from("automata.sock.lock")
        );
    }

    /// A hello that no test in this module sends anywhere: the over-long path
    /// is refused before a probe could use it.
    fn hello() -> Hello {
        Hello::new(
            PROTOCOL,
            ClientInfo::new("automata-client-test", None),
            FeatureSet::new(),
        )
    }

    #[test]
    fn an_over_long_socket_is_refused_by_length_before_any_probe() -> Result<(), Box<dyn Error>> {
        // A path the kernel cannot put in `sun_path`, under a segment that is
        // never created: the refusal must come before the probe and before
        // anything touches the filesystem. `AttachOnly` is the policy that
        // promises never to start anything; the check runs at the entry,
        // before the policy is read, so this is the refusal under every
        // policy.
        let directory = automata_testkit::TempDir::new("attach-long")?;
        let root = directory.join(&"s".repeat(automata_config::socket::PATH_LIMIT));
        let socket = root.join("automata.sock");
        let bytes = socket.as_os_str().len();
        assert!(
            bytes > automata_config::socket::PATH_LIMIT,
            "the test's path is {bytes} bytes, which the kernel would accept: {}",
            socket.display()
        );

        let Err(error) = attach(socket.clone(), hello(), None, Policy::AttachOnly) else {
            panic!("a path the kernel cannot hold was attached");
        };
        assert!(
            !root.exists(),
            "the refusal came after the path was touched: {}",
            root.display()
        );
        match &error {
            AttachError::Launch {
                source: LaunchError::SocketPathTooLong { source },
            } => {
                assert_eq!(source.path, socket, "the refusal names the socket");
                assert_eq!(source.bytes, bytes, "the refusal names its length");
                assert_eq!(
                    source.limit,
                    automata_config::socket::PATH_LIMIT,
                    "the refusal names the kernel's limit"
                );
            }
            // With the entry check removed, the probe reports the kernel's own
            // `Connect` refusal instead, and the message quotes "path must be
            // shorter than SUN_LEN" - the failure this test exists to prevent.
            other => panic!("the over-long path was not refused by length: {other:?}"),
        }

        let message = error.to_string();
        assert!(
            message.contains(&socket.display().to_string()),
            "the refusal does not name the path: {message}"
        );
        assert!(
            message.contains(&format!("{bytes} bytes")),
            "the refusal does not name the length: {message}"
        );
        assert!(
            message.contains(&format!(
                "{}-byte limit",
                automata_config::socket::PATH_LIMIT
            )),
            "the refusal does not name the limit: {message}"
        );
        assert!(
            !message.contains("SUN_LEN"),
            "the kernel's connect wording reached the caller: {message}"
        );
        assert!(
            !message.contains("cannot start"),
            "the refusal claims a start that AttachOnly never attempts: {message}"
        );
        Ok(())
    }
}
