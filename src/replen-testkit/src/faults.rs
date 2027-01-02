//! The fault injectors: the ways this harness is expected to break, and the
//! mechanism that breaks it for real.
//!
//! `SPEC.md` and the item that built this module both say the same thing in
//! different words: a recovery path is worth nothing until something has walked
//! it, and a fault test that asserts "it did not panic" asserts nothing at all.
//! So every test here reads the *typed* outcome and then makes the next call
//! succeed.
//!
//! # What is produced, and what is described
//!
//! The corpus is eleven faults, and they are not eleven injections. Saying which
//! is which is part of the corpus, because a reader who takes a described fault
//! for a produced one will believe a recovery path was walked when only its
//! arithmetic was:
//!
//! - **produced** - the kernel or a real process does it: a real `SIGKILL`
//!   against a real child ([`Child::kill`]), the kernel's own `ENOSPC` from
//!   `/dev/full`, a real `git` three-way merge that refuses to decide, a real
//!   byte flipped in a real file, a real `SIGTERM` handler in a real shell child.
//!   Seven faults: the three kills, disk-full, corrupt-index, merge-conflict and
//!   addon-trap.
//! - **written, not raced** - the kernel kill's snapshot is written in the exact
//!   half-state a kill inside a `write(2)` leaves, because timing that kill is a
//!   coin flip and the reader cannot see the difference. The kill itself is real.
//! - **the input only** - the watcher storm writes the burst a watcher would see
//!   and reads it back. No watcher is attached, no event is delivered, and the
//!   coalescing is `replen-index`'s.
//! - **described, not injected** - provider-429, provider-500 and
//!   truncated-stream are values and adapters: a status and a delay from a
//!   fixture, and a `Read` that ends early. They prove the retry arithmetic and
//!   the parser's refusal, not a socket. The real adapters' handling is
//!   `replen-provider`'s and is tested there.
//!
//! # Determinism is the whole difficulty
//!
//! A test that kills a process and hopes it had reached the interesting line is
//! a coin flip, and this tree forbids a `sleep` as a synchronisation primitive
//! for exactly that reason. So the child in these tests writes a byte on the
//! pipe when it is armed, and [`Child::wait_for`] blocks on that byte: the
//! parent cannot act before the child is ready, and cannot act after it has
//! died, because a closed pipe is an error rather than an empty success. No
//! deadline, no polling, no clock.
//!
//! # What lives where
//!
//! - this module: the [`Fault`] catalogue, the fixture corpus reader, the
//!   barrier child ([`Child`]) and the exclusive holder ([`Exclusive`]);
//! - [`crate::replen_testkit::faults_stream`]: a stream that ends inside a frame, and a provider
//!   that answers 429 or 500;
//! - [`crate::replen_testkit::faults_disk`]: the full device, a damaged derived artifact, and a
//!   burst of filesystem events;
//! - [`crate::replen_testkit::faults_git`]: a real merge conflict in a real repository.
//!
//! # The fixtures are data
//!
//! [`FIXTURES`] is the corpus under `fixtures/faults/`, one directory per named
//! fault. It is read, not duplicated: the number a test cuts a stream at is the
//! number in `truncated-stream/fixture.json`, so an implementer and a reviewer
//! are looking at one description of the fault. `fixtures/escape` is the same
//! shape for the boundary, and the reason is the same.

use std::error::Error;
use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::Deserialize;

/// The fixture directory the corpus lives in, relative to the crate root.
pub const FIXTURE_ROOT: &str = "../../fixtures/faults";

/// The eleven faults, in the order the item names them.
///
/// This is the corpus contract: `fixtures/faults/` holds exactly these
/// directories and nothing else, and the test below refuses a corpus that has
/// drifted in either direction. A fault that is named here and has no fixture is
/// a fault nobody can run; a fixture that is not named here is a test the item
/// never asked for.
pub const FIXTURES: &[&str] = &[
    "daemon-killed-mid-turn",
    "kernel-killed-mid-cell",
    "child-agent-killed",
    "provider-429",
    "provider-500",
    "disk-full",
    "corrupt-index",
    "truncated-stream",
    "merge-conflict",
    "watcher-storm",
    "addon-trap",
];

/// What a fault's recovery path owes the caller.
///
/// The item allows exactly four answers, and there is no fifth: a typed notice,
/// a resume, a retry, or a clean stop. "Silently continue with a plausible
/// answer" is the outcome this enum exists to make unrepresentable.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Expected {
    /// The loss is named to the caller, who continues knowing what is missing.
    Notice,
    /// The work continues from a folded log or a snapshot.
    Resume,
    /// The same call is attempted again, after a named delay.
    Retry,
    /// The work stops, and the stop says why.
    Stop,
}

impl Expected {
    /// Every outcome the item allows, so a test can prove all four are used.
    pub const ALL: &'static [Self] = &[Self::Notice, Self::Resume, Self::Retry, Self::Stop];

    /// The outcome's name, as a fixture spells it.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Notice => "notice",
            Self::Resume => "resume",
            Self::Retry => "retry",
            Self::Stop => "stop",
        }
    }
}

impl std::fmt::Display for Expected {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.label())
    }
}

/// One named fault and the outcome its recovery path owes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Fault {
    /// The daemon is killed between a model call's start and its finish.
    DaemonKilledMidTurn,
    /// The kernel process dies while a cell is running.
    KernelKilledMidCell,
    /// A delegated child agent is killed before it reports.
    ChildAgentKilled,
    /// The provider refuses with 429.
    ProviderRateLimited,
    /// The provider answers 500.
    ProviderServerError,
    /// A write the kernel refuses with `ENOSPC`.
    DiskFull,
    /// A derived index file is damaged.
    CorruptIndex,
    /// The stream ends inside a frame.
    TruncatedStream,
    /// Two branches changed the same lines.
    MergeConflict,
    /// A burst of filesystem events for a handful of paths.
    WatcherStorm,
    /// An addon child ignores `SIGTERM`.
    AddonTrap,
}

impl Fault {
    /// Every fault, in corpus order.
    pub const ALL: &'static [Self] = &[
        Self::DaemonKilledMidTurn,
        Self::KernelKilledMidCell,
        Self::ChildAgentKilled,
        Self::ProviderRateLimited,
        Self::ProviderServerError,
        Self::DiskFull,
        Self::CorruptIndex,
        Self::TruncatedStream,
        Self::MergeConflict,
        Self::WatcherStorm,
        Self::AddonTrap,
    ];

    /// The fault's fixture directory, which is also its name.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::DaemonKilledMidTurn => "daemon-killed-mid-turn",
            Self::KernelKilledMidCell => "kernel-killed-mid-cell",
            Self::ChildAgentKilled => "child-agent-killed",
            Self::ProviderRateLimited => "provider-429",
            Self::ProviderServerError => "provider-500",
            Self::DiskFull => "disk-full",
            Self::CorruptIndex => "corrupt-index",
            Self::TruncatedStream => "truncated-stream",
            Self::MergeConflict => "merge-conflict",
            Self::WatcherStorm => "watcher-storm",
            Self::AddonTrap => "addon-trap",
        }
    }

    /// The outcome the recovery path owes this fault.
    #[must_use]
    pub const fn expected(self) -> Expected {
        match self {
            Self::DaemonKilledMidTurn | Self::KernelKilledMidCell => Expected::Resume,
            Self::ProviderRateLimited | Self::ProviderServerError => Expected::Retry,
            Self::MergeConflict | Self::AddonTrap => Expected::Stop,
            Self::ChildAgentKilled
            | Self::DiskFull
            | Self::CorruptIndex
            | Self::TruncatedStream
            | Self::WatcherStorm => Expected::Notice,
        }
    }

    /// The injector that causes this fault, as a path into this crate.
    ///
    /// A fixture's `injector` field is prose until something resolves it, and the
    /// first version of the corpus named `faults::Child::kill_at_barrier` - a
    /// function that has never existed. [`Fixture::check`] now holds the field to
    /// this table, so a name that does not resolve is a red corpus.
    ///
    /// The three kills share one injector on purpose: the mechanism is one
    /// barrier child, `Child::spawn` then `wait_for_line` then `kill`, and the
    /// fixture's `kill_point` says where in the child's life the signal lands.
    #[must_use]
    pub const fn injector(self) -> &'static str {
        match self {
            Self::DaemonKilledMidTurn
            | Self::KernelKilledMidCell
            | Self::ChildAgentKilled
            | Self::AddonTrap => "faults::Child",
            Self::ProviderRateLimited | Self::ProviderServerError => "faults_stream::ProviderFault",
            Self::DiskFull => "faults_disk::full_disk",
            Self::CorruptIndex => "faults_disk::Corrupt",
            Self::TruncatedStream => "faults_stream::Truncated",
            Self::MergeConflict => "faults_git::Conflict",
            Self::WatcherStorm => "faults_disk::storm",
        }
    }

    /// The fault a fixture directory names.
    ///
    /// # Errors
    ///
    /// Returns the name when it is not one of [`Fault::ALL`], because a corpus
    /// directory with no fault behind it is a test of nothing.
    pub fn from_label(label: &str) -> Result<Self, FaultError> {
        Self::ALL
            .iter()
            .copied()
            .find(|fault| fault.label() == label)
            .ok_or_else(|| FaultError::UnknownFault {
                label: label.to_owned(),
            })
    }
}

/// Why a fixture could not be read or understood.
#[derive(Debug)]
pub enum FaultError {
    /// A fixture directory named a fault that does not exist.
    UnknownFault {
        /// The directory name.
        label: String,
    },
    /// A fixture directory exists but has no `fixture.json`.
    Missing {
        /// The path that was looked for.
        path: PathBuf,
        /// The operating system's reason.
        source: std::io::Error,
    },
    /// The JSON is not the shape a fixture is.
    Malformed {
        /// The path that was read.
        path: PathBuf,
        /// What the parser said.
        message: String,
    },
    /// A fixture names a directory other than the one it is in.
    Misnamed {
        /// The directory it is in.
        directory: String,
        /// The name it declares.
        declared: String,
    },
    /// A fixture and the [`Fault`] catalogue disagree about the outcome.
    OutcomeDisagrees {
        /// The fault.
        fault: String,
        /// What the catalogue says.
        catalogue: Expected,
        /// What the fixture says.
        fixture: Expected,
    },
    /// A fixture names an injector that is not the one the catalogue holds.
    InjectorDisagrees {
        /// The fault.
        fault: String,
        /// The injector path the catalogue holds.
        catalogue: &'static str,
        /// The name the fixture carries.
        fixture: String,
    },
    /// A fixture that must name a file names none, or names one that is absent.
    MissingFile {
        /// The path that was looked for.
        path: PathBuf,
    },
}

impl std::fmt::Display for FaultError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownFault { label } => {
                write!(formatter, "`{label}` is not one of the named faults")
            }
            Self::Missing { path, source } => {
                write!(formatter, "cannot read {}: {source}", path.display())
            }
            Self::Malformed { path, message } => {
                write!(formatter, "{} is not a fixture: {message}", path.display())
            }
            Self::Misnamed {
                directory,
                declared,
            } => write!(
                formatter,
                "the fixture in `{directory}` declares itself `{declared}`"
            ),
            Self::OutcomeDisagrees {
                fault,
                catalogue,
                fixture,
            } => write!(
                formatter,
                "`{fault}` expects `{fixture}` but the catalogue says `{catalogue}`"
            ),
            Self::InjectorDisagrees {
                fault,
                catalogue,
                fixture,
            } => write!(
                formatter,
                "`{fault}` names the injector `{fixture}` but the catalogue holds `{catalogue}`"
            ),
            Self::MissingFile { path } => {
                write!(
                    formatter,
                    "{} is named by a fixture and is absent",
                    path.display()
                )
            }
        }
    }
}

impl Error for FaultError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Missing { source, .. } => Some(source),
            _ => None,
        }
    }
}

/// One fault's description, read from its `fixture.json`.
///
/// The optional fields are the fault-specific numbers and file names: a
/// truncated stream cuts at `cut_at`, a 429 names `retry_after_ms`, a corrupt
/// artifact is damaged at `damage_at`. They are optional because a fixture that
/// is missing the number its injector needs fails at the injector, with the
/// fixture's name in the message, rather than being invented here.
#[derive(Clone, Debug, Deserialize)]
pub struct Fixture {
    /// The fault's name, which must equal its directory.
    pub name: String,
    /// What is broken, in one sentence.
    pub fault: String,
    /// The outcome the recovery path owes.
    pub expected: Expected,
    /// The function that breaks it.
    pub injector: String,
    /// What the test reads to know the fault landed at all.
    pub witness: String,
    /// The next call that must succeed.
    pub recovery: String,
    /// The HTTP status a provider fault carries.
    #[serde(default)]
    pub status: Option<u16>,
    /// The delay a 429 names, in milliseconds.
    #[serde(default)]
    pub retry_after_ms: Option<u64>,
    /// Where a stream is cut, in bytes.
    #[serde(default)]
    pub cut_at: Option<usize>,
    /// How many bytes a disk-full write attempts.
    #[serde(default)]
    pub bytes: Option<usize>,
    /// The device that refuses a write, `/dev/full` on Linux.
    #[serde(default)]
    pub device: Option<String>,
    /// The offset a corrupt artifact is damaged at.
    #[serde(default)]
    pub damage_at: Option<usize>,
    /// The byte written at that offset.
    #[serde(default)]
    pub damage_byte: Option<u8>,
    /// The stream file a truncated stream is cut from.
    #[serde(default)]
    pub stream: Option<String>,
    /// The derived artifact a corruption damages.
    #[serde(default)]
    pub artifact: Option<String>,
    /// The path a merge conflict is about.
    #[serde(default)]
    pub path: Option<String>,
    /// The script an addon trap runs.
    #[serde(default)]
    pub script: Option<String>,
    /// How many events a watcher storm writes.
    #[serde(default)]
    pub burst: Option<usize>,
    /// Over how many distinct paths.
    #[serde(default)]
    pub paths: Option<usize>,
    /// Where the kill lands, in words.
    #[serde(default)]
    pub kill_point: Option<String>,
}

/// The corpus directory.
#[must_use]
pub fn fixture_root() -> PathBuf {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-testkit")).join(FIXTURE_ROOT)
}

impl Fixture {
    /// Read one fault's description.
    ///
    /// # Errors
    ///
    /// Returns [`FaultError::UnknownFault`] for a name the catalogue does not
    /// hold, and [`FaultError::Missing`] or [`FaultError::Malformed`] when the
    /// directory has no readable `fixture.json`.
    pub fn load(fault: Fault) -> Result<Self, FaultError> {
        let path = fixture_root().join(fault.label()).join("fixture.json");
        let text = std::fs::read_to_string(&path).map_err(|source| FaultError::Missing {
            path: path.clone(),
            source,
        })?;
        let fixture: Self = serde_json::from_str(&text).map_err(|error| FaultError::Malformed {
            path,
            message: error.to_string(),
        })?;
        Ok(fixture)
    }

    /// A path inside this fault's fixture directory.
    ///
    /// # Errors
    ///
    /// Returns [`FaultError::MissingFile`] when the fixture names no file or the
    /// file is absent, so a fixture that points at a script it forgot to ship
    /// fails here rather than at the spawn.
    pub fn file(&self, name: Option<&String>) -> Result<PathBuf, FaultError> {
        let name = name.ok_or_else(|| FaultError::MissingFile {
            path: fixture_root().join(&self.name),
        })?;
        let path = fixture_root().join(&self.name).join(name);
        if !path.is_file() {
            return Err(FaultError::MissingFile { path });
        }
        Ok(path)
    }

    /// The outcome this fixture declares, checked against the catalogue.
    ///
    /// # Errors
    ///
    /// Returns [`FaultError::Misnamed`] when the fixture is not in its own
    /// directory, [`FaultError::OutcomeDisagrees`] when the data and the code
    /// disagree about the outcome, and [`FaultError::InjectorDisagrees`] when the
    /// injector it names is not the one that causes the fault - the drift the
    /// corpus is supposed to prevent.
    pub fn check(&self, fault: Fault) -> Result<(), FaultError> {
        if self.name != fault.label() {
            return Err(FaultError::Misnamed {
                directory: fault.label().to_owned(),
                declared: self.name.clone(),
            });
        }
        if self.expected != fault.expected() {
            return Err(FaultError::OutcomeDisagrees {
                fault: self.name.clone(),
                catalogue: fault.expected(),
                fixture: self.expected,
            });
        }
        if self.injector != fault.injector() {
            return Err(FaultError::InjectorDisagrees {
                fault: self.name.clone(),
                catalogue: fault.injector(),
                fixture: self.injector.clone(),
            });
        }
        Ok(())
    }
}

// ------------------------------------------------------------- the barrier

/// The byte a child writes when it has reached the injection point.
pub const ARMED: u8 = b'A';

/// Raise the barrier a parent is blocked on: one line on the real stdout.
///
/// Written through [`std::io::Stdout`] and not `println!` on purpose. The test
/// harness captures `println!` on the test's own thread, so a captured line never
/// reaches the parent and a barrier built on it would never open - which is the
/// kind of fault test that passes locally and hangs in the gate.
///
/// # Errors
///
/// Returns the operating system's reason when the write or the flush fails.
pub fn raise_barrier() -> std::io::Result<()> {
    let mut out = std::io::stdout();
    std::io::Write::write_all(&mut out, b"armed\n")?;
    std::io::Write::flush(&mut out)
}

/// A child process a test can kill at a point it controls.
///
/// The parent never guesses when the child is ready: it blocks on the child's
/// own write. That is the difference between a deterministic fault test and one
/// that wins a race most of the time.
#[derive(Debug)]
pub struct Child {
    process: std::process::Child,
    stdout: BufReader<std::process::ChildStdout>,
    /// Held so the child's `read` blocks until the parent drops it or kills the
    /// child. Dropping it is the polite end: the child's `read` returns EOF.
    stdin: Option<std::process::ChildStdin>,
}

impl Child {
    /// Spawn `command` with piped standard input and output.
    ///
    /// # Errors
    ///
    /// Returns the operating system's reason when the program cannot be started,
    /// or when its pipes cannot be taken (which cannot happen after a successful
    /// spawn with `Stdio::piped`, and is an error rather than an unwrap).
    pub fn spawn(mut command: Command) -> Result<Self, Box<dyn Error>> {
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        let mut child = command.spawn()?;
        let stdin = child.stdin.take();
        let stdout = child
            .stdout
            .take()
            .ok_or("a child spawned with Stdio::piped has a stdout pipe")?;
        Ok(Self {
            process: child,
            stdout: BufReader::new(stdout),
            stdin,
        })
    }

    /// The child's standard input, while this handle holds it.
    ///
    /// Holding it is the point: the child blocks on a read of this pipe, so the
    /// process stays at the injection point until the parent kills it or drops
    /// the handle. The accessor exists so the field is read, and so a test that
    /// wants to release a child politely can.
    #[must_use]
    pub const fn stdin(&self) -> Option<&std::process::ChildStdin> {
        self.stdin.as_ref()
    }

    /// The child's process id.
    #[must_use]
    pub fn pid(&self) -> u32 {
        self.process.id()
    }

    /// Block until the child has written `bytes`, and consume exactly those.
    ///
    /// A short read means the child died before it was armed, which is an error
    /// naming what it wrote: an empty success here would let the test proceed
    /// against a process that never reached the point the fault is about.
    ///
    /// # Errors
    ///
    /// Returns the read's error, including `UnexpectedEof` for a child that died
    /// before writing the whole token.
    pub fn wait_for(&mut self, bytes: &[u8]) -> Result<(), Box<dyn Error>> {
        let mut seen = vec![0_u8; bytes.len()];
        self.stdout.read_exact(&mut seen)?;
        if seen != bytes {
            return Err(format!(
                "the child wrote {:?} where it was armed to write {:?}",
                String::from_utf8_lossy(&seen),
                String::from_utf8_lossy(bytes)
            )
            .into());
        }
        Ok(())
    }

    /// Block until the child has written the line `token`, and consume it.
    ///
    /// A process that speaks more than the token - the test binary re-executed
    /// as its own child prints the harness's `running 1 test` first - is read
    /// line by line, so the barrier is the token and not the harness's banner.
    /// A child that dies before the token is an error naming the line it stopped
    /// at, never a success.
    ///
    /// # Errors
    ///
    /// Returns the read's error when the pipe fails or closes before the token.
    pub fn wait_for_line(&mut self, token: &str) -> Result<(), Box<dyn Error>> {
        let mut line = String::new();
        loop {
            line.clear();
            if self.stdout.read_line(&mut line)? == 0 {
                return Err(format!(
                    "the child ended before it wrote `{token}`; the last line was {line:?}"
                )
                .into());
            }
            if line.trim_end_matches('\n') == token {
                return Ok(());
            }
        }
    }

    /// Kill the child with `SIGKILL`, the signal a daemon crash test uses.
    ///
    /// # Errors
    ///
    /// Returns the operating system's reason when the signal cannot be sent.
    pub fn kill(&mut self) -> Result<(), Box<dyn Error>> {
        Ok(self.process.kill()?)
    }

    /// Send `SIGTERM` and let the child decide what to do with it.
    ///
    /// `SIGTERM` is sent through `sh`'s builtin because a signal is a syscall and
    /// this crate holds no libc binding: `kill -TERM <pid>` is the same signal
    /// through the one interpreter every host here has.
    ///
    /// # Errors
    ///
    /// Returns the operating system's reason when `sh` cannot be started, and the
    /// shell's own failure when the signal cannot be delivered.
    pub fn terminate(&mut self) -> Result<(), Box<dyn Error>> {
        let pid = self.process.id().to_string();
        let output = Command::new("/bin/sh")
            .args(["-c", "kill -TERM \"$1\"", "sh", &pid])
            .output()?;
        if !output.status.success() {
            return Err(format!(
                "kill -TERM {pid} failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            )
            .into());
        }
        Ok(())
    }

    /// Wait for the child and say how it ended.
    ///
    /// # Errors
    ///
    /// Returns the operating system's reason when the child cannot be reaped.
    pub fn wait(&mut self) -> Result<ChildOutcome, Box<dyn Error>> {
        Ok(ChildOutcome::from(self.process.wait()?))
    }

    /// Whether the child is still running, without waiting for it.
    ///
    /// # Errors
    ///
    /// Returns the operating system's reason when the child cannot be asked.
    pub fn running(&mut self) -> Result<bool, Box<dyn Error>> {
        Ok(self.process.try_wait()?.is_none())
    }
}

impl Drop for Child {
    fn drop(&mut self) {
        // A test that panicked before its kill would otherwise leave the child
        // running for the rest of the suite. The kill is best-effort on purpose:
        // there is no correct answer to "the reaping failed" while unwinding, and
        // raising here would abort the process and hide the first failure.
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

/// How a child process ended.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ChildOutcome {
    /// It exited with this code.
    Exited(i32),
    /// A signal ended it.
    Signalled(i32),
}

impl ChildOutcome {
    /// The signal that ended it, when one did.
    #[must_use]
    pub const fn signal(self) -> Option<i32> {
        match self {
            Self::Signalled(signal) => Some(signal),
            Self::Exited(_) => None,
        }
    }

    /// The exit code, when it exited.
    #[must_use]
    pub const fn code(self) -> Option<i32> {
        match self {
            Self::Exited(code) => Some(code),
            Self::Signalled(_) => None,
        }
    }
}

impl From<std::process::ExitStatus> for ChildOutcome {
    fn from(status: std::process::ExitStatus) -> Self {
        use std::os::unix::process::ExitStatusExt;
        match (status.code(), status.signal()) {
            (Some(code), _) => Self::Exited(code),
            // A process killed by a signal has no exit code on Unix; the signal
            // is the answer, and 0 is not a value it can take.
            (None, Some(signal)) => Self::Signalled(signal),
            (None, None) => Self::Exited(-1),
        }
    }
}

/// `SIGKILL`, the number a test asserts on.
pub const SIGKILL: i32 = 9;

/// `SIGTERM`, the number an addon that traps signals is sent first.
pub const SIGTERM: i32 = 15;

// -------------------------------------------------------------- the holder

/// Why an exclusive holder could not be taken.
#[derive(Debug)]
pub enum LockError {
    /// Another holder has it. This is the "second daemon fails fast" answer.
    Busy {
        /// The path that is held.
        path: PathBuf,
    },
    /// The operating system refused the open or the lock.
    Io {
        /// The path that was tried.
        path: PathBuf,
        /// The operating system's reason.
        source: std::io::Error,
    },
}

impl std::fmt::Display for LockError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Busy { path } => write!(
                formatter,
                "{} is held by another process; a second daemon must fail fast rather than wait",
                path.display()
            ),
            Self::Io { path, source } => {
                write!(formatter, "cannot lock {}: {source}", path.display())
            }
        }
    }
}

impl Error for LockError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Busy { .. } => None,
        }
    }
}

/// One process's exclusive claim on a file, released when it is dropped.
///
/// The same `flock` the daemon takes on a session's run lock: the kernel drops
/// it when the holder dies, however it dies, which is why a crash test can
/// assert that the *next* holder acquires it. An advisory lock in a file is the
/// only mechanism that survives `SIGKILL` and needs no cooperating child.
#[derive(Debug)]
pub struct Exclusive {
    file: File,
}

impl Exclusive {
    /// Take the claim, or say who has it.
    ///
    /// # Errors
    ///
    /// Returns [`LockError::Busy`] when another holder has the file, and
    /// [`LockError::Io`] when the file cannot be opened or the lock cannot be
    /// asked for.
    pub fn acquire(path: &Path) -> Result<Self, LockError> {
        let file = File::options()
            .create(true)
            .write(true)
            .truncate(false)
            .open(path)
            .map_err(|source| LockError::Io {
                path: path.to_path_buf(),
                source,
            })?;
        match file.try_lock() {
            Ok(()) => Ok(Self { file }),
            Err(std::fs::TryLockError::WouldBlock) => Err(LockError::Busy {
                path: path.to_path_buf(),
            }),
            Err(std::fs::TryLockError::Error(source)) => Err(LockError::Io {
                path: path.to_path_buf(),
                source,
            }),
        }
    }

    /// The descriptor that holds the claim.
    #[must_use]
    pub const fn file(&self) -> &File {
        &self.file
    }
}

// The claim is the open file description: closing it releases the lock, so the
// explicit unlock would be a second chance to get it wrong.
impl Drop for Exclusive {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

/// One process's shared claim on a file: a reader, not a writer.
///
/// Two clients attach to one session, so a session's lock is shared while the
/// daemon that owns the session holds it exclusively. The distinction is the
/// whole of "two clients on one session" versus "two daemons on one database":
/// the first is allowed and the second is refused, and both are the same
/// mechanism.
#[derive(Debug)]
pub struct Shared {
    file: File,
}

impl Shared {
    /// Take the shared claim, or say a writer has it.
    ///
    /// # Errors
    ///
    /// Returns [`LockError::Busy`] when an exclusive holder has the file, and
    /// [`LockError::Io`] when the file cannot be opened or the lock cannot be
    /// asked for.
    pub fn acquire(path: &Path) -> Result<Self, LockError> {
        let file = File::options()
            .create(true)
            .write(true)
            .truncate(false)
            .open(path)
            .map_err(|source| LockError::Io {
                path: path.to_path_buf(),
                source,
            })?;
        match file.try_lock_shared() {
            Ok(()) => Ok(Self { file }),
            Err(std::fs::TryLockError::WouldBlock) => Err(LockError::Busy {
                path: path.to_path_buf(),
            }),
            Err(std::fs::TryLockError::Error(source)) => Err(LockError::Io {
                path: path.to_path_buf(),
                source,
            }),
        }
    }

    /// The descriptor that holds the claim.
    #[must_use]
    pub const fn file(&self) -> &File {
        &self.file
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ARMED, Child, ChildOutcome, Exclusive, Expected, FIXTURES, Fault, FaultError, Fixture,
        LockError, SIGKILL, SIGTERM, Shared, fixture_root,
    };
    use crate::replen_testkit::TempDir;
    use crate::replen_testkit::executable;
    use std::error::Error;
    use std::io::Read;

    type Fallible = Result<(), Box<dyn Error>>;

    /// The directory names under the corpus root, sorted.
    fn corpus() -> Result<Vec<String>, Box<dyn Error>> {
        let mut names = Vec::new();
        for entry in std::fs::read_dir(fixture_root())? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                names.push(entry.file_name().to_string_lossy().into_owned());
            }
        }
        names.sort();
        Ok(names)
    }

    #[test]
    fn the_corpus_is_exactly_the_eleven_named_faults() -> Fallible {
        let mut expected: Vec<String> = FIXTURES.iter().map(|name| (*name).to_owned()).collect();
        expected.sort();
        assert_eq!(
            corpus()?,
            expected,
            "fixtures/faults must hold exactly one directory per named fault"
        );

        let catalogue: Vec<&str> = Fault::ALL.iter().map(|fault| fault.label()).collect();
        assert_eq!(
            catalogue, FIXTURES,
            "the catalogue and the corpus contract disagree"
        );
        Ok(())
    }

    #[test]
    fn every_fixture_names_its_directory_and_its_outcome() -> Fallible {
        for fault in Fault::ALL {
            let fixture = Fixture::load(*fault)?;
            fixture.check(*fault)?;
            assert!(
                !fixture.witness.trim().is_empty(),
                "{} names no witness, so its test could pass without the fault",
                fault.label()
            );
            assert!(
                !fixture.recovery.trim().is_empty(),
                "{} names no recovery, so its test asserts nothing after the fault",
                fault.label()
            );
            // Resolved, not merely non-empty: the first corpus named
            // `faults::Child::kill_at_barrier`, which has never existed, and a
            // non-empty check would have kept it. The catalogue is the set of
            // real injectors, so a name outside it is refused.
            assert_eq!(
                fixture.injector,
                fault.injector(),
                "{} names an injector the catalogue does not hold",
                fault.label()
            );
            assert!(
                fault.injector().starts_with("faults"),
                "an injector name is a path into this crate: {}",
                fault.injector()
            );
        }
        Ok(())
    }

    #[test]
    fn an_injector_name_the_catalogue_does_not_hold_is_refused() -> Fallible {
        // The control for the check above, on the name the first corpus actually
        // carried: a fixture naming a function that does not exist must be
        // refused, or the field is decoration.
        let mut fixture = Fixture::load(Fault::DaemonKilledMidTurn)?;
        fixture.injector = String::from("faults::Child::kill_at_barrier");
        let error = fixture.check(Fault::DaemonKilledMidTurn).err();
        let message = error
            .ok_or("an injector that does not exist must be refused")?
            .to_string();
        assert!(
            message.contains("faults::Child::kill_at_barrier") && message.contains("faults::Child"),
            "the refusal names both the fixture's injector and the catalogue's: {message}"
        );
        Ok(())
    }

    #[test]
    fn the_four_outcomes_the_item_allows_are_all_used() -> Fallible {
        let mut used = std::collections::BTreeSet::new();
        for fault in Fault::ALL {
            used.insert(fault.expected());
        }
        let used: Vec<Expected> = used.into_iter().collect();
        assert_eq!(
            used,
            Expected::ALL.to_vec(),
            "the item allows a notice, a resume, a retry and a clean stop; a corpus that \
             never asks for one of them is not the corpus the item describes"
        );
        Ok(())
    }

    #[test]
    fn an_unknown_fault_is_refused_and_not_invented() {
        let error = Fault::from_label("no-such-fault").err();
        assert!(
            matches!(error, Some(FaultError::UnknownFault { .. })),
            "an unknown fault must be refused, got {error:?}"
        );
    }

    #[test]
    fn a_fixture_that_disagrees_with_the_catalogue_is_refused() -> Fallible {
        // The check is exercised against a fixture whose data was changed under
        // it, because a corpus check that only ever sees agreeing data has never
        // refused anything.
        let mut fixture = Fixture::load(Fault::MergeConflict)?;
        fixture.expected = Expected::Notice;
        let error = fixture.check(Fault::MergeConflict).err();
        assert!(
            matches!(error, Some(FaultError::OutcomeDisagrees { .. })),
            "a fixture whose outcome drifted must be refused, got {error:?}"
        );

        let mut misnamed = Fixture::load(Fault::MergeConflict)?;
        misnamed.name = String::from("somewhere-else");
        let error = misnamed.check(Fault::MergeConflict).err();
        assert!(
            matches!(error, Some(FaultError::Misnamed { .. })),
            "a fixture in the wrong directory must be refused, got {error:?}"
        );
        Ok(())
    }

    /// A script that is armed, holds a lock, and waits for its parent.
    ///
    /// The lock is taken by this test binary rather than by `flock(1)`, because
    /// the property under test is the kernel's: the claim dies with the process.
    const LOCK_CHILD: &str = "replen_testkit::faults::tests::lock_child_entry";

    /// The environment variable that points the child at its lock file.
    const LOCK_ENV: &str = "REPLEN_FAULT_LOCK_CHILD";

    /// The child half of [`a_killed_child_releases_the_lock`]. Ignored, so a
    /// normal run never executes it.
    #[test]
    #[ignore = "spawned by a_killed_child_releases_the_lock"]
    fn lock_child_entry() -> Fallible {
        let path = std::env::var_os(LOCK_ENV)
            .ok_or("lock_child_entry is only run by a_killed_child_releases_the_lock")?;
        let holder = Exclusive::acquire(std::path::Path::new(&path))?;
        // Written to the real stdout, not through `println!`: the harness
        // captures `println!` on this thread and the parent would never see it.
        super::raise_barrier()?;
        // Hold the claim until the parent kills us or closes the pipe.
        let mut sink = Vec::new();
        let _ = std::io::stdin().read_to_end(&mut sink)?;
        drop(holder);
        Ok(())
    }

    #[test]
    fn a_killed_child_releases_the_lock() -> Fallible {
        let directory = TempDir::new("fault-lock")?;
        let lock = directory.join("run.lock");

        // The parent holds nothing: this asserts the lock is free before the
        // child takes it, so the release after the kill is not confused with a
        // lock that was never taken.
        drop(Exclusive::acquire(&lock)?);

        let mut child = Child::spawn({
            let mut command = std::process::Command::new(std::env::current_exe()?);
            command
                .args(["--ignored", "--exact", LOCK_CHILD])
                .env(LOCK_ENV, &lock);
            command
        })?;
        child.wait_for_line("armed")?;

        // The child holds it now. A second holder fails fast rather than waiting
        // for the first: this is the "two daemons on one database" answer.
        let refused = Exclusive::acquire(&lock).err();
        assert!(
            matches!(refused, Some(LockError::Busy { .. })),
            "a second holder must be refused, got {refused:?}"
        );

        child.kill()?;
        let outcome = child.wait()?;
        assert_eq!(
            outcome,
            ChildOutcome::Signalled(SIGKILL),
            "the child must die of the signal the test sent, not exit on its own"
        );

        // The kernel released the claim with the process. This is the recovery
        // the daemon's restart path depends on.
        let recovered = Exclusive::acquire(&lock)?;
        assert!(recovered.file().metadata()?.is_file());
        Ok(())
    }

    #[test]
    fn an_addon_that_handles_term_is_still_alive_and_is_killed() -> Fallible {
        let directory = TempDir::new("fault-trap")?;
        let fixture = Fixture::load(Fault::AddonTrap)?;
        let script = fixture.file(fixture.script.as_ref())?;
        let installed = executable::install(
            directory.path(),
            "trap.sh",
            &std::fs::read_to_string(&script)?,
        )?;

        let mut child = Child::spawn({
            let mut command = std::process::Command::new(&installed);
            command.env("LC_ALL", "C");
            command
        })?;

        // Armed means the handler is installed and the read is next.
        child.wait_for(b"armed")?;

        child.terminate()?;
        // The handler's own byte: it ran, so the signal was delivered, and the
        // process was alive to run it.
        child.wait_for(b"T")?;
        assert!(
            child.running()?,
            "a trapped TERM must not end the process, which is why the addon trap is a fault"
        );

        // Escalation is the clean stop: the signal is the outcome, and an exit
        // code would be the wrong answer.
        child.kill()?;
        let outcome = child.wait()?;
        assert_eq!(
            outcome,
            ChildOutcome::Signalled(SIGKILL),
            "the escalation to SIGKILL must be what ends it"
        );
        assert_eq!(outcome.signal(), Some(SIGKILL));
        assert_eq!(outcome.code(), None);
        Ok(())
    }

    #[test]
    fn a_barrier_child_that_dies_unarmed_is_an_error_not_an_empty_success() -> Fallible {
        // The control for the barrier: a child that exits before it is armed must
        // fail the wait, because a wait that succeeds on a dead child would let
        // every kill test above race.
        let directory = TempDir::new("fault-unarmed")?;
        let script = executable::install(directory.path(), "exit.sh", "#!/bin/sh\nexit 0\n")?;
        let mut child = Child::spawn(std::process::Command::new(&script))?;
        let error = child.wait_for(b"armed").err();
        assert!(
            error.is_some(),
            "a child that never armed must not satisfy the barrier"
        );
        assert_eq!(child.wait()?, ChildOutcome::Exited(0));

        // The line form of the same barrier, on the same dead child. Both are
        // asserted because the kill tests use the line form and this control
        // would otherwise guard only the byte form.
        let mut dead = Child::spawn(std::process::Command::new(&script))?;
        let error = dead.wait_for_line("armed").err();
        assert!(
            error.is_some(),
            "a closed pipe must fail the line barrier, not report it armed"
        );
        Ok(())
    }

    #[test]
    fn sigterm_is_the_number_the_shell_delivers() -> Fallible {
        // The constants are the test's contract with `sh`; if either moved, the
        // addon test would be asserting on a signal it never sent.
        let directory = TempDir::new("fault-signals")?;
        let script = executable::install(
            directory.path(),
            "term.sh",
            "#!/bin/sh\ntrap '/bin/echo -n T' TERM\n/bin/echo -n armed\n\
             while :; do read line || true; done\n",
        )?;
        let mut child = Child::spawn(std::process::Command::new(&script))?;
        child.wait_for(b"armed")?;
        child.terminate()?;
        child.wait_for(b"T")?;
        child.kill()?;
        assert_eq!(child.wait()?.signal(), Some(SIGKILL));
        assert_eq!((SIGTERM, SIGKILL), (15, 9));
        assert_eq!(ARMED, b'A');
        Ok(())
    }

    // ------------------------------------------------------- the three races
    //
    // Each of these proves the *primitive* a race is settled with, not the
    // production policy above it. The policy has its own tests and they are the
    // ones a reviewer should read beside these:
    // `crates/replen-scheduler/tests/schedule.rs` serializes two items whose impact
    // sets intersect, `crates/replen-cli/tests/run.rs` refuses a second live run of
    // one session, and `crates/replen-daemon/src/turn.rs` releases the run lock of
    // a crashed writer. What is proved here is that the primitive underneath
    // them refuses *now* rather than after a timeout - which is what "fails
    // fast" means and what a shared host cannot measure by wall clock.

    #[test]
    fn two_agents_on_one_item_the_second_is_refused() -> Fallible {
        let directory = TempDir::new("fault-two-agents")?;
        let claim = directory.join("item.lock");

        let first = Exclusive::acquire(&claim)?;
        assert!(first.file().metadata()?.is_file());

        // The second agent is refused *now*: `try_lock` cannot block, so "fails
        // fast" is a property of the call and not of a timeout a test would have
        // to measure on a shared host.
        let refused = Exclusive::acquire(&claim).err();
        assert!(
            matches!(refused, Some(LockError::Busy { .. })),
            "the second agent must be refused, got {refused:?}"
        );

        // The recovery: the first agent finishes, and the second then takes the
        // item. An item nobody can pick up after a normal exit is a deadlock.
        drop(first);
        let second = Exclusive::acquire(&claim)?;
        assert!(second.file().metadata()?.is_file());
        Ok(())
    }

    #[test]
    fn two_clients_on_one_session_both_attach_while_the_writer_is_refused() -> Fallible {
        let directory = TempDir::new("fault-two-clients")?;
        let claim = directory.join("session.lock");

        // Two clients attach to one session: a shared claim, taken twice.
        let first = Shared::acquire(&claim)?;
        let second = Shared::acquire(&claim)?;
        assert_eq!(
            first.file().metadata()?.len(),
            second.file().metadata()?.len()
        );

        // The daemon that owns the session writes: it needs the exclusive claim,
        // and two readers are why it cannot have it. The refusal is typed, and
        // it is what stops a second daemon from appending to a log another
        // process is folding.
        let refused = Exclusive::acquire(&claim).err();
        assert!(
            matches!(refused, Some(LockError::Busy { .. })),
            "a writer must be refused while readers hold the session, got {refused:?}"
        );

        // The recovery: the clients detach, and the writer takes the session.
        drop(first);
        drop(second);
        let writer = Exclusive::acquire(&claim)?;
        assert!(writer.file().metadata()?.is_file());
        Ok(())
    }

    #[test]
    fn two_daemons_on_one_database_the_second_fails_fast() -> Fallible {
        let directory = TempDir::new("fault-two-daemons")?;
        let database = directory.join("workspace.lock");

        let owner = Exclusive::acquire(&database)?;
        // The witness: the database really is claimed by a live holder, so the
        // refusal below is not a lock nobody took.
        assert!(owner.file().metadata()?.is_file());

        let refused = Exclusive::acquire(&database).err();
        assert!(
            matches!(refused, Some(LockError::Busy { .. })),
            "the second daemon must fail fast, got {refused:?}"
        );

        // The recovery: the owner stops, and the next daemon starts on the same
        // database. A workspace that a crashed daemon bricks is the fault this
        // whole item is about.
        drop(owner);
        let next = Exclusive::acquire(&database)?;
        assert!(next.file().metadata()?.is_file());
        Ok(())
    }

    #[test]
    fn a_reader_is_refused_while_a_writer_holds_the_database() -> Fallible {
        // The control for the shared claim: the same call succeeds when no
        // writer holds the file, and is refused when one does. Without this, the
        // two-clients test above would pass for a `try_lock_shared` that always
        // succeeded.
        let directory = TempDir::new("fault-shared-control")?;
        let claim = directory.join("control.lock");
        let writer = Exclusive::acquire(&claim)?;
        let refused = Shared::acquire(&claim).err();
        assert!(
            matches!(refused, Some(LockError::Busy { .. })),
            "a reader must be refused while a writer holds the file, got {refused:?}"
        );
        drop(writer);
        let reader = Shared::acquire(&claim)?;
        assert!(reader.file().metadata()?.is_file());
        Ok(())
    }
}
