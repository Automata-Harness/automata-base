//! Attaching to a daemon, and starting one when there is none.
//!
//! These tests run the real process path: a client calls [`attach`] with a
//! program, the client spawns it with the argv and environment it ships, and
//! the only connection the client uses is a Unix socket. The "daemon" is a
//! probe inside **this test binary**: a small shell fixture bridges the
//! client's argv to `--exact probe_daemon --ignored`, and the probe serves the
//! real `replen_base::replen_proto::server::Hub` over a real socket. Nothing here writes a
//! second protocol - the handshake and the method table are the daemon's.
//!
//! Why a child of the test binary rather than `replend`: a package's integration
//! tests are built beside that package's own binaries, not beside another
//! package's. Using the client under test to start a program the client under
//! test can inspect is the property that matters, and `replend` itself is exercised
//! end to end in `target/evidence/P1.8c/lifecycle.log`, where the real binaries
//! are built first.
//!
//! # The probes record what a zero cannot show
//!
//! The probe appends one line per event to `REPLEN_PROBE_STARTS`, before and after
//! the kernel's bind: `attempt <pid>`, `bound <pid>` or
//! `refused <pid> <reason>`. A count of starts alone is also true when two
//! clients serialize; the attempt and refusal lines are what make a race a
//! race, and what let a stale-socket test see that no starter ran while the
//! lock was held.
//!
//! # The rules proved here
//!
//! - no daemon: one attempt, one bound socket, an attach, and its output in the
//!   `0600` log;
//! - a live daemon: nothing is started;
//! - two concurrent clients: two attempts, one bind, one refusal, one daemon;
//! - the stale-socket lock: two starters on one stale file leave one removal,
//!   and the second waits for the winner;
//! - a stale socket: the dead listener is gone and the new socket answers;
//! - `--no-start`: the same typed `Connect` refusal, with nothing spawned;
//! - a failed exec, or a child that exits: a typed error naming the log;
//! - a daemon that dies while the client lives is reaped, not a zombie;
//! - a peer that answers and refuses: never a reason to start;
//! - a fresh workspace: the client creates its first session;
//! - a long `TMPDIR`: the socket path is short by construction, not by the
//!   environment the suite happens to run in.

use std::collections::BTreeMap;
use std::error::Error;
use std::fs;
use std::io::{BufReader, Write};
use std::net::Shutdown;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use nix::fcntl::{Flock, FlockArg};
use nix::sys::signal::{Signal, kill};
use nix::sys::stat::{major as device_major, minor as device_minor};
use nix::unistd::Pid;
use replen_base::replen_client::attach::{self, AttachError, Policy, START_DEADLINE};
use replen_base::replen_client::launch::{LaunchError, spawn};
use replen_base::replen_core::{PROTOCOL, SessionId};
use replen_base::replen_proto::client::Client;
use replen_base::replen_proto::handshake::{ClientInfo, FeatureSet, Hello, ServerIdentity};
use replen_base::replen_proto::method::{
    Method, SessionCreate, SessionCreated, SessionList, SessionListResult, SessionResume,
    SessionResumed, SessionSummary,
};
use replen_base::replen_proto::server::{Backend, CallContext, Hub, Limits};
use replen_base::replen_proto::{PendingEvent, Refusal};
use replen_base::replen_testkit::SocketDir;
use replen_base::replen_testkit::socket::{BASE, PATH_LIMIT};

/// A recorded probe pid as the `pid_t` a signal takes.
///
/// A Linux `pid_t` is an `i32`; the checked conversion keeps a recorded value
/// that cannot name a process an error rather than a wrapped signal target.
fn signal_pid(pid: u32) -> Result<i32, String> {
    i32::try_from(pid).map_err(|_| format!("daemon pid {pid} does not fit in a pid_t"))
}

/// One session the probe daemon knows about.
struct Row {
    title: Option<String>,
    last_seq: u64,
}

/// The workspace behind the probe daemon: sessions and nothing else.
struct Registry {
    sessions: Mutex<BTreeMap<SessionId, Row>>,
}

impl Registry {
    /// A registry holding `session` when one is named.
    fn new(first: Option<SessionId>) -> Self {
        let mut sessions = BTreeMap::new();
        if let Some(session) = first {
            sessions.insert(
                session,
                Row {
                    title: None,
                    last_seq: 0,
                },
            );
        }
        Self {
            sessions: Mutex::new(sessions),
        }
    }
}

impl Backend for Registry {
    fn session_create(
        &self,
        ctx: &CallContext<'_>,
        params: SessionCreate,
    ) -> Result<SessionCreated, Refusal> {
        let session = SessionId::generate();
        let seq = ctx
            .events
            .publish(PendingEvent::session(session, "session.created"))?;
        self.sessions
            .lock()
            .map_err(|_| Refusal::internal("the registry was poisoned"))?
            .insert(
                session,
                Row {
                    title: params.title,
                    last_seq: seq,
                },
            );
        Ok(SessionCreated { session })
    }

    fn session_list(
        &self,
        _ctx: &CallContext<'_>,
        _params: SessionList,
    ) -> Result<SessionListResult, Refusal> {
        let sessions = self
            .sessions
            .lock()
            .map_err(|_| Refusal::internal("the registry was poisoned"))?;
        Ok(SessionListResult {
            sessions: sessions
                .iter()
                .map(|(session, row)| SessionSummary {
                    session: *session,
                    title: row.title.clone(),
                    last_seq: row.last_seq,
                })
                .collect(),
        })
    }

    fn session_resume(
        &self,
        _ctx: &CallContext<'_>,
        params: SessionResume,
    ) -> Result<SessionResumed, Refusal> {
        let sessions = self
            .sessions
            .lock()
            .map_err(|_| Refusal::internal("the registry was poisoned"))?;
        let row = sessions
            .get(&params.session)
            .ok_or_else(|| Refusal::unknown_session(params.session))?;
        let title = row.title.clone();
        let last_seq = row.last_seq;
        drop(sessions);
        Ok(SessionResumed {
            session: params.session,
            title,
            last_seq,
        })
    }
}

/// The hello this client sends, named as the terminal client names itself.
fn hello() -> Hello {
    let mut features = FeatureSet::new();
    features.insert(FeatureSet::EVENT_CURSOR);
    features.insert(FeatureSet::SESSION_MULTIPLEX);
    Hello::new(
        PROTOCOL,
        ClientInfo::new("replen-tui", Some(env!("CARGO_PKG_VERSION").to_owned())),
        features,
    )
}

/// The lines the probe recorded, or none when it never ran.
fn recorded(path: &Path) -> Vec<String> {
    match fs::read_to_string(path) {
        Ok(text) => text
            .lines()
            .filter(|line| !line.is_empty())
            .map(str::to_owned)
            .collect(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(_) => Vec::new(),
    }
}

/// How many records of one kind the probe wrote.
fn count_kind(path: &Path, kind: &str) -> usize {
    recorded(path)
        .iter()
        .filter(|line| line.split_whitespace().next() == Some(kind))
        .count()
}

/// Append one record, in one write, so two probes cannot interleave a line.
///
/// The newline goes inside the same buffer on purpose: `writeln!` writes the
/// body and the newline separately, and two probes appending between those two
/// writes produced `"attempt 17attempt 18"` - one line where two clients were
/// being counted, which is how this fixture first reported a false serialization.
fn record(path: &Path, line: &str) -> std::io::Result<()> {
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    file.write_all(format!("{line}\n").as_bytes())
}

/// A fixture directory, its socket path, the daemon's log and the probe
/// records.
///
/// The directory is a [`SocketDir`], not a [`TempDir`](replen_base::replen_testkit::TempDir):
/// the socket is bound at a path the kernel caps at 107 bytes, and
/// `TempDir` follows the environment's temporary directory, which a lane's
/// scratch root can push past that cap. Everything else in the fixture - the
/// probe executables, the log, the records - lives in the same short directory
/// and is unaffected either way.
struct Fixture {
    directory: SocketDir,
    socket: PathBuf,
    log: PathBuf,
    starts: PathBuf,
}

impl Fixture {
    fn new(label: &str) -> Result<Self, Box<dyn Error>> {
        let directory = SocketDir::new(label)?;
        Ok(Self {
            socket: directory.socket(),
            log: directory.join("daemon.log"),
            starts: directory.join("starts"),
            directory,
        })
    }

    /// The program a start should run: the probe, bridged by a shell fixture.
    ///
    /// The fixture is installed through `replen_base::replen_testkit::executable`, so this
    /// process never holds a writer on a program a forked sibling could exec -
    /// the `ETXTBSY` class H8.14 removed.
    ///
    /// `race` asks the probe to hold its bind until two probes have recorded an
    /// attempt, which is what makes the two-client race a race rather than two
    /// clients that happened to serialize. `gate` asks it to hold both
    /// `session.ensure` calls at the hub's entry until both have arrived, which
    /// is what makes the session half of the same race deterministic instead of
    /// a race that can end after the bind has already ordered the two clients.
    fn probe(&self, options: ProbeOptions, name: &str) -> Result<PathBuf, Box<dyn Error>> {
        self.probe_recording(&self.starts, options, name)
    }

    /// The same probe, recording into `starts` instead of this fixture's file.
    ///
    /// A daemon whose start is not one of the starts under test records
    /// elsewhere, so `attempts` and `bounds` keep counting exactly the clients
    /// the test is about. The stale-lock test needs one: it leaves its stale
    /// file by killing a daemon, and that daemon's own `attempt` and `bound`
    /// would otherwise be read as a client's.
    fn probe_recording(
        &self,
        starts: &Path,
        options: ProbeOptions,
        name: &str,
    ) -> Result<PathBuf, Box<dyn Error>> {
        let empty = options.empty;
        let race = options.race;
        let gate = options.gate;
        let binary = std::env::current_exe()?;
        let body = format!(
            "#!/bin/sh\n\
             # Test fixture, not a client: bridge the client's argv to the probe in\n\
             # this test binary. `$3` is the socket because the client's contract is\n\
             # `serve --socket <path>`.\n\
             if [ \"$1\" != serve ] || [ \"$2\" != --socket ] || [ -z \"$3\" ]; then\n\
             \x20   echo \"unexpected argv: $*\" >&2\n\
             \x20   exit 2\n\
             fi\n\
             REPLEN_PROBE_SOCKET=\"$3\" \\\n\
             REPLEN_PROBE_STARTS={starts} \\\n\
             REPLEN_PROBE_EMPTY={empty} \\\n\
             REPLEN_PROBE_RACE={race} \\\n\
             REPLEN_PROBE_ENSURE_GATE={gate} \\\n\
             exec {binary} --exact probe_daemon --ignored --nocapture\n",
            starts = quote(starts),
            empty = if empty { "1" } else { "0" },
            race = if race { "1" } else { "0" },
            gate = if gate { "1" } else { "0" },
            binary = quote(&binary),
        );
        replen_base::replen_testkit::executable::install(self.directory.path(), name, &body)
    }

    /// The start policy that runs `program` against this fixture's socket.
    fn policy(&self, program: PathBuf) -> Policy {
        Policy::Start {
            program,
            log: self.log.clone(),
            deadline: START_DEADLINE,
        }
    }

    /// The lock file the client guards a stale socket's removal with.
    fn lock_path(&self) -> PathBuf {
        let mut name = self.socket.as_os_str().to_os_string();
        name.push(".lock");
        PathBuf::from(name)
    }

    /// How many probes were started, before the kernel's bind decided.
    fn attempts(&self) -> usize {
        count_kind(&self.starts, "attempt")
    }

    /// How many probes bound the socket.
    fn bounds(&self) -> usize {
        count_kind(&self.starts, "bound")
    }

    /// How many probes were refused the bind by the kernel.
    fn refusals(&self) -> Vec<String> {
        recorded(&self.starts)
            .into_iter()
            .filter(|line| line.starts_with("refused "))
            .collect()
    }

    /// The pid of the probe that bound, when one did.
    fn bound_pid(&self) -> Option<u32> {
        recorded(&self.starts).into_iter().find_map(|line| {
            let mut fields = line.split_whitespace();
            if fields.next() != Some("bound") {
                return None;
            }
            fields.next().and_then(|pid| pid.parse().ok())
        })
    }

    /// Remove the socket, which tells a running probe its daemon is done.
    fn finish(&self) {
        let _ = fs::remove_file(&self.socket);
    }
}

/// Quote a path for the fixture's `sh`, so a temporary root with a space still
/// produces a script with one argument.
fn quote(path: &Path) -> String {
    format!("'{}'", path.display().to_string().replace('\'', "'\\''"))
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.finish();
    }
}

/// How the fixture probe should behave.
#[derive(Clone, Copy, Default)]
struct ProbeOptions {
    empty: bool,
    race: bool,
    gate: bool,
}

/// Whether the fixture starts with an existing daemon state.
#[derive(Clone, Copy)]
enum SocketState {
    Empty,
    Populated,
}

/// Attach, starting the fixture's probe.
fn start_and_attach(
    fixture: &Fixture,
    state: SocketState,
) -> Result<replen_base::replen_client::Connection, Box<dyn Error>> {
    let options = ProbeOptions {
        empty: matches!(state, SocketState::Empty),
        ..ProbeOptions::default()
    };
    let program = fixture.probe(options, "probe-daemon")?;
    Ok(attach::attach(
        fixture.socket.clone(),
        hello(),
        None,
        fixture.policy(program),
    )?)
}

#[test]
fn the_socket_path_fits_the_kernel_limit() -> Result<(), Box<dyn Error>> {
    // The regression this fixture exists for: the socket path used to be built
    // under the fixture root, which follows the environment's temporary
    // directory, and a lane whose scratch root was 120 bytes made `bind` refuse
    // with "path must be shorter than SUN_LEN". The path is now built under a
    // fixed short base, so this holds whatever the environment says; the
    // evidence artifact's run with a deliberately long `TMPDIR` proves the same
    // for the whole suite.
    let fixture = Fixture::new("start-sun-len")?;
    let bytes = fixture.socket.as_os_str().len();
    eprintln!(
        "replen-socket-len: path={} bytes={bytes} limit={PATH_LIMIT}",
        fixture.socket.display()
    );
    assert!(
        bytes <= PATH_LIMIT,
        "the socket path is {bytes} bytes, over the {PATH_LIMIT}-byte kernel limit: {}",
        fixture.socket.display()
    );
    assert!(
        fixture.socket.starts_with(BASE),
        "the socket path left the fixed base {BASE}: {}",
        fixture.socket.display()
    );
    // The arithmetic above is this tree's; the kernel's answer is the property.
    let listener = UnixListener::bind(&fixture.socket)?;
    drop(listener);
    Ok(())
}

#[test]
fn a_missing_socket_starts_one_daemon_and_attaches() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new("start-one")?;
    let connection = start_and_attach(&fixture, SocketState::Populated)?;

    assert_eq!(connection.last_seq, 0);
    assert_eq!(
        fixture.attempts(),
        1,
        "one absent socket asked for exactly one start"
    );
    assert_eq!(fixture.bounds(), 1, "and that start bound the socket");
    assert!(fixture.socket.exists(), "the daemon bound its socket");

    let mode = fs::metadata(&fixture.log)?.permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "the daemon's log is owner-only: {mode:04o}");
    let log = fs::read_to_string(&fixture.log)?;
    assert!(
        log.contains("probe daemon"),
        "the child's output went to the log: {log}"
    );
    Ok(())
}

#[test]
fn a_live_daemon_is_not_started_twice() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new("start-live")?;
    let first = start_and_attach(&fixture, SocketState::Populated)?;

    // The second attach names a program that would leave a marker if it ever
    // ran. A live socket must never reach it.
    let marker = fixture.directory.join("started-anyway");
    let program = replen_base::replen_testkit::executable::install(
        fixture.directory.path(),
        "would-be-daemon",
        &format!("#!/bin/sh\ntouch {}\nexit 1\n", quote(&marker)),
    )?;
    let second = attach::attach(
        fixture.socket.clone(),
        hello(),
        None,
        fixture.policy(program),
    )?;

    assert_eq!(
        second.session, first.session,
        "both clients are on the daemon's session"
    );
    assert!(
        !marker.exists(),
        "a live daemon was started again: the second program ran\nrecords: {:?}",
        recorded(&fixture.starts),
    );
    assert_eq!(
        fixture.bounds(),
        1,
        "a second daemon would have recorded a second bound"
    );
    Ok(())
}

#[test]
fn two_concurrent_clients_leave_one_daemon() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new("start-race")?;
    // `race` holds each probe's bind until two attempts are on file, so the
    // two clients cannot serialize their way to a green: both children exist
    // before either socket does. `gate` holds both `session.ensure` requests
    // until both have arrived, so the same two clients also race the session's
    // creation. `empty` starts the winner's registry with no session, so the
    // ensure is the get-or-create, not a read of one already there.
    let program = fixture.probe(
        ProbeOptions {
            empty: true,
            race: true,
            gate: true,
        },
        "probe-daemon",
    )?;
    let policy = fixture.policy(program);
    let barrier = Arc::new(Barrier::new(2));

    let spawn_client = |barrier: Arc<Barrier>, policy: Policy| {
        let socket = fixture.socket.clone();
        thread::spawn(move || {
            barrier.wait();
            attach::attach(socket, hello(), None, policy)
        })
    };
    let left = spawn_client(Arc::clone(&barrier), policy.clone());
    let right = spawn_client(barrier, policy);
    let left = left
        .join()
        .map_err(|_| "the left client thread panicked")??;
    let right = right
        .join()
        .map_err(|_| "the right client thread panicked")??;

    assert_eq!(
        left.session, right.session,
        "both clients attached to the one daemon that bound"
    );
    // Same id is the client's view. The daemon's own list is what proves no
    // second "first" session was created and left behind: two clients that
    // each created one would still have been answered, one apiece.
    let stream = UnixStream::connect(&fixture.socket)?;
    let mut verifier = Client::new(BufReader::new(stream.try_clone()?), stream);
    verifier.handshake(hello())?;
    let listed: SessionListResult = verifier.call(Method::SessionList, &SessionList {})?;
    assert_eq!(
        listed.sessions.len(),
        1,
        "the daemon holds one session after two concurrent attaches, not one per client: {:?}",
        listed
            .sessions
            .iter()
            .map(|row| row.session.to_string())
            .collect::<Vec<_>>()
    );
    assert_eq!(listed.sessions[0].session, left.session);
    assert_eq!(
        fixture.attempts(),
        2,
        "the race must have started two children, not two threads that serialized: {:?}",
        recorded(&fixture.starts)
    );
    assert_eq!(fixture.bounds(), 1, "exactly one child may bind one socket");
    let refusals = fixture.refusals();
    assert_eq!(
        refusals.len(),
        1,
        "the loser's bind must be refused: {refusals:?}"
    );
    assert!(
        refusals[0].contains("Address already in use"),
        "the refusal is the kernel's: {refusals:?}"
    );
    let pid = fixture
        .bound_pid()
        .ok_or("no daemon recorded a bound pid")?;
    assert!(
        Path::new(&format!("/proc/{pid}")).exists(),
        "the daemon that bound must still be serving"
    );
    eprintln!("race records: {:?}", recorded(&fixture.starts));
    Ok(())
}

/// Leave the file a killed daemon leaves: a bound socket whose listener is gone.
///
/// The daemon is a probe of this binary and it is **killed**, so the path stays
/// behind exactly as a `SIGKILL`ed daemon's does. It is deliberately not made by
/// `UnixListener::bind` in this process, which is what the test used to do: a
/// listener this process opens is inherited by every fork a sibling test makes
/// between the `bind` and the `exec` of its child, and a client that connects to
/// the inherited copy reads `ECONNRESET` when that `exec` closes the last
/// reference to it. That reset is the failure this test lost to on a loaded
/// host, and it is not a scheduling race the test can win: the listener existed,
/// and a sibling's fork kept it alive past the `drop` that was meant to end it.
///
/// A listener in a child process cannot be inherited by anything here, and the
/// kill is ordered by the probe's own record of the bind rather than by a span:
/// `bound` is written after the kernel accepted the socket, and `wait` returns
/// only once the process is gone, so when this returns the file is stale and no
/// listener exists in any process.
fn stale_socket_from_a_killed_daemon(fixture: &Fixture) -> Result<(), Box<dyn Error>> {
    // Its own records file: this daemon's start is not a start under test, so
    // it must not reach the `attempts` and `bounds` the test asserts on.
    let starts = fixture.directory.join("stale-starts");
    let program = fixture.probe_recording(&starts, ProbeOptions::default(), "stale-daemon")?;
    let mut child = spawn(&program, &fixture.socket, &fixture.log)?;
    let deadline = Instant::now() + Duration::from_secs(10);
    while count_kind(&starts, "bound") == 0 {
        if Instant::now() >= deadline {
            return Err(format!(
                "the daemon meant to leave a stale file never bound {}: {}",
                fixture.socket.display(),
                fs::read_to_string(&fixture.log).unwrap_or_default()
            )
            .into());
        }
        thread::park_timeout(Duration::from_millis(20));
    }
    kill(Pid::from_raw(signal_pid(child.id())?), Signal::SIGKILL)?;
    child.wait()?;
    if !fixture.socket.exists() {
        return Err("the killed daemon left no file to be stale".into());
    }
    Ok(())
}

/// How many processes the kernel lists as **waiting** for `path`'s `flock`.
///
/// `/proc/locks` is the kernel's own record of advisory locks: a line names the
/// lock's type, the holder's pid, the file's `major:minor:inode` and its byte
/// range, and a request that is blocked carries an arrow before the type. That
/// list is the only observable a `flock` waiter publishes, and it is the
/// condition the stale-lock test needs: a client listed here has already probed
/// the socket, found the stale file, opened the lock and is inside the `flock`
/// call, which is precisely "this starter has reached the wait".
///
/// The device numbers are compared, not just the inode: an inode is unique per
/// filesystem, and this host has many.
fn lock_waiters(path: &Path) -> Result<usize, Box<dyn Error>> {
    let metadata = fs::metadata(path)?;
    let device = metadata.dev();
    let inode = metadata.ino();
    let listing = fs::read_to_string("/proc/locks")?;
    let mut waiting = 0;
    for line in listing.lines() {
        // `12: -> FLOCK  ADVISORY  WRITE 4711 103:02:42111062 0 EOF`
        let fields: Vec<&str> = line.split_whitespace().collect();
        let Some((number, rest)) = fields.split_first() else {
            continue;
        };
        if !number.ends_with(':') {
            continue;
        }
        // Only a blocked request carries the arrow; a granted lock does not.
        let Some(rest) = rest.strip_prefix(&["->"]) else {
            continue;
        };
        if rest.first() != Some(&"FLOCK") {
            continue;
        }
        let Some(device_inode) = rest.get(4) else {
            continue;
        };
        let mut parts = device_inode.split(':');
        let (Some(major_text), Some(minor_text), Some(inode_text), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let (Ok(found_major), Ok(found_minor), Ok(found_inode)) = (
            u64::from_str_radix(major_text, 16),
            u64::from_str_radix(minor_text, 16),
            inode_text.parse::<u64>(),
        ) else {
            continue;
        };
        if found_major == device_major(device)
            && found_minor == device_minor(device)
            && found_inode == inode
        {
            waiting += 1;
        }
    }
    Ok(waiting)
}

/// Wait until the kernel lists `count` clients waiting on `path`'s lock.
///
/// The deadline is the bound, not the condition: what ends the wait is the
/// kernel's list naming every client, and the interval only decides how often
/// the list is read. A client the host has not scheduled yet is not waiting, and
/// the test must not read "no starter has run" while a client has not arrived -
/// a late client would find no file, start without the lock, and make the
/// one-starter claim false for a reason the lock never had a say in.
fn wait_for_lock_waiters(path: &Path, count: usize) -> Result<(), Box<dyn Error>> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let waiting = lock_waiters(path)?;
        if waiting >= count {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "{waiting} of {count} clients reached the start lock at {} within 10s",
                path.display()
            )
            .into());
        }
        thread::park_timeout(Duration::from_millis(20));
    }
}

#[test]
fn the_stale_lock_leaves_one_starter_and_the_other_waits() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new("start-lock")?;
    let program = fixture.probe(ProbeOptions::default(), "probe-daemon")?;
    let policy = fixture.policy(program);

    // The file a killed daemon leaves: a path with no listener. The kill is the
    // whole point - see `stale_socket_from_a_killed_daemon` for why a listener
    // of this process is not the same thing.
    stale_socket_from_a_killed_daemon(&fixture)?;

    // The test holds the start lock, as a first starter that has not removed
    // the file yet would. Neither client can pass it, and the stale file
    // cannot disappear, so both clients are certain to reach the wait.
    let lock_file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(fixture.lock_path())?;
    let held = Flock::lock(lock_file, FlockArg::LockExclusive)
        .map_err(|(_file, error)| format!("cannot hold the start lock: {error}"))?;

    let barrier = Arc::new(Barrier::new(2));
    let spawn_client = |barrier: Arc<Barrier>, policy: Policy| {
        let socket = fixture.socket.clone();
        thread::spawn(move || {
            barrier.wait();
            attach::attach(socket, hello(), None, policy)
        })
    };
    let left = spawn_client(Arc::clone(&barrier), policy.clone());
    let right = spawn_client(barrier, policy);

    // The condition is that both clients are inside the lock's wait, as the
    // kernel lists them, and not that a span has passed. A span long enough on
    // this host is a guess that the host will schedule both threads inside it,
    // which is the guess this test used to lose.
    wait_for_lock_waiters(&fixture.lock_path(), 2)?;
    assert_eq!(
        fixture.attempts(),
        0,
        "a starter removed the stale file while the lock was held: {}",
        recorded(&fixture.starts).join(", ")
    );

    drop(held);
    let left = left
        .join()
        .map_err(|_| "the left client thread panicked")??;
    let right = right
        .join()
        .map_err(|_| "the right client thread panicked")??;

    assert_eq!(
        left.session, right.session,
        "the second starter waited and attached to the winner"
    );
    assert_eq!(
        fixture.attempts(),
        1,
        "the lock must leave one starter, not two: {:?}",
        recorded(&fixture.starts)
    );
    assert_eq!(fixture.bounds(), 1);
    eprintln!(
        "lock records after release: {:?}",
        recorded(&fixture.starts)
    );
    Ok(())
}

#[test]
fn a_stale_socket_is_removed_and_the_new_socket_answers() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new("start-stale")?;
    // A daemon killed with SIGKILL leaves its file behind: the listener is
    // gone, the path is not. Bind and drop to build exactly that shape.
    let stale = UnixListener::bind(&fixture.socket)?;
    drop(stale);
    assert!(fixture.socket.exists(), "the dead daemon left its file");
    // The old listener is gone: connecting to the file is refused, which is
    // the signal the client uses to decide the file is stale. A sibling test
    // may happen to fork between this listener's creation and its close, and
    // the child inherits the descriptor until its exec; the connect is retried
    // to a deadline so that transient inheritance is not read as a live
    // listener, while a real one never becomes a refusal.
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match UnixStream::connect(&fixture.socket) {
            Err(error) if error.kind() == std::io::ErrorKind::ConnectionRefused => break,
            Ok(_) => {
                if Instant::now() >= deadline {
                    return Err("the stale listener was still accepting".into());
                }
                thread::park_timeout(Duration::from_millis(20));
            }
            Err(error) => return Err(format!("unexpected connect failure: {error}").into()),
        }
    }

    let connection = start_and_attach(&fixture, SocketState::Populated)?;
    assert_eq!(fixture.attempts(), 1);
    assert_eq!(fixture.bounds(), 1);
    // The new socket answers, and it is the daemon the client attached to. An
    // inode is not evidence here: a filesystem may hand the same number to the
    // next socket, so the test asks the socket a question instead.
    let stream = UnixStream::connect(&fixture.socket)?;
    let mut client = Client::new(BufReader::new(stream.try_clone()?), stream);
    client.handshake(hello())?;
    let listed: SessionListResult = client.call(Method::SessionList, &SessionList {})?;
    assert_eq!(
        listed.sessions.first().map(|row| row.session),
        Some(connection.session),
        "the daemon that answers is the one the client attached to"
    );
    eprintln!(
        "the stale file refused, and session {} answers on the new socket: {:?}",
        connection.session,
        recorded(&fixture.starts)
    );
    Ok(())
}

#[test]
fn a_peer_that_refuses_is_never_a_reason_to_start() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new("start-refused")?;
    // Something is listening and closes every connection. That is not an
    // absent daemon, so the client must report the handshake failure and leave
    // the start program alone.
    let listener = UnixListener::bind(&fixture.socket)?;
    let closer = thread::spawn(move || {
        if let Ok((stream, _address)) = listener.accept() {
            let _ = stream.shutdown(Shutdown::Both);
        }
    });
    let marker = fixture.directory.join("started-anyway");
    let program = replen_base::replen_testkit::executable::install(
        fixture.directory.path(),
        "would-be-daemon",
        &format!("#!/bin/sh\ntouch {}\nexit 1\n", quote(&marker)),
    )?;

    match attach::attach(
        fixture.socket.clone(),
        hello(),
        None,
        fixture.policy(program),
    ) {
        Err(AttachError::Handshake { path, .. }) => assert_eq!(path, fixture.socket),
        other => return Err(format!("expected a handshake refusal, got {other:?}").into()),
    }
    assert!(!marker.exists(), "a refused peer caused a start");
    assert_eq!(fixture.attempts(), 0, "no child was started");
    closer.join().map_err(|_| "the closer thread panicked")?;
    Ok(())
}

#[test]
fn no_start_keeps_the_typed_connect_error_and_spawns_nothing() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new("start-disabled")?;
    match attach::attach(fixture.socket.clone(), hello(), None, Policy::AttachOnly) {
        Err(AttachError::Connect { path, source }) => {
            assert_eq!(path, fixture.socket);
            assert_eq!(source.kind(), std::io::ErrorKind::NotFound);
        }
        other => return Err(format!("expected the connect refusal, got {other:?}").into()),
    }
    assert!(!fixture.socket.exists(), "nothing was bound");
    assert!(!fixture.log.exists(), "nothing was started");
    assert_eq!(fixture.attempts(), 0);
    Ok(())
}

#[test]
fn a_failed_exec_is_a_typed_error_naming_the_log() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new("start-exec")?;
    let program = fixture.directory.join("absent").join("replend");
    match attach::attach(
        fixture.socket.clone(),
        hello(),
        None,
        fixture.policy(program.clone()),
    ) {
        Err(AttachError::Launch {
            source:
                LaunchError::Spawn {
                    program: named,
                    log,
                    ..
                },
        }) => {
            assert_eq!(named, program);
            assert_eq!(log, fixture.log, "the exec refusal names the log");
        }
        other => return Err(format!("expected a spawn refusal, got {other:?}").into()),
    }
    assert!(
        fixture.log.exists(),
        "the log is created before the exec, so the operator has a file to read"
    );
    Ok(())
}

#[test]
fn a_daemon_that_exits_is_a_typed_error_naming_the_log() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new("start-exit")?;
    let program = replen_base::replen_testkit::executable::install(
        fixture.directory.path(),
        "exits",
        "#!/bin/sh\necho 'refusing for a test' >&2\nexit 3\n",
    )?;
    match attach::attach(
        fixture.socket.clone(),
        hello(),
        None,
        fixture.policy(program),
    ) {
        Err(AttachError::Start {
            path,
            log,
            reason: replen_base::replen_client::StartFailure::Exited(status),
        }) => {
            assert_eq!(path, fixture.socket);
            assert_eq!(log, fixture.log);
            assert_eq!(
                status.code(),
                Some(3),
                "the daemon's own exit reaches the client"
            );
        }
        other => return Err(format!("expected the exit refusal, got {other:?}").into()),
    }
    let log = fs::read_to_string(&fixture.log)?;
    assert!(
        log.contains("refusing for a test"),
        "the daemon's reason is in the log the error names: {log}"
    );
    Ok(())
}

#[test]
fn a_daemon_that_dies_while_the_client_lives_is_reaped() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new("start-reap")?;
    let connection = start_and_attach(&fixture, SocketState::Populated)?;
    let pid = fixture
        .bound_pid()
        .ok_or("no daemon recorded a bound pid")?;
    let zombie = PathBuf::from(format!("/proc/{pid}"));
    assert!(zombie.exists(), "the probe is running");

    // The probe is a direct child of this process. Without a wait, an exited
    // child stays a zombie and `/proc/<pid>` remains until this process ends;
    // the reaper is what makes it disappear while the client can still draw.
    kill(Pid::from_raw(signal_pid(pid)?), Signal::SIGKILL)?;
    drop(connection);

    let deadline = Instant::now() + Duration::from_secs(10);
    while zombie.exists() {
        if Instant::now() >= deadline {
            return Err(format!(
                "the exited daemon was not reaped: {} still exists after SIGKILL",
                zombie.display()
            )
            .into());
        }
        thread::park_timeout(Duration::from_millis(20));
    }
    eprintln!("daemon {pid} reaped by the client after it was signalled");
    Ok(())
}

#[test]
fn a_pid_that_does_not_fit_pid_t_is_refused() {
    assert!(
        signal_pid(u32::MAX).is_err(),
        "a pid above i32::MAX cannot be signalled"
    );
}

#[test]
fn a_fresh_workspace_gets_its_first_session() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new("start-fresh")?;
    let first = start_and_attach(&fixture, SocketState::Empty)?;

    // The registry was empty: the client asked for the first session, created
    // one, and read its cursor back from the daemon.
    let stream = UnixStream::connect(&fixture.socket)?;
    let mut client = Client::new(BufReader::new(stream.try_clone()?), stream);
    client.handshake(hello())?;
    let listed: SessionListResult = client.call(Method::SessionList, &SessionList {})?;
    assert_eq!(
        listed.sessions.len(),
        1,
        "one session exists after the attach"
    );
    assert_eq!(
        listed.sessions[0].session, first.session,
        "the attached session is the one the daemon lists"
    );
    assert_eq!(listed.sessions[0].last_seq, first.last_seq);

    // A second unnamed attach takes the session that now exists rather than
    // creating another.
    let second = attach::attach(fixture.socket.clone(), hello(), None, Policy::AttachOnly)?;
    assert_eq!(second.session, first.session);
    Ok(())
}

#[test]
fn a_named_session_the_daemon_does_not_have_is_refused_by_name() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new("start-unknown")?;
    start_and_attach(&fixture, SocketState::Populated)?;
    let unknown = SessionId::generate();
    match attach::attach(
        fixture.socket.clone(),
        hello(),
        Some(unknown),
        Policy::AttachOnly,
    ) {
        Err(AttachError::Refused { what, reason, .. }) => {
            assert!(what.contains(&unknown.to_string()), "{what}");
            assert!(reason.contains("unknown_session"), "{reason}");
        }
        other => return Err(format!("expected a refusal, got {other:?}").into()),
    }
    Ok(())
}

#[test]
fn a_started_daemon_outlives_the_connection_that_started_it() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new("start-outlives")?;
    let first = start_and_attach(&fixture, SocketState::Populated)?;
    drop(first);

    // The client dropped its connection; the daemon it started is still
    // serving, which is the whole point of not killing it on exit. A second
    // attach with a program that must not run proves it.
    let marker = fixture.directory.join("started-anyway");
    let program = replen_base::replen_testkit::executable::install(
        fixture.directory.path(),
        "would-be-daemon",
        &format!("#!/bin/sh\ntouch {}\nexit 1\n", quote(&marker)),
    )?;
    let second = attach::attach(
        fixture.socket.clone(),
        hello(),
        None,
        fixture.policy(program),
    )?;
    assert!(!marker.exists(), "the daemon did not outlive its starter");
    assert_eq!(fixture.bounds(), 1);
    assert_eq!(second.last_seq, 0);
    Ok(())
}

#[test]
fn the_child_is_detached_by_the_marker_it_is_given() -> Result<(), Box<dyn Error>> {
    // The daemon's half (`setsid`) is tested in `replen-daemon`; what belongs here
    // is that the client's command carries the marker that asks for it, and
    // that a spawn writes the log the error would name. A child that records
    // its environment is the observation, because the client clears the rest.
    let fixture = Fixture::new("start-marker")?;
    let observed = fixture.directory.join("environment");
    let program = replen_base::replen_testkit::executable::install(
        fixture.directory.path(),
        "record",
        &format!("#!/bin/sh\nenv > {}\nexit 1\n", quote(&observed)),
    )?;
    let mut child = spawn(&program, &fixture.socket, &fixture.log)?;
    let status = child.wait()?;
    assert!(!status.success(), "the fixture exits on its own");
    let environment = fs::read_to_string(&observed)?;
    assert!(
        environment
            .lines()
            .any(|line| line == "REPLEN_DAEMON_DETACH=1"),
        "the daemon was not marked for detachment: {environment}"
    );
    assert!(
        !environment
            .lines()
            .any(|line| line.starts_with("REPLEN_DAEMON=")),
        "the client's own program hook leaked into the daemon: {environment}"
    );
    Ok(())
}

/// How many `session.ensure` calls the probe holds before releasing any.
const ENSURES_HELD: usize = 2;

/// Holds `session.ensure` at the hub's entry until [`ENSURES_HELD`] have
/// arrived.
///
/// The two clients in the race send one ensure each. They can still serialize
/// behind the daemon's bind: the winner's client can finish its ensure before
/// the loser's client has even connected, and then an unguarded
/// list-then-create creates one session by luck. A barrier at the transport is
/// not enough either: after two request lines are released, one frame can be
/// parsed and reach `Hub::ensure` while the other is still being parsed, so the
/// unguarded pair can still produce one session. The hub's ensure hook runs
/// before the `ensures` lock, so both calls are already inside the method when
/// the gate releases them, and the only thing left to decide the race is the
/// lock itself.
///
/// The last arrival releases the gate and every caller leaves by watching the
/// flag on its own core. A condvar wake would give the last arrival a head
/// start long enough to list and create before the other caller had even been
/// scheduled, which is the flake this gate exists to remove.
#[derive(Default)]
struct EnsureGate {
    arrived: AtomicUsize,
    released: AtomicBool,
}

impl EnsureGate {
    /// Hold this caller until the gate has both ensures.
    fn wait(&self) {
        if self.arrived.fetch_add(1, Ordering::AcqRel) + 1 >= ENSURES_HELD {
            self.released.store(true, Ordering::Release);
        }
        let mut spins = 0u32;
        while !self.released.load(Ordering::Acquire) {
            if spins < 1_000 {
                std::hint::spin_loop();
                spins += 1;
            } else {
                // A caller can wait milliseconds for the other client to
                // connect. Yield so it can run on a single core; the condition
                // is still the flag, and a yield only decides who asks next.
                std::thread::yield_now();
            }
        }
    }
}

/// The daemon this test file starts in a child of itself.
///
/// Started by [`Fixture::probe`]'s shell fixture as
/// `--exact probe_daemon --ignored --nocapture`. It serves the real hub on
/// `REPLEN_PROBE_SOCKET`, records `attempt`, `bound` or `refused` in
/// `REPLEN_PROBE_STARTS`, holds `session.ensure` at the hub's entry until both
/// clients have sent one when `REPLEN_PROBE_ENSURE_GATE` is `1`, and exits when
/// its socket file is removed.
#[test]
#[ignore = "started by the lifecycle tests as their daemon"]
fn probe_daemon() -> Result<(), Box<dyn Error>> {
    let socket = PathBuf::from(
        std::env::var_os("REPLEN_PROBE_SOCKET").ok_or("the probe needs REPLEN_PROBE_SOCKET")?,
    );
    let empty = std::env::var_os("REPLEN_PROBE_EMPTY").is_some_and(|value| value == "1");
    let race = std::env::var_os("REPLEN_PROBE_RACE").is_some_and(|value| value == "1");
    let gate = std::env::var_os("REPLEN_PROBE_ENSURE_GATE")
        .is_some_and(|value| value == "1")
        .then(|| Arc::new(EnsureGate::default()));
    let starts =
        std::env::var_os("REPLEN_PROBE_STARTS").ok_or("the probe needs REPLEN_PROBE_STARTS")?;
    let starts = PathBuf::from(starts);
    let pid = std::process::id();

    // The attempt is recorded before the bind, so the tests can tell a client
    // that started from a client that merely attached.
    record(&starts, &format!("attempt {pid}"))?;
    if race {
        // Hold the bind until a second probe has tried too, so the two clients
        // in the race cannot serialize: the first cannot bind, so the second
        // client's probe cannot see a socket and cannot attach instead.
        let end = Instant::now() + Duration::from_secs(5);
        while count_kind(&starts, "attempt") < 2 {
            if Instant::now() >= end {
                break;
            }
            thread::park_timeout(Duration::from_millis(20));
        }
    }

    let listener = match UnixListener::bind(&socket) {
        Ok(listener) => listener,
        Err(error) => {
            record(&starts, &format!("refused {pid} {error}"))?;
            return Err(error.into());
        }
    };
    record(&starts, &format!("bound {pid}"))?;
    eprintln!("probe daemon serving {}", socket.display());

    let first = if empty {
        None
    } else {
        Some(SessionId::generate())
    };
    let hub = Hub::new(
        Arc::new(Registry::new(first)),
        ServerIdentity::new("replend", "0.1.0"),
        Limits::default(),
    );
    // The gate is the hub's ensure entry, not the transport's: by the time the
    // hook runs, the frame is parsed and the call is inside the method whose
    // lock is under test.
    let hub = match gate {
        Some(gate) => hub.with_ensure_hook(Arc::new(move || gate.wait())),
        None => hub,
    };
    let hub = Arc::new(hub);
    listener.set_nonblocking(true)?;
    loop {
        match listener.accept() {
            Ok((stream, _address)) => {
                let hub = Arc::clone(&hub);
                thread::spawn(move || {
                    if let (Ok(reader), Ok(disconnect)) = (stream.try_clone(), stream.try_clone()) {
                        let _ = hub.attach(reader, stream, Arc::new(disconnect));
                    }
                });
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                // The socket file is this fixture's stop signal: `SocketDir`
                // removes it, and the probe follows within one interval. A
                // fixture that never stops would outlive the suite.
                if !socket.exists() {
                    return Ok(());
                }
                thread::park_timeout(Duration::from_millis(20));
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error.into()),
        }
    }
}
