//! Starting a kernel process: its environment, its group and its teardown.
//!
//! Three decisions live here rather than in the supervisor.
//!
//! - **The environment is an allowlist.** `SPEC.md` section 7.2: a kernel gets
//!   an allowlisted environment, and no provider key is inherited unless a
//!   skill or server declares it. [`SpawnSpec`] therefore starts from an empty
//!   environment and copies in what [`EnvPolicy`] names, so a variable added to
//!   the daemon's environment later does not silently reach a cell.
//! - **The child is its own process group.** A cell's `bash()` children and a
//!   sandbox launcher are only reachable as a group, so the spawn sets the group
//!   id to the child's own pid and teardown signals `-pid`. `Child::kill` would
//!   leave every grandchild behind.
//! - **A launcher may stand in front.** R2.8 fills the launcher in with
//!   `replen-sandbox-exec`; the argv shape is decided here so the sandbox crate
//!   does not have to teach the supervisor a second spawn path.
//!
//! The stderr of the process is a file the supervisor owns, because the wire is
//! stdout and a traceback from the interpreter itself must land somewhere that
//! outlives the frame. A cell's *own* stderr is not this file: that is captured
//! by the runtime and reported on the wire.

use std::ffi::OsString;
use std::fs::File;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;

use nix::sys::signal::{Signal, killpg};
use nix::unistd::Pid;

use crate::replen_kernel::deadline::Deadline;

/// Which variables a kernel may inherit.
///
/// A policy is built by naming variables, and the empty policy passes nothing:
/// there is no "inherit everything" constructor, because a default that
/// inherits is a default that leaks.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EnvPolicy {
    allowed: Vec<OsString>,
}

impl EnvPolicy {
    /// A policy that passes nothing.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The policy the kernel needs to run an interpreter at all.
    ///
    /// `PATH` so `python` and the tools a cell shells out to resolve; `HOME` so
    /// `~` and a user-level cache are not lies; `TMPDIR` so a temporary file
    /// lands where the sandbox grants; `REPLEN_AUDIT_LOG` because the daemon hands
    /// each kernel the path of the session's durable audit record (H8.13), and
    /// a variable the allowlist omitted would not exist in the confined child.
    /// Nothing else: no proxy variables, no tokens, no `LD_PRELOAD`.
    #[must_use]
    pub fn interpreter() -> Self {
        let mut policy = Self::new()
            .allow("PATH")
            .allow("HOME")
            .allow("TMPDIR")
            .allow("LANG")
            .allow("LC_ALL")
            .allow("REPLEN_AUDIT_LOG")
            .allow("REPLEN_SESSION_TMP");
        for name in crate::replen_core::USER_SHELL_ENV {
            policy = policy.allow(name);
        }
        policy
    }

    /// Allow one more variable, by name.
    #[must_use]
    pub fn allow(mut self, name: &str) -> Self {
        let name = OsString::from(name);
        if !self.allowed.contains(&name) {
            self.allowed.push(name);
        }
        self
    }

    /// The names this policy allows, in the order they were added.
    #[must_use]
    pub fn names(&self) -> &[OsString] {
        &self.allowed
    }

    /// Apply the policy to a command.
    ///
    /// The environment is cleared first, so the result depends on the policy
    /// and on the daemon's environment, never on what the supervisor happened
    /// to inherit.
    pub fn apply(&self, command: &mut Command) {
        command.env_clear();
        for name in &self.allowed {
            if let Some(value) = std::env::var_os(name) {
                command.env(name, value);
            }
        }
    }
}

/// A program that wraps the runtime, such as `replen-sandbox-exec`.
///
/// The launcher's arguments come first and the runtime's argv follows, so the
/// launcher sees the interpreter as its own tail: `replen-sandbox-exec <flags> --
/// python -m replen_runtime`. The `--` is the launcher's, not this crate's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launcher {
    /// The launcher program.
    pub program: PathBuf,
    /// Its arguments, in order, before the runtime's argv.
    pub args: Vec<OsString>,
}

/// What to start, and how.
#[derive(Debug, Clone)]
pub struct SpawnSpec {
    /// The interpreter or launcher program.
    pub program: PathBuf,
    /// The program's arguments.
    pub args: Vec<OsString>,
    /// The working directory the cell starts in.
    pub cwd: PathBuf,
    /// Which variables the child inherits.
    pub env: EnvPolicy,
    /// Variables set on the child regardless of the daemon's environment.
    pub env_set: Vec<(OsString, OsString)>,
    /// Where the process's own stderr goes.
    pub stderr_log: PathBuf,
    /// The pinned stderr log, when the caller created it through a descriptor.
    ///
    /// `stderr_log` is a name, and [`SpawnSpec::command`] opens that name when
    /// this is `None`. A caller whose log lives in a directory a cell can write,
    /// such as the session directory, creates the inode through that
    /// directory's descriptor first and passes it here: the child's stderr is
    /// then the inode, and a name swapped after the create cannot aim it. The
    /// path stays for the message a failure prints.
    pub stderr_file: Option<Arc<File>>,
    /// An optional launcher in front of the program.
    pub launcher: Option<Launcher>,
}

impl SpawnSpec {
    /// A spec for `program`, with the interpreter's environment and no launcher.
    #[must_use]
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            cwd: PathBuf::from("."),
            env: EnvPolicy::interpreter(),
            env_set: Vec::new(),
            stderr_log: PathBuf::from("kernel.stderr.log"),
            stderr_file: None,
            launcher: None,
        }
    }

    /// Add one argument.
    #[must_use]
    pub fn arg(mut self, arg: impl Into<OsString>) -> Self {
        self.args.push(arg.into());
        self
    }

    /// Set the working directory.
    #[must_use]
    pub fn cwd(mut self, cwd: impl Into<PathBuf>) -> Self {
        self.cwd = cwd.into();
        self
    }

    /// Set the environment policy.
    #[must_use]
    pub fn env(mut self, env: EnvPolicy) -> Self {
        self.env = env;
        self
    }

    /// Set one variable on the child.
    #[must_use]
    pub fn env_var(mut self, name: impl Into<OsString>, value: impl Into<OsString>) -> Self {
        self.env_set.push((name.into(), value.into()));
        self
    }

    /// Set where the process's own stderr goes.
    #[must_use]
    pub fn stderr_log(mut self, path: impl Into<PathBuf>) -> Self {
        self.stderr_log = path.into();
        self.stderr_file = None;
        self
    }

    /// Send the child's stderr to an inode the caller pinned.
    ///
    /// The path is kept for a failure's message; the redirect is the handle's
    /// inode, so a link planted at the name after this call changes nothing.
    #[must_use]
    pub fn stderr_handle(mut self, path: impl Into<PathBuf>, file: Arc<File>) -> Self {
        self.stderr_log = path.into();
        self.stderr_file = Some(file);
        self
    }

    /// Put a launcher in front of the program.
    #[must_use]
    pub fn launcher(mut self, launcher: Launcher) -> Self {
        self.launcher = Some(launcher);
        self
    }

    /// The argv the child is exec'd with, launcher first.
    #[must_use]
    pub fn argv(&self) -> Vec<OsString> {
        let mut argv = Vec::new();
        if let Some(launcher) = &self.launcher {
            argv.push(launcher.program.clone().into_os_string());
            argv.extend(launcher.args.iter().cloned());
        }
        argv.push(self.program.clone().into_os_string());
        argv.extend(self.args.iter().cloned());
        argv
    }

    /// Build the command, with the pipes, the environment and the group set.
    ///
    /// The stderr log is opened here so a caller learns about an unwritable log
    /// before a process exists, rather than after one is running with nowhere
    /// to report why it died. When the caller pinned the log, this only clones
    /// the descriptor: the name is not opened at all.
    ///
    /// # Errors
    ///
    /// Returns [`ProcessError::Io`] when the stderr log cannot be created, or
    /// the pinned descriptor cannot be cloned.
    pub fn command(&self) -> Result<Command, ProcessError> {
        let log = match &self.stderr_file {
            Some(file) => file.try_clone().map_err(|source| ProcessError::Io {
                what: "clone the pinned stderr log",
                path: self.stderr_log.clone(),
                source,
            })?,
            None => File::create(&self.stderr_log).map_err(|source| ProcessError::Io {
                what: "create the stderr log",
                path: self.stderr_log.clone(),
                source,
            })?,
        };
        let words = self.argv();
        let (program, args) = words.split_first().ok_or(ProcessError::EmptyArgv)?;
        let mut command = Command::new(program);
        command.args(args);
        command.current_dir(&self.cwd);
        self.env.apply(&mut command);
        for (name, value) in &self.env_set {
            command.env(name, value);
        }
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::from(log));
        // The group id is the child's own pid, so a teardown is `kill(-pid)` and
        // reaches every `bash()` grandchild the cell starts.
        command.process_group(0);
        Ok(command)
    }
}

/// A running kernel process and the pieces the supervisor needs to end it.
#[derive(Debug)]
pub struct Spawned {
    /// The child, for reaping.
    pub child: Child,
    /// Its stdin, for the frame writer.
    pub stdin: std::process::ChildStdin,
    /// Its stdout, for the frame reader.
    pub stdout: std::process::ChildStdout,
    /// The process group id, which is the child's pid.
    pub pgid: u32,
}

/// Start a kernel process.
///
/// # Errors
///
/// Returns [`ProcessError::Io`] when the command cannot be built or the
/// program cannot be spawned.
pub fn spawn(spec: &SpawnSpec) -> Result<Spawned, ProcessError> {
    let mut command = spec.command()?;
    let mut child = command.spawn().map_err(|source| ProcessError::Io {
        what: "spawn the runtime",
        path: spec.program.clone(),
        source,
    })?;
    let pid = child.id();
    let stdin = child
        .stdin
        .take()
        .ok_or(ProcessError::NoPipe { what: "stdin" })?;
    let stdout = child
        .stdout
        .take()
        .ok_or(ProcessError::NoPipe { what: "stdout" })?;
    Ok(Spawned {
        child,
        stdin,
        stdout,
        pgid: pid,
    })
}

/// What to run once, where, and with which environment.
///
/// A [`SpawnSpec`] starts a kernel: its stdout is the frame wire and its stdin
/// carries requests. This type is the other shape - one program, one run, no
/// protocol - with the parts that must not be re-decided per caller: the
/// environment allowlist, the process group and the two log files. The logs are
/// files rather than pipes for the same reason the delegate's summary is: a
/// process that writes more than a pipe buffer cannot block on a reader that is
/// not there, and the caller reads the file only after the process is reaped.
#[derive(Debug, Clone)]
pub struct RunSpec {
    /// The program to run.
    pub program: PathBuf,
    /// Its arguments.
    pub args: Vec<OsString>,
    /// The working directory.
    pub cwd: PathBuf,
    /// Which inherited variables the child sees.
    pub env: EnvPolicy,
    /// Variables set on the child regardless of the parent's environment.
    pub env_set: Vec<(OsString, OsString)>,
    /// Where the child's stdout goes.
    pub stdout_log: PathBuf,
    /// Where the child's stderr goes.
    pub stderr_log: PathBuf,
}

impl RunSpec {
    /// A run of `program` in `cwd`, with stdout and stderr at the named logs.
    ///
    /// The environment starts from [`EnvPolicy::interpreter`], not from the
    /// parent's environment: a variable nobody allowed is absent.
    #[must_use]
    pub fn new(
        program: impl Into<PathBuf>,
        cwd: impl Into<PathBuf>,
        stdout_log: impl Into<PathBuf>,
        stderr_log: impl Into<PathBuf>,
    ) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            cwd: cwd.into(),
            env: EnvPolicy::interpreter(),
            env_set: Vec::new(),
            stdout_log: stdout_log.into(),
            stderr_log: stderr_log.into(),
        }
    }

    /// Add one argument.
    #[must_use]
    pub fn arg(mut self, arg: impl Into<OsString>) -> Self {
        self.args.push(arg.into());
        self
    }

    /// Set one variable on the child.
    #[must_use]
    pub fn env_var(mut self, name: impl Into<OsString>, value: impl Into<OsString>) -> Self {
        self.env_set.push((name.into(), value.into()));
        self
    }

    /// Reuse an environment allowlist.
    #[must_use]
    pub fn env(mut self, env: EnvPolicy) -> Self {
        self.env = env;
        self
    }

    /// Build the command, with both logs opened before a process exists.
    fn command(&self) -> Result<Command, ProcessError> {
        let stdout = File::create(&self.stdout_log).map_err(|source| ProcessError::Io {
            what: "create the command's stdout log",
            path: self.stdout_log.clone(),
            source,
        })?;
        let stderr = File::create(&self.stderr_log).map_err(|source| ProcessError::Io {
            what: "create the command's stderr log",
            path: self.stderr_log.clone(),
            source,
        })?;
        let mut command = Command::new(&self.program);
        command.args(&self.args);
        command.current_dir(&self.cwd);
        self.env.apply(&mut command);
        for (name, value) in &self.env_set {
            command.env(name, value);
        }
        command
            .stdin(Stdio::null())
            .stdout(Stdio::from(stdout))
            .stderr(Stdio::from(stderr));
        // The child's group id is its own pid, so a timeout reaches every
        // grandchild it started (`cargo` starts rustc, which starts its own).
        command.process_group(0);
        Ok(command)
    }
}

/// What a completed one-shot run left.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunOutcome {
    /// The exit code. A child killed by signal `n` reports `128 + n`, which is
    /// what a shell reports for the same death and is never zero.
    pub code: i32,
}

impl RunOutcome {
    /// Whether the run exited zero.
    #[must_use]
    pub const fn passed(&self) -> bool {
        self.code == 0
    }
}

/// Run one command to completion, bounded by `deadline`.
///
/// The wait is a `recv_timeout` on a thread blocked in `wait`, not a poll and
/// not a sleep. When the deadline passes the process *group* is signalled and
/// reaped before [`ProcessError::Timeout`] is returned, so a timeout is never a
/// live process with nobody waiting for it.
///
/// # Errors
///
/// [`ProcessError::Io`] when a log cannot be created or the program cannot
/// start, [`ProcessError::Timeout`] when the deadline passes, and
/// [`ProcessError::Wait`] when the wait itself fails.
pub fn run(spec: &RunSpec, deadline: Deadline) -> Result<RunOutcome, ProcessError> {
    let mut command = spec.command()?;
    let mut child = command.spawn().map_err(|source| ProcessError::Io {
        what: "spawn a command",
        path: spec.program.clone(),
        source,
    })?;
    let pgid = child.id();
    let (sender, receiver) = mpsc::channel();
    let handle = thread::spawn(move || {
        let result = child.wait();
        let reported = match &result {
            Ok(status) => Ok(*status),
            Err(error) => Err(error.to_string()),
        };
        let _ = sender.send(reported);
        result
    });
    match receiver.recv_timeout(deadline.remaining()) {
        Ok(Ok(status)) => {
            if handle.join().is_err() {
                return Err(ProcessError::WaitThread {
                    program: spec.program.clone(),
                });
            }
            let code = exit_code(status).ok_or_else(|| ProcessError::NoExit {
                program: spec.program.clone(),
            })?;
            Ok(RunOutcome { code })
        }
        Ok(Err(detail)) => {
            let _ = handle.join();
            Err(ProcessError::Wait {
                program: spec.program.clone(),
                detail,
            })
        }
        Err(RecvTimeoutError::Timeout) => {
            let _ = kill_group(pgid);
            if handle.join().is_err() {
                return Err(ProcessError::WaitThread {
                    program: spec.program.clone(),
                });
            }
            Err(ProcessError::Timeout {
                program: spec.program.clone(),
            })
        }
        Err(RecvTimeoutError::Disconnected) => {
            let _ = kill_group(pgid);
            let _ = handle.join();
            Err(ProcessError::Wait {
                program: spec.program.clone(),
                detail: String::from("the wait thread stopped without a status"),
            })
        }
    }
}

/// The exit code of a status, with a signal death folded into the shell's
/// `128 + signal` convention.
fn exit_code(status: ExitStatus) -> Option<i32> {
    status
        .code()
        .or_else(|| status.signal().map(|signal| 128 + signal))
}

/// Signal a whole process group with `SIGKILL`.
///
/// `SIGKILL` rather than `SIGTERM`: the drain is the graceful path and it has
/// already been given its grace. A second signal after a failed drain would be
/// a policy, and there is none here.
///
/// # Errors
///
/// Returns [`SignalError`] with the group id and the system's reason when
/// `SIGKILL` cannot be sent: the group is gone, or the process may not signal
/// it.
pub fn kill_group(pgid: u32) -> Result<(), SignalError> {
    killpg(Pid::from_raw(pgid.cast_signed()), Signal::SIGKILL).map_err(|source| SignalError {
        pgid,
        detail: source.to_string(),
    })
}

/// Why a process could not be started or ended.
#[derive(Debug)]
pub enum ProcessError {
    /// A filesystem or spawn call failed.
    Io {
        /// What was being attempted.
        what: &'static str,
        /// The path involved.
        path: PathBuf,
        /// What the system said.
        source: std::io::Error,
    },
    /// The spec produced no argv at all.
    EmptyArgv,
    /// A pipe the supervisor requires was not created.
    NoPipe {
        /// Which pipe.
        what: &'static str,
    },
    /// A one-shot run passed its deadline and its group was killed and reaped.
    Timeout {
        /// The program that overran.
        program: PathBuf,
    },
    /// Waiting for a one-shot run failed.
    Wait {
        /// The program.
        program: PathBuf,
        /// What the operating system said.
        detail: String,
    },
    /// The thread that was waiting for a one-shot run panicked.
    WaitThread {
        /// The program.
        program: PathBuf,
    },
    /// A child ended with neither an exit code nor a terminating signal.
    NoExit {
        /// The program.
        program: PathBuf,
    },
}

impl std::fmt::Display for ProcessError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io { what, path, source } => {
                write!(f, "{what} at {}: {source}", path.display())
            }
            Self::EmptyArgv => f.write_str("a spawn spec with no program"),
            Self::NoPipe { what } => write!(f, "the child has no {what} pipe"),
            Self::Timeout { program } => write!(
                f,
                "the command at {} passed its deadline; its process group was killed",
                program.display()
            ),
            Self::Wait { program, detail } => {
                write!(f, "cannot wait for {}: {detail}", program.display())
            }
            Self::WaitThread { program } => write!(
                f,
                "the thread waiting for {} panicked before the child was reaped",
                program.display()
            ),
            Self::NoExit { program } => write!(
                f,
                "{} ended without an exit code or a terminating signal",
                program.display()
            ),
        }
    }
}

impl std::error::Error for ProcessError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

/// Why a process group could not be signalled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignalError {
    /// The group that was signalled.
    pub pgid: u32,
    /// What the system said.
    pub detail: String,
}

impl std::fmt::Display for SignalError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "could not signal group {}: {}", self.pgid, self.detail)
    }
}

impl std::error::Error for SignalError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_launcher_goes_in_front_of_the_program() {
        let spec = SpawnSpec::new("/usr/bin/python3")
            .arg("-m")
            .arg("replen_runtime")
            .launcher(Launcher {
                program: PathBuf::from("/usr/lib/replen/replen-sandbox-exec"),
                args: vec![OsString::from("--read-execute"), OsString::from("/usr")],
            });
        let argv: Vec<String> = spec
            .argv()
            .into_iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            argv,
            vec![
                "/usr/lib/replen/replen-sandbox-exec",
                "--read-execute",
                "/usr",
                "/usr/bin/python3",
                "-m",
                "replen_runtime",
            ]
        );
    }

    #[test]
    fn an_empty_policy_names_nothing() {
        let empty: &[OsString] = &[];
        assert_eq!(EnvPolicy::new().names(), empty);
    }

    #[test]
    fn a_policy_names_each_variable_once() {
        let policy = EnvPolicy::new().allow("PATH").allow("PATH").allow("HOME");
        assert_eq!(policy.names().len(), 2);
    }

    #[test]
    fn the_interpreter_policy_is_an_allowlist_not_a_wildcard() {
        let policy = EnvPolicy::interpreter();
        assert!(policy.names().contains(&OsString::from("PATH")));
        for name in crate::replen_core::USER_SHELL_ENV {
            assert!(
                policy.names().contains(&OsString::from(name)),
                "user shell variable {name} is missing from the interpreter policy"
            );
        }
        assert!(
            !policy
                .names()
                .contains(&OsString::from("AWS_SECRET_ACCESS_KEY"))
        );
    }

    /// The audit sink path is one of the variables a kernel may inherit.
    ///
    /// The assertion reads the policy's names because the value is supplied by
    /// the daemon through `env_set`; this is the half that decides whether an
    /// operator-exported `REPLEN_AUDIT_LOG` survives `apply`'s `env_clear`.
    #[test]
    fn the_interpreter_policy_names_the_audit_sink() {
        assert!(
            EnvPolicy::interpreter()
                .names()
                .contains(&OsString::from("REPLEN_AUDIT_LOG")),
            "the audit sink is stripped by the interpreter allowlist"
        );
    }

    /// The ignored half: a child started through `RunSpec` actually sees it.
    ///
    /// `std::env::set_var` cannot be called from safe code in edition 2024, so
    /// the parent test runs this probe as a child with the variable set.
    /// Removing `REPLEN_AUDIT_LOG` from `interpreter` leaves the log without the
    /// line and reds this test; the assertion is about the environment the
    /// child process received, never about the policy's table.
    const AUDIT_SINK_PROBE: &str =
        "replen_kernel::process::tests::an_audit_sink_in_the_parent_reaches_the_child_probe";

    #[test]
    fn an_audit_sink_in_the_parent_reaches_the_child() -> Result<(), Box<dyn std::error::Error>> {
        let sink = "/tmp/opencode/h8.13-audit-sink-probe.jsonl";
        let output = std::process::Command::new(std::env::current_exe()?)
            .args(["--exact", AUDIT_SINK_PROBE, "--ignored", "--nocapture"])
            .env("REPLEN_AUDIT_LOG", sink)
            .output()?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stdout.contains("1 passed"),
            "the probe did not run, so this proves nothing: {stdout}{stderr}"
        );
        assert!(
            output.status.success(),
            "the child did not see the audit sink: {stdout}{stderr}"
        );
        Ok(())
    }

    #[test]
    #[ignore = "started by an_audit_sink_in_the_parent_reaches_the_child, with REPLEN_AUDIT_LOG set"]
    fn an_audit_sink_in_the_parent_reaches_the_child_probe()
    -> Result<(), Box<dyn std::error::Error>> {
        let directory = std::path::Path::new("/tmp/opencode")
            .join(format!("h8.13-env-probe-{}", std::process::id()));
        std::fs::create_dir_all(&directory)?;
        let stdout = directory.join("stdout");
        let stderr = directory.join("stderr");
        let spec = RunSpec::new("/usr/bin/env", "/", &stdout, &stderr);
        let _ = run(&spec, Deadline::after(std::time::Duration::from_secs(10)))?;
        let text = std::fs::read_to_string(&stdout)?;
        std::fs::remove_dir_all(&directory)?;
        assert!(
            text.contains("REPLEN_AUDIT_LOG=/tmp/opencode/h8.13-audit-sink-probe.jsonl"),
            "the interpreter allowlist did not pass the audit sink: {text}"
        );
        Ok(())
    }

    #[test]
    fn a_one_shot_run_reports_its_exit_code() {
        // `/dev/null` for both logs: the runner's own test writes no fixture,
        // and the exit code is the whole contract here.
        let spec = RunSpec::new("/bin/sh", "/", "/dev/null", "/dev/null")
            .arg("-c")
            .arg("exit 7");
        let code = match run(&spec, Deadline::after(std::time::Duration::from_secs(30))) {
            Ok(outcome) => outcome.code,
            Err(error) => panic!("the command must run: {error}"),
        };
        assert_eq!(code, 7);
        assert!(!RunOutcome { code }.passed());
    }

    #[test]
    fn a_one_shot_run_past_its_deadline_is_killed_and_reported() {
        let spec = RunSpec::new("/bin/sh", "/", "/dev/null", "/dev/null")
            .arg("-c")
            .arg("exec sleep 30");
        let started = std::time::Instant::now();
        let result = run(
            &spec,
            Deadline::after(std::time::Duration::from_millis(100)),
        );
        assert!(
            matches!(result, Err(ProcessError::Timeout { .. })),
            "the overrun was not reported: {result:?}"
        );
        // The bound is the point: a timeout that waits for the child is not a
        // timeout. The generous ceiling only rules out "blocked forever".
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "the deadline did not bound the wait"
        );
    }
}
