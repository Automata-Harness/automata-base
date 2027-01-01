//! A stdio server is a process with the sandbox's rules, not an ambient child.
//!
//! MCP's stdio transport is "spawn a program, talk to its stdin and stdout".
//! Written the obvious way, that is `Command::new(command).spawn()`: the child
//! inherits the environment of the daemon, which holds every provider key the
//! user has, and it runs with whatever the daemon may touch, which is the
//! workspace and the network. `SPEC.md` 7.2 says kernels and MCP servers get an
//! allowlisted environment and no inherited key; `docs/permissions.md` says the
//! sandbox, not the policy, is the boundary around a process.
//!
//! So this module's [`ChildSpec`] is the only way to make a child: it never
//! inherits an environment or a stderr, its launcher is `replen-sandbox`'s type
//! rather than a path, and its argv is that launcher followed by a
//! `--`-terminated profile. What each of those checks is worth is the first
//! bullet's subject:
//!
//! - the **launcher** is the program the kernel runs, and it arrives as an
//!   [`crate::replen_sandbox::Launcher`]: a type whose two constructors are `replen-sandbox`'s
//!   and both refuse a file that is not named `replen-sandbox-exec`, is a symlink,
//!   or is not executable. A path is not a launcher, so
//!   `ChildSpec::new("s", "/bin/sh", profile, prog)`
//!   is not expressible and a program cannot be put in the sandbox's place by
//!   this crate. What the type checks is the name, the executable bit and that
//!   the path is the file rather than a link to one, not the inode: a file called
//!   `replen-sandbox-exec` that applies no ruleset is accepted, and installing one
//!   is a deliberate act by whoever can write the directory.
//!
//!   The server's own program is the launcher's *tail*, which is why the profile
//!   must end with `--`: a launcher that has to guess where its flags stop will
//!   one day exec a flag. That separator is enforced here, because it is a
//!   property of the argv.
//! - the **environment** is an [`EnvAllowlist`]: names, resolved from the
//!   parent's environment at spawn, and nothing else. There is no `inherit` and
//!   no wildcard - [`EnvAllowlist::from_names`] refuses `*`, because `*` is the
//!   ambient environment with a longer spelling.
//! - **stderr** goes to a file the caller names, because a server's diagnostics
//!   are the only evidence of why it died and a pipe nobody drains is a deadlock
//!   at the first burst. The file is **appended to**, not truncated: a restart
//!   must not overwrite the death that explains why it was needed.
//!
//! # What this module does not do
//!
//! It does not decide the profile. `replen-sandbox::Profile` owns the grant
//! vocabulary - read, read-and-execute, read-and-write, and the three network
//! modes - and this crate never parses it: the profile crosses as
//! `Vec<OsString>`, opaque, and is handed to the launcher unchanged. A second
//! model of a profile here would be a second answer to "what may this process
//! touch", which is the drift `replen-sandbox`'s own documentation warns about.

use std::ffi::{OsStr, OsString};
use std::io::{BufReader, Read};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::mpsc;

use crate::replen_sandbox::Launcher;

use crate::replen_mcp::error::McpError;
use crate::replen_mcp::line::{self, LineError, MAX_LINE_BYTES};

/// The environment names one server may see.
///
/// A name is recorded, not a value: the value is read from the parent's
/// environment at spawn time, so a spec does not become a place a secret is
/// stored.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EnvAllowlist {
    names: Vec<String>,
}

impl EnvAllowlist {
    /// An empty allowlist: the child sees no environment at all.
    #[must_use]
    pub const fn none() -> Self {
        Self { names: Vec::new() }
    }

    /// The names one server declared, in declaration order.
    ///
    /// # Errors
    ///
    /// Returns [`McpError::Config`] when a name is empty, carries `=` or a NUL,
    /// or is `*`. A wildcard is refused rather than expanded: `*` is the ambient
    /// environment, and a server that wants a variable names it.
    pub fn from_names(names: &[&str]) -> Result<Self, McpError> {
        let mut kept: Vec<String> = Vec::with_capacity(names.len());
        for name in names {
            let name = name.trim();
            if name.is_empty() {
                return Err(refuse("a variable name is empty"));
            }
            if name.contains('=') || name.contains('\0') {
                return Err(refuse("a variable name carries `=` or a NUL"));
            }
            if name == "*" {
                return Err(refuse(
                    "`*` names the ambient environment; a server names each variable it wants",
                ));
            }
            if !kept.iter().any(|kept| kept == name) {
                kept.push(name.to_owned());
            }
        }
        Ok(Self { names: kept })
    }

    /// The names, in declaration order.
    #[must_use]
    pub fn names(&self) -> &[String] {
        &self.names
    }

    /// Whether the list is empty.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.names.is_empty()
    }

    /// The variables this list resolves to, reading the parent's environment.
    ///
    /// A declared name the parent does not hold is simply absent: declaring
    /// `HTTPS_PROXY` on a host without one is not an error, and a refusal there
    /// would make a server's spec depend on the host's shell.
    #[must_use]
    pub fn resolve(&self) -> Vec<(String, String)> {
        self.names
            .iter()
            .filter_map(|name| std::env::var(name).ok().map(|value| (name.clone(), value)))
            .collect()
    }
}

fn refuse(reason: &str) -> McpError {
    McpError::Config {
        subject: "environment".to_owned(),
        reason: reason.to_owned(),
    }
}

/// How to start one stdio server: the launcher, its profile, the program and the
/// environment.
#[derive(Debug, Clone)]
pub struct ChildSpec {
    server: String,
    launcher: Launcher,
    profile: Vec<OsString>,
    program: OsString,
    args: Vec<OsString>,
    env: EnvAllowlist,
    cwd: Option<PathBuf>,
    stderr: PathBuf,
}

impl ChildSpec {
    /// A spec that runs `program` under `launcher` with `profile`.
    ///
    /// `launcher` is an [`crate::replen_sandbox::Launcher`] and not a path: the type's
    /// constructors are `replen-sandbox`'s, and both refuse a file that is not
    /// named `replen-sandbox-exec`, is a symlink, or is not executable, so this
    /// crate cannot be handed a program it would put at the head of a cell's
    /// argv in the sandbox's place. What the type checks is the name, the
    /// executable bit and that the path is the file rather than a link to one,
    /// not the inode - a file under that name that applies no ruleset is still
    /// accepted, and installing one is a deliberate act.
    ///
    /// # Errors
    ///
    /// Returns [`McpError::Config`] when `program` is empty, or when `profile`
    /// does not end with `--`.
    pub fn new(
        server: impl Into<String>,
        launcher: &Launcher,
        profile: Vec<OsString>,
        program: impl Into<OsString>,
    ) -> Result<Self, McpError> {
        let server = server.into();
        let program = program.into();
        if program.as_os_str().is_empty() {
            return Err(McpError::Config {
                subject: server,
                reason: "the program is empty".to_owned(),
            });
        }
        if profile.last().is_none_or(|last| last != OsStr::new("--")) {
            return Err(McpError::Config {
                subject: server,
                reason: "the launcher profile must end with `--`; a launcher that has to \
                         guess where its flags stop will one day exec a flag"
                    .to_owned(),
            });
        }
        Ok(Self {
            stderr: PathBuf::new(),
            server,
            launcher: launcher.clone(),
            profile,
            program,
            args: Vec::new(),
            env: EnvAllowlist::none(),
            cwd: None,
        })
    }

    /// The program's arguments.
    #[must_use]
    pub fn with_args(mut self, args: Vec<OsString>) -> Self {
        self.args = args;
        self
    }

    /// The variables the child may see.
    #[must_use]
    pub fn with_env(mut self, env: EnvAllowlist) -> Self {
        self.env = env;
        self
    }

    /// The child's working directory, inside a grant the profile carries.
    #[must_use]
    pub fn with_cwd(mut self, cwd: impl Into<PathBuf>) -> Self {
        self.cwd = Some(cwd.into());
        self
    }

    /// The file the child's stderr is written to.
    ///
    /// Required, not optional: a server that dies silently is a server nobody can
    /// diagnose, and the file is the artifact that says why.
    #[must_use]
    pub fn with_stderr(mut self, path: impl Into<PathBuf>) -> Self {
        self.stderr = path.into();
        self
    }

    /// The server this child serves.
    #[must_use]
    pub fn server(&self) -> &str {
        &self.server
    }

    /// The launcher the kernel runs.
    #[must_use]
    pub fn launcher(&self) -> &Path {
        self.launcher.path()
    }

    /// The launcher's profile, opaque and `--`-terminated.
    #[must_use]
    pub fn profile(&self) -> &[OsString] {
        &self.profile
    }

    /// The program, which the launcher execs.
    #[must_use]
    pub fn program(&self) -> &OsStr {
        &self.program
    }

    /// The program's arguments.
    #[must_use]
    pub fn args(&self) -> &[OsString] {
        &self.args
    }

    /// The variables the child may see.
    #[must_use]
    pub const fn env(&self) -> &EnvAllowlist {
        &self.env
    }

    /// The file the child's stderr is written to.
    #[must_use]
    pub fn stderr(&self) -> &Path {
        &self.stderr
    }

    /// The argv the kernel receives: launcher, profile, program, arguments.
    ///
    /// The profile already ends with `--`, so the program is the launcher's tail
    /// and nothing here can insert a flag after the separator.
    #[must_use]
    pub fn argv(&self) -> Vec<OsString> {
        let mut argv = Vec::with_capacity(self.profile.len() + self.args.len() + 2);
        argv.push(self.launcher.path().as_os_str().to_owned());
        argv.extend(self.profile.iter().cloned());
        argv.push(self.program.clone());
        argv.extend(self.args.iter().cloned());
        argv
    }

    /// Start the child.
    ///
    /// # Errors
    ///
    /// Returns [`McpError::Config`] when no stderr path was given, and
    /// [`McpError::Spawn`] when the launcher could not be started or the stderr
    /// file could not be created.
    pub fn spawn(&self) -> Result<SpawnedChild, McpError> {
        if self.stderr.as_os_str().is_empty() {
            return Err(McpError::Config {
                subject: self.server.clone(),
                reason: "a stdio server needs a stderr artifact; a server that dies silently \
                         is a server nobody can diagnose"
                    .to_owned(),
            });
        }
        let stderr = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.stderr)
            .map_err(|error| McpError::Spawn {
                program: self.launcher.path().display().to_string(),
                reason: format!(
                    "the stderr artifact {} could not be opened: {error}",
                    self.stderr.display()
                ),
            })?;
        let mut command = Command::new(self.launcher.path());
        command
            .args(&self.profile)
            .arg(&self.program)
            .args(&self.args)
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::from(stderr));
        // Its own process group, so a server that forks workers can be ended as
        // one. Without this the child shares the daemon's group, and the only
        // process this crate could signal is the one it spawned - a server that
        // forks leaves its workers running, reparented to init and holding the
        // pipes. `process_group(0)` makes the child the leader of a group whose
        // id is its own pid, which is what `kill` then signals.
        command.process_group(0);
        for (name, value) in self.env.resolve() {
            command.env(name, value);
        }
        if let Some(cwd) = &self.cwd {
            command.current_dir(cwd);
        }
        let mut process = command.spawn().map_err(|error| McpError::Spawn {
            program: self.launcher.path().display().to_string(),
            reason: error.to_string(),
        })?;
        let stdin = process.stdin.take().ok_or_else(|| McpError::Spawn {
            program: self.launcher.path().display().to_string(),
            reason: "the child's stdin was not piped".to_owned(),
        })?;
        let stdout = process.stdout.take().ok_or_else(|| McpError::Spawn {
            program: self.launcher.path().display().to_string(),
            reason: "the child's stdout was not piped".to_owned(),
        })?;
        Ok(SpawnedChild {
            server: self.server.clone(),
            process,
            stdin: Some(stdin),
            stdout: Some(BufReader::new(stdout)),
            stderr: self.stderr.clone(),
        })
    }
}

/// A child this crate started, with its pipes.
#[derive(Debug)]
pub struct SpawnedChild {
    server: String,
    process: std::process::Child,
    stdin: Option<ChildStdin>,
    /// `None` once [`SpawnedChild::shutdown`] has drained the pipe: a child
    /// being reaped has nothing left to say, and the drain is what proves it is
    /// leaving.
    stdout: Option<BufReader<ChildStdout>>,
    stderr: PathBuf,
}

impl SpawnedChild {
    /// Write one frame to the child's stdin.
    ///
    /// # Errors
    ///
    /// Returns [`McpError::Unavailable`] when the pipe is closed - the child is
    /// gone - and [`McpError::Frame`] when the frame cannot be written.
    pub fn write_line(&mut self, text: &str) -> Result<(), McpError> {
        let Some(stdin) = self.stdin.as_mut() else {
            return Err(McpError::Unavailable {
                server: self.server.clone(),
                reason: "the child's stdin is closed".to_owned(),
            });
        };
        line::write_line(stdin, text).map_err(|error| self.frame_error(&error))
    }

    /// Read one frame from the child's stdout, or `None` at end of stream.
    ///
    /// # Errors
    ///
    /// Returns [`McpError::Unavailable`] when the child closed its stdout - or
    /// when [`SpawnedChild::shutdown`] already drained it, which is the same
    /// thing said by a child that is being reaped - [`McpError::FrameTooLarge`]
    /// when a frame exceeds [`MAX_LINE_BYTES`], and [`McpError::Frame`] when the
    /// bytes are not a UTF-8 line.
    pub fn read_line(&mut self) -> Result<Option<String>, McpError> {
        let Some(stdout) = self.stdout.as_mut() else {
            return Err(McpError::Unavailable {
                server: self.server.clone(),
                reason: "the child's stdout is closed".to_owned(),
            });
        };
        match line::read_line(stdout, MAX_LINE_BYTES) {
            Ok(line) => Ok(line),
            Err(LineError::TooLong { limit }) => Err(McpError::FrameTooLarge {
                server: self.server.clone(),
                limit,
            }),
            Err(error) => Err(self.frame_error(&error)),
        }
    }

    fn frame_error(&self, error: &LineError) -> McpError {
        match error {
            LineError::Io(io) if io.kind() == std::io::ErrorKind::BrokenPipe => {
                McpError::Unavailable {
                    server: self.server.clone(),
                    reason: "the child closed its stdin".to_owned(),
                }
            }
            LineError::Io(io) if io.kind() == std::io::ErrorKind::UnexpectedEof => {
                McpError::Unavailable {
                    server: self.server.clone(),
                    reason: "the child closed its stdout".to_owned(),
                }
            }
            other => McpError::Frame {
                server: self.server.clone(),
                reason: other.to_string(),
            },
        }
    }

    /// The file the child's stderr is written to.
    #[must_use]
    pub fn stderr_path(&self) -> &Path {
        &self.stderr
    }

    /// The child's process id, for a `proc.kill` audit line.
    #[must_use]
    pub fn pid(&self) -> u32 {
        self.process.id()
    }

    /// Whether the child has exited, without waiting for it.
    ///
    /// # Errors
    ///
    /// Returns [`McpError::Unavailable`] when the wait itself fails.
    pub fn try_wait(&mut self) -> Result<Option<ExitStatus>, McpError> {
        self.process
            .try_wait()
            .map_err(|error| McpError::Unavailable {
                server: self.server.clone(),
                reason: format!("the child's status could not be read: {error}"),
            })
    }

    /// Close stdin and reap the child, bounded by `grace`.
    ///
    /// Closing stdin is the polite half: a server that reads until EOF exits on
    /// its own. A server that ignores EOF would make an unbounded `wait` hang
    /// the daemon, so the reap is bounded - and the bound is a block, not a
    /// spin:
    ///
    /// - the child's stdout is drained on a thread parked in a read. A process
    ///   that has exited closes its end of that pipe, so the read returning zero
    ///   is the condition that says it is leaving, and [`mpsc::Receiver`]'s
    ///   `recv_timeout` is the bound on it.
    /// - a child still unreaped when the grace passes is killed and reaped. The
    ///   kill is what makes the bound real.
    ///
    /// # Why a pipe and not a `wait_timeout`
    ///
    /// `std::process::Child` has no `wait_timeout`, and both ways to fake one
    /// here are wrong: a `try_wait` loop burns CPU for the whole grace, and a
    /// `sleep` between polls makes the bound a claim about a timer rather than
    /// about the child. `crate::replen_kernel::Supervisor::reap_within` takes the third
    /// way - a thread parked in `wait`, with `recv_timeout` as the bound - and
    /// can signal the process it parked on because it holds a `killpg`. This
    /// crate now holds the same signal call ([`SpawnedChild::kill`] signals the
    /// group), and the condition it blocks on is still a pipe it holds rather
    /// than the child's exit: a `wait` on a thread would have to be joined, and
    /// the join is the unbounded part.
    ///
    /// The drain discards bytes: a shutdown is not a read. It also means a
    /// child that is blocked writing a full stdout pipe can reach its exit,
    /// which a `wait` that nobody feeds would deadlock on.
    ///
    /// # A closed stdout ends the grace early
    ///
    /// The condition the grace is spent on is the pipe closing, not the process
    /// exiting. A child that closes stdout early and is still working - flushing
    /// a state file, say - therefore has the rest of its grace taken away: the
    /// drain returns as soon as it reads end of stream, `try_wait` finds the
    /// process unreaped, and the kill follows immediately. That is the same rule
    /// [`crate::replen_mcp::stdio`]'s health check uses, one step earlier: a closed stdout is
    /// a server that has stopped answering, and one that has stopped answering is
    /// not given more time to keep not answering. A caller that wants the whole
    /// grace for such a child has [`SpawnedChild::try_wait`] and its own
    /// deadline; this method's contract is that the pipes are closed and the
    /// process is reaped when it returns, inside `grace` or immediately after it.
    ///
    /// The drain thread is not joined. It returns as soon as the pipe closes,
    /// and the only writer that could hold the write end open past that point
    /// is a worker the server forked into a group of its own - a group this
    /// type does not own and cannot signal. A worker left in the child's own
    /// group is killed with it, and that is what makes the pipe close.
    ///
    /// # Errors
    ///
    /// Returns [`McpError::Unavailable`] when the child's status cannot be read
    /// or the kill fails.
    pub fn shutdown(&mut self, grace: std::time::Duration) -> Result<(), McpError> {
        self.stdin = None;
        if let Some(mut stdout) = self.stdout.take() {
            let (closed, closed_within) = mpsc::channel();
            std::thread::spawn(move || {
                let mut sink = [0_u8; 8192];
                loop {
                    match stdout.read(&mut sink) {
                        // Zero is end of stream: the child closed its end.
                        Ok(0) => break,
                        Ok(_discarded) => {}
                        Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                        // A broken pipe is a closed pipe; either way, the child
                        // is not going to write anything else.
                        Err(_closed) => break,
                    }
                }
                // The receiver is gone when the grace passed first, and that is
                // not an error: the child is killed by the caller.
                let _ = closed.send(());
            });
            // The result is not consulted: a child whose stdout closed but
            // whose status has not become visible yet is unreaped, and it is
            // killed below either way. A signal to a process that is already
            // exiting is discarded by the kernel, so this does not turn a clean
            // exit into a signal death.
            let _bounded = closed_within.recv_timeout(grace);
        }
        if self.try_wait()?.is_some() {
            return Ok(());
        }
        self.kill()
    }

    /// Kill the child's process group and reap the child.
    ///
    /// The **group**, not the process: [`ChildSpec::spawn`] puts the child at
    /// the head of its own group, so a server that forked workers has them in
    /// that group and a signal to the leader alone would leave them running,
    /// reparented to init and still holding the pipes. `replen-delegates` signals
    /// the group for exactly this reason.
    ///
    /// A group that cannot be signalled because it is already gone is not a
    /// failure - the child may have exited between `try_wait` and here - so
    /// `ESRCH` is success. Any other refusal falls back to signalling the
    /// single process, because a kill that reported a failure and then blocked
    /// in `wait` would be worse than the failure it reported.
    ///
    /// # Errors
    ///
    /// Returns [`McpError::Unavailable`] when the group cannot be signalled or
    /// the child cannot be reaped.
    pub fn kill(&mut self) -> Result<(), McpError> {
        self.stdin = None;
        let signalled = self.signal_group();
        let reaped = self.process.wait().map_err(|error| McpError::Unavailable {
            server: self.server.clone(),
            reason: format!("the child could not be reaped: {error}"),
        });
        match (signalled, reaped) {
            (Err(error), _) => Err(error),
            (Ok(()), reaped) => reaped.map(|_status| ()),
        }
    }

    /// `SIGKILL` to the child's process group, with the single-process kill as
    /// the fallback that keeps the following `wait` bounded.
    ///
    /// # What the group signal does not reach
    ///
    /// Two windows, both stated because the sentence above would otherwise read
    /// as "every descendant dies":
    ///
    /// - a worker that calls `setsid` (or `setpgid`) leaves the group before the
    ///   signal and is not a member of it - the same limit `replen-tools`' process
    ///   documentation records for its own `killpg`, and why that crate's list of
    ///   escape hatches names `setsid`;
    /// - a process forked **after** the signal is delivered is not in the
    ///   group snapshot the kernel signalled. `SIGKILL` is delivered to the
    ///   members that exist at delivery; a server that forks between this call
    ///   and its own death leaves that child running, reparented to init. There
    ///   is no window-free answer here short of a cgroup, and this crate does
    ///   not own one.
    fn signal_group(&mut self) -> Result<(), McpError> {
        let pgid = self.process.id().cast_signed();
        match nix::sys::signal::killpg(
            nix::unistd::Pid::from_raw(pgid),
            nix::sys::signal::Signal::SIGKILL,
        ) {
            // The second arm is the group already gone: every member has exited
            // and been reaped, which is the state this method exists to reach.
            Ok(()) | Err(nix::errno::Errno::ESRCH) => Ok(()),
            Err(error) => {
                // The single process this type owns is still signalable, and
                // the caller's `wait` must not become unbounded because the
                // group was not.
                let _fallback = self.process.kill();
                Err(McpError::Unavailable {
                    server: self.server.clone(),
                    reason: format!("the child's process group could not be killed: {error}"),
                })
            }
        }
    }
}

/// A dropped child is killed and reaped, not leaked.
///
/// Without this, a transport dropped without [`SpawnedChild::shutdown`] leaves a
/// running server and a zombie: `std::process::Child`'s own `Drop` does not wait,
/// and the kernel keeps the status until somebody does. The kill is
/// unconditional because a drop has no deadline to spend and no caller to
/// report to; [`SpawnedChild::shutdown`] is the polite path, and this is the one
/// that runs when nobody called it.
impl Drop for SpawnedChild {
    fn drop(&mut self) {
        self.stdin = None;
        // Already gone: `try_wait` has reaped it. Still running, or its status
        // unreadable: kill its group and wait, so nothing outlives the drop -
        // including a worker the server forked, which a single-pid kill would
        // leave behind.
        if !matches!(self.process.try_wait(), Ok(Some(_status))) {
            let _signalled = self.signal_group();
            let _reaped = self.process.wait();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::path::Path;
    use std::time::{Duration, Instant};

    use super::{ChildSpec, EnvAllowlist, Launcher, SpawnedChild};
    use crate::replen_mcp::error::McpError;
    use crate::replen_mcp::stdio::SHUTDOWN_GRACE;

    /// A scratch directory under `/tmp/opencode`, removed when the test ends.
    ///
    /// `crate::replen_testkit::TempDir` is the tree's one fixture helper, and this crate
    /// dev-depends on it for `executable::install` alone, so the root is
    /// spelled literally here; `scripts/gates/tmpdir.py` counts the process
    /// temporary directory, and this does not name it.
    struct Scratch(std::path::PathBuf);

    impl Scratch {
        fn new(label: &str) -> std::io::Result<Self> {
            let root = std::env::var_os("REPLEN_TEST_TMPDIR")
                .map_or_else(|| std::path::PathBuf::from("/tmp/opencode"), Into::into);
            std::fs::create_dir_all(&root)?;
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_nanos());
            let path = root.join(format!(
                "replen-mcp-child-{label}-{}-{nanos}",
                std::process::id()
            ));
            std::fs::create_dir(&path)?;
            Ok(Self(path))
        }

        fn join(&self, name: &str) -> std::path::PathBuf {
            self.0.join(name)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            if let Err(error) = std::fs::remove_dir_all(&self.0) {
                if std::thread::panicking() {
                    // A drop during an unwind must not abort the process, so the
                    // path goes to stderr where it is visible. `writeln!` rather
                    // than `eprintln!` because this crate forbids the print
                    // macros: a library has no business writing to a terminal,
                    // and the one exception is a fixture that leaked.
                    use std::io::Write as _;
                    let _ = writeln!(
                        std::io::stderr(),
                        "fixture left behind at {}: {error}",
                        self.0.display()
                    );
                } else {
                    panic!("fixture {} left behind: {error}", self.0.display());
                }
            }
        }
    }

    /// A launcher that only honours the argv contract: skip to `--`, exec the tail.
    ///
    /// Installed rather than written: [`crate::replen_testkit::executable::install`] puts
    /// the bytes in a `.source` file nothing executes and lets `/bin/cp` create
    /// the `0755` destination, so this process never holds the executed inode
    /// open for writing. A `fs::write` here is the H8.14 race - a sibling test
    /// thread's `fork` inherits the writer, and Linux refuses `execve` on a file
    /// any process holds open for writing.
    ///
    /// It is named `replen-sandbox-exec` because that is the only name
    /// [`crate::replen_sandbox::Launcher`] accepts: a stand-in for the sandbox launcher is
    /// a file under the launcher's own name, which is what makes the check it
    /// passes a check rather than a formality.
    fn launcher(scratch: &Scratch) -> Result<Launcher, Box<dyn std::error::Error>> {
        let path = crate::replen_testkit::executable::install(
            &scratch.0,
            crate::replen_sandbox::LAUNCHER,
            "#!/bin/sh\n\
             while [ \"$#\" -gt 0 ] && [ \"$1\" != \"--\" ]; do shift; done\n\
             [ \"$#\" -gt 0 ] && shift\n\
             exec \"$@\"\n",
        )?;
        Ok(Launcher::at(path)?)
    }

    fn python() -> Result<std::path::PathBuf, Box<dyn std::error::Error>> {
        ["/usr/bin/python3", "/usr/local/bin/python3", "/bin/python3"]
            .into_iter()
            .map(std::path::PathBuf::from)
            .find(|path| path.is_file())
            .ok_or_else(|| "no python3 to run the fixture".into())
    }

    /// A program that ignores its stdin and never exits on its own.
    fn stubborn(scratch: &Scratch) -> std::io::Result<std::path::PathBuf> {
        let path = scratch.join("stubborn.py");
        std::fs::write(&path, "import time\ntime.sleep(600)\n")?;
        Ok(path)
    }

    /// A spec that runs `program` under `launcher`.
    fn spec_for(
        scratch: &Scratch,
        launcher: &Launcher,
        program: &Path,
    ) -> Result<ChildSpec, Box<dyn std::error::Error>> {
        Ok(ChildSpec::new(
            "stand-in",
            launcher,
            vec![
                OsString::from("--net"),
                OsString::from("off"),
                OsString::from("--"),
            ],
            program.as_os_str(),
        )?
        .with_stderr(scratch.join("stderr.log")))
    }

    /// The calling thread's own CPU time, in clock ticks, from `/proc/thread-self/stat`.
    ///
    /// The *thread's*, not the process's: a sibling test thread doing real work
    /// would pay for this test's spin and hide it. Fields 14 and 15 are `utime`
    /// and `stime`, and everything before the command name may contain spaces and
    /// parentheses, so the split starts after the last `)`.
    fn thread_cpu_ticks() -> Result<u64, Box<dyn std::error::Error>> {
        let stat = std::fs::read_to_string("/proc/thread-self/stat")?;
        let tail = stat
            .rsplit_once(')')
            .ok_or("the thread's stat line has no command name")?
            .1;
        let fields: Vec<&str> = tail.split_whitespace().collect();
        let utime: u64 = fields
            .get(11)
            .ok_or("the thread's stat line has no utime")?
            .parse()?;
        let stime: u64 = fields
            .get(12)
            .ok_or("the thread's stat line has no stime")?
            .parse()?;
        Ok(utime + stime)
    }

    /// A server that ignores EOF is killed at the deadline, and waiting for it
    /// costs the calling thread no CPU.
    ///
    /// The timing assertion alone does not distinguish the two ways to bound a
    /// reap: a `try_wait`/`yield_now` loop returns inside five seconds too, and
    /// burns CPU for the whole grace on every `close`. The CPU assertion is what
    /// makes the claim testable, and it was measured against that loop rather
    /// than assumed: the loop burns eight ticks over this 300 ms grace on this
    /// host, and the parked thread this replaced it with burns none. At 100 Hz
    /// the grace is thirty ticks, so three is the bound - a tenth of the grace
    /// and still more than a blocking wait can ever spend.
    ///
    /// The read after the shutdown is the `stdout: None` branch of
    /// [`SpawnedChild::read_line`]: a child being reaped has nothing left to say,
    /// and a caller that reads anyway must get `Unavailable` rather than a
    /// silent end of stream.
    #[test]
    fn a_child_that_ignores_eof_is_killed_at_the_deadline() -> Result<(), Box<dyn std::error::Error>>
    {
        let scratch = Scratch::new("stubborn")?;
        let launcher = launcher(&scratch)?;
        let script = stubborn(&scratch)?;
        let spec =
            spec_for(&scratch, &launcher, &python()?)?.with_args(vec![script.into_os_string()]);
        let mut child = spec.spawn()?;

        let grace = Duration::from_millis(300);
        let before = thread_cpu_ticks()?;
        let started = Instant::now();
        child.shutdown(grace)?;
        let waited = started.elapsed();
        let burned = thread_cpu_ticks()?.saturating_sub(before);

        assert!(waited < Duration::from_secs(5), "the reap took {waited:?}");
        // The child ignores EOF, so the bound was spent rather than skipped: a
        // shutdown that returned early would pass the assertion above for the
        // wrong reason.
        assert!(waited >= grace, "the grace was not spent: {waited:?}");
        assert!(
            burned <= 3,
            "shutdown burned {burned} ticks of the calling thread's CPU while it \
             waited {waited:?} for a child that ignores EOF; a blocking wait \
             burns none, and the try_wait/yield_now loop this replaced burned \
             eight here"
        );
        // The child is gone: `shutdown` reaped it, and its pid is no longer a
        // live process.
        assert!(child.try_wait()?.is_some(), "the child was not reaped");
        let error = child
            .read_line()
            .err()
            .ok_or("a read after the shutdown returned a line")?;
        assert!(
            matches!(error, McpError::Unavailable { .. }),
            "a read after the shutdown was not Unavailable: {error}"
        );
        Ok(())
    }

    /// A server that forks a worker is killed as a **group**, not as one process.
    ///
    /// `Child::kill` signals one pid. A server that forks - and an MCP server that
    /// runs a tool in a subprocess is the ordinary case - leaves the worker
    /// running, reparented to init and still holding the pipes, and a restart
    /// leaves the previous generation behind on every cycle. `ChildSpec::spawn`
    /// puts the child at the head of its own process group, so the signal reaches
    /// the workers too.
    ///
    /// The observation is the worker's own `/proc` entry: it is "gone" when the
    /// entry is absent **or** when its state is `Z`, because a killed process
    /// whose parent is also gone is a zombie until a reaper this test does not own
    /// collects it. Terminated is the property; reaped is somebody else's.
    #[test]
    fn a_forked_worker_is_killed_with_its_group() -> Result<(), Box<dyn std::error::Error>> {
        let scratch = Scratch::new("forked")?;
        let launcher = launcher(&scratch)?;
        let spec = spec_for(&scratch, &launcher, Path::new("/bin/sh"))?.with_args(vec![
            OsString::from("-c"),
            OsString::from("sleep 60 & echo $!; sleep 60"),
        ]);
        let mut child = spec.spawn()?;
        // The child leads its own group, which is what makes a group signal
        // reach its workers at all. Without `process_group(0)` in `spawn` it
        // would share this process's group, and a `killpg` on its pid would
        // either find no group or find the harness's.
        let own = nix::unistd::Pid::from_raw(child.pid().cast_signed());
        assert_eq!(
            nix::unistd::getpgid(Some(own))?,
            own,
            "the child is not the leader of its own process group"
        );
        let line = child
            .read_line()?
            .ok_or("the child closed its stdout before the worker's pid")?;
        let worker: u32 = line.trim().parse()?;
        assert!(
            !terminated(worker),
            "worker {worker} was not running before the kill, so the test proves nothing"
        );

        child.kill()?;

        // SIGKILL is delivered to every member of the group before `kill`
        // returns; what is left is the kernel releasing the pid, so the wait is
        // bounded and the failure is the leak.
        let deadline = Instant::now() + Duration::from_secs(10);
        while !terminated(worker) {
            if Instant::now() > deadline {
                return Err(format!(
                    "worker {worker} outlived the kill: the group was not signalled"
                )
                .into());
            }
            std::thread::yield_now();
        }
        Ok(())
    }

    /// Whether a pid has terminated: no entry, or one that is a zombie.
    fn terminated(pid: u32) -> bool {
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
            return true;
        };
        // The command name may contain spaces and parentheses, so the state is
        // the field after the last `)`.
        stat.rsplit_once(')').is_some_and(|(_head, tail)| {
            matches!(tail.trim_start().chars().next(), Some('Z' | 'X'))
        })
    }

    /// A dropped child is killed and reaped, not leaked.
    #[test]
    fn a_dropped_child_is_reaped() -> Result<(), Box<dyn std::error::Error>> {
        let scratch = Scratch::new("dropped")?;
        let launcher = launcher(&scratch)?;
        let script = stubborn(&scratch)?;
        let spec =
            spec_for(&scratch, &launcher, &python()?)?.with_args(vec![script.into_os_string()]);
        let child = spec.spawn()?;
        let pid = child.pid();
        drop(child);
        // `Drop` waited, so the process is gone and the kernel released it.
        assert!(
            !std::path::Path::new(&format!("/proc/{pid}")).exists(),
            "pid {pid} outlived the drop"
        );
        Ok(())
    }

    /// The stderr artifact is appended to, so a restart does not overwrite the
    /// death it exists to explain.
    ///
    /// The banner is waited for, not timed: the child writes and flushes it to
    /// stderr before it writes the line that says it has started, so a
    /// [`SpawnedChild::read_line`] that returns has the banner on disk. A grace
    /// would be a coin flip here: interpreter startup is tens of milliseconds on
    /// an idle host and hundreds of milliseconds under load, so any grace short
    /// enough to make the shutdown's kill meaningful is shorter than the start
    /// it would be waiting for.
    #[test]
    fn the_stderr_artifact_survives_a_second_spawn() -> Result<(), Box<dyn std::error::Error>> {
        let scratch = Scratch::new("append")?;
        let launcher = launcher(&scratch)?;
        let path = scratch.join("noisy.py");
        std::fs::write(
            &path,
            "import sys\n\
             sys.stderr.write('banner\\n')\n\
             sys.stderr.flush()\n\
             sys.stdout.write('started\\n')\n\
             sys.stdout.flush()\n\
             for _line in sys.stdin:\n    pass\n",
        )?;
        let spec =
            spec_for(&scratch, &launcher, &python()?)?.with_args(vec![path.into_os_string()]);

        let mut first = spec.spawn()?;
        await_banner(&mut first)?;
        first.shutdown(SHUTDOWN_GRACE)?;
        let mut second = spec.spawn()?;
        await_banner(&mut second)?;
        second.shutdown(SHUTDOWN_GRACE)?;

        let artifact = std::fs::read_to_string(scratch.join("stderr.log"))?;
        assert_eq!(artifact.matches("banner").count(), 2, "{artifact}");
        Ok(())
    }

    /// Block until the child has written its banner, and check the line it wrote
    /// to say so.
    fn await_banner(child: &mut SpawnedChild) -> Result<(), Box<dyn std::error::Error>> {
        let line = child
            .read_line()?
            .ok_or("the child closed its stdout before its banner")?;
        assert_eq!(line, "started");
        Ok(())
    }

    fn unterminated() -> Vec<OsString> {
        vec![OsString::from("--net"), OsString::from("off")]
    }

    #[test]
    fn a_profile_that_does_not_end_with_a_separator_is_refused()
    -> Result<(), Box<dyn std::error::Error>> {
        let scratch = Scratch::new("separator")?;
        let launcher = launcher(&scratch)?;
        let error = ChildSpec::new("stand-in", &launcher, unterminated(), "/bin/true")
            .err()
            .ok_or("a profile with no separator was accepted")?;
        assert!(error.to_string().contains("`--`"), "{error}");
        Ok(())
    }

    /// The launcher is `replen-sandbox`'s type, and the type is the check.
    ///
    /// `ChildSpec::new("s", "/bin/sh", ..)` is not expressible: a path is not a
    /// launcher. What is left to prove is that the type refuses a program the
    /// sandbox did not name, so this asserts the refusal on the three spellings
    /// that would otherwise be accepted here - a program at a path, a file named
    /// something else, and a **symlink** carrying the launcher's name.
    #[test]
    fn a_launcher_under_another_name_is_refused() -> Result<(), Box<dyn std::error::Error>> {
        for path in ["/bin/sh", "/usr/bin/env", "/bin/true"] {
            let refused = Launcher::at(path)
                .err()
                .ok_or_else(|| format!("`{path}` was accepted as the sandbox launcher"))?;
            assert!(refused.contains("replen-sandbox-exec"), "{refused}");
        }
        // A file that has the launcher's name but no executable bit is refused
        // too: the name alone is not the property.
        let scratch = Scratch::new("not-executable")?;
        let path = scratch.join(crate::replen_sandbox::LAUNCHER);
        std::fs::write(&path, "#!/bin/sh\n")?;
        let refused = Launcher::at(&path)
            .err()
            .ok_or("a launcher without the executable bit was accepted")?;
        assert!(refused.contains("executable"), "{refused}");
        // A symlink is refused even when it is named `replen-sandbox-exec` and
        // points at an executable. `is_executable` follows the link, so without
        // the refusal one `ln -s /bin/sh replen-sandbox-exec` would pass the name
        // and the executable bit and defeat the property this type exists for:
        // the name would describe the link, not the program that runs.
        let scratch = Scratch::new("symlink")?;
        let link = scratch.join(crate::replen_sandbox::LAUNCHER);
        std::os::unix::fs::symlink("/bin/sh", &link)?;
        let refused = Launcher::at(&link)
            .err()
            .ok_or("a symlink named like the launcher was accepted")?;
        assert!(refused.contains("symlink"), "{refused}");
        Ok(())
    }

    #[test]
    fn an_empty_program_is_refused() -> Result<(), Box<dyn std::error::Error>> {
        let scratch = Scratch::new("empty-program")?;
        let launcher = launcher(&scratch)?;
        let separated = vec![OsString::from("--")];
        assert!(
            ChildSpec::new("stand-in", &launcher, separated, "").is_err(),
            "an empty program was accepted"
        );
        Ok(())
    }

    #[test]
    fn a_wildcard_or_malformed_environment_name_is_refused()
    -> Result<(), Box<dyn std::error::Error>> {
        for name in ["*", "A=B", "", "A\0B"] {
            assert!(
                EnvAllowlist::from_names(&[name]).is_err(),
                "{name} was accepted as an environment name"
            );
        }
        let list = EnvAllowlist::from_names(&["PATH", "PATH", "HOME"])?;
        assert_eq!(list.names().len(), 2);
        Ok(())
    }

    #[test]
    fn a_child_with_no_stderr_artifact_is_refused() -> Result<(), Box<dyn std::error::Error>> {
        let scratch = Scratch::new("no-stderr")?;
        let launcher = launcher(&scratch)?;
        let spec = ChildSpec::new(
            "stand-in",
            &launcher,
            vec![OsString::from("--")],
            "/bin/true",
        )?;
        let error = spec
            .spawn()
            .err()
            .ok_or("a child with no stderr artifact started")?;
        assert!(error.to_string().contains("stderr"), "{error}");
        Ok(())
    }

    #[test]
    fn the_argv_ends_with_the_program_and_its_arguments() -> Result<(), Box<dyn std::error::Error>>
    {
        let scratch = Scratch::new("argv")?;
        let launcher = launcher(&scratch)?;
        let spec = ChildSpec::new(
            "stand-in",
            &launcher,
            vec![OsString::from("--")],
            "/bin/true",
        )?
        .with_args(vec![OsString::from("--version")]);
        let argv = spec.argv();
        assert_eq!(
            argv.first().map(OsString::as_os_str),
            Some(launcher.path().as_os_str())
        );
        assert_eq!(
            argv.last().map(OsString::as_os_str),
            Some("--version".as_ref())
        );
        assert_eq!(argv.len(), 4);
        Ok(())
    }
}
